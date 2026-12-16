"""Shared end-to-end checks for the QEMU and VirtualBox harnesses."""

from pathlib import Path
import re
import struct
import time
from zipfile import ZipFile

from export_data_disk import export


CONTENT = b"Rustic saves text."
NATIVE_CONTENT = b"native file from Rustic"
UPDATED_CONTENT = b"updated by a native task"
LARGE_PREFIX = b"a" * 100 + b"\nq\n"
LARGE_CONTENT = LARGE_PREFIX + b"Rustic large file.\n" * 30
LARGE_EDITED_BYTES = len(LARGE_CONTENT) + 7
VOLUME_NAME = "vm check"
FINAL_NAME = "Renamed.txt"
ARCHIVE = "archive"


class Serial:
    def __init__(self, path, alive):
        self.path = path
        self.alive = alive
        self.offset = 0

    def expect(self, marker):
        return self.expect_pattern(re.escape(marker.encode("ascii")))

    def expect_pattern(self, pattern):
        deadline = time.monotonic() + 25
        expected = re.compile(pattern)
        while time.monotonic() < deadline:
            try:
                log = self.path.read_bytes() if self.path.exists() else b""
            except PermissionError:
                log = b""
            found = expected.search(log, self.offset)
            if found:
                self.offset = found.end()
                return found
            if not self.alive():
                raise RuntimeError(f"VM stopped before it logged {pattern!r}")
            time.sleep(0.1)
        raise RuntimeError(f"Timed out waiting for {pattern!r}. New serial output: {log[self.offset:]!r}")


def png_size(data):
    if not data.startswith(b"\x89PNG\r\n\x1a\n"):
        raise RuntimeError("Invalid framebuffer screenshot")
    return struct.unpack_from(">II", data, 16)


def boot(vm, persistent=True):
    vm.serial.expect("rustic kernel: entered after exit boot services")
    vm.serial.expect("rustic kernel: kernel-owned page tables active")
    vm.serial.expect("rustic kernel: user mode ready")
    foreground = vm.serial.expect_pattern(rb"rustic kernel: foreground root (0x[0-9a-f]+)").group(1)
    vm.serial.expect("frame pool self-check passed, 64 free frames")
    vm.serial.expect("graphite: ps/2 pointer ready")
    framebuffer = vm.serial.expect_pattern(rb"graphite: framebuffer (\d+)x(\d+)")
    vm.framebuffer_size = tuple(map(int, framebuffer.groups()))
    vm.serial.expect("files: data disk ready" if persistent else "files: session storage ready")
    vm.serial.expect("rustic kernel: 100 hz interrupt timer ready")
    vm.serial.expect("graphite: ps/2 interrupts ready")
    vm.serial.expect("rustic kernel: input ready")
    return foreground


