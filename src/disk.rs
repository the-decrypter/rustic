use core::arch::asm;

use crate::machine::{input, out};

pub const SECTOR: usize = 512;
pub const DISK_MAGIC: &[u8; 24] = b"RUSTIC-DATA-IDE-V1\0\0\0\0\0\0";

const DATA: u16 = 0x1f0;
const STATUS: u16 = 0x1f7;
const ALT_STATUS: u16 = 0x3f6;

/// The primary IDE master is used only when sector zero identifies a Rustic data disk.
pub struct Disk;

impl Disk {
    pub fn probe() -> Option<Self> {
        let disk = Self;
        let mut sector = [0; SECTOR];
        (disk.read(0, &mut sector) && &sector[..DISK_MAGIC.len()] == DISK_MAGIC).then_some(disk)
    }

    fn delay() {
        for _ in 0..4 {
            input(ALT_STATUS);
        }
    }

    fn ready(data: bool) -> bool {
        for _ in 0..100_000 {
            let status = input(STATUS);
            if status == 0 || status == 0xff {
                return false;
            }
            if status & 0x80 == 0 {
                if status & 0x21 != 0 {
                    return false;
                }
                if (status & 8 != 0) == data {
                    return true;
                }
            }
            core::hint::spin_loop();
        }
        false
    }

    fn begin(sector: u8, command: u8) -> bool {
        out(DATA + 6, 0xe0);
        Self::delay();
        // The previous command's error bit can persist until the next command starts.
        if !(0..100_000).any(|_| {
            let status = input(STATUS);
            status != 0 && status != 0xff && status & 0x88 == 0
        }) {
            return false;
        }
        out(DATA + 2, 1);
        out(DATA + 3, sector);
        out(DATA + 4, 0);
        out(DATA + 5, 0);
        out(STATUS, command);
        Self::delay();
        Self::ready(true)
    }

    pub fn read(&self, sector: u8, bytes: &mut [u8; SECTOR]) -> bool {
        if !Self::begin(sector, 0x20) {
            return false;
        }
        for chunk in bytes.chunks_exact_mut(2) {
            let word: u16;
            unsafe { asm!("in ax, dx", in("dx") DATA, out("ax") word, options(nomem, nostack)) };
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        Self::delay();
        Self::ready(false)
    }

    pub fn write(&self, sector: u8, bytes: &[u8; SECTOR]) -> bool {
        if sector == 0 || !Self::begin(sector, 0x30) {
            return false;
        }
        for chunk in bytes.chunks_exact(2) {
            let word = u16::from_le_bytes([chunk[0], chunk[1]]);
            unsafe { asm!("out dx, ax", in("dx") DATA, in("ax") word, options(nomem, nostack)) };
        }
        Self::delay();
        Self::ready(false)
    }

    pub fn flush(&self) -> bool {
        out(STATUS, 0xe7);
        Self::delay();
        Self::ready(false)
    }
}
