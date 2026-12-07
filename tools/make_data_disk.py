"""Create a fresh Rustic data disk for the IDE primary-master slot."""

import argparse
from pathlib import Path
import re
import struct


SECTOR = 512
CAPACITY = 32
NAME_BYTES = 24
MARKERS = (b"RUSTIC-DATA-IDE-V1", b"RUSTIC-DATA-IDE-V2")
BANKS = ((1, 34), (256, 321))


def valid_name(name):
    return name == name.strip() and name not in (".", "..") and re.fullmatch(r"[A-Za-z0-9 ._-]{1,24}", name)


def encode_entry(record_bytes, kind, parent, name, data=b""):
    if not valid_name(name):
        raise ValueError(f"Invalid Rustic name {name!r}")
    limit = record_bytes - 8 - NAME_BYTES
    if len(data) > limit:
        raise ValueError(f"{name} exceeds Rustic's {limit}-byte file limit")
    entry = bytearray(record_bytes)
    name = name.encode("ascii")
    struct.pack_into("<BBBxH", entry, 0, kind, parent, len(name), len(data))
    entry[8:8 + len(name)] = name
    entry[8 + NAME_BYTES:8 + NAME_BYTES + len(data)] = data
    return entry


def snapshot(files, record_bytes=SECTOR):
    assets = Path(__file__).resolve().parent.parent / "assets"
    entries = [
        encode_entry(record_bytes, 1, 0, "home"),
        encode_entry(record_bytes, 1, 0, "documents"),
        encode_entry(record_bytes, 1, 0, "projects"),
        encode_entry(record_bytes, 2, 0, "welcome.txt", (assets / "welcome.txt").read_bytes()),
        encode_entry(record_bytes, 2, 1, "shortcuts.txt", (assets / "shortcuts.txt").read_bytes()),
    ]
    directories = {"": 0, "documents": 1, "projects": 2}
    occupied = {(0, "documents"), (0, "projects"), (0, "welcome.txt"), (1, "shortcuts.txt")}

    def add(kind, parent, name, data=b""):
        key = parent, name.lower()
        if key in occupied:
            raise ValueError(f"Duplicate Rustic entry {name!r}")
        if len(entries) == CAPACITY:
            raise ValueError("The Rustic data disk supports at most 31 entries under home")
        occupied.add(key)
        entries.append(encode_entry(record_bytes, kind, parent, name, data))
        return len(entries) - 1

    for target, source in files:
        *parts, name = target.strip("/").split("/")
        if not name or target.endswith("/"):
            raise ValueError(f"Expected a file path, got {target!r}")
        parent, prefix = 0, ""
        for part in parts:
            prefix = f"{prefix}/{part.lower()}" if prefix else part.lower()
            if prefix not in directories:
                directories[prefix] = add(1, parent, part)
            parent = directories[prefix]
        add(2, parent, name, source.read_bytes())

    return encode_snapshot(entries, record_bytes, sequence=1)


def snapshot_checksum(sequence, body):
    checksum = 0x811c9dc5
    for byte in sequence + body:
        checksum = ((checksum ^ byte) * 0x01000193) & 0xffffffff
    return checksum


def encode_snapshot(entries, record_bytes, sequence):
    body = b"".join(entries).ljust(CAPACITY * record_bytes, b"\0")
    sequence = struct.pack("<Q", sequence)
    checksum = snapshot_checksum(sequence, body)
    return (b"RUSTVOL1" + sequence + struct.pack("<I", checksum)).ljust(SECTOR, b"\0") + body


def write_image(path, layout, snapshots=()):
    with path.open("xb") as stream:
        stream.truncate(4 * 1024 * 1024)
        stream.write(MARKERS[layout])
        for bank, contents in zip(BANKS[layout], snapshots):
            if contents is not None:
                stream.seek(bank * SECTOR)
                stream.write(contents)


def create(path, files=(), large_files=False):
    contents = snapshot(files, 2 * SECTOR if large_files else SECTOR) if files else None
    write_image(path, int(large_files), (contents,))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--file", action="append", default=[], metavar="RUSTIC_PATH=HOST_FILE")
    parser.add_argument("--large-files", action="store_true", help="Use the 992-byte file format")
    args = parser.parse_args()
    files = []
    for spec in args.file:
        target, sep, source = spec.partition("=")
        if not sep or not source:
            parser.error("--file requires RUSTIC_PATH=HOST_FILE")
        files.append((target, Path(source)))
    try:
        create(args.output, files, args.large_files)
    except (OSError, ValueError) as error:
        parser.error(str(error))