def verify_creation(vm, output, persistent=True, external_program=False):
    foreground = boot(vm, persistent)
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
    verify_transfers(vm)
    vm.key("f1")
    vm.serial.expect("graphite: focused Terminal")
    if external_program:
        vm.type_fast("exec projects/zhost.elf\n")
        vm.serial.expect("hello from Windows")
        vm.serial.expect("user exit code 45")
        for command, expected in (("disk", "data disk 8192 sectors"),
                                  ("disk 8191", "sector 8191 checksum 0x89b143a5"),
                                  ("disk 8192", "sector 8192 outside the data disk")):
            vm.type_fast(command + "\n")
            vm.serial.expect(expected)
    vm.type_text("helx")
    vm.key("backspace")
    vm.type_text("p")
    vm.key("ret")
    vm.serial.expect("help about memory uptime input clear")
    verify_timer(vm)
    for command, expected in (("run", ("hello from user mode", "user exit code 91")),
                              ("guard", ("kernel memory denied to user mode",)),
                              ("limit", ("user program timed out",)),
                              ("run", ("hello from user mode", "user exit code 91"))):
        vm.type_text(command)
        vm.key("ret")
        for marker in expected:
            vm.serial.expect(marker)
    verify_elf_launch(vm)
    vm.type_text("bg demo.elf")
    vm.key("ret")
    vm.serial.expect("background ELF queued")
    vm.serial.expect("jobs: task 1 preempted")
    vm.serial.expect("hello from disk")
    vm.serial.expect("Welcome to rustic.")
    vm.serial.expect("task 1 exited 42")
    vm.key("f2")
    vm.serial.expect("graphite: focused Files")
    vm.key("backspace")
    vm.serial.expect("files: opened folder home")
    vm.key("down")
    vm.key("down")
    vm.type_fast("\n\n\n")
    concurrent = vm.serial.expect_pattern(rb"(?s).*?jobs: complete").group(0)
    check_job_roots(concurrent, foreground)
    completions = re.findall(rb"(?m)^task ([12]) exited 42\r?$", concurrent)
    second_launch = concurrent.find(b"background ELF queued as task 2")
    first_exit = re.search(rb"jobs: task [12] exited", concurrent)
    if (second_launch == -1 or first_exit is None or second_launch >= first_exit.start()
            or b"files: background queue full" not in concurrent
            or set(completions) != {b"1", b"2"}
            or concurrent.count(b"hello from disk") != 2
            or concurrent.count(b"Welcome to rustic.") != 2):
        raise RuntimeError(f"Expected two overlapping ELF launches and a full queue: {concurrent!r}")
    vm.key("f1")
    vm.serial.expect("graphite: focused Terminal")
    vm.type_text("jobs")
    vm.key("ret")
    vm.serial.expect("background jobs queued")
    vm.key("f2")
    switches = vm.serial.expect_pattern(rb"(?s).*?jobs: complete").group(0)
    check_job_roots(switches, foreground)
    # These exit codes require both jobs to recover their own x87, XMM, MXCSR and data state.
    for marker in (b"jobs: task 1 preempted", b"jobs: task 2 preempted", b"graphite: focused Files",
                   b"jobs: task 1 exited 41", b"jobs: task 2 exited 42"):
        if marker not in switches:
            raise RuntimeError(f"Missing progress between task slices: {marker!r} in {switches!r}")
    vm.key("f1")
    vm.serial.expect("graphite: focused Terminal")
    vm.type_text("jobs")
    vm.key("ret")
    vm.serial.expect("background jobs queued")
    second_run = vm.serial.expect_pattern(rb"(?s).*?jobs: complete").group(0)
    check_job_roots(second_run, foreground)
    if b"jobs: task 1 exited 41" not in second_run or b"jobs: task 2 exited 42" not in second_run:
        raise RuntimeError(f"Reused task slots did not start with clean memory: {second_run!r}")
    verify_task_controls(vm)
    vm.key("f2")
    vm.serial.expect("graphite: focused Files")
    vm.key("down")
    vm.key("f1")
    vm.serial.expect("graphite: focused Terminal")
    verify_native_create(vm)
    vm.type_fast("sample folder\n")
    vm.serial.expect("created /folder.elf")
    vm.type_fast("bg folder.elf\n")
    vm.serial.expect("program created /projects/made.txt")
    vm.serial.expect("task 1 exited 0")
    vm.key("f2")
    vm.serial.expect("graphite: focused Files")
    vm.key("ret")
    vm.serial.expect("files: opened file welcome.txt")
    vm.key("f4")
    vm.key("f1")
    vm.serial.expect("graphite: focused Terminal")
    verify_native_update(vm, foreground)
    for command, markers in (("sample seek", ("created /seek.elf",)),
                             ("exec seek.elf", ("rustic.", "user exit code 43")),
                             ("bg seek.elf", ("background ELF queued", "rustic.", "task 1 exited 43"))):
        vm.type_text(command)
        vm.key("ret")
        for marker in markers:
            vm.serial.expect(marker)
    verify_launch_text(vm)
    for command, expected in (
        ("stat projects/made.txt", "file made.txt (24 bytes)"),
        ("stat missing", "path not found"),
        ("stat projects", f"folder projects ({4 if external_program else 3} items)"),
        ("sample stat", "created /verify.elf"),
        ("exec verify.elf", "user exit code 46"),
    ):
        vm.type_fast(command + "\n")
        vm.serial.expect(expected)
    vm.type_text("run")
    vm.key("ret")
    vm.serial.expect("hello from user mode")
    vm.serial.expect("user exit code 91")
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
    vm.key("ctrl", "b")
    vm.serial.expect("graphite: focused Browser")
    vm.screenshot(output / "graphite-browser.png")
    vm.key("tab")
    vm.key("ret")
    vm.key("backspace")
    vm.key("ctrl", "l")
    vm.type_text("welcome.txt")
    vm.key("ret")
    vm.serial.expect("browser: opened local file (132 bytes)")
    time.sleep(0.35)
    before_edit = vm.screenshot(output / "browser-before-edit.png")
    vm.key("ctrl", "l")
    vm.type_text("unfinished")
    vm.key("esc")
    time.sleep(0.35)
    if vm.screenshot(output / "browser-cancelled-edit.png") != before_edit:
        raise RuntimeError("Cancelling an address edit changed the visible page")
    vm.key("ctrl", "r")
    vm.serial.expect("browser: opened local file (132 bytes)")
    vm.key("backspace")
    vm.key("right")
    vm.serial.expect("browser: opened local file (132 bytes)")
    time.sleep(0.35)
    vm.screenshot(output / "browser-forward.png")
    vm.key("ctrl", "f")
    vm.type_text("RUSTIC")
    vm.key("ret")
    first = vm.serial.expect_pattern(rb"browser: found text at (\d+)").group(1)
    time.sleep(0.35)
    vm.screenshot(output / "browser-find.png")
    vm.key("ret")
    vm.serial.expect(f"browser: found text at {first.decode()}")
    vm.key("x")
    vm.key("ret")
    vm.serial.expect("browser: no match")
    vm.key("backspace")
    vm.key("ret")
    vm.serial.expect("browser: found text")
    vm.key("esc")
    vm.key("ctrl", "f")
    vm.type_text("THE")
    vm.key("ret")
    first = vm.serial.expect_pattern(rb"browser: found text at (\d+)").group(1)
    vm.serial.expect("browser: match 1/2\r")
    vm.key("down")
    second = vm.serial.expect_pattern(rb"browser: found text at (\d+)").group(1)
    vm.serial.expect("browser: match 2/2\r")
    if int(second) <= int(first):
        raise RuntimeError("Find did not advance to the second occurrence")
    vm.key("up")
    vm.serial.expect(f"browser: found text at {first.decode()}\r")
    vm.serial.expect("browser: match 1/2\r")
    vm.key("up")
    vm.serial.expect(f"browser: found text at {second.decode()}\r")
    vm.serial.expect("browser: match 2/2\r")
    time.sleep(0.35)
    vm.screenshot(output / "browser-find-count.png")
    vm.key("esc")
    vm.key("left")
    vm.key("tab")
    vm.key("ret")
    time.sleep(0.35)
    branched = vm.screenshot(output / "browser-history-branch.png")
    vm.key("right")
    time.sleep(0.35)
    if vm.screenshot(output / "browser-forward-disabled.png") != branched:
        raise RuntimeError("Forward revisited a page after navigating on a new history branch")

    vm.key("f4")
    vm.serial.expect("graphite: closed Browser")
    vm.key("f2")
    vm.serial.expect("graphite: focused Files")
    vm.key("ctrl", "k")
    vm.serial.expect("graphite: focused Calculator")
    vm.type_text("12")
    vm.key("shift","equal")
    vm.type_text("30")
    vm.key("ret")
    vm.serial.expect("calculator: result 42")
    vm.screenshot(output / "graphite-calculator.png")
    vm.key("f4")
    vm.serial.expect("graphite: closed Calculator")
    vm.key("f2")
    vm.serial.expect("graphite: focused Files")
    return png_size(start)


