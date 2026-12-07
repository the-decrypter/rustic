use core::arch::{asm, naked_asm};
use core::fmt::{self, Write};
use core::mem::size_of;
use core::ptr::addr_of_mut;

const COM1: u16 = 0x3f8;

fn out(port: u16, value: u8) {
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack)) }
}

fn input(port: u16) -> u8 {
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
    let handler = exception_entry as *const () as u64;
    let gate = Gate {
        offset_low: handler as u16,
        selector,
        flags: 0x8e00,
        offset_middle: (handler >> 16) as u16,
        offset_high: (handler >> 32) as u32,
        reserved: 0,
    };
    let table = addr_of_mut!(IDT).cast::<Gate>();
    for index in 0..256 {
        unsafe { table.add(index).write(gate) };
    }
    let descriptor = IdtPointer {
        limit: (size_of::<[Gate; 256]>() - 1) as u16,
        base: table as u64,
    };
    unsafe { asm!("lidt [{}]", in(reg) &descriptor, options(readonly, nostack)) };
}

#[unsafe(naked)]
extern "efiapi" fn exception_entry() -> ! {
    naked_asm!("cld", "and rsp, -16", "sub rsp, 32", "call {}", "ud2", sym fatal_exception);
}

extern "efiapi" fn fatal_exception() -> ! {
    log(format_args!("rustic kernel: fatal CPU exception\n"));
    halt()
}

pub fn halt() -> ! {
    unsafe { asm!("cli", "2: hlt", "jmp 2b", options(noreturn)) }
}

pub enum Key {
    Character(u8),
    Enter,
    Backspace,
    ShowTerminal,
    HideTerminal,
}

#[derive(Default)]
pub struct Keyboard {
    extended: bool,
}

impl Keyboard {
    pub fn read(&mut self) -> Option<Key> {
        let status = input(0x64);
        if status == 0xff || status & 1 == 0 {
            return None;
        }
        let scan = input(0x60);
        if status & 0xe0 != 0 {
            return None;
        }
        if scan == 0xe0 {
            self.extended = true;
            return None;
        }
        if core::mem::take(&mut self.extended) {
            return None;
        }
        Some(match scan {
            0x01 => Key::HideTerminal,
            0x0e => Key::Backspace,
            0x1c => Key::Enter,
            0x39 => Key::Character(b' '),
            0x3b => Key::ShowTerminal,
            0x02..=0x0b => Key::Character(b"1234567890"[(scan - 0x02) as usize]),
            0x10..=0x19 => Key::Character(b"qwertyuiop"[(scan - 0x10) as usize]),
            0x1e..=0x26 => Key::Character(b"asdfghjkl"[(scan - 0x1e) as usize]),
            0x2c..=0x32 => Key::Character(b"zxcvbnm"[(scan - 0x2c) as usize]),
            _ => return None,
        })
    }
}
