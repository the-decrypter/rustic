"""Boot Rustic under QEMU/OVMF, exercise PS/2 input, and save the framebuffer."""

import argparse
from contextlib import contextmanager
import json
from pathlib import Path
import socket
import struct
import subprocess
import time

from graphite_checks import Serial, boot, verify_creation, verify_pointer, verify_reopen, verify_snapshot
from graphite_checks import LARGE_EDITED_BYTES, verify_large_edit, verify_large_open, verify_large_snapshot
from graphite_checks import verify_migrated, verify_migrated_snapshot
from make_data_disk import create as create_data_disk


class Qmp:
    def __init__(self, stream):
        self.stream = stream
        greeting = self.receive()
        if "QMP" not in greeting:
            raise RuntimeError(f"Unexpected QMP greeting: {greeting}")
        self.call("qmp_capabilities")

    def receive(self):
        line = self.stream.readline()
        if not line:
            raise RuntimeError("QEMU closed the monitor")
        return json.loads(line)

    def call(self, command, **arguments):
        message = {"execute": command, "arguments": arguments}
        self.stream.write(json.dumps(message).encode() + b"\n")
        self.stream.flush()
        while True:
            reply = self.receive()
            if "return" in reply:
                return reply["return"]
            if "error" in reply:
                raise RuntimeError(f"{command}: {reply['error']}")

    def screenshot(self, path):
        self.call("screendump", filename=str(path.resolve()), format="png")
        return path.read_bytes()


class Guest:
    def __init__(self, monitor, serial):
        self.monitor = monitor
        self.serial = serial

    def key(self, *keys):
        self.monitor.call("send-key", keys=[{"type": "qcode", "data": key} for key in keys],
                          **{"hold-time": 36})
        time.sleep(0.10)

    def type_fast(self, text):
        names = {" ": "spc", ".": "dot", "/": "slash", "\n": "ret"}
        for offset in range(0, len(text), 6):
            events = [
                {"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": names.get(char, char)}}}
                for char in text[offset:offset + 6] for down in (True, False)
            ]
            self.monitor.call("input-send-event", events=events)
            time.sleep(0.035)

    def type_text(self, text):
        names = {" ": "spc", ".": "dot"}
        for char in text:
            if char == ":":
                self.key("shift", "semicolon")
            elif char.isupper():
                self.key("shift", char.lower())
            else:
                self.key(names.get(char, char))

    def screenshot(self, path):
        return self.monitor.screenshot(path)

    def move(self, x, y):
        while x or y:
            dx, dy = (max(-90, min(90, axis)) for axis in (x, y))
            self.monitor.call("input-send-event", events=[
                {"type": "rel", "data": {"axis": "x", "value": dx}},
                {"type": "rel", "data": {"axis": "y", "value": dy}},
            ])
            time.sleep(0.07)
            x, y = x - dx, y - dy

    def left(self, down):
        self.monitor.call("input-send-event", events=[
            {"type": "btn", "data": {"button": "left", "down": down}},
        ])
        time.sleep(0.15)


def await_monitor(listener, process, log_path):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        try:
            connection, _ = listener.accept()
            return connection
        except TimeoutError:
            if process.poll() is not None:
                raise RuntimeError(f"QEMU exited with code {process.returncode}. See {log_path}.")
    raise RuntimeError(f"QEMU did not connect to its monitor. See {log_path}.")