def check_job_roots(switches, foreground):
    roots = re.findall(rb"jobs: task [12] root (0x[0-9a-f]+)", switches)
    if len(roots) != 2 or len(set(roots + [foreground])) != 3:
        raise RuntimeError(f"Each task must use its own CR3, got {roots!r} and foreground {foreground!r}")


def verify_task_controls(vm):
    vm.type_fast("tasks\n")
    vm.serial.expect("no background tasks")
    vm.type_fast("stop 1\n")
    vm.serial.expect("no task in slot 1")
    vm.type_fast("jobs\n")
    vm.serial.expect_pattern(rb"jobs: task [12] preempted")
    vm.type_fast("tasks\n")
    vm.serial.expect("task 1 built-in demo")
    vm.serial.expect("task 2 built-in demo")
    vm.type_fast("stop 1\n")
    vm.serial.expect("stopped task 1")
    vm.type_fast("bg demo.elf\ntasks\n")
    vm.serial.expect("background ELF queued as task 1")
    vm.serial.expect("task 1 demo.elf")
    vm.serial.expect("task 2 built-in demo")
    results = vm.serial.expect_pattern(rb"(?s).*?jobs: complete").group(0)
    if any(marker not in results for marker in (b"jobs: task 1 exited 42", b"jobs: task 2 exited 42",
                                                b"hello from disk", b"Welcome to rustic.")):
        raise RuntimeError(f"Stopping a task did not preserve its peer and allow slot reuse: {results!r}")
    if b"task 1 exited 41" in results:
        raise RuntimeError(f"Stopped task ran to completion: {results!r}")


