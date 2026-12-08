use core::arch::asm;
use core::fmt::{self, Write};
use core::ptr::addr_of_mut;

use crate::boot::BootInfo;
use crate::files::{Action, Files};
use crate::graphite::{Desktop, HISTORY_LEN, LINE_LEN, Line};
use crate::irq_input;
use crate::machine::{self, Event, Input, Key};
use crate::memory::FramePool;
use crate::paging;
use crate::storage::{Entry, FILE_BYTES, Kind, ROOT, Storage};
use crate::user;
use crate::windows::App;

const STACK_LEN: usize = 256 * 1024;

#[repr(align(16))]
struct Stack([u8; STACK_LEN]);

static mut KERNEL_STACK: Stack = Stack([0; STACK_LEN]);

pub fn enter(info: BootInfo) -> ! {
    let top = unsafe { addr_of_mut!(KERNEL_STACK.0).cast::<u8>().add(STACK_LEN) };
    // EFI x64 uses RCX for the first argument and 32 bytes of caller home space.
    unsafe {
        asm!("cli", "cld", "mov rsp, {top}", "sub rsp, 32", "call {run}", "ud2",
            top = in(reg) top, in("rcx") &info, run = sym run, options(noreturn));
    }
}

extern "efiapi" fn run(info: *const BootInfo) -> ! {
    let info = unsafe { info.read() };
    user::install_segments();
    machine::install_idt();
    user::enable_float_state();
    machine::log(format_args!(
        "rustic kernel: entered after exit boot services\n"
    ));
    let stack = unsafe { addr_of_mut!(KERNEL_STACK.0) } as usize;
    let user_ready =
        match paging::activate(info, stack..stack + STACK_LEN, run as *const () as usize) {
            Ok(ready) => {
                machine::log(format_args!(
                    "rustic kernel: kernel-owned page tables active\n"
                ));
                ready
            }
            Err(reason) => {
                machine::log(format_args!(
                    "rustic kernel: using firmware page tables: {reason}\n"
                ));
                false
            }
        };
    if user_ready {
        machine::log(format_args!("rustic kernel: user mode ready\n"));
        machine::log(format_args!(
            "rustic kernel: foreground root {:#x}\n",
            paging::active_root()
        ));
    }
    machine::log(format_args!(
        "rustic kernel: {} memory descriptors, {} conventional pages\n",
        info.descriptors, info.conventional_pages
    ));
    // The loader reserved these pages exclusively for the kernel before the handoff.
    let mut frames = unsafe { FramePool::new(info.frame_pool_base) };
    frames.check();
    machine::log(format_args!(
        "rustic kernel: frame pool self-check passed, {} free frames\n",
        frames.available()
    ));

    let mut input = Input::default();
    let pointer = input.init_mouse();
    machine::log(format_args!(
        "graphite: ps/2 pointer {}\n",
        if pointer { "ready" } else { "unavailable" }
    ));
    let mut desktop = info.framebuffer.map(|framebuffer| {
        machine::log(format_args!(
            "graphite: framebuffer {}x{}\n",
            framebuffer.width, framebuffer.height
        ));
        Desktop::new(framebuffer, pointer)
    });
    let mut files = Files::new();
    let input_irq_ready = irq_input::configure(pointer);
    let timer_online = machine::start_timer(input_irq_ready, input_irq_ready && pointer);
    input.interrupt_driven = input_irq_ready && timer_online;
    if timer_online {
        machine::log(format_args!(
            "rustic kernel: {} hz interrupt timer ready\n",
            machine::TIMER_HZ
        ));
    } else {
        machine::log(format_args!("rustic kernel: interrupt timer unavailable\n"));
    }
    let input_mode = if input.interrupt_driven {
        "interrupts ready"
    } else {
        "polling active"
    };
    machine::log(format_args!("graphite: ps/2 {input_mode}\n"));
    let mut shell = Shell::new(info, frames, timer_online, user_ready);
    if let Some(desktop) = &mut desktop {
        desktop.fit_apps(&mut files);
        desktop.render(desktop.full(), &files, &shell.history, shell.line());
    }
    machine::log(format_args!("rustic kernel: input ready\n> "));

    loop {
        if let Some(desktop) = &mut desktop
            && desktop.browser.poll()
        {
            desktop.fit_apps(&mut files);
            if let Some(rect) = desktop.rect(App::Browser) {
                desktop.render(rect, &files, &shell.history, shell.line());
            }
        }
        if let Some(event) = input.poll() {
            if let Some(desktop) = &mut desktop {
                let (damage, action) = match event {
                    Event::Pointer(motion) => desktop.motion(motion, &mut files),
                    Event::Key(key) if desktop.shortcut(key, &mut files) => {
                        (desktop.full(), Action::None)
                    }
                    Event::Key(key) => {
                        let refresh_files =
                            desktop.active() == Some(App::Terminal) && matches!(key, Key::Enter);
                        let action = match desktop.active() {
                            Some(App::Files) => files.key(key, desktop.files_rows()),
                            Some(App::Editor) => {
                                files.editor_key(key, desktop.editor_view());
                                Action::None
                            }
                            Some(App::Calculator) => {
                                desktop.calculator.key(key);
                                Action::None
                            }
                            Some(App::Browser) => {
                                desktop.browser.key(key, &files.storage);
                                Action::None
                            }
                            Some(App::Terminal) => {
                                shell.handle(key, &mut files);
                                Action::None
                            }
                            None => continue,
                        };
                        let damage = if action == Action::None && !refresh_files {
                            desktop.key_damage(key)
                        } else {
                            desktop.full()
                        };
                        (damage, action)
                    }
                };
                if let Action::Launch(id) = action {
                    let executable = files.storage.entry(id);
                    files.message = match shell.queue_executable(executable, b"") {
                        Ok(()) => b"running. output in terminal",
                        Err(message) => message.as_bytes(),
                    };
                    let message = core::str::from_utf8(files.message).unwrap_or_default();
                    machine::log(format_args!("files: {message}\n"));
                } else {
                    desktop.action(action, &files);
                }
                desktop.fit_apps(&mut files);
                desktop.render(damage, &files, &shell.history, shell.line());
            } else if let Event::Key(key) = event {
                shell.handle(key, &mut files);
            }
            continue;
        }
        let key = match machine::read_serial() {
            Some(b'\r' | b'\n') => Some(Key::Enter),
            Some(8 | 127) => Some(Key::Backspace),
            Some(byte @ 32..=126) => Some(Key::Character(byte)),
            _ => None,
        };
        let Some(key) = key else {
            if shell.advance_jobs(&mut files) {
                if let Some(desktop) = &mut desktop {
                    desktop.fit_apps(&mut files);
                    desktop.render(desktop.full(), &files, &shell.history, shell.line());
                }
            }
            machine::idle(timer_online, input.interrupt_driven);
            continue;
        };
        shell.handle(key, &mut files);
        if let Some(desktop) = &mut desktop {
            if matches!(key, Key::Enter) {
                desktop.fit_apps(&mut files);
                desktop.render(desktop.full(), &files, &shell.history, shell.line());
            } else if let Some(rect) = desktop.rect(App::Terminal) {
                desktop.render(rect, &files, &shell.history, shell.line());
            }
        }
    }
}

