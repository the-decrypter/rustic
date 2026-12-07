# rustic · first light

Rustic is an independent x86-64 operating system project. First Light contains the original Rust UEFI loader, an early freestanding kernel, and a native Graphite framebuffer session. The approved [Graphite design](design/graphite.svg) sets the direction for the compact system bar, app shelf, and window controls. The desktop has no widgets.

## Build

Install Rust with `rustup`, Python 3, and an x86-64 QEMU build with OVMF firmware for testing. The boot executable has no third-party Rust dependencies. Python and `pycdlib` are used to package the ISO on the host.

```sh
rustup target add x86_64-unknown-uefi
cargo build --locked --release --target x86_64-unknown-uefi
python -m pip install -r tools/requirements.txt
python tools/make_iso.py target/x86_64-unknown-uefi/release/rustic-boot.efi build/rustic-first-light-x86_64.iso
```

## Boot in a VM

Launch QEMU with a combined x86-64 OVMF image such as `OVMF.fd`. The ISO boots from the virtual optical drive without a virtual hard disk. On Windows, use `py` in place of `python` if that is how Python is installed.

```sh
qemu-system-x86_64 -machine q35,accel=tcg -m 256M -nic none -bios OVMF.fd -cdrom build/rustic-first-light-x86_64.iso -boot d
```

The native terminal opens on boot. Type `help`, `about`, `memory`, or `clear`, then press Enter. Esc hides the terminal and F1 reopens it. The graphical input path currently uses a PS/2 keyboard with the controller's translated scan codes.

Run the automated boot and keyboard check with a PNG-capable QEMU build. The test writes serial logs and screenshots under `build/smoke`.

```sh
python tools/smoke.py --ovmf OVMF.fd --iso build/rustic-first-light-x86_64.iso
```

See [HANDOFF.md](HANDOFF.md) for the current implementation, verification, and scope.

The loader uses the UEFI memory-map and boot-services ABI and the Graphics Output Protocol for the initial framebuffer. [UEFI Boot Services](https://uefi.org/specs/UEFI/2.10/07_Services_Boot_Services.html) · [UEFI Graphics Output Protocol](https://uefi.org/specs/UEFI/2.10/12_Protocols_Console_Support.html#graphics-output-protocol)
