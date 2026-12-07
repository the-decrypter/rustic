"""Export saved files from a raw Rustic data image into a new ZIP."""

import argparse
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

from read_data_disk import read_data_disk


def export(source, output):
    _, snapshots = read_data_disk(source)
    latest = max((item for item in snapshots if item is not None), default=None, key=lambda item: item[0])
    if latest is None:
        raise ValueError("The data image has no saved snapshot to export")
    sequence, entries = latest

    with ZipFile(output, "x", compression=ZIP_DEFLATED) as archive:
        for slot, entry in enumerate(entries):
            if entry is None:
                continue
            kind, parent, name, data = entry
            parts = [name]
            while slot != 0:
                slot = parent
                _, parent, name, _ = entries[slot]
                parts.append(name)
            path = "/".join(reversed(parts))
            archive.writestr(path + "/" if kind == 1 else path, data)
    return sequence


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        sequence = export(args.source, args.output)
        print(f"Exported snapshot {sequence} to {args.output}")
    except (OSError, ValueError) as error:
        parser.error(str(error))
