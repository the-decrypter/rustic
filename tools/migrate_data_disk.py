"""Copy a raw Rustic V1 volume into a new V2 image. The input stays read-only."""

import argparse
from pathlib import Path
from make_data_disk import SECTOR, encode_entry, encode_snapshot, write_image
from read_data_disk import read_data_disk


def migrate(source, output):
    layout, snapshots = read_data_disk(source)
    if layout != 0:
        raise ValueError("Migration requires a raw Rustic V1 data image")
    record_bytes = 2 * SECTOR
    highest = 0
    converted = []
    for snapshot in snapshots:
        if snapshot is None:
            converted.append(None)
            continue
        sequence, entries = snapshot
        records = [bytes(record_bytes) if entry is None else encode_entry(record_bytes, *entry)
                   for entry in entries]
        converted.append(encode_snapshot(records, record_bytes, sequence))
        highest = max(highest, sequence)
    write_image(output, 1, converted)
    return highest, sum(item is not None for item in converted)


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