def verify_timer(vm):
    def sample():
        vm.type_text("uptime")
        vm.key("ret")
        return int(vm.serial.expect_pattern(rb"timer ticks (\d+)\r?\n").group(1))
    before = sample()
    time.sleep(0.6)
    after = sample()
    if after - before < 35:
        raise RuntimeError(f"Kernel clock advanced only {after - before} ticks while waiting")


def verify_native_create(vm):
    vm.type_fast("sample create\n")
    vm.serial.expect("created /create.elf")
    vm.type_fast("bg create.elf\n")
    vm.serial.expect("background ELF queued as task 1")
    vm.serial.expect("user: file creation staged")
    vm.type_fast("stop 1\n")
    vm.serial.expect("stopped task 1")
    vm.type_fast("bg create.elf\n")
    vm.serial.expect("background ELF queued as task 1")
    vm.serial.expect("program created /made.txt")
    vm.serial.expect("task 1 exited 0")
    vm.type_fast("exec create.elf\n")
    vm.serial.expect("program file create failed: name already exists")
    vm.serial.expect("user exit code 0")


def verify_native_update(vm, foreground):
    vm.type_fast("sample update\n")
    vm.serial.expect("created /update.elf")
    vm.type_fast("exec update.elf\n")
    vm.serial.expect("program updated /projects/made.txt")
    vm.serial.expect("user exit code 0")
    vm.key("f2")
    vm.serial.expect("graphite: focused Files")
    vm.key("up")
    vm.type_fast("\n\n")
    result = vm.serial.expect_pattern(rb"(?s).*?jobs: complete").group(0)
    check_job_roots(result, foreground)
    markers = (b"user: file update staged", b"program updated /projects/made.txt",
               b"program file update failed: file changed before update")
    if [result.count(marker) for marker in markers] != [2, 1, 1]:
        raise RuntimeError(f"Expected exactly one of the overlapping writes to commit: {result!r}")
    vm.key("f1")
    vm.serial.expect("graphite: focused Terminal")


def verify_launch_text(vm):
    vm.type_fast("sample args\n")
    vm.serial.expect("created /words.elf")
    for command, line, status in (
        ("exec words.elf", b"no launch text", "user exit code 44"),
        ("exec words.elf: your note", b"your note", "user exit code 44"),
        ("bg words.elf: another note", b"another note", "task 1 exited 44"),
        ("bg words.elf", b"no launch text", "task 1 exited 44"),
    ):
        vm.type_text(command)
        vm.key("ret")
        vm.serial.expect_pattern(rb"(?m)^" + re.escape(line) + rb"\r?$")
        vm.serial.expect(status)


def verify_elf_launch(vm):
    for command, expected in (("exec welcome.txt", ("unsupported or invalid ELF executable",)),
                              ("sample", ("created /demo.elf",)),
                              ("sample", ("name already exists",)),
                              ("exec demo.elf", ("hello from disk", "Welcome to rustic.", "user exit code 42")),
                              ("exec demo.elf", ("hello from disk", "Welcome to rustic.", "user exit code 42")),
                              ("run", ("hello from user mode", "user exit code 91"))):
        vm.type_text(command)
        vm.key("ret")
        for marker in expected:
            vm.serial.expect(marker)


