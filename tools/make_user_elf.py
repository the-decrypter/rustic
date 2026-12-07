"""Wrap x86-64 code and optional initial data in Rustic's static ELF format."""

import argparse
from pathlib import Path
import struct


USER_CODE = 0x10000000000
PAGE_BYTES = 4096
FILE_BYTES = 480
LARGE_FILE_BYTES = 992
HEADER_BYTES = 64
SEGMENT_BYTES = 56


def build(code, data=b"", entry=0, limit=FILE_BYTES):
    if not 0 <= entry < len(code) or len(code) > PAGE_BYTES or len(data) > PAGE_BYTES:
        raise ValueError("Code and data must fit one page, with the entry offset inside the code")

    segment_count = 2 if data else 1
    code_offset = (HEADER_BYTES + segment_count * SEGMENT_BYTES + 15) & ~15
    data_offset = (code_offset + len(code) + 15) & ~15
    size = data_offset + len(data) if data else code_offset + len(code)
    if size > limit:
        raise ValueError(f"The packed ELF uses {size} bytes. The selected Rustic volume supports {limit}")

    contents = bytearray(size)
    struct.pack_into("<16sHHIQQQIHHHHHH", contents, 0, b"\x7fELF\x02\x01\x01",
                     2, 62, 1, USER_CODE + entry, HEADER_BYTES, 0, 0, HEADER_BYTES,
                     SEGMENT_BYTES, segment_count, 0, 0, 0)
    struct.pack_into("<II6Q", contents, HEADER_BYTES, 1, 5, code_offset,
                     USER_CODE, 0, len(code), len(code), 16)
    contents[code_offset:code_offset + len(code)] = code
    if data:
        struct.pack_into("<II6Q", contents, HEADER_BYTES + SEGMENT_BYTES, 1, 6, data_offset,
                         USER_CODE + PAGE_BYTES, 0, len(data), len(data), 16)
        contents[data_offset:] = data
    return contents


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("code", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--data", type=Path)
    parser.add_argument("--entry", type=lambda value: int(value, 0), default=0)
    parser.add_argument("--hex", action="store_true", help="Read code as hexadecimal with optional # comments")
    parser.add_argument("--large-files", action="store_true", help="Target a 992-byte Rustic volume")
    args = parser.parse_args()
    try:
        if args.hex:
            lines = args.code.read_text(encoding="ascii").splitlines()
            code = bytes.fromhex(" ".join(line.split("#", 1)[0] for line in lines))
        else:
            code = args.code.read_bytes()
        data = args.data.read_bytes() if args.data else b""
        contents = build(code, data, args.entry, LARGE_FILE_BYTES if args.large_files else FILE_BYTES)
        with args.output.open("xb") as output:
            output.write(contents)
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
