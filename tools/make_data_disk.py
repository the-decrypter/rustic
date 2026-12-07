"""Create a new, empty Rustic data disk image for the IDE primary-master slot."""

import argparse
from pathlib import Path


def create(path):
    with path.open("xb") as stream:
        stream.truncate(4 * 1024 * 1024)
        stream.write(b"RUSTIC-DATA-IDE-V1")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    create(parser.parse_args().output)