def verify_transfers(vm):
    vm.key("f6")
    vm.type_text(ARCHIVE)
    vm.key("ret")
    vm.serial.expect(f"files: created {ARCHIVE}")
    vm.key("ctrl", "x")
    vm.key("ret")
    vm.serial.expect(f"files: opened folder {ARCHIVE}")
    vm.key("ctrl", "v")
    vm.serial.expect("files: transfer blocked: cannot transfer into itself")

    vm.key("backspace")
    vm.key("down")
    vm.key("ctrl", "c")
    vm.key("up")
    vm.key("ret")
    vm.serial.expect(f"files: opened folder {ARCHIVE}")
    vm.key("ctrl", "v")
    vm.serial.expect(f"files: copied {FINAL_NAME} to {ARCHIVE}")
    vm.key("ctrl", "v")
    vm.serial.expect("files: transfer blocked: name already exists")

    vm.key("backspace")
    vm.key("down")
    vm.key("ctrl", "x")
    vm.key("backspace")
    vm.key("up")
    vm.key("ret")
    vm.serial.expect("files: opened folder projects")
    vm.key("ctrl", "v")
    vm.serial.expect(f"files: moved {FINAL_NAME} to projects")

    vm.key("backspace")
    vm.key("down")
    vm.key("ret")
    vm.serial.expect(f"files: opened folder {VOLUME_NAME}")
    vm.key("ctrl", "c")
    vm.key("backspace")
    vm.key("up")
    vm.key("ret")
    vm.serial.expect("files: opened folder projects")
    vm.key("ctrl", "v")
    vm.serial.expect(f"files: copied {ARCHIVE} to projects")


def verify_reopen(vm, output):
    boot(vm)
    vm.key("down")
    vm.key("down")
    vm.key("ret")
    vm.serial.expect(f"files: opened folder {VOLUME_NAME}")
    vm.key("ret")
    vm.serial.expect(f"files: opened folder {ARCHIVE}")
    vm.key("ret")
    vm.serial.expect(f"files: opened file {FINAL_NAME} ({len(CONTENT)} bytes)")
    vm.screenshot(output / "editor-reopened.png")
    vm.key("f4")
    vm.key("backspace")
    vm.key("backspace")
    vm.serial.expect("files: opened folder home")
    for _ in range(4):
        vm.key("down")
    vm.key("ret")
    vm.serial.expect(f"files: opened file made.txt ({len(NATIVE_CONTENT)} bytes)")
    vm.key("f4")
    for _ in range(5):
        vm.key("up")
    vm.key("ret")
    vm.serial.expect("files: opened folder projects")
    vm.key("down")
    vm.key("ret")
    vm.serial.expect(f"files: opened file made.txt ({len(UPDATED_CONTENT)} bytes)")


