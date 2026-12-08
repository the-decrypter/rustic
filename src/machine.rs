use core::arch::{asm, naked_asm};
use core::fmt::{self, Write};
use core::mem::size_of;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::irq_input;

const COM1: u16 = 0x3f8;
const PIC1: u16 = 0x20;
const PIC2: u16 = 0xa0;
const PIC1_VECTOR: usize = 0x20;
const PIC2_VECTOR: usize = 0x28;
const PIT_DIVISOR: u16 = 11932;
pub const TIMER_HZ: u64 = 100;
static TIMER_TICKS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn out(port: u16, value: u8) {
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack)) }
}

pub(crate) fn input(port: u16) -> u8 {
    let value: u8;
    unsafe { asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack)) };
    value
}

pub fn init_serial() {
    out(COM1 + 1, 0);
    out(COM1 + 3, 0x80);
    out(COM1, 1);
    out(COM1 + 1, 0);
    out(COM1 + 3, 3);
    out(COM1 + 2, 0x07);
    out(COM1 + 4, 0x03);
}

fn serial_byte(byte: u8) {
    // Bound polling so absent serial hardware cannot stall the kernel.
    for _ in 0..16_384 {
        let status = input(COM1 + 5);
        if status == 0xff {
            return;
        }
        if status & 0x20 != 0 {
            out(COM1, byte);
            return;
        }
        core::hint::spin_loop();
    }
}

struct Serial;

impl Write for Serial {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        for byte in value.bytes() {
            if byte == b'\n' {
                serial_byte(b'\r');
            }
            serial_byte(byte);
        }
        Ok(())
    }
}

pub fn log(args: fmt::Arguments<'_>) {
    let _ = Serial.write_fmt(args);
}

