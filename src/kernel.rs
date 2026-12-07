use core::arch::asm;
use core::fmt::{self, Write};
use core::ptr::addr_of_mut;

use crate::boot::BootInfo;
use crate::files::{Action, Files};
use crate::graphite::{Desktop, HISTORY_LEN, LINE_LEN};
use crate::irq_input;
use crate::machine::{self, Event, Input, Key};
use crate::memory::FramePool;
use crate::paging;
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
    machine::install_idt();
    machine::log(format_args!(
        "rustic kernel: entered after exit boot services\n"
    ));
    let stack = unsafe { addr_of_mut!(KERNEL_STACK.0) } as usize;
    match paging::activate(info, stack..stack + STACK_LEN, run as *const () as usize) {
        Ok(()) => machine::log(format_args!(
            "rustic kernel: kernel-owned page tables active\n"
        )),
        Err(reason) => machine::log(format_args!(
            "rustic kernel: using firmware page tables: {reason}\n"
        )),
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
    let mut shell = Shell::new(info, frames, timer_online);
    if let Some(desktop) = &desktop {
        desktop.fit_files(&mut files);
        desktop.render(desktop.full(), &files, &shell.history, shell.line());
    }
    machine::log(format_args!("rustic kernel: input ready\n> "));

    loop {
        if let Some(event) = input.poll() {
            if let Some(desktop) = &mut desktop {
                let damage = match event {
                    Event::Pointer(motion) => desktop.motion(motion, &mut files),
                    Event::Key(key) if desktop.shortcut(key, &mut files) => desktop.full(),
                    Event::Key(key) => {
                        let action = match desktop.active() {
                            Some(App::Files) => files.key(key),
                            Some(App::Editor) => {
                                files.editor_key(key);
                                Action::None
                            }
                            Some(App::Terminal) => {
                                shell.handle(key);
                                Action::None
                            }
                            None => continue,
                        };
                        desktop.action(action);
                        if action == Action::None {
                            desktop.active_rect()
                        } else {
                            desktop.full()
                        }
                    }
                };
                desktop.fit_files(&mut files);
                desktop.render(damage, &files, &shell.history, shell.line());
            } else if let Event::Key(key) = event {
                shell.handle(key);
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
            machine::idle(timer_online, input.interrupt_driven);
            continue;
        };
        shell.handle(key);
        if let Some(desktop) = &desktop {
            if let Some(rect) = desktop.rect(App::Terminal) {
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
}

impl Shell {
    fn new(info: BootInfo, frames: FramePool, timer_online: bool) -> Self {
        let mut shell = Self {
            history: [[0; LINE_LEN]; HISTORY_LEN],
            input: [0; LINE_LEN - 2],
            len: 0,
            info,
            frames,
            timer_online,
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

    fn handle(&mut self, key: Key) {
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
                    _ => self.record(format_args!("unknown command")),
                }
                machine::log(format_args!("> "));
            }
            _ => {}
        }
    }
}

struct Line<'a> {
    remaining: &'a mut [u8],
}

impl Write for Line<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let size = text.len().min(self.remaining.len());
        let (output, rest) = core::mem::take(&mut self.remaining).split_at_mut(size);
        output.copy_from_slice(&text.as_bytes()[..size]);
        self.remaining = rest;
        Ok(())
    }
}
