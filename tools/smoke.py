"""Boot Rustic under QEMU/OVMF, exercise PS/2 input, and save the framebuffer."""

import argparse
import json
from pathlib import Path
import socket
import subprocess
import time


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

    def key(self, key):
        self.call("send-key", keys=[{"type": "qcode", "data": key}], **{"hold-time": 38})
        time.sleep(0.12)

    def screenshot(self, path):
        self.call("screendump", filename=str(path.resolve()), format="png")
        return path.read_bytes()


def await_serial(path, marker, process):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        data = path.read_bytes() if path.exists() else b""
        if marker in data:
            return data
        if process.poll() is not None:
            raise RuntimeError(f"QEMU stopped before {marker!r}: {data!r}")
        time.sleep(0.1)
    raise RuntimeError(f"Timed out waiting for {marker!r}: {data!r}")


def verify(qmp, output, serial, process):
    await_serial(serial, b"entered after exit boot services", process)
    await_serial(serial, b"frame pool self-check passed, 64 free frames", process)
    await_serial(serial, b"graphite: framebuffer", process)
    await_serial(serial, b"rustic kernel: input ready", process)
    start = qmp.screenshot(output / "terminal-start.png")

    for key in ("h", "e", "l", "x", "backspace", "p", "ret"):
        qmp.key(key)
    await_serial(serial, b"help  about  memory  clear", process)
    for key in (*"memory", "ret"):
        qmp.key(key)
    await_serial(serial, b"mib conventional memory", process)
    await_serial(serial, b"64 free kernel frames", process)

    terminal = qmp.screenshot(output / "rustic-first-light.png")
    if not terminal.startswith(b"\x89PNG\r\n\x1a\n") or terminal == start:
        raise RuntimeError("Expected a PNG containing updated terminal output")
    qmp.key("esc")
    bare = qmp.screenshot(output / "desktop.png")
    if bare == terminal:
        raise RuntimeError("Escape did not hide the terminal")
    qmp.key("f1")
    if qmp.screenshot(output / "terminal-restored.png") != terminal:
        raise RuntimeError("F1 did not restore the terminal and its history")
    for key in (*"about", "ret"):
        qmp.key(key)
    await_serial(serial, b"rustic 0.1.0 / x86-64", process)
    before_clear = qmp.screenshot(output / "terminal-about.png")
    for key in (*"clear", "ret"):
        qmp.key(key)
    if qmp.screenshot(output / "terminal-cleared.png") == before_clear:
        raise RuntimeError("The clear command did not change the framebuffer")

    qmp.call("inject-nmi")
    await_serial(serial, b"rustic kernel: fatal CPU exception", process)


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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--ovmf", type=Path, required=True)
    parser.add_argument("--iso", type=Path, required=True)
    parser.add_argument("--output", type=Path, default=Path("build/smoke"))
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    serial = output / "serial.log"
    serial.unlink(missing_ok=True)

    log_path = output / "qemu.log"
    with socket.socket() as listener, log_path.open("wb") as log:
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        listener.settimeout(0.25)
        port = listener.getsockname()[1]
        command = [args.qemu, "-machine", "q35,accel=tcg", "-smp", "1", "-m", "256M",
                   "-bios", str(args.ovmf.resolve()), "-cdrom", str(args.iso.resolve()),
                   "-boot", "d", "-serial", f"file:{serial}", "-monitor", "none",
                   "-display", "none", "-nic", "none", "-no-reboot",
                   "-qmp", f"tcp:127.0.0.1:{port}"]
        process = subprocess.Popen(command, stdout=log, stderr=log)
        try:
            connection = await_monitor(listener, process, log_path)
            with connection, connection.makefile("rwb") as stream:
                connection.settimeout(15)
                monitor = Qmp(stream)
                verify(monitor, output, serial, process)
                monitor.call("quit")
            if process.wait(timeout=5) != 0:
                raise RuntimeError("QEMU exited unsuccessfully")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)
    print("Passed UEFI boot, frame pool, framebuffer, PS/2 input, shell, Esc/F1, and fatal NMI handling")


if __name__ == "__main__":
    main()
