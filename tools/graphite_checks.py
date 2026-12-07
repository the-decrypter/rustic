"""Shared end-to-end checks for the QEMU and VirtualBox harnesses."""

from pathlib import Path
import struct
import time


CONTENT = b"Rustic saves text."
VOLUME_NAME = "vm check"
FINAL_NAME = "Renamed.txt"


class Serial:
    def __init__(self, path, alive):
        self.path = path
        self.alive = alive
        self.offset = 0

    def expect(self, marker):
        deadline = time.monotonic() + 25
        expected = marker.encode("ascii")
        while time.monotonic() < deadline:
            try:
                log = self.path.read_bytes() if self.path.exists() else b""
            except PermissionError:
                log = b""
            found = log.find(expected, self.offset)
            if found >= 0:
                self.offset = found + len(expected)
                return
            if not self.alive():
                raise RuntimeError(f"VM stopped before it logged {marker!r}")
            time.sleep(0.1)
        raise RuntimeError(f"Timed out waiting for {marker!r}. New serial output: {log[self.offset:]!r}")


def png_size(data):
    if not data.startswith(b"\x89PNG\r\n\x1a\n"):
        raise RuntimeError("Invalid framebuffer screenshot")
    return struct.unpack_from(">II", data, 16)


def boot(vm, persistent=True):
    vm.serial.expect("rustic kernel: entered after exit boot services")
    vm.serial.expect("frame pool self-check passed, 64 free frames")
    vm.serial.expect("graphite: ps/2 pointer ready")
    vm.serial.expect("graphite: framebuffer")
    vm.serial.expect("files: data disk ready" if persistent else "files: session storage ready")
    vm.serial.expect("rustic kernel: input ready")


def verify_creation(vm, output, persistent=True):
    boot(vm, persistent)
    start = vm.screenshot(output / "graphite-files.png")
    png_size(start)

    vm.key("ret")
    vm.serial.expect("files: opened folder documents")
    vm.key("ret")
    vm.serial.expect("files: opened file shortcuts.txt")
    vm.key("f4")
    vm.serial.expect("graphite: closed Editor")
    vm.key("backspace")
    vm.serial.expect("files: opened folder home")

    vm.key("f6")
    vm.type_text(VOLUME_NAME)
    vm.key("ret")
    vm.serial.expect(f"files: created {VOLUME_NAME}")
    vm.key("ret")
    vm.serial.expect(f"files: opened folder {VOLUME_NAME}")
    vm.key("ctrl", "n")
    vm.type_text("Note.txt")
    vm.key("ret")
    vm.serial.expect("files: created Note.txt")
    vm.key("ret")
    vm.serial.expect("files: opened file Note.txt (0 bytes)")
    vm.type_text(CONTENT.decode("ascii"))
    vm.key("ctrl", "s")
    vm.serial.expect(f"files: saved Note.txt ({len(CONTENT)} bytes)")
    vm.screenshot(output / "editor-save.png")
    vm.key("f4")
    vm.serial.expect("graphite: closed Editor")
    vm.key("f7")
    vm.type_text(FINAL_NAME)
    vm.key("ret")
    vm.serial.expect(f"files: renamed {FINAL_NAME}")

    vm.key("ctrl", "n")
    vm.type_text("trash.txt")
    vm.key("ret")
    vm.serial.expect("files: created trash.txt")
    vm.key("delete")
    vm.key("y")
    vm.serial.expect("files: deleted trash.txt")
    vm.key("f1")
    vm.serial.expect("graphite: focused Terminal")
    vm.type_text("helx")
    vm.key("backspace")
    vm.type_text("p")
    vm.key("ret")
    vm.serial.expect("help  about  memory  clear")
    vm.screenshot(output / "graphite-windows.png")

    vm.key("f3")
    vm.serial.expect("graphite: focused Files")
    vm.key("f5")
    vm.serial.expect("graphite: maximized Files")
    maxed = vm.screenshot(output / "files-maximized.png")
    vm.key("f5")
    vm.serial.expect("graphite: restored Files")
    restored = vm.screenshot(output / "files-restored.png")
    if maxed == restored:
        raise RuntimeError("Maximize and restore rendered the same framebuffer")
    vm.key("esc")
    vm.serial.expect("graphite: minimized Files")
    vm.key("f2")
    vm.serial.expect("graphite: focused Files")
    return png_size(start)


def verify_reopen(vm, output):
    boot(vm)
    vm.key("down")
    vm.key("down")
    vm.key("ret")
    vm.serial.expect(f"files: opened folder {VOLUME_NAME}")
    vm.key("ret")
    vm.serial.expect(f"files: opened file {FINAL_NAME} ({len(CONTENT)} bytes)")
    vm.screenshot(output / "editor-reopened.png")


def verify_pointer(vm, width, height, output):
    scale = 2 if width >= 960 and height >= 600 else 1
    area_w, area_h = width - 16, height - 46 * scale - 2
    win_w = min(area_w, max(width * 54 // 100, 260 * scale))
    win_h = min(area_h, max(height * 43 // 100, 112 * scale))
    left = 8 + (area_w - win_w) * 47 // 100
    top = 16 * scale + 2 + (area_h - win_h) * 38 // 100
    title_x, title_y = left + 18 * scale, top + 6 * scale
    vm.move(title_x - width // 8, title_y - height // 2)
    vm.left(True)
    vm.move(32, -16)
    vm.left(False)
    vm.serial.expect(f"graphite: moved Files {left + 32} {top - 16} {win_w} {win_h}")
    vm.move(win_w - 18 * scale - 5, win_h - 6 * scale - 5)
    vm.left(True)
    vm.move(24, 20)
    vm.left(False)
    vm.serial.expect(f"graphite: resized Files {left + 32} {top - 16} {win_w + 24} {win_h + 20}")
    vm.screenshot(output / "files-resized.png")


def verify_snapshot(path: Path):
    data = path.read_bytes()
    if not data.startswith(b"RUSTIC-DATA-IDE-V1"):
        raise RuntimeError("Wrong data volume marker")
    banks = [i * 512 for i in (1, 34)]
    valid = [i for i in banks if data[i:i + 8] == b"RUSTVOL1"]
    if len(valid) != 2:
        raise RuntimeError("Both storage snapshot banks should have been used")
    index = max(valid, key=lambda i: struct.unpack_from("<Q", data, i + 8)[0])
    records = [data[i:i + 512] for i in range(index + 512, index + 33 * 512, 512)]
    entries = {record[8:8 + record[2]]: (record[0], record[32:32 + struct.unpack_from("<H", record, 4)[0]])
               for record in records if record[0]}
    if entries.get(FINAL_NAME.encode()) != (2, CONTENT) or b"Note.txt" in entries or b"trash.txt" in entries:
        raise RuntimeError(f"Unexpected persisted files: {entries}")
