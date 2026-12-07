use core::arch::asm;

use crate::machine::{input, out};

pub const SECTOR: usize = 512;
const LEGACY_MAGIC: &[u8; 24] = b"RUSTIC-DATA-IDE-V1\0\0\0\0\0\0";
const LARGE_FILE_MAGIC: &[u8; 24] = b"RUSTIC-DATA-IDE-V2\0\0\0\0\0\0";

const DATA: u16 = 0x1f0;
const STATUS: u16 = 0x1f7;
const ALT_STATUS: u16 = 0x3f6;
const LBA28_SECTORS: u32 = 1 << 28;

/// The primary IDE master is used only when sector zero identifies a Rustic data disk.
pub struct Disk {
    sectors: u32,
    format: DiskFormat,
}

#[derive(Clone, Copy)]
pub enum DiskFormat {
    Legacy,
    LargeFiles,
}

impl Disk {
    pub fn probe() -> Option<Self> {
        let mut disk = Self {
            sectors: Self::identify()?,
            format: DiskFormat::Legacy,
        };
        let mut sector = [0; SECTOR];
        if !disk.read(0, &mut sector) {
            return None;
        }
        disk.format = match &sector[..LEGACY_MAGIC.len()] {
            magic if magic == LEGACY_MAGIC => DiskFormat::Legacy,
            magic if magic == LARGE_FILE_MAGIC => DiskFormat::LargeFiles,
            _ => return None,
        };
        Some(disk)
    }

    pub fn format(&self) -> DiskFormat {
        self.format
    }

    pub fn capacity(&self) -> u32 {
        self.sectors
    }

    fn identify() -> Option<u32> {
        out(DATA + 6, 0xa0);
        Self::delay();
        if !Self::idle() {
            return None;
        }
        for register in 2..=5 {
            out(DATA + register, 0);
        }
        out(STATUS, 0xec);
        Self::delay();
        if !Self::ready(true) {
            return None;
        }
        let mut identity = [0; SECTOR];
        Self::read_sector_bytes(&mut identity);
        Self::delay();
        let features = u16::from_le_bytes([identity[98], identity[99]]);
        let sectors = u32::from_le_bytes(identity[120..124].try_into().ok()?);
        (Self::ready(false) && features & (1 << 9) != 0 && sectors != 0)
            .then_some(sectors.min(LBA28_SECTORS))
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

    fn idle() -> bool {
        // The previous command's error bit can persist until the next command starts.
        (0..100_000).any(|_| {
            let status = input(STATUS);
            status != 0 && status != 0xff && status & 0x88 == 0
        })
    }

    fn begin(&self, sector: u32, command: u8) -> bool {
        if sector >= self.sectors {
            return false;
        }
        out(DATA + 6, 0xe0 | (sector >> 24) as u8);
        Self::delay();
        if !Self::idle() {
            return false;
        }
        let address = sector.to_le_bytes();
        out(DATA + 2, 1);
        out(DATA + 3, address[0]);
        out(DATA + 4, address[1]);
        out(DATA + 5, address[2]);
        out(STATUS, command);
        Self::delay();
        Self::ready(true)
    }

    fn read_sector_bytes(bytes: &mut [u8; SECTOR]) {
        for chunk in bytes.chunks_exact_mut(2) {
            let word: u16;
            unsafe { asm!("in ax, dx", in("dx") DATA, out("ax") word, options(nomem, nostack)) };
            chunk.copy_from_slice(&word.to_le_bytes());
        }
    }

    pub fn read(&self, sector: u32, bytes: &mut [u8; SECTOR]) -> bool {
        if !self.begin(sector, 0x20) {
            return false;
        }
        Self::read_sector_bytes(bytes);
        Self::delay();
        Self::ready(false)
    }

    pub fn write(&self, sector: u32, bytes: &[u8; SECTOR]) -> bool {
        if sector == 0 || !self.begin(sector, 0x30) {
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
