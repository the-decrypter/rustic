"""Exercise a dedicated Rustic VirtualBox test VM with an empty data disk."""

import argparse
from contextlib import contextmanager
from pathlib import Path
import subprocess
import time

from graphite_checks import Serial, boot, verify_creation, verify_pointer, verify_reopen, verify_snapshot
from graphite_checks import LARGE_EDITED_BYTES, verify_large_edit, verify_large_open, verify_large_snapshot
from graphite_checks import verify_migrated, verify_migrated_snapshot


KEYS = {char: (code,) for row, first in (("qwertyuiop", 0x10), ("asdfghjkl", 0x1e), ("zxcvbnm", 0x2c))
        for code, char in enumerate(row, first)}
KEYS.update({f"f{i}": (0x3a + i,) for i in range(1, 8)})
KEYS.update({char: (code,) for code, char in enumerate("1234567890", 0x02)})
KEYS["tab"] = (0x0f,)
KEYS["equal"] = (0x0d,)
KEYS[";"] = (0x27,)
KEYS["/"] = (0x35,)
KEYS["left"] = (0xe0, 0x4b)
KEYS["right"] = (0xe0, 0x4d)
KEYS["pgup"] = (0xe0, 0x49)
KEYS["pgdn"] = (0xe0, 0x51)
KEYS["home"] = (0xe0, 0x47)
KEYS["end"] = (0xe0, 0x4f)
KEYS.update({"ret": (0x1c,), "esc": (0x01,), "backspace": (0x0e,), "ctrl": (0x1d,),
             "shift": (0x2a,), " ": (0x39,), ".": (0x34,), "down": (0xe0, 0x50), "up": (0xe0, 0x48),
             "delete": (0xe0, 0x53)})


class Guest:
    def __init__(self, args):
        self.vbox = args.vbox
        self.vm = args.vm
        self.serial = None
        self.button = 0

    def call(self, *params):
        result = subprocess.run([self.vbox, *params], capture_output=True, text=True, timeout=45)
        if result.returncode != 0:
            raise RuntimeError(f"VBoxManage {params[0]} failed: {result.stdout}{result.stderr}")
        return result.stdout

    def key(self, *keys):
        make = [KEYS[key] for key in keys]
        release = [(*code[:-1], code[-1] | 0x80) for code in reversed(make)]
        scans = [f"{byte:02x}" for sequence in make + release for byte in sequence]
        self.call("controlvm", self.vm, "keyboardputscancode", *scans)
        time.sleep(0.12)

    def type_fast(self, text):
        keys = [KEYS["ret" if char == "\n" else char][0] for char in text]
        for offset in range(0, len(keys), 6):
            scans = [f"{byte:02x}" for key in keys[offset:offset + 6] for byte in (key, key | 0x80)]
            self.call("controlvm", self.vm, "keyboardputscancode", *scans)
            time.sleep(0.035)

    def type_text(self, text):
        for char in text:
            if char == ":":
                self.key("shift", ";")
            elif char.isupper():
                self.key("shift", char.lower())
            else:
                self.key(char)

    def screenshot(self, path):
        self.call("controlvm", self.vm, "screenshotpng", str(path.resolve()))
        return path.read_bytes()

    def move(self, x, y):
        pointer = Path(__file__).with_name("vbox_pointer.ps1").resolve()
        result = subprocess.run(["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass",
                                 "-File", str(pointer), "-Name", self.vm, "-X", str(x), "-Y", str(y),
                                 "-Left", str(self.button)], capture_output=True, text=True, timeout=30)
        if result.returncode != 0:
            raise RuntimeError(f"VirtualBox mouse event failed: {result.stdout}{result.stderr}")

    def left(self, down):
        self.button = int(down)
        self.move(0, 0)

    @contextmanager
    def running(self, serial):
        if 'VMState="poweroff"' not in self.call("showvminfo", self.vm, "--machinereadable"):
            raise RuntimeError("The dedicated VirtualBox test VM must be powered off")
        if serial.exists():
            raise RuntimeError(f"Choose a new output directory. Serial log exists at {serial}")
        self.call("modifyvm", self.vm, "--uart1", "0x3f8", "4", "--uart-mode1", "file", str(serial))
        self.call("startvm", self.vm, "--type", "headless")
        self.serial = Serial(serial, lambda: True)
        try:
            yield self
        finally:
            if 'VMState="running"' in self.call("showvminfo", self.vm, "--machinereadable"):
                self.call("controlvm", self.vm, "poweroff")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--vbox", default="VBoxManage")
    parser.add_argument("--vm", required=True)
    checks = parser.add_mutually_exclusive_group(required=True)
    checks.add_argument("--data-vdi", type=Path)
    checks.add_argument("--large-data-vdi", type=Path)
    checks.add_argument("--migrated-data-vdi", type=Path)
    checks.add_argument("--boot-only", action="store_true")
    parser.add_argument("--output", type=Path, default=Path("build/vbox-smoke"))
    parser.add_argument("--external-program", action="store_true")
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    vm = Guest(args)
    if args.boot_only:
        with vm.running(output / "serial.log"):
            boot(vm)
            vm.key("ret")
            vm.serial.expect("files: opened folder documents")
            vm.screenshot(output / "graphite-boot-disk.png")
        print("Passed VirtualBox GPT hard-disk boot with the separate Rustic data disk")
        return
    with vm.running(output / "serial-first.log"):
        if args.large_data_vdi:
            view = verify_large_edit(vm, output)
        elif args.migrated_data_vdi:
            verify_migrated(vm)
        else:
            width, height = verify_creation(vm, output, external_program=args.external_program)
            verify_pointer(vm, width, height, output)
    with vm.running(output / "serial-reopen.log"):
        if args.large_data_vdi:
            verify_large_open(vm, LARGE_EDITED_BYTES)
        elif args.migrated_data_vdi:
            verify_migrated(vm, edited=True)
        else:
            verify_reopen(vm, output)
    raw = output / "snapshot.raw"
    if raw.exists():
        raise RuntimeError(f"Choose a new output directory. A disk snapshot exists at {raw}")
    vdi = args.large_data_vdi or args.migrated_data_vdi or args.data_vdi
    vm.call("clonemedium", "disk", str(vdi.resolve()), str(raw), "--format", "RAW")
    if args.large_data_vdi:
        verify_large_snapshot(raw, view)
        print("Passed VirtualBox multi-sector file edit, executable and cold boot")
    elif args.migrated_data_vdi:
        verify_migrated_snapshot(raw)
        print("Passed VirtualBox migrated file edit, executable and cold boot")
    else:
        verify_snapshot(raw)
        print("Passed VirtualBox boot, Files and editor, window controls, drag, resize, and VDI persistence across cold boots")


if __name__ == "__main__":
    main()
