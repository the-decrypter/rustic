# Rustic Graphite handoff

Graphite v0.42.0 boots Rustic’s original x86-64 kernel after UEFI handoff and opens Files by default. It can start from a UEFI ISO or a GPT virtual hard disk. The compact system bar and shelf stay visible over the wallpaper. All windows and controls render directly to the framebuffer. Files can copy and move folder trees using the same disk format as v0.2.0. The kernel has its own initial page tables, a legacy interrupt timer, interrupt-driven input, an ELF loader with read-only file access, and a bounded background user task queue.

## Implementation

| Area | Source |
| --- | --- |
| UEFI loader, GOP, boot memory map | `src/boot.rs` |
| Kernel stack, polling loop, monitor terminal | `src/kernel.rs` |
| Serial, PS/2 input interrupts and byte queue, IDT, legacy IRQ timer | `src/machine.rs`, `src/irq_input.rs` |
| Frame pool | `src/memory.rs` |
| Kernel-built x86-64 bootstrap page tables | `src/paging.rs` |
| User-mode entry, segmentation, privilege stack, and exit gate | `src/user.rs` |
| Native ELF header validation and sample file | `src/elf.rs` |
| Scoped, read-only user file handles | `src/user_files.rs` |
| Timer-preempted test task queue | `src/scheduler.rs` |
| Window focus, stacking, movement, resize, maximize and visibility | `src/windows.rs` |
| Software repaint, app shelf, title bars, pointer, and app drawing | `src/graphite.rs`, `src/framebuffer.rs` |
| Folder navigation, file operations, text editing | `src/files.rs` |
| Volume, snapshot format, and IDE PIO transport | `src/storage.rs`, `src/disk.rs` |
| Windows VM setup and independent test harnesses | `tools/` |
| GPT boot image and FAT32 EFI partition | `tools/make_boot_disk.py` |

Graphite hosts Files, Editor, and Terminal in the kernel’s single input loop. The device interrupt handlers read PS/2 bytes into a bounded queue. The foreground loop decodes them and updates the desktop. The window manager tracks z-order and damages only the affected areas for pointer movement and window transforms. It routes keys to the focused window. The shell also accepts serial input.

