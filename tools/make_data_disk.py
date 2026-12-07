"""Create a fresh Rustic data disk for the IDE primary-master slot."""

import argparse
from pathlib import Path
import re
import struct


SECTOR = 512
CAPACITY = 32
NAME_BYTES = 24
FILE_BYTES = 480


def encode_entry(kind, parent, name, data=b""):
    if name != name.strip() or name in (".", "..") or not re.fullmatch(r"[A-Za-z0-9 ._-]{1,24}", name):
        raise ValueError(f"Invalid Rustic name {name!r}")
    if len(data) > FILE_BYTES:
        raise ValueError(f"{name} exceeds Rustic's {FILE_BYTES}-byte file limit")
    entry = bytearray(SECTOR)
    name = name.encode("ascii")
    struct.pack_into("<BBBxH", entry, 0, kind, parent, len(name), len(data))
    entry[8:8 + len(name)] = name
    entry[8 + NAME_BYTES:8 + NAME_BYTES + len(data)] = data
    return entry


def snapshot(files):
    assets = Path(__file__).resolve().parent.parent / "assets"
    entries = [encode_entry(1, 0, "home"), encode_entry(1, 0, "documents"), encode_entry(1, 0, "projects"),
               encode_entry(2, 0, "welcome.txt", (assets / "welcome.txt").read_bytes()),
               encode_entry(2, 1, "shortcuts.txt", (assets / "shortcuts.txt").read_bytes())]
    directories = {"": 0, "documents": 1, "projects": 2}
    occupied = {(0, "documents"), (0, "projects"), (0, "welcome.txt"), (1, "shortcuts.txt")}

    def add(kind, parent, name, data=b""):
        key = parent, name.lower()
        if key in occupied:
            raise ValueError(f"Duplicate Rustic entry {name!r}")
        if len(entries) == CAPACITY:
            raise ValueError("The Rustic data disk supports at most 31 entries under home")
        occupied.add(key)
        entries.append(encode_entry(kind, parent, name, data))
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

    body = b"".join(entries).ljust(CAPACITY * SECTOR, b"\0")
    sequence = struct.pack("<Q", 1)
    checksum = 0x811c9dc5
    for byte in sequence + body:
        checksum = ((checksum ^ byte) * 0x01000193) & 0xffffffff
    return (b"RUSTVOL1" + sequence + struct.pack("<I", checksum)).ljust(SECTOR, b"\0") + body


def create(path, files=()):
    contents = snapshot(files) if files else None
    with path.open("xb") as stream:
        stream.truncate(4 * 1024 * 1024)
        stream.write(b"RUSTIC-DATA-IDE-V1")
        if contents:
            stream.seek(SECTOR)
            stream.write(contents)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--file", action="append", default=[], metavar="RUSTIC_PATH=HOST_FILE")
    args = parser.parse_args()
    files = []
    for spec in args.file:
        target, sep, source = spec.partition("=")
        if not sep or not source:
            parser.error("--file requires RUSTIC_PATH=HOST_FILE")
        files.append((target, Path(source)))
    try:
        create(args.output, files)
    except (OSError, ValueError) as error:
        parser.error(str(error))