def verify_pointer(vm, width, height, output):
    scale = 2 if width >= 960 and height >= 600 else 1
    area_w, area_h = width - 16, height - 46 * scale - 2
    win_w = min(area_w, max(width * 54 // 100, 272 * scale))
    win_h = min(area_h, max(height * 43 // 100, 112 * scale))
    left = 8 + (area_w - win_w) * 47 // 100
    top = 16 * scale + 2 + (area_h - win_h) * 38 // 100
    title_x, title_y = left + 18 * scale, top + 6 * scale
    vm.move(title_x - width // 8, title_y - height // 2)
    time.sleep(0.35)
    before = vm.screenshot(output / "before-drag.png")
    vm.left(True)
    vm.move(48, -22)
    vm.move(-48, 22)
    vm.left(False)
    time.sleep(0.35)
    if vm.screenshot(output / "after-drag.png") != before:
        raise RuntimeError("A round-trip window drag changed the framebuffer")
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
    vm.key("f1")
    vm.serial.expect("graphite: focused Terminal")
    vm.type_text("input")
    vm.key("ret")
    keyboard = int(vm.serial.expect_pattern(rb"ps2 keyboard irq (\d+)\r?\n").group(1))
    pointer = int(vm.serial.expect_pattern(rb"ps2 pointer irq (\d+)\r?\n").group(1))
    vm.serial.expect("ps2 dropped bytes 0")
    if keyboard == 0 or pointer == 0:
        raise RuntimeError("Both devices must deliver events through hardware IRQ handlers")


def snapshot_entries(path: Path, large=False):
    data = path.read_bytes()
    marker = b"RUSTIC-DATA-IDE-V2" if large else b"RUSTIC-DATA-IDE-V1"
    if not data.startswith(marker):
        raise RuntimeError("Wrong data volume marker")
    banks = [i * 512 for i in ((256, 321) if large else (1, 34))]
    valid = [i for i in banks if data[i:i + 8] == b"RUSTVOL1"]
    if len(valid) != 2:
        raise RuntimeError("Both storage snapshot banks should have been used")
    index = max(valid, key=lambda i: struct.unpack_from("<Q", data, i + 8)[0])
    record_bytes = 1024 if large else 512
    body = index + 512
    records = [data[i:i + record_bytes] for i in range(body, body + 32 * record_bytes, record_bytes)]
    return {(record[1], record[8:8 + record[2]]): (
        idx, record[0], record[32:32 + struct.unpack_from("<H", record, 4)[0]]
    ) for idx, record in enumerate(records) if idx and record[0]}


def verify_snapshot(path: Path):
    entries = snapshot_entries(path)
    def folder(parent, name):
        idx, kind, contents = entries[parent, name]
        if kind != 1 or contents:
            raise RuntimeError(f"Expected a folder at {parent}/{name!r}")
        return idx
    test_root = folder(0, VOLUME_NAME.encode())
    projects = folder(0, b"projects")
    copies = (folder(test_root, ARCHIVE.encode()), projects, folder(projects, ARCHIVE.encode()))
    found = [(parent, kind, contents) for (parent, name), (_, kind, contents) in entries.items()
             if name == FINAL_NAME.encode()]
    if set(found) != {(parent, 2, CONTENT) for parent in copies} or any(
        name in (b"Note.txt", b"trash.txt") for _, name in entries
    ):
        raise RuntimeError(f"Unexpected persisted transfers: {found}")
    _, kind, binary = entries[0, b"demo.elf"]
    if kind != 2 or not binary.startswith(b"\x7fELF\x02\x01\x01") or unpack_program_count(binary) != 2:
        raise RuntimeError("The two-segment ELF executable was not persisted")
    _, kind, contents = entries[0, b"made.txt"]
    if kind != 2 or contents != NATIVE_CONTENT:
        raise RuntimeError(f"The native program's file contents were not persisted: {contents!r}")
    _, kind, contents = entries[projects, b"made.txt"]
    if kind != 2 or contents != UPDATED_CONTENT:
        raise RuntimeError(f"The native program's file was not persisted in its folder: {contents!r}")
    verify_export(path, f"home/{VOLUME_NAME}/{ARCHIVE}/{FINAL_NAME}", CONTENT)


def unpack_program_count(binary):
    return struct.unpack_from("<H", binary, 56)[0] if len(binary) >= 58 else 0


def verify_large_open(vm, size):
    boot(vm)
    vm.key("down")
    vm.key("ret")
    vm.serial.expect("files: opened folder projects")
    vm.key("ret")
    vm.serial.expect(f"files: opened file big.txt ({size} bytes)")


def verify_large_edit(vm, output):
    verify_large_open(vm, len(LARGE_CONTENT))
    for key in ("right", "right", "right", "down", "down", "up"):
        vm.key(key)
    vm.key("x")
    for _ in range(3):
        vm.key("down")
    vm.key("y")
    before_page = vm.screenshot(output / "editor-before-page.png")
    vm.key("pgdn")
    after_page = vm.screenshot(output / "editor-after-page.png")
    if before_page == after_page:
        raise RuntimeError("Page Down did not scroll the editor")
    vm.key("pgup")
    vm.key("pgdn")
    vm.key("z")
    vm.key("home")
    vm.key("h")
    vm.key("end")
    vm.key("e")
    vm.key("ctrl", "home")
    vm.key("s")
    vm.key("ctrl", "end")
    vm.key("t")
    vm.key("ctrl", "z")
    vm.key("ctrl", "z")
    vm.key("ctrl", "s")
    vm.serial.expect(f"files: saved big.txt ({LARGE_EDITED_BYTES - 2} bytes)")
    vm.key("ctrl", "y")
    vm.key("ctrl", "y")
    vm.key("ctrl", "s")
    vm.serial.expect(f"files: saved big.txt ({LARGE_EDITED_BYTES} bytes)")
    vm.key("ctrl", "z")
    vm.key("f4")
    vm.key("ctrl", "y")
    vm.key("f4")
    vm.serial.expect("graphite: closed Editor")
    vm.key("f1")
    vm.serial.expect("graphite: focused Terminal")
    vm.type_fast("exec projects/zhost.elf\n")
    vm.serial.expect("hello from Windows")
    vm.serial.expect("user exit code 45")
    width, height = vm.framebuffer_size
    scale = 2 if width >= 960 and height >= 600 else 1
    verify_folder_paging(vm, height, scale)
    editor_width = min(width - 16, max(width * 46 // 100, 272 * scale))
    editor_height = min(height - 46 * scale - 2, max(height * 39 // 100, 112 * scale))
    return (editor_width - 16 * scale) // (6 * scale), (editor_height - 56 * scale) // (10 * scale)


def verify_folder_paging(vm, height, scale):
    vm.key("f2")
    vm.serial.expect("graphite: focused Files")
    vm.key("backspace")
    vm.serial.expect("files: opened folder home")
    vm.key("down")
    vm.key("ret")
    vm.serial.expect("files: opened folder zlist")

    def open_item(index):
        vm.key("ret")
        vm.serial.expect(f"files: opened file item{index:02}.txt")
        vm.key("f4")
        vm.serial.expect("graphite: closed Editor")
        vm.key("f2")
        vm.serial.expect("graphite: focused Files")

    vm.key("end")
    open_item(17)
    vm.key("home")
    vm.key("pgdn")
    files_height = min(height - 46 * scale - 2, max(height * 43 // 100, 112 * scale))
    default_rows = (files_height - 68 * scale) // (12 * scale)
    open_item(default_rows)
    vm.key("pgup")
    open_item(0)
    vm.key("f5")
    vm.serial.expect("graphite: maximized Files")
    vm.key("pgdn")
    full_rows = (height - 46 * scale - 2 - 68 * scale) // (12 * scale)
    open_item(min(17, full_rows))
    vm.key("f5")
    vm.serial.expect("graphite: restored Files")
    open_item(min(17, full_rows))
    vm.key("ctrl", "f")
    vm.type_text("ItEm1")
    vm.key("ret")
    open_item(10)
    vm.key("ctrl", "f")
    vm.type_text("ITEM15")
    vm.key("ret")
    open_item(15)
    vm.key("ctrl", "f")
    vm.type_text("missing")
    vm.key("ret")
    vm.serial.expect("files: no matching name")
    open_item(15)


def verify_large_snapshot(path: Path, view):
    entries = snapshot_entries(path, large=True)
    projects, _, _ = entries[0, b"projects"]
    _, kind, contents = entries[projects, b"big.txt"]
    columns, rows = view
    insert_x = columns + 3
    insert_y = len(LARGE_PREFIX) + 4
    line = b"Rustic large file.\n"
    line_start = len(LARGE_PREFIX) + rows * len(line)
    insert_z = line_start + 5
    line_end = line_start + len(line) - 1
    expected = (b"s" + LARGE_CONTENT[:insert_x] + b"x" + LARGE_CONTENT[insert_x:insert_y] + b"y"
                + LARGE_CONTENT[insert_y:line_start] + b"h" + LARGE_CONTENT[line_start:insert_z]
                + b"z" + LARGE_CONTENT[insert_z:line_end] + b"e" + LARGE_CONTENT[line_end:] + b"t")
    if kind != 2 or contents != expected:
        raise RuntimeError("A multi-sector edit was not persisted byte for byte")
    _, kind, binary = entries[projects, b"zhost.elf"]
    if kind != 2 or len(binary) <= 480 or unpack_program_count(binary) != 2:
        raise RuntimeError("The multi-sector ELF was not persisted")
    verify_export(path, "home/projects/big.txt", expected)


def verify_migrated(vm, edited=False):
    welcome = (Path(__file__).resolve().parent.parent / "assets" / "welcome.txt").read_bytes()
    boot(vm)
    vm.key("down")
    vm.key("down")
    vm.key("ret")
    vm.serial.expect(f"files: opened file welcome.txt ({len(welcome) + int(edited)} bytes)")
    if not edited:
        vm.key("x")
        vm.key("ctrl", "s")
        vm.serial.expect(f"files: saved welcome.txt ({len(welcome) + 1} bytes)")
        vm.key("f1")
        vm.serial.expect("graphite: focused Terminal")
        vm.type_fast("exec projects/zhost.elf\n")
        vm.serial.expect("hello from Windows")
        vm.serial.expect("user exit code 45")


def verify_migrated_snapshot(path: Path):
    welcome = (Path(__file__).resolve().parent.parent / "assets" / "welcome.txt").read_bytes()
    entries = snapshot_entries(path, large=True)
    _, kind, data = entries[0, b"welcome.txt"]
    if kind != 2 or data != b"x" + welcome:
        raise RuntimeError("The migrated volume did not persist the edit")
    verify_export(path, "home/welcome.txt", b"x" + welcome)


def verify_export(path, name, expected):
    archive_path = path.with_suffix(".zip")
    export(path, archive_path)
    with ZipFile(archive_path) as archive:
        if archive.read(name) != expected:
            raise RuntimeError(f"The Windows export changed file contents for {name}")