The bootstrap page tables identity-map the low supervisor memory needed by the kernel and framebuffer. The kernel builds them from the UEFI map, leaves page zero unmapped, and verifies that CR3 points at its foreground root. The foreground task and two background slots each have an independent page-table root with the same supervisor mapping. Their high user ranges map separate read-only executable code, writable non-executable data and stack pages, and an unmapped guard page. Each launch clears and initializes its own user pages. The kernel retains firmware paging if required memory lies outside its supported low-memory range or if the firmware uses five-level paging. [Intel system programming manuals](https://www.intel.com/content/www/us/en/developer/articles/technical/intel-sdm.html)

The kernel installs its own GDT and task state segment. A synchronous Terminal command uses `iretq` to enter privilege level 3. Interrupts switch to a separate kernel stack. The syscall handler validates buffers against the active address space and collects at most 128 bytes of text per program. The exit gate, user page-fault path, and runtime timer can restore the original kernel context. The background queue uses a two-tick quantum and preserves integer registers, output, and read-only file handles across slices. Open handles retain a small snapshot of the file, so edits made in Files cannot invalidate a paused reader. The scheduler switches to the job's address space for each slice and restores the foreground root afterward. Job memory stays in that address space between slices. Files and `bg <path>` admit disk-backed ELFs into either free slot. `jobs` uses both slots for its bundled diagnostic and requires an empty queue. Each job has its own slice limit, and exit or expiration releases only its slot. When the input loop catches up, it runs one slice and checks for input again. Ordinary `exec` remains synchronous.

The task context also preserves x87, MMX, and SSE registers and control state using aligned FXSAVE64 areas. Fresh invocations get a clean register image and default floating-point controls. The common return path restores the kernel's original floating-point state after exit, timeout, fault, or preemption. AVX and wider XSAVE-managed states are outside the current runtime.

Terminal's `tasks` command lists occupied slots with their executable names. `stop <slot>` removes the selected suspended job from the queue, drops its handles and pending output, and allows the slot to be reused. Slot numbers identify the current occupants.

The native ELF loader accepts ELF64, little-endian, x86-64 `ET_EXEC` files with a read/execute `PT_LOAD` at `0x0000010000000000` and an optional read/write `PT_LOAD` at `0x0000010000001000`. Each segment fits within one page, and the entry point must be inside backed executable bytes. The kernel clears uninitialized data before each launch. The initial ABI uses `int 0x80` with syscall number in `eax`. Call 1 exits with the low byte of `ecx`. Call 2 writes up to the remaining output capacity from a user address in `rcx` with the byte count in `rdx` and returns the accepted count in `rax`. An invalid buffer or count returns `-1`. [ELF program loading specification](https://refspecs.linuxfoundation.org/elf/elfspec.pdf)

Call 3 opens a volume path with pointer and length in `rcx` and `rdx` and returns a read-only descriptor. Call 4 reads using the descriptor in `rcx`, a destination in `rdx`, and the requested byte count in `r8`. Read destinations must be within a writable user page. A successful read advances the cursor and returns its byte count, or zero at EOF. Call 5 closes the descriptor in `rcx`. Call 6 returns the current kernel timer tick count. Each invocation can open four handles. Invalid handles, paths, or buffers return `-1`, and user handles are cleared after exit.

Call 7 seeks within an open descriptor. Put the descriptor in `rcx`, the signed byte offset in `rdx`, and the origin in `r8` (0 for start, 1 for current position, or 2 for end). It returns the new position, including EOF, or `-1` and leaves the position unchanged. It uses the descriptor's file snapshot.

Call 8 stages the creation of one file. Put a pointer to the destination path bytes immediately followed by the file bytes in `rcx`, the path length in `rdx`, and the file length in `r8`. Paths start from the volume root, use slash separators, and may be up to 96 bytes, with up to 24 bytes per name. The active volume determines the file-size limit. A bare filename still targets the root. The call returns 0 for a staged request or `-1` on failure. A zero exit status commits the request through the storage snapshot transaction. The destination folder must exist when the file commits. Terminal reports the outcome. An existing file is preserved, and stopping or faulting a task discards its request.

Call 9 accepts the same arguments and stages replacement of an existing file. Each process can stage one write across calls 8 and 9. The kernel records a file revision when the task stages the replacement. The commit requires the same path, entry slot, and revision. Unsaved changes in Editor also prevent the write. An open clean editor reloads after a successful update. Revision tracking is in memory and leaves the on-disk format unchanged.

Call 10 reads the current process's launch text. Put a writable destination address in `rcx` and the capacity in `rdx`. Capacity zero queries the byte count. A successful copy returns the count without a terminator. An invalid or undersized destination returns `-1`. Terminal passes the text after the first colon in an `exec` or `bg` command, with surrounding spaces trimmed. Files supplies empty text, and each launch gets a fresh copy.

Call 11 reads file or directory metadata by path. Put the path address in `rcx`, byte count in `rdx`, and field in `r8`. Field 0 returns 1 for a folder or 2 for a file. Field 1 returns a folder's immediate entry count or a file's byte length. Invalid paths, fields, or pointers return `-1`. The Terminal `stat` command uses the same lookup. Both Windows VM suites check the command and run a native sample comparing the reported length with the end of an open file.

The VDI or raw data image is dedicated to Rustic. The IDE driver checks sector zero for the Rustic marker before issuing writes. The volume alternates between two checksummed snapshots and flushes data before publishing the new snapshot header. If the newest snapshot has damaged data, the prior valid one is used. If both fail validation, the disk is left intact and Files uses session storage. The snapshot format is specific to this development build.

The PIO driver identifies the primary IDE master, reads its LBA28 sector count, and rejects requests outside that capacity. It sends the complete 28-bit LBA and protects sector zero from writes. Terminal's `disk` and `disk <sector>` commands report capacity and a read-only FNV-1a sector checksum.

Version 1 volumes use one sector per directory record, a maximum 480-byte file, and bank starts at LBA 1 and 34. New opt-in version 2 volumes use two sectors per record, a maximum 992-byte file, and bank starts at LBA 256 and 321. The matching volume marker selects the layout, so an existing image keeps its original format. Both layouts checksum the sequence and full record contents and publish the new header after flushing the records.

`tools/migrate_data_disk.py` copies a raw V1 disk to a new V2 image. It validates each snapshot's checksum, file metadata, duplicate names, and directory ancestry. Valid banks retain their sequence numbers and entry slots. An older valid bank can be migrated when its peer is damaged. A damaged image with no valid bank is refused.

`tools/export_data_disk.py` uses the same validator to read either format. It exports the newest valid snapshot into a new ZIP, retaining the exact saved path names, empty directories, and file bytes under `home`. No image or existing ZIP is modified.

`tools/make_user_elf.py` packages flat x86-64 code for these addresses outside the kernel build. `tools/make_data_disk.py --file` inserts host files into the first valid snapshot of a fresh raw image alongside the usual starter files. VirtualBox setup accepts the image with `-DataImage` and converts it to a separate writable VDI. An empty invocation of the data tool still creates an unseeded disk.

## Verification

The ISO was built on Windows with Rust 1.100.1 using `tools/build-windows.ps1`. Both QEMU 10.2.0 with OVMF and Oracle VirtualBox 7.2.22 ran on the same Windows host with 256 MiB of guest RAM. QEMU used a 1280 × 800 framebuffer. VirtualBox used 1024 × 768 with VBoxSVGA.

The automated smoke tests exercise UEFI handoff, a switch to kernel-owned paging, boot memory and the frame pool, Files navigation, file and folder creation, rename, delete confirmation, case-preserving text editing, and exact persisted contents across cold boots. They verify file copies, file moves, recursive folder copies, name collision protection, and rejection of a move into the source folder. They also test keyboard focus, window close, maximize, restore and minimize, pointer drag and resize, framebuffer captures, and a timer that advances across an idle interval. Both VMs report keyboard and pointer interrupts with zero dropped bytes during the checks. The QEMU test additionally exercises recovery from a corrupted newest snapshot, boot without a data disk, and the fatal NMI path.

The [README](README.md) has the build and test commands. The smoke runs write serial logs and PNGs under their output directories.

Both VM suites verify terminal output and exit code 91, a rejected syscall buffer, a user-mode page fault when a built-in probe reads mapped supervisor memory, and a runtime interrupt that stops a spinning user task. The `sample` and `exec` checks verify loading a persisted two-segment ELF file, reading part of a document into a data page, rejecting writes into executable memory, and rejecting a closed descriptor. A second launch of the sample verifies the data page was reinitialized. QEMU also executed a persisted v0.11.0 single-segment sample on the new kernel.

The `jobs` smoke check requires two distinct background CR3 values, both separate from the foreground root. Both tasks must be interrupted and then exit with their own expected result. Each checks its writable data, stack, x87 operand, XMM register, and MXCSR after resuming. The test switches focus to Files before completion, runs the jobs again to confirm their memory starts clear, and starts a fresh foreground program that checks for clean registers. The `bg demo.elf` check observes preemption while the sample has an open descriptor and then verifies its output from both sides of the pause and its exit code. Files launches two instances of the stored ELF before either exits. Both must retain their own output and file-read state and exit successfully, while a third launch is rejected when the queue is full.

Both VM suites also list two running tasks, stop one after preemption, reuse the freed slot for the disk-backed sample, and verify that the other task still completes.

Both suites run the stored seek sample in the foreground and background. It exercises absolute, relative, and end-relative seek, confirms that a rejected seek leaves its position intact, reads the expected bytes, and confirms that reading at EOF returns zero.

Both suites stop a process after it stages a file, then run it to completion and verify that it creates the file. They also check an invalid user pointer, repeated staging in one process, a name collision, exact persisted bytes in the root and a folder, and reopening both files after a cold boot. They select an existing file and check that new files added from Terminal and background programs leave that selection in place.

Both suites update a file from the foreground and launch two background programs that stage changes to the same revision. They require one commit and one conflict, then check the persisted contents after reboot.

Both suites launch the stored argument sample in the foreground and background with distinct text, reject an invalid destination within the sample, and run again with no text to check that a reused task slot starts empty.

The combined Windows gate builds the external example from `examples/hello.hex`, seeds a new raw data image, and runs that stored ELF on both hypervisors. It checks the expected output, exit status, and unchanged input image digest after tests.

The same gate verifies IDENTIFY capacity, reads a known sector at LBA 8191 and checks the checksum, and rejects LBA 8192 on the 4 MiB test image.

The gate exercises legacy volumes in the main suites and attaches a separate version 2 volume in both VMs. It edits a multi-sector text file, reopens it after a cold boot, compares exact bytes on disk, and runs an ELF larger than the version 1 limit.

Editor shares one wrapped-row layout between rendering and vertical navigation. Up and Down retain a preferred column across short rows and use the current width after a resize. Page Up and Page Down move by the number of visible rows. The viewport keeps its top row until the caret leaves the visible area or the window geometry changes. Each VM inserts text on a wrapped row, beyond a shorter row, and one page down. It also compares screenshots across a page jump and checks the exact reopened bytes.

Editor uses newline-delimited lines for Home and End. With Ctrl held, those keys move to the document boundaries. Both VM suites insert text after all four jumps and verify the exact saved positions.

Editor tracks up to 16 recent insertions or deletions. Ctrl+Z and Ctrl+Y restore the bytes and caret positions. A new edit discards any redo steps. Saving keeps the session history, and the dirty indicator compares the current text with the saved bytes. Both Windows VMs save after two undos, redo the edits, and verify that redoing to the saved text allows Editor to close.

Files uses the current list height when paging and scrolls just enough to keep the selected row visible. Home and End select the first and last entries. Both VMs open the expected files after paging at the default and maximized sizes and restoring the window.

Ctrl+F reuses the Files name prompt for a case-insensitive prefix search in the current folder. Enter selects the first match in the displayed sort order. Empty or unsuccessful searches leave the selection in place. Both VMs open known results after mixed-case queries and check selection after a miss.

Both suites also boot a migrated copy, edit an existing document, run a migrated program, and verify the edit across a cold boot. The Windows gate checks that the original and reusable migrated seed images retain their hashes. A host check also covers dual-snapshot preservation, corruption fallback, and overwrite refusal.

After the V1, V2 and migrated test guests save files, the harness exports those volumes and compares written files with the expected archive bytes. The host fixtures check newest-snapshot selection, fallback to an older bank and preservation of original image and archive hashes.

The Windows gate also tests booting from a GPT disk without a DVD when given a boot image. The QEMU check reopens a file from the separate Rustic data disk. The VirtualBox check converts the raw boot image to a VDI, boots it, and opens a folder in Files with a separate data VDI attached. The boot image has primary and backup GPT tables and a FAT32 EFI system partition. [UEFI media access specification](https://uefi.org/specs/UEFI/2.11/13_Protocols_Media_Access.html)

## Scope

This is a VM development build with three built-in windows, a limited text editor, and a small custom volume. It runs on one core. The 8259 PIC routes the 100 Hz PIT and PS/2 interrupts. When the legacy IRQ setup is unavailable, the kernel falls back to polling. Guest Additions, Windows host files and shared folders, general-purpose filesystems, general process scheduling and ELF support, an installer, Secure Boot signing, and physical hardware verification are pending. Licensing selection is pending.
