"""Create a UEFI boot ISO containing EFI/BOOT/BOOTX64.EFI."""

import argparse
from io import BytesIO
from pathlib import Path
from struct import pack_into

SECTOR = 512
SECTORS = 32768
FAT_SECTORS = 128
ROOT_ENTRIES = 512
ROOT_START = (1 + FAT_SECTORS * 2) * SECTOR
DATA_START = ROOT_START + ROOT_ENTRIES * 32


def directory_entry(name, attributes, cluster, size=0):
    entry = bytearray(32)
    entry[:11] = name
    entry[11] = attributes
    pack_into("<HHHHHHHI", entry, 14, 0, 0x21, 0x21, cluster >> 16, 0, 0x21, cluster & 0xFFFF, size)
    return entry


def fat_image(binary):
    image = bytearray(SECTORS * SECTOR)
    image[:11] = b"\xeb\x3c\x90RUSTIC  "
    pack_into("<HBHBHHBHHHII", image, 11, SECTOR, 1, 1, 2, ROOT_ENTRIES,
              SECTORS, 0xF8, FAT_SECTORS, 32, 64, 0, 0)
    pack_into("<BBB I", image, 36, 0x80, 0, 0x29, 0x52555354)
    image[43:62] = b"RUSTIC EFI FAT16   "
    image[510:512] = b"\x55\xaa"

    fat = bytearray(FAT_SECTORS * SECTOR)
    pack_into("<HHHH", fat, 0, 0xFFF8, 0xFFFF, 0xFFFF, 0xFFFF)
    file_clusters = (len(binary) + SECTOR - 1) // SECTOR
    if not 0 < file_clusters <= (len(image) - DATA_START) // SECTOR - 2:
        raise ValueError("EFI binary exceeds the FAT16 image capacity or is empty")
    for cluster in range(4, 4 + file_clusters):
        following = cluster + 1 if cluster < 3 + file_clusters else 0xFFFF
        pack_into("<H", fat, cluster * 2, following)
    image[SECTOR:SECTOR + len(fat)] = fat
    image[SECTOR + len(fat):ROOT_START] = fat

    image[ROOT_START:ROOT_START + 32] = directory_entry(b"RUSTIC EFI ", 0x08, 0)
    image[ROOT_START + 32:ROOT_START + 64] = directory_entry(b"EFI        ", 0x10, 2)
    efi = (directory_entry(b".          ", 0x10, 2)
           + directory_entry(b"..         ", 0x10, 0)
           + directory_entry(b"BOOT       ", 0x10, 3))
    boot = (directory_entry(b".          ", 0x10, 3)
            + directory_entry(b"..         ", 0x10, 2)
            + directory_entry(b"BOOTX64 EFI", 0x20, 4, len(binary)))
    image[DATA_START:DATA_START + len(efi)] = efi
    image[DATA_START + SECTOR:DATA_START + SECTOR + len(boot)] = boot
    start = DATA_START + SECTOR * 2
    image[start:start + len(binary)] = binary
    return image


def main():
    import pycdlib

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    binary = args.binary.read_bytes()
    if binary[:2] != b"MZ":
        raise SystemExit("Input must be a PE/COFF EFI executable")

    image = fat_image(binary)
    iso = pycdlib.PyCdlib()
    iso.new(interchange_level=1, vol_ident="RUSTIC_FIRST_LIGHT")
    iso.add_fp(BytesIO(image), len(image), "/EFI.IMG;1")
    iso.add_eltorito("/EFI.IMG;1", boot_load_size=SECTORS, efi=True)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    iso.write(str(args.output))
    iso.close()


if __name__ == "__main__":
    main()