pub fn read_serial() -> Option<u8> {
    let status = input(COM1 + 5);
    (status != 0xff && status & 1 != 0).then(|| input(COM1))
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Gate {
    offset_low: u16,
    selector: u16,
    flags: u16,
    offset_middle: u16,
    offset_high: u32,
    reserved: u32,
}

#[repr(C, packed)]
struct IdtPointer {
    limit: u16,
    base: u64,
}

static mut IDT: [Gate; 256] = [Gate {
    offset_low: 0,
    selector: 0,
    flags: 0,
    offset_middle: 0,
    offset_high: 0,
    reserved: 0,
}; 256];

pub fn install_idt() {
    let selector: u16;
    unsafe { asm!("mov {0:x}, cs", out(reg) selector, options(nomem, nostack)) };
    let table = addr_of_mut!(IDT).cast::<Gate>();
    for index in 0..256 {
        let entry = match index {
            0 | 1 | 3..=7 | 9 | 16 | 19 | 20 | 28 => crate::user::user_fault_entry as *const (),
            10..=12 | 17 | 21 | 29 | 30 => crate::user::user_fault_with_error_entry as *const (),
            13 => crate::user::protection_fault_entry as *const (),
            14 => crate::user::page_fault_entry as *const (),
            0x80 => crate::user::syscall_entry as *const (),
            PIC1_VECTOR => timer_entry as *const (),
            0x21 => keyboard_entry as *const (),
            0x2c => pointer_entry as *const (),
            0x27 | 0xff => spurious_entry as *const (),
            0x2f => spurious_slave_entry as *const (),
            _ => exception_entry as *const (),
        } as u64;
        let gate = Gate {
            offset_low: entry as u16,
            selector,
            flags: if index == 0x80 { 0xee00 } else { 0x8e00 },
            offset_middle: (entry >> 16) as u16,
            offset_high: (entry >> 32) as u32,
            reserved: 0,
        };
        unsafe { table.add(index).write(gate) };
    }
    let descriptor = IdtPointer {
        limit: (size_of::<[Gate; 256]>() - 1) as u16,
        base: table as u64,
    };
    unsafe { asm!("lidt [{}]", in(reg) &descriptor, options(readonly, nostack)) };
}

#[unsafe(naked)]
extern "efiapi" fn timer_entry() {
    naked_asm!(
        "push rax",
        "lock inc qword ptr [rip + {ticks}]",
        "mov al, 0x20",
        "out 0x20, al",
        // While running a user task, stop it at the configured tick deadline.
        "test byte ptr [rsp+16], 3", "jz 2f",
        "mov rax, [rip + {ticks}]", "cmp rax, [rip + {deadline}]", "jb 2f",
        "cmp qword ptr [rip + {context}], 0", "je 3f", "pop rax", "jmp {preempt}",
        "3:", "mov eax, {timeout}", "jmp {finish}", "2:",
        "pop rax",
        "iretq",
        ticks = sym TIMER_TICKS, deadline = sym crate::user::DEADLINE,
        timeout = const crate::user::TIMED_OUT, finish = sym crate::user::finish,
        context = sym crate::user::PREEMPT_CONTEXT, preempt = sym crate::user::preempt,
    );
}

// The x86-64 UEFI target disables SSE. Preserve all volatile integer registers
// before calling Rust, and save the pre-alignment RSP in a nonvolatile register.
macro_rules! ps2_handler {
    ($name:ident, $slave:expr) => {
        #[unsafe(naked)]
        extern "efiapi" fn $name() {
            naked_asm!(
                "push rax", "push rcx", "push rdx", "push r8", "push r9", "push r10", "push r11", "push rbx",
                "mov rbx, rsp", "and rsp, -16", "sub rsp, 32", "cld",
                "mov ecx, {slave}", "call {handler}",
                "mov rsp, rbx",
                "pop rbx", "pop r11", "pop r10", "pop r9", "pop r8", "pop rdx", "pop rcx", "pop rax", "iretq",
                slave = const $slave, handler = sym ps2_interrupt,
            );
        }
    };
}

ps2_handler!(keyboard_entry, 0);
ps2_handler!(pointer_entry, 1);

extern "efiapi" fn ps2_interrupt(from_slave: u32) {
    irq_input::capture();
    if from_slave != 0 {
        out(PIC2, 0x20);
    }
    out(PIC1, 0x20);
}

#[unsafe(naked)]
extern "efiapi" fn spurious_entry() {
    naked_asm!("iretq");
}

#[unsafe(naked)]
extern "efiapi" fn spurious_slave_entry() {
    // A spurious slave interrupt still leaves the master's cascade line in service.
    naked_asm!(
        "push rax",
        "mov al, 0x20",
        "out 0x20, al",
        "pop rax",
        "iretq"
    );
}

pub fn ticks() -> u64 {
    TIMER_TICKS.load(Ordering::Relaxed)
}

pub fn start_timer(keyboard_irq: bool, pointer_irq: bool) -> bool {
    // Remap both 8259 PICs away from the architectural exception vectors.
    let pic = |port, value| {
        out(port, value);
        out(0x80, 0);
    };
    pic(PIC1, 0x11);
    pic(PIC2, 0x11);
    pic(PIC1 + 1, PIC1_VECTOR as u8);
    pic(PIC2 + 1, PIC2_VECTOR as u8);
    pic(PIC1 + 1, 4);
    pic(PIC2 + 1, 2);
    pic(PIC1 + 1, 1);
    pic(PIC2 + 1, 1);
    pic(PIC1 + 1, 0xff);
    pic(PIC2 + 1, 0xff);

    // Program PIT channel zero in periodic rate-generator mode.
    out(0x43, 0x34);
    let [low, high] = PIT_DIVISOR.to_le_bytes();
    out(0x40, low);
    out(0x40, high);
    let mut primary_mask = 0xfe;
    if keyboard_irq {
        primary_mask &= !0x02;
    }
    if pointer_irq {
        primary_mask &= !0x04;
        pic(PIC2 + 1, 0xef);
    }
    pic(PIC1 + 1, primary_mask);
    unsafe { asm!("sti", options(nomem, nostack)) };

    // A bounded check avoids halting forever if the platform lacks legacy IRQ routing.
    let initial = ticks();
    let start = unsafe { core::arch::x86_64::_rdtsc() };
    while unsafe { core::arch::x86_64::_rdtsc() }.wrapping_sub(start) < 500_000_000 {
        if ticks().wrapping_sub(initial) >= 2 {
            return true;
        }
        core::hint::spin_loop();
    }
    unsafe { asm!("cli", options(nomem, nostack)) };
    pic(PIC1 + 1, 0xff);
    pic(PIC2 + 1, 0xff);
    false
}

pub fn idle(timer_online: bool, input_irq: bool) {
    if if input_irq {
        irq_input::queued()
    } else {
        irq_input::pending()
    } {
        return;
    }
    if timer_online {
        unsafe { asm!("hlt", options(nomem, nostack)) };
    } else {
        for _ in 0..1024 {
            core::hint::spin_loop();
        }
    }
}

#[unsafe(naked)]
pub(crate) extern "efiapi" fn exception_entry() -> ! {
    naked_asm!("cld", "and rsp, -16", "sub rsp, 32", "call {}", "ud2", sym fatal_exception);
}

extern "efiapi" fn fatal_exception() -> ! {
    log(format_args!("rustic kernel: fatal CPU exception\n"));
    halt()
}

pub fn halt() -> ! {
    unsafe { asm!("cli", "2: hlt", "jmp 2b", options(noreturn)) }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Character(u8),
    Tab,
    Control(u8),
    Enter,
    Backspace,
    ShowTerminal,
    ShowFiles,
    Cycle,
    Close,
    Maximize,
    NewFolder,
    Rename,
    Escape,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    DocumentHome,
    DocumentEnd,
    Left,
    Right,
    Delete,
}

pub struct Motion {
    pub x: i32,
    pub y: i32,
    pub left: bool,
}
pub enum Event {
    Key(Key),
    Pointer(Motion),
}

#[derive(Default)]
pub struct Input {
    extended: bool,
    shift: u8,
    control: u8,
    packet: [u8; 3],
    packet_len: usize,
    pub interrupt_driven: bool,
    dropped: usize,
}

impl Input {
    pub fn init_mouse(&mut self) -> bool {
        fn mouse(byte: u8) -> bool {
            if !irq_input::send(0x64, 0xd4) || !irq_input::send(0x60, byte) {
                return false;
            }
            for _ in 0..16_384 {
                if let Some(sample) = irq_input::read_controller() {
                    if sample.auxiliary {
                        return sample.byte == 0xfa;
                    }
                }
            }
            false
        }
        irq_input::send(0x64, 0xa8) && mouse(0xf6) && mouse(0xf4)
    }

    pub fn poll(&mut self) -> Option<Event> {
        if self.interrupt_driven {
            let dropped = irq_input::stats().2;
            if dropped != self.dropped {
                self.dropped = dropped;
                self.extended = false;
                self.shift = 0;
                self.control = 0;
                self.packet_len = 0;
            }
        }
        loop {
            let sample = if self.interrupt_driven {
                irq_input::take()
            } else {
                irq_input::read_controller()
            }?;
            let event = if sample.auxiliary {
                self.mouse_packet(sample.byte).map(Event::Pointer)
            } else {
                self.key(sample.byte).map(Event::Key)
            };
            if event.is_some() {
                return event;
            }
        }
    }

    fn mouse_packet(&mut self, byte: u8) -> Option<Motion> {
        if self.packet_len == 0 && byte & 8 == 0 {
            return None;
        }
        self.packet[self.packet_len] = byte;
        self.packet_len += 1;
        if self.packet_len < 3 {
            return None;
        }
        self.packet_len = 0;
        let [flags, x, y] = self.packet;
        let axis = |byte, sign, overflow| {
            if flags & overflow != 0 {
                return if flags & sign == 0 { 255 } else { -255 };
            }
            i32::from(byte) - if flags & sign != 0 { 256 } else { 0 }
        };
        Some(Motion {
            x: axis(x, 0x10, 0x40),
            y: -axis(y, 0x20, 0x80),
            left: flags & 1 != 0,
        })
    }

    fn key(&mut self, scan: u8) -> Option<Key> {
        if scan == 0xe0 {
            self.extended = true;
            return None;
        }
        let extended = core::mem::take(&mut self.extended);
        let code = scan & 0x7f;
        let is_down = scan & 0x80 == 0;
        if code == 0x1d {
            let mask = if extended { 2 } else { 1 };
            if is_down {
                self.control |= mask;
            } else {
                self.control &= !mask;
            }
            return None;
        }
        if !extended && matches!(code, 0x2a | 0x36) {
            let mask = if code == 0x2a { 1 } else { 2 };
            if is_down {
                self.shift |= mask;
            } else {
                self.shift &= !mask;
            }
            return None;
        }
        if !is_down {
            return None;
        }
        if extended {
            return Some(match code {
                0x1c => Key::Enter,
                0x48 => Key::Up,
                0x50 => Key::Down,
                0x49 => Key::PageUp,
                0x51 => Key::PageDown,
                0x47 if self.control != 0 => Key::DocumentHome,
                0x4f if self.control != 0 => Key::DocumentEnd,
                0x47 => Key::Home,
                0x4f => Key::End,
                0x4b => Key::Left,
                0x4d => Key::Right,
                0x53 => Key::Delete,
                _ => return None,
            });
        }
        Some(match code {
            0x01 => Key::Escape,
            0x0e => Key::Backspace,
            0x0f => Key::Tab,
            0x1c => Key::Enter,
            0x3b => Key::ShowTerminal,
            0x3c => Key::ShowFiles,
            0x3d => Key::Cycle,
            0x3e => Key::Close,
            0x3f => Key::Maximize,
            0x40 => Key::NewFolder,
            0x41 => Key::Rename,
            _ => {
                let base = match code {
                    0x02..=0x0d => b"1234567890-="[(code - 2) as usize],
                    0x10..=0x1b => b"qwertyuiop[]"[(code - 0x10) as usize],
                    0x1e..=0x29 => b"asdfghjkl;'`"[(code - 0x1e) as usize],
                    0x2b..=0x35 => b"\\zxcvbnm,./"[(code - 0x2b) as usize],
                    0x39 => b' ',
                    _ => return None,
                };
                if self.control != 0 {
                    return Some(Key::Control(base));
                }
                let byte = if self.shift == 0 {
                    base
                } else if base.is_ascii_lowercase() {
                    base.to_ascii_uppercase()
                } else {
                    let normal = b"1234567890-=[]\\;'`,./";
                    let shifted = b"!@#$%^&*()_+{}|:\"~<>?";
                    normal
                        .iter()
                        .position(|&b| b == base)
                        .map_or(base, |i| shifted[i])
                };
                Key::Character(byte)
            }
        })
    }
}
