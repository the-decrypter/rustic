"""Check legacy snapshot preservation, fallback, and refusal to overwrite."""

from hashlib import sha256
from pathlib import Path
import sys
from zipfile import ZipFile

from export_data_disk import export
from make_data_disk import BANKS, CAPACITY, SECTOR, encode_entry, encode_snapshot, write_image
from migrate_data_disk import migrate
from read_data_disk import decode_snapshot


def snapshots(output):
    with output.open("rb") as stream:
        for bank in BANKS[1]:
            stream.seek(bank * SECTOR)
            header = stream.read(SECTOR)
            if header != bytes(SECTOR):
                yield decode_snapshot(header, stream.read(2 * SECTOR * CAPACITY), 2 * SECTOR)


def expected_failure(action, error_type):
    try:
        action()
    except error_type:
        return
    raise RuntimeError(f"Expected {error_type.__name__}")


def verify(folder):
    folder.mkdir()
    root = (1, 0, "home", b"")
    docs = (1, 0, "Letters", b"")
    note = (2, 2, "Mixed Case.txt", bytes(range(256)) + bytes(range(224)))
    updated = (2, 2, "Mixed Case.txt", b"newer complete copy")

    def make_snapshot(sequence, entry):
        records = [encode_entry(SECTOR, *root), bytes(SECTOR),
                   encode_entry(SECTOR, *docs), encode_entry(SECTOR, *entry)]
        return encode_snapshot(records, SECTOR, sequence)

    older, newer = make_snapshot(8, note), make_snapshot(9, updated)
    input_file, output = folder / "input.raw", folder / "output.raw"
    write_image(input_file, 0, (older, newer))
    input_hash = sha256(input_file.read_bytes()).digest()
    if migrate(input_file, output) != (9, 2):
        raise RuntimeError("Both valid snapshots should survive migration")
    contents = list(snapshots(output))
    if [(number, entries[:4]) for number, entries in contents] != [
        (8, [root, None, docs, note]), (9, [root, None, docs, updated]),
    ]:
        raise RuntimeError("A snapshot's names, slots, or file data changed")
    output_hash = sha256(output.read_bytes()).digest()
    expected_failure(lambda: migrate(input_file, output), FileExistsError)
    if sha256(output.read_bytes()).digest() != output_hash or sha256(input_file.read_bytes()).digest() != input_hash:
        raise RuntimeError("Migration changed an existing input or output")

    broken = newer[:-1] + bytes([newer[-1] ^ 1])
    fallback, recovered = folder / "fallback.raw", folder / "recovered.raw"
    write_image(fallback, 0, (older, broken))
    if migrate(fallback, recovered) != (8, 1) or list(snapshots(recovered)) != [contents[0]]:
        raise RuntimeError("Migration did not recover the older valid snapshot")

    invalid, refused = folder / "invalid.raw", folder / "refused.raw"
    write_image(invalid, 0, (None, broken))
    expected_failure(lambda: migrate(invalid, refused), ValueError)
    if refused.exists():
        raise RuntimeError("Migration produced output from an invalid snapshot")

    for source, sequence, contents in ((input_file, 9, updated[3]), (output, 9, updated[3]), (fallback, 8, note[3])):
        archive = source.with_suffix(".zip")
        before = sha256(source.read_bytes()).digest()
        if export(source, archive) != sequence:
            raise RuntimeError("Export did not select the newest valid snapshot")
        with ZipFile(archive) as saved:
            if saved.namelist() != ["home/", "home/Letters/", "home/Letters/Mixed Case.txt"]:
                raise RuntimeError("Export changed the directory or filename")
            if saved.read("home/Letters/Mixed Case.txt") != contents:
                raise RuntimeError("Export changed the file bytes")
        original_zip = sha256(archive.read_bytes()).digest()
        expected_failure(lambda: export(source, archive), FileExistsError)
        if sha256(source.read_bytes()).digest() != before or sha256(archive.read_bytes()).digest() != original_zip:
            raise RuntimeError("Export modified an existing input or output")
    expected_failure(lambda: export(invalid, refused), ValueError)
    if refused.exists():
        raise RuntimeError("Export created an archive from an invalid volume")
    print("Passed dual-snapshot preservation, fallback, invalid source and overwrite checks")


if __name__ == "__main__":
    verify(Path(sys.argv[1]))