@contextmanager
def running(args, output, disk=None, boot_disk=None):
    output.mkdir(parents=True, exist_ok=True)
    serial = output / "serial.log"
    serial.unlink(missing_ok=True)

    log_path = output / "qemu.log"
    with socket.socket() as listener, log_path.open("wb") as log:
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        listener.settimeout(0.25)
        port = listener.getsockname()[1]
        command = [args.qemu, "-machine", "pc,accel=tcg", "-smp", "1", "-m", "256M",
                   "-bios", str(args.ovmf.resolve()), "-serial", f"file:{serial}", "-monitor", "none",
                   "-display", "none", "-nic", "none", "-no-reboot",
                   "-qmp", f"tcp:127.0.0.1:{port}"]
        if boot_disk is None:
            command.extend(["-cdrom", str(args.iso.resolve()), "-boot", "d"])
        else:
            command.extend(["-drive", f"file={boot_disk},format=raw,if=ide,index=2,snapshot=on", "-boot", "c"])
        if disk is not None:
            command.extend(["-drive", f"file={disk},format=raw,if=ide,index=0"])
        process = subprocess.Popen(command, stdout=log, stderr=log)
        try:
            connection = await_monitor(listener, process, log_path)
            with connection, connection.makefile("rwb") as stream:
                connection.settimeout(15)
                monitor = Qmp(stream)
                yield Guest(monitor, Serial(serial, lambda: process.poll() is None))
                monitor.call("quit")
            if process.wait(timeout=5) != 0:
                raise RuntimeError("QEMU exited unsuccessfully")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--ovmf", type=Path, required=True)
    parser.add_argument("--iso", type=Path, required=True)
    parser.add_argument("--boot-disk", type=Path)
    parser.add_argument("--program-data", type=Path)
    parser.add_argument("--large-data", type=Path)
    parser.add_argument("--migrated-data", type=Path)
    parser.add_argument("--output", type=Path, default=Path("build/smoke"))
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    disk = output / "test-data.raw"
    if args.program_data:
        with disk.open("xb") as image:
            image.write(args.program_data.read_bytes())
    else:
        create_data_disk(disk)
    with running(args, output / "first-boot", disk) as vm:
        width, height = verify_creation(vm, output, external_program=bool(args.program_data))
        verify_pointer(vm, width, height, output)
    verify_snapshot(disk)
    with running(args, output / "second-boot", disk) as vm:
        verify_reopen(vm, output)
        vm.monitor.call("inject-nmi")
        vm.serial.expect("rustic kernel: fatal CPU exception")
    damaged = output / "test-damaged.raw"
    contents = bytearray(disk.read_bytes())
    banks = (512, 34 * 512)
    ranked = sorted(banks, key=lambda i: struct.unpack_from("<Q", contents, i + 8)[0])
    previous = struct.unpack_from("<Q", contents, ranked[0] + 8)[0]
    contents[ranked[1] + 512 + 8] ^= 1
    damaged.write_bytes(contents)
    recovery = output / "snapshot-recovery"
    with running(args, recovery, damaged) as vm:
        verify_reopen(vm, recovery)
    if f"files: loaded data disk snapshot {previous}".encode() not in (recovery / "serial.log").read_bytes():
        raise RuntimeError("Rustic did not fall back to the previous valid bank")
    with running(args, output / "session-only") as vm:
        boot(vm, persistent=False)
        vm.key("ret")
        vm.serial.expect("files: opened folder documents")
    if args.boot_disk:
        with running(args, output / "hard-disk-boot", disk, args.boot_disk.resolve()) as vm:
            verify_reopen(vm, output / "hard-disk-boot")
        print("Passed QEMU GPT hard-disk boot with the separate Rustic data disk")
    if args.large_data:
        large = output / "large-data.raw"
        with large.open("xb") as image:
            image.write(args.large_data.read_bytes())
        with running(args, output / "large-first", large) as vm:
            view = verify_large_edit(vm, output)
        with running(args, output / "large-reopen", large) as vm:
            verify_large_open(vm, LARGE_EDITED_BYTES)
        verify_large_snapshot(large, view)
        print("Passed QEMU multi-sector file edit, executable and cold boot")
    if args.migrated_data:
        migrated = output / "migrated-data.raw"
        with migrated.open("xb") as image:
            image.write(args.migrated_data.read_bytes())
        with running(args, output / "migrated-first", migrated) as vm:
            verify_migrated(vm)
        with running(args, output / "migrated-reopen", migrated) as vm:
            verify_migrated(vm, edited=True)
        verify_migrated_snapshot(migrated)
        print("Passed QEMU migrated file edit, executable and cold boot")
    print("Passed QEMU boot, Files and editor, disk persistence and recovery, window controls, drag, resize, and session-only boot")


if __name__ == "__main__":
    main()
