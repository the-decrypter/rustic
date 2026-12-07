"""Build a UEFI-bootable raw GPT disk image from Rustic's EFI executable."""

import argparse
from hashlib import sha256
from pathlib import Path
from struct import pack_into
from uuid import NAMESPACE_URL, UUID, uuid5
from zlib import crc32

from make_iso import directory_entry

SECTOR = 512
PART_START = 2048
PART_SECTORS = 131072
DISK_SECTORS = PART_START + PART_SECTORS + 2048
RESERVED = 32
FAT_SECTORS = 1024
DATA_START = RESERVED + 2 * FAT_SECTORS
DATA_CLUSTERS = PART_SECTORS - DATA_START
GPT_ENTRIES = 128
GPT_ENTRY_SIZE = 128
GPT_ENTRY_SECTORS = GPT_ENTRIES * GPT_ENTRY_SIZE // SECTOR
ESP_TYPE = UUID("c12a7328-f81f-11d2-ba4b-00a0c93ec93b")
LABEL = b"RUSTIC BOOT"


def esp(binary, volume_id):
    boot = bytearray(SECTOR)
    boot[:11] = b"\xeb\x58\x90RUSTIC  "
    pack_into("<HBHBHHBHHHII", boot, 11, SECTOR, 1, RESERVED, 2, 0,
              0, 0xF8, 0, 63, 255, PART_START, PART_SECTORS)
    pack_into("<IHHIHH", boot, 36, FAT_SECTORS, 0, 0, 2, 1, 6)
    pack_into("<BBB I", boot, 64, 0x80, 0, 0x29, volume_id)
    boot[71:90] = LABEL + b"FAT32   "
    boot[-2:] = b"\x55\xaa"

    file_clusters = (len(binary) + SECTOR - 1) // SECTOR
    if not 1 <= file_clusters <= DATA_CLUSTERS - 3:
        raise ValueError("EFI executable is empty or exceeds the boot partition")
    info = bytearray(SECTOR)
    pack_into("<I", info, 0, 0x41615252)
    free = DATA_CLUSTERS - 3 - file_clusters
    pack_into("<III", info, 484, 0x61417272, free, 5 + file_clusters if free else 0xFFFFFFFF)
    pack_into("<I", info, 508, 0xAA550000)
    fat = bytearray(FAT_SECTORS * SECTOR)
    pack_into("<IIIII", fat, 0, 0x0FFFFFF8, 0x0FFFFFFF, 0x0FFFFFFF, 0x0FFFFFFF, 0x0FFFFFFF)
    end = 5 + file_clusters
    for cluster in range(5, end):
        pack_into("<I", fat, cluster * 4, 0x0FFFFFFF if cluster + 1 == end else cluster + 1)

    parent = b"..         "
    current = b".          "
    root = directory_entry(LABEL, 0x08, 0) + directory_entry(b"EFI        ", 0x10, 3)
    efi = (directory_entry(current, 0x10, 3) + directory_entry(parent, 0x10, 0)
           + directory_entry(b"BOOT       ", 0x10, 4))
    boot_dir = (directory_entry(current, 0x10, 4) + directory_entry(parent, 0x10, 3)
                + directory_entry(b"BOOTX64 EFI", 0x20, 5, len(binary)))
    return [(0, boot), (1, info), (6, boot), (7, info), (RESERVED, fat),
            (RESERVED + FAT_SECTORS, fat), (DATA_START, root), (DATA_START + 1, efi),
            (DATA_START + 2, boot_dir), (DATA_START + 3, binary)]


def gpt(disk_id, partition_id):
    last = DISK_SECTORS - 1
    backup_entries = last - GPT_ENTRY_SECTORS
    protective = bytearray(SECTOR)
    pack_into("<B3sB3sII", protective, 446, 0, b"\x00\x02\x00", 0xEE,
              b"\xff\xff\xff", 1, last)
    protective[-2:] = b"\x55\xaa"
    partitions = bytearray(GPT_ENTRY_SECTORS * SECTOR)
    pack_into("<16s16sQQQ", partitions, 0, ESP_TYPE.bytes_le, partition_id.bytes_le,
              PART_START, PART_START + PART_SECTORS - 1, 0)
    name = "Rustic EFI System".encode("utf-16le")
    partitions[56:56 + len(name)] = name

    def header(at, alternate, entries_at):
        result = bytearray(SECTOR)
        pack_into("<8sIIIIQQQQ16sQIII", result, 0, b"EFI PART", 0x00010000, 92, 0, 0,
                  at, alternate, 2 + GPT_ENTRY_SECTORS, backup_entries - 1, disk_id.bytes_le,
                  entries_at, GPT_ENTRIES, GPT_ENTRY_SIZE, crc32(partitions))
        pack_into("<I", result, 16, crc32(result[:92]))
        return result

    return [(0, protective), (1, header(1, last, 2)), (2, partitions),
            (backup_entries, partitions), (last, header(last, 1, backup_entries))]


def make_disk(binary, output):
    if not binary.startswith(b"MZ"):
        raise ValueError("Input must be a PE/COFF EFI executable")
    digest = sha256(binary).hexdigest()
    disk_id = uuid5(NAMESPACE_URL, f"rustic:boot-disk:{digest}")
    partition_id = uuid5(disk_id, "efi-system-partition")
    fs = esp(binary, int(digest[:8], 16))
    output.parent.mkdir(parents=True, exist_ok=True)
    with output.open("xb") as stream:
        stream.truncate(DISK_SECTORS * SECTOR)
        records = gpt(disk_id, partition_id) + [(PART_START + lba, data) for lba, data in fs]
        for lba, data in records:
            stream.seek(lba * SECTOR)
            stream.write(data)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    make_disk(args.binary.read_bytes(), args.output)


if __name__ == "__main__":
    main()
