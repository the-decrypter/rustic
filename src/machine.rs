use core::arch::{asm, naked_asm};
use core::fmt::{self, Write};
use core::mem::size_of;
use core::ptr::addr_of_mut;

const COM1: u16 = 0x3f8;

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Character(u8),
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
}

impl Input {
    pub fn init_mouse(&mut self) -> bool {
        fn command(port: u16, byte: u8) -> bool {
            for _ in 0..16_384 {
                let status = input(0x64);
                if status != 0xff && status & 2 == 0 {
                    out(port, byte);
                    return true;
                }
            }
            false
        }
        fn mouse(byte: u8) -> bool {
            if !command(0x64, 0xd4) || !command(0x60, byte) {
                return false;
            }
            for _ in 0..16_384 {
                let status = input(0x64);
                if status != 0xff && status & 1 != 0 {
                    let response = input(0x60);
                    if status & 0x20 != 0 {
                        return response == 0xfa;
                    }
                }
            }
            false
        }
        command(0x64, 0xa8) && mouse(0xf6) && mouse(0xf4)
    }

    pub fn poll(&mut self) -> Option<Event> {
        let status = input(0x64);
        if status == 0xff || status & 1 == 0 {
            return None;
        }
        let byte = input(0x60);
        if status & 0xc0 != 0 {
            return None;
        }
        if status & 0x20 != 0 {
            self.mouse_packet(byte).map(Event::Pointer)
        } else {
            self.key(byte).map(Event::Key)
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
                0x4b => Key::Left,
                0x4d => Key::Right,
                0x53 => Key::Delete,
                _ => return None,
            });
        }
        Some(match code {
            0x01 => Key::Escape,
            0x0e => Key::Backspace,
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
