"""Read and validate Rustic volume snapshots without modifying the raw image."""

import struct

from make_data_disk import BANKS, CAPACITY, MARKERS, NAME_BYTES, SECTOR, snapshot_checksum, valid_name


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



def read_data_disk(source):
    snapshots = []
    blank = True
    with source.open("rb") as stream:
        marker = stream.read(24)
        layouts = [value.ljust(24, b"\0") for value in MARKERS]
        if marker not in layouts:
            raise ValueError("The source is not a raw Rustic data image")
        layout = layouts.index(marker)
        record_bytes = SECTOR * (layout + 1)
        for bank in BANKS[layout]:
            stream.seek(bank * SECTOR)
            header = stream.read(SECTOR)
            body = stream.read(CAPACITY * record_bytes)
            blank = blank and header == bytes(SECTOR) and len(body) == CAPACITY * record_bytes
            try:
                snapshots.append(decode_snapshot(header, body, record_bytes))
            except ValueError:
                snapshots.append(None)
    if not any(snapshots) and not blank:
        raise ValueError("The source has no valid Rustic snapshot")
    return layout, snapshots