struct Shell {
    history: [[u8; LINE_LEN]; HISTORY_LEN],
    input: [u8; LINE_LEN - 2],
    len: usize,
    info: BootInfo,
    frames: FramePool,
    timer_online: bool,
    user_ready: bool,
    jobs: crate::scheduler::Queue,
}

impl Shell {
    fn new(info: BootInfo, frames: FramePool, timer_online: bool, user_ready: bool) -> Self {
        let mut shell = Self {
            history: [[0; LINE_LEN]; HISTORY_LEN],
            input: [0; LINE_LEN - 2],
            len: 0,
            info,
            frames,
            timer_online,
            user_ready,
            jobs: crate::scheduler::Queue::new(),
        };
        shell.record(format_args!("rustic first light"));
        shell.record(format_args!("type help for commands"));
        shell
    }

    fn line(&self) -> &[u8] {
        &self.input[..self.len]
    }

    fn record(&mut self, args: fmt::Arguments<'_>) {
        self.history.rotate_left(1);
        let line = &mut self.history[HISTORY_LEN - 1];
        line.fill(0);
        let _ = Line { remaining: line }.write_fmt(args);
        machine::log(format_args!("{args}\n"));
    }

    fn handle(&mut self, key: Key, files: &mut Files) {
        match key {
            Key::Character(byte) if self.len < self.input.len() => {
                self.input[self.len] = byte;
                self.len += 1;
                machine::log(format_args!("{}", char::from(byte)));
            }
            Key::Backspace if self.len > 0 => {
                self.len -= 1;
                machine::log(format_args!("\x08 \x08"));
            }
            Key::Enter => {
                let input = self.input;
                let input = core::str::from_utf8(&input[..self.len]).unwrap_or_default();
                machine::log(format_args!("\n"));
                self.history.rotate_left(1);
                let line = &mut self.history[HISTORY_LEN - 1];
                line.fill(0);
                let _ = write!(Line { remaining: line }, "> {input}");
                self.len = 0;
                match input.trim() {
                    "" => {}
                    "help" => {
                        self.record(format_args!("help about memory uptime input clear"));
                        self.record(format_args!("disk [sector]  stat <path>"));
                        self.record(format_args!("run guard limit sample exec bg jobs"));
                        self.record(format_args!("tasks  stop <slot>"));
                        self.record(format_args!("f1 terminal  f2 files"));
                    }
                    "about" => self.record(format_args!(
                        "rustic {} / x86-64",
                        env!("CARGO_PKG_VERSION")
                    )),
                    "memory" => {
                        let mib = self.info.conventional_pages / 256;
                        let count = self.info.descriptors;
                        let free = self.frames.available();
                        self.record(format_args!("{mib} mib conventional memory"));
                        self.record(format_args!("{count} uefi memory descriptors"));
                        self.record(format_args!("{free} free kernel frames"));
                    }
                    "clear" => self.history.fill([0; LINE_LEN]),
                    "input" => {
                        let (keyboard, pointer, dropped) = irq_input::stats();
                        self.record(format_args!("ps2 keyboard irq {keyboard}"));
                        self.record(format_args!("ps2 pointer irq {pointer}"));
                        self.record(format_args!("ps2 dropped bytes {dropped}"));
                    }
                    "uptime" if self.timer_online => {
                        let ticks = machine::ticks();
                        self.record(format_args!("uptime {} s", ticks / machine::TIMER_HZ));
                        self.record(format_args!("timer ticks {ticks}"));
                    }
                    "uptime" => self.record(format_args!("interrupt timer unavailable")),
                    "disk" => self.report_disk(&files.storage, ""),
                    command if command.starts_with("disk ") => {
                        self.report_disk(&files.storage, command[5..].trim())
                    }
                    "stat" => self.record(format_args!("stat <path>")),
                    command if command.starts_with("stat ") => {
                        self.report_stat(&files.storage, command[5..].trim())
                    }
                    "run" | "guard" | "limit" => self.run_user(input.trim(), files),
                    "sample" => {
                        self.write_sample(files, "demo.elf", user::disk_image(), b"welcome.txt")
                    }
                    "sample seek" => {
                        self.write_sample(files, "seek.elf", user::seek_image(), b"welcome.txt")
                    }
                    "sample create" => self.write_sample(
                        files,
                        "create.elf",
                        user::create_image(),
                        b"\x08\x08\x17made.txtnative file from Rustic",
                    ),
                    "sample folder" => self.write_sample(
                        files,
                        "folder.elf",
                        user::create_image(),
                        b"\x08\x11\x17projects/made.txtnative file from Rustic",
                    ),
                    "sample update" => self.write_sample(
                        files,
                        "update.elf",
                        user::create_image(),
                        b"\x09\x11\x18projects/made.txtupdated by a native task",
                    ),
                    "jobs" => self.queue_jobs(),
                    "sample args" => {
                        self.write_sample(files, "words.elf", user::words_image(), b"")
                    }
                    "sample stat" => {
                        self.write_sample(files, "verify.elf", user::stat_image(), b"welcome.txt")
                    }
                    "tasks" => self.list_tasks(),
                    "stop" => self.record(format_args!("stop <slot>")),
                    command if command.starts_with("stop ") => {
                        self.stop_task(command[5..].trim());
                    }
                    "exec" => self.record(format_args!("exec <path>")),
                    "bg" => self.record(format_args!("bg <path>")),
                    command if command.starts_with("exec ") => {
                        self.exec_file(files, command[5..].trim(), false)
                    }
                    command if command.starts_with("bg ") => {
                        self.exec_file(files, command[3..].trim(), true)
                    }
                    _ => self.record(format_args!("unknown command")),
                }
                machine::log(format_args!("> "));
            }
            _ => {}
        }
    }

