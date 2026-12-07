use core::arch::asm;
use core::fmt::{self, Write};
use core::ptr::addr_of_mut;

use crate::boot::BootInfo;
use crate::graphite::{Desktop, HISTORY_LEN, LINE_LEN};
use crate::machine::{self, Key, Keyboard};
use crate::memory::FramePool;

const STACK_LEN: usize = 32 * 1024;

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

    let desktop = info.framebuffer.map(|framebuffer| {
        machine::log(format_args!(
            "graphite: framebuffer {}x{}\n",
            framebuffer.width, framebuffer.height
        ));
        Desktop::new(framebuffer)
    });
    let mut shell = Shell::new(info, frames);
    if let Some(desktop) = &desktop {
        desktop.background(true);
        desktop.terminal(&shell.history, shell.line());
    }
    machine::log(format_args!("rustic kernel: input ready\n> "));

    let mut keyboard = Keyboard::default();
    let mut visible = true;
    loop {
        let key = keyboard.read().or_else(|| match machine::read_serial() {
            Some(b'\r' | b'\n') => Some(Key::Enter),
            Some(8 | 127) => Some(Key::Backspace),
            Some(27) => Some(Key::HideTerminal),
            Some(byte @ 32..=126) => Some(Key::Character(byte)),
            _ => None,
        });
        let Some(key) = key else {
            for _ in 0..1024 {
                core::hint::spin_loop();
            }
            continue;
        };
        let was_visible = visible;
        match key {
            Key::ShowTerminal => visible = true,
            Key::HideTerminal => visible = false,
            _ => shell.handle(key),
        }
        if let Some(desktop) = &desktop {
            if visible != was_visible {
                desktop.background(visible);
            }
            if visible {
                desktop.terminal(&shell.history, shell.line());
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
}

impl Shell {
    fn new(info: BootInfo, frames: FramePool) -> Self {
        let mut shell = Self {
            history: [[0; LINE_LEN]; HISTORY_LEN],
            input: [0; LINE_LEN - 2],
            len: 0,
            info,
            frames,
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
                        self.record(format_args!("help  about  memory  clear"));
                        self.record(format_args!("esc hides  f1 opens"));
                    }
                    "about" => self.record(format_args!("rustic 0.1.0 / x86-64")),
                    "memory" => {
                        let mib = self.info.conventional_pages / 256;
                        let count = self.info.descriptors;
                        let free = self.frames.available();
                        self.record(format_args!("{mib} mib conventional memory"));
                        self.record(format_args!("{count} uefi memory descriptors"));
                        self.record(format_args!("{free} free kernel frames"));
                    }
                    "clear" => self.history.fill([0; LINE_LEN]),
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
