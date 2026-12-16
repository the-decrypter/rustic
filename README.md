# rustic · graphite

Rustic is an independent x86-64 UEFI operating system project. Graphite runs a native Files app, text editor, and terminal with overlapping windows, a compact shelf, and no desktop widgets. [Graphite design reference](design/graphite.svg)

## Run on Windows with Oracle VirtualBox

Download the ISO and `setup-rustic-virtualbox.ps1` from the [Graphite v0.48.0 release](https://github.com/the-decrypter/rustic/releases/tag/v0.48.0). Save them in the same folder and run this command from PowerShell on a Windows PC with VirtualBox installed. Omit `-Start` to configure the VM without opening it.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\setup-rustic-virtualbox.ps1 -Iso .\rustic-graphite-v0.48.0-x86_64.iso -Start
```

The script creates `Rustic Graphite` with 256 MiB RAM, 64-bit EFI, VBoxSVGA, a PS/2 keyboard and mouse, and an IDE controller. It attaches the ISO as the secondary master DVD and creates a small Rustic VDI on the primary master port. The VDI keeps saved files across boots. Use `-SessionOnly` to boot without it or `-Name` to create another VM alongside an existing one. [Oracle VirtualBox VM configuration](https://docs.oracle.com/en/virtualization/virtualbox/7.2/user/working-with-vms.html)

For manual setup, create an `Other/Unknown (64-bit)` VM with EFI enabled, VBoxSVGA graphics, a PS/2 pointing device, and the ISO attached as a virtual DVD. Put the DVD first in the boot order. The ISO alone runs with session storage. Use the script if you want a preformatted persistent disk.

To boot from a virtual hard disk, extract the release’s boot image archive next to the setup script. The script converts the raw GPT image to a boot VDI and attaches it separately from the writable Rustic data VDI. No virtual DVD is needed.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\setup-rustic-virtualbox.ps1 -BootDisk .\rustic-graphite-v0.48.0-boot.img -Name 'Rustic Disk Boot' -Start
```

## Use the browser on Windows

Click **Apps** at the top left for the app launcher. Ctrl+Space opens it from the keyboard. Choose with the arrow keys and Enter. Calculator supports the keyboard and a mouse keypad, percentages, and decimals. Ctrl+K opens it.

Click **Browser** on the shelf or press Ctrl+B. Click the address field or press Ctrl+L, enter a local HTML file or a public web address, then press Enter. Click an underlined link, or select it with Tab and open it with Enter. Use Back and Forward or the left and right arrow keys to revisit pages. Reload or Ctrl+R refreshes the current page. Use Up, Down, or the page keys to scroll. Escape cancels address entry and keeps the current page open. Files opens .html and .htm documents directly. Links in disk documents can use ./ to name a file in the current folder, ../ to reach a parent folder, or / to start at the root. Local HTML links can jump to a section with an id attribute using #section or page.html#section. Back and Forward revisit these destinations. Ctrl+F searches the rendered page. The search field shows your position and the total, for example 2/3. Press Enter or Down for the next match, Up for the previous match, and Escape to close search. Prev and Next also work with the mouse. Editor on the shelf opens your last document or creates Notes.txt.

The browser draws the page inside Rustic. The Windows helper fetches HTTP and HTTPS through a VirtualBox serial pipe. Start the powered-off VM with the following command from the source checkout to enable live pages. Requires Python 3, curl.exe, and VirtualBox on Windows. Keep browser_image.ps1 alongside browser_bridge.py.

```powershell
powershell.exe -ExecutionPolicy Bypass -File tools/start-browser-vm.ps1 -Name 'Rustic Graphite'
```

The browser supports a structured reading layout with headings, clickable links, and one image preview per page. PNG, JPEG, GIF, and BMP previews are decoded by the Windows helper and drawn inside the guest. Direct image URLs are supported. Graphite renders a reader layout. Site CSS, JavaScript, forms, video, and sign-in are outside this release. Graphite ports the HTML tokenization states of the open-source [SaBA browser](https://github.com/d0iasm/saba/tree/442cede3295ccf69e2d6c5bee11303ac6b5d1eb3) to bounded Rust buffers and renders link hit targets directly in the framebuffer. The source license is in licenses/saba.txt.

## Use Graphite

| Task | Controls |
| --- | --- |
| Open Files or Terminal | F2 or F1, or click the shelf icon |
| Switch, close, or maximize windows | F3, F4, or F5. Esc minimizes the active window. The title bar has mouse controls. |
| Move or resize | Drag the title bar or the lower-right corner |
| Navigate Files | Click a row and then **open**, or use arrow keys and Enter. Backspace goes to the parent folder. |
| View file sizes or folder counts | Files shows bytes and direct item counts when the window has room. Maximize Files with F5 for more space. |
| Move through a long folder | Home and End select the first or last item. Page Up and Page Down move by the visible list height. |
| Find an item by name | Press Ctrl+F, type the beginning of the name, and press Enter to select the first match in the open folder. |
| Create, rename, or delete | Use the toolbar, or press Ctrl+N, F6, F7, or Delete. Deleting requires confirmation. |
| Copy or move files and folders | Select an item, use **copy** or **cut** (Ctrl+C or Ctrl+X), open a destination folder, and use **paste** (Ctrl+V). Copies include all files in a folder. Existing names are protected. |
| Edit and save a note | Open a file with Files, then click **save** or press Ctrl+S. |
| Move through a wrapped note | Up and Down follow the displayed rows and remember the column across short rows. Page Up and Page Down move one screen at a time. |
| Jump within a note | Home and End move to the current line's start or end. Ctrl+Home and Ctrl+End move to the start or end of the document. |
| Undo or redo an edit | Ctrl+Z undoes an edit. Ctrl+Y redoes it. Editor keeps the last 16 edits for the open note. |

Rustic volumes support up to 31 items under `home` and ASCII names up to 24 characters. Existing data disks support files up to 480 bytes. A new large-file image supports up to 992 bytes per file. The persistent VDI belongs to Rustic. Host Windows files and shared folders require future disk and filesystem support.

The Terminal command `uptime` shows elapsed seconds and timer ticks. `input` shows PS/2 keyboard and pointer interrupt counts and any dropped bytes.
Use `disk` to see the attached Rustic IDE data disk's capacity or `disk 8191` to check the last sector of a standard 4 MiB disk. The sector check reads data without changing it.
Use `stat projects/made.txt` to show a file's size or `stat projects` to count the entries directly inside a folder.
`run` displays output and the exit code from the built-in user-mode program. `guard` tests isolation from supervisor memory. `limit` starts a spinning user task and returns when the kernel's runtime timer stops it.
`jobs` queues two built-in user tasks when both slots are free. You can switch windows while they run. Terminal reports each task's exit code when it finishes. Each task has its own address space and retains its memory and register state between slices.

Open `demo.elf` in Files with Enter or the Open button to run it in the background. Files stays focused, and Terminal shows the program's output and exit code when it finishes. You can also use `bg demo.elf` in Terminal. Two supported executables can run in the background at once. The queue reports when both slots are occupied and frees a slot as soon as its program finishes. `exec demo.elf` still runs in the foreground.
Use `tasks` in Terminal to see active programs and their slot numbers. Use `stop 1` or `stop 2` to stop the program in that slot. A stopped program releases its slot immediately, and the other slot keeps running.
Use `sample` to create `/demo.elf` and `exec demo.elf` to run it from Files storage. The sample uses its writable ELF data segment to read the first 18 bytes of `welcome.txt` through a read-only file handle. `exec` resolves paths from the root of Rustic’s volume. If an older `demo.elf` already exists, rename it in Files before generating the new sample.
Use `sample seek` followed by `exec seek.elf` to try a second program that seeks directly to `rustic.` in the welcome file.
Use `sample create` followed by `exec create.elf` to create `made.txt` in Files. The file survives a reboot when the Rustic data disk is attached. An existing file with the same name is preserved.
Use `sample folder` and `bg folder.elf` to create a separate `made.txt` in the existing `projects` folder. Files keeps the selected item when a program inserts a new file.
After creating `projects/made.txt`, use `sample update` and `exec update.elf` to change its contents. A background update preserves newer saves and unsaved changes in Editor.
Use `sample args` to create `words.elf`. Run `exec words.elf: your note` or `bg words.elf: your note` to pass text to the program. The colon separates the path from optional launch text. Opening the same program from Files supplies an empty string.

## Build on Windows

Install Rust with `rustup` and Python 3. From the source directory, run the Windows build script. It creates a local Python environment for the ISO packager.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\tools\build-windows.ps1
```

The default ISO path is `build\rustic-graphite-x86_64.iso`. The equivalent manual commands work on other Rust development hosts too.
Add `-BootDisk .\build\rustic-boot.img` to build a GPT disk from the same EFI executable. Choose a new file for the raw image.

```sh
rustup target add x86_64-unknown-uefi
cargo build --locked --release --target x86_64-unknown-uefi
python -m pip install -r tools/requirements.txt
python tools/make_iso.py target/x86_64-unknown-uefi/release/rustic-boot.efi build/rustic-graphite-x86_64.iso
```

## Run a program built on Windows

From the unpacked source, use the host packager to make an ELF from the included x86-64 example. Then make a fresh Rustic data image and start a separate VM using a VDI copy of that image.

```powershell
py .\tools\make_user_elf.py --hex .\examples\hello.hex .\hello.elf
py .\tools\make_data_disk.py .\program-data.raw --file "projects/hello.elf=.\hello.elf"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\tools\virtualbox.ps1 -Iso .\rustic-graphite-v0.48.0-x86_64.iso -DataImage .\program-data.raw -Name 'Rustic Programs' -Start
```

In the guest, open `projects/hello.elf` from Files or run `exec projects/hello.elf` in Terminal. It prints `hello from Windows` and exits with code 45. To package your own code, pass a flat x86-64 binary to `make_user_elf.py` without `--hex`. The packager accepts an entry offset and optional initial data. See the handoff for the address layout and syscall ABI. The data image tool accepts repeated `--file` arguments and creates directories for their destination paths. Both tools require a new output file.

Add `--large-files` to `make_data_disk.py` to create a fresh volume supporting 992-byte files. Use the same option with `make_user_elf.py` when packaging an ELF larger than 480 bytes. Attach the new raw image with `-DataImage`. Existing volumes keep their original layout and capacity.

To move files from a version 1 data volume to the larger format, start with a raw copy of the powered-off VM's attached data disk. If the disk is a VDI, use VirtualBox's `clonemedium disk` command with `--format RAW` to make that copy. The migration tool writes a new image.

```powershell
py .\tools\migrate_data_disk.py .\existing-data.raw .\larger-data.raw
```

Attach `larger-data.raw` to a separate VM with `-DataImage`. Migration preserves valid snapshots, including the older snapshot when the latest is damaged. It refuses to replace your original or an existing destination.

To retrieve files from a raw disk copy on Windows, export its newest valid snapshot to a new ZIP. The archive preserves the saved paths and bytes under `home`. It works with both volume formats and leaves the disk copy untouched.

```powershell
py .\tools\export_data_disk.py .\existing-data.raw .\rustic-files.zip
```

## Test

On Windows, run the two VM suites together with the release check below. It creates a fresh test VM and disk, verifies the ISO hash again afterward, and writes `passed.json` with the tested hash and emulator versions only after both suites pass. If QEMU is outside `PATH`, pass its executable as `-Qemu`. Add `-BootDisk .\build\rustic-boot.img` to also verify hard-disk startup on both hypervisors.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\tools\test-windows.ps1 -Iso .\build\rustic-graphite-x86_64.iso -Ovmf .\OVMF.fd
```

For QEMU, provide a combined OVMF firmware image. The smoke test creates a temporary data disk, exercises Files and the window manager, checks persistence and snapshot recovery across boots, and captures screenshots. Use a new output folder when rerunning it.

```sh
python tools/smoke.py --ovmf OVMF.fd --iso build/rustic-graphite-x86_64.iso --output build/qemu-smoke
```

For VirtualBox, create a powered-off test VM with its own empty Rustic VDI using `tools\virtualbox.ps1`. The Windows smoke test uses VirtualBox keyboard scancodes and the COM mouse API. It boots the VM twice and checks the text persisted on the VDI.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\tools\virtualbox.ps1 -Iso .\build\rustic-graphite-x86_64.iso -Name 'Rustic Test' -BaseFolder .\build
py .\tools\vbox_smoke.py --vbox 'C:\Program Files\Oracle\VirtualBox\VBoxManage.exe' --vm 'Rustic Test' --data-vdi '.\build\Rustic Test\rustic-data.vdi' --output .\build\vbox-smoke
```

See [HANDOFF.md](HANDOFF.md) for implementation details and verification results.