    fn run_user(&mut self, command: &str, files: &mut Files) {
        if !self.user_ready || !self.timer_online {
            self.record(format_args!("user mode or runtime timer unavailable"));
            return;
        }
        let program = match command {
            "guard" => user::Program::Guard,
            "limit" => user::Program::Spin,
            _ => user::Program::Demo,
        };
        let outcome = user::run(program, &files.storage, b"");
        self.report_user(outcome, files);
    }

    fn report_disk(&mut self, storage: &Storage, sector: &str) {
        let Some(capacity) = storage.disk_capacity() else {
            self.record(format_args!("data disk unavailable"));
            return;
        };
        if sector.is_empty() {
            self.record(format_args!("data disk {capacity} sectors"));
            return;
        }
        let Ok(lba) = sector.parse::<u32>() else {
            self.record(format_args!("disk [sector]"));
            return;
        };
        if lba >= capacity {
            self.record(format_args!("sector {lba} outside the data disk"));
        } else if let Some(hash) = storage.sector_checksum(lba) {
            self.record(format_args!("sector {lba} checksum {hash:#010x}"));
        } else {
            self.record(format_args!("sector {lba} read failed"));
        }
    }

    fn report_stat(&mut self, storage: &Storage, path: &str) {
        let Some((kind, name, size)) = storage.stat(path.as_bytes()) else {
            self.record(format_args!("path not found"));
            return;
        };
        let name = core::str::from_utf8(name).unwrap_or_default();
        let (kind_name, unit) = if kind == Kind::Folder {
            ("folder", "items")
        } else {
            ("file", "bytes")
        };
        self.record(format_args!("{kind_name} {name} ({size} {unit})"));
    }

