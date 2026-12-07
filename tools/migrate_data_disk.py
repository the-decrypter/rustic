"""Copy a raw Rustic V1 volume into a new V2 image. The input stays read-only."""

import argparse
from pathlib import Path
import struct

from make_data_disk import (
    BANKS, CAPACITY, MARKERS, NAME_BYTES, SECTOR,
    encode_entry, encode_snapshot, snapshot_checksum, valid_name, write_image,
)


def decode_snapshot(header, body, record_bytes=SECTOR):
    if len(header) != SECTOR or len(body) != CAPACITY * record_bytes or not header.startswith(b"RUSTVOL1"):
        raise ValueError("Incomplete snapshot")
    sequence, checksum = struct.unpack_from("<QI", header, 8)
    if sequence == 0 or checksum != snapshot_checksum(header[8:16], body):
        raise ValueError("Invalid snapshot checksum or sequence")

    entries = []
    names = set()
    for offset in range(0, len(body), record_bytes):
        record = body[offset:offset + record_bytes]
        kind, parent, name_len, size = struct.unpack_from("<BBBxH", record)
        if kind == 0:
            entries.append(None)
            continue
        if (kind not in (1, 2) or parent >= CAPACITY or name_len > NAME_BYTES
                or size > record_bytes - 8 - NAME_BYTES or (kind == 1 and size != 0)):
            raise ValueError("Invalid entry metadata")
        name = record[8:8 + name_len].decode("ascii")
        data = record[8 + NAME_BYTES:8 + NAME_BYTES + size]
        key = parent, name.lower()
        if not valid_name(name) or (offset != 0 and key in names):
            raise ValueError("Invalid or duplicate entry name")
        if offset != 0:
            names.add(key)
        entries.append((kind, parent, name, data))
    if entries[0] != (1, 0, "home", b""):
        raise ValueError("Missing volume root")
    for entry in entries[1:]:
        if entry is None:
            continue
        parent = entry[1]
        seen = set()
        while parent != 0:
            ancestor = entries[parent]
            if parent in seen or ancestor is None or ancestor[0] != 1:
                raise ValueError("Invalid or cyclic folder path")
            seen.add(parent)
            parent = ancestor[1]
    return sequence, entries


def migrate(source, output):
    snapshots = []
    highest = 0
    blank = True
    with source.open("rb") as stream:
        if stream.read(24) != MARKERS[0].ljust(24, b"\0"):
            raise ValueError("The source is not a raw Rustic V1 data image")
        for bank in BANKS[0]:
            stream.seek(bank * SECTOR)
            header = stream.read(SECTOR)
            body = stream.read(CAPACITY * SECTOR)
            blank = blank and header == bytes(SECTOR) and len(body) == CAPACITY * SECTOR
            try:
                sequence, entries = decode_snapshot(header, body)
            except ValueError:
                snapshots.append(None)
                continue
            record_bytes = 2 * SECTOR
            records = [bytes(record_bytes) if entry is None else encode_entry(record_bytes, *entry)
                       for entry in entries]
            snapshots.append(encode_snapshot(records, record_bytes, sequence))
            highest = max(highest, sequence)
    if highest == 0 and not blank:
        raise ValueError("The source has no valid V1 snapshot")
    write_image(output, 1, snapshots)
    return highest, sum(item is not None for item in snapshots)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        sequence, count = migrate(args.source, args.output)
        print(f"Copied {count} valid snapshot(s). Latest sequence {sequence}." if count else "Created an empty V2 volume.")
    except (OSError, ValueError) as error:
        parser.error(str(error))