    fn write_sample(&mut self, files: &mut Files, name: &str, code: &[u8], data: &[u8]) {
        let mut file = [0; FILE_BYTES];
        let Some(size) = crate::elf::sample(code, data, &mut file) else {
            self.record(format_args!("could not build the sample executable"));
            return;
        };
        match files
            .preserve_selection(|storage| storage.create_file(ROOT, name.as_bytes(), &file[..size]))
        {
            Ok(_) => self.record(format_args!("created /{name}")),
            Err(message) => self.record(format_args!(
                "{}",
                core::str::from_utf8(message).unwrap_or_default()
            )),
        }
    }

    fn exec_file(&mut self, files: &mut Files, command: &str, background: bool) {
        if !self.user_ready || !self.timer_online {
            self.record(format_args!("user mode or runtime timer unavailable"));
            return;
        }
        let (path, argument) = command
            .split_once(':')
            .map_or((command, ""), |(path, argument)| {
                (path.trim(), argument.trim())
            });
        let argument = argument.as_bytes();
        let Some(entry) = files.storage.file_entry_at(path.as_bytes()) else {
            self.record(format_args!("executable file not found"));
            return;
        };
        if background {
            if let Err(message) = self.queue_executable(entry, argument) {
                self.record(format_args!("{message}"));
            }
        } else if let Some(program) = crate::elf::load(entry.data()) {
            let outcome = user::run(user::Program::File(program), &files.storage, argument);
            self.report_user(outcome, files);
        } else {
            self.record(format_args!("unsupported or invalid ELF executable"));
        }
    }

    fn queue_executable(&mut self, entry: &Entry, argument: &[u8]) -> Result<(), &'static str> {
        if !self.user_ready || !self.timer_online {
            return Err("user mode or runtime timer unavailable");
        }
        let program =
            crate::elf::load(entry.data()).ok_or("unsupported or invalid ELF executable")?;
        let id = self
            .jobs
            .enqueue(program, entry.name(), argument)
            .ok_or("background queue full")?;
        self.record(format_args!("background ELF queued as task {id}"));
        Ok(())
    }

    fn report_user(&mut self, outcome: user::Outcome, files: &mut Files) {
        self.commit_user_file(&outcome, files);
        for line in outcome.output().lines() {
            self.record(format_args!("{line}"));
        }
        let status = outcome.status;
        if status == user::TIMED_OUT {
            self.record(format_args!("user program timed out"));
        } else if status == user::USER_FAULT {
            self.record(format_args!("user program stopped on an exception"));
        } else if status & !0xff == user::PAGE_FAULT && status & 7 == 5 {
            self.record(format_args!("kernel memory denied to user mode"));
        } else {
            self.record(format_args!("user exit code {status}"));
        }
    }

    fn commit_user_file(&mut self, outcome: &user::Outcome, files: &mut Files) {
        if outcome.status != 0 {
            return;
        }
        let Some(write) = &outcome.write else {
            return;
        };
        let replace = write.target().is_some();
        match files.apply_program_write(write) {
            Ok(()) => {
                let path = core::str::from_utf8(write.path())
                    .unwrap_or_default()
                    .trim_start_matches('/');
                let verb = if replace { "updated" } else { "created" };
                self.record(format_args!("program {verb} /{path}"));
            }
            Err(error) => {
                let error = core::str::from_utf8(error).unwrap_or_default();
                let operation = if replace { "update" } else { "create" };
                self.record(format_args!("program file {operation} failed: {error}"));
            }
        }
    }

    fn queue_jobs(&mut self) {
        if !self.user_ready || !self.timer_online {
            self.record(format_args!("user mode or runtime timer unavailable"));
        } else if !self.jobs.is_empty() {
            self.record(format_args!("jobs are already running"));
        } else {
            self.jobs.enqueue_builtins();
            self.record(format_args!("background jobs queued"));
        }
    }

    fn list_tasks(&mut self) {
        if self.jobs.is_empty() {
            self.record(format_args!("no background tasks"));
            return;
        }
        for slot in 1..=crate::scheduler::CAPACITY {
            if let Some(bytes) = self.jobs.name(slot) {
                let name = core::str::from_utf8(&bytes)
                    .unwrap_or_default()
                    .trim_end_matches('\0');
                self.record(format_args!("task {slot} {name}"));
            }
        }
    }

    fn stop_task(&mut self, input: &str) {
        let Ok(slot) = input.parse() else {
            self.record(format_args!("stop <slot>"));
            return;
        };
        if self.jobs.stop(slot) {
            self.record(format_args!("stopped task {slot}"));
        } else {
            self.record(format_args!("no task in slot {slot}"));
        }
    }

    fn advance_jobs(&mut self, files: &mut Files) -> bool {
        let Some((id, outcome)) = self.jobs.step(&files.storage) else {
            return false;
        };
        self.commit_user_file(&outcome, files);
        for line in outcome.output().lines() {
            self.record(format_args!("{line}"));
        }
        if outcome.status == user::PREEMPTED {
            self.record(format_args!("task {id} reached the slice limit"));
        } else {
            self.record(format_args!("task {id} exited {}", outcome.status));
        }
        if self.jobs.is_empty() {
            machine::log(format_args!("jobs: complete\n"));
        }
        true
    }
}
