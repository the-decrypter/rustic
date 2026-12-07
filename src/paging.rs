use core::arch::asm;
use core::mem::size_of;
use core::ops::Range;
use core::ptr::addr_of_mut;

use crate::boot::BootInfo;
use crate::memory::{FRAME_COUNT, PAGE_BYTES};

const ROWS: usize = 512;
const LARGE: usize = PAGE_BYTES * ROWS;
const GIB: usize = LARGE * ROWS;
const LIMIT: usize = 4 * GIB;
const SMALL_TABLES: usize = 96;
const PRESENT: u64 = 1;
const WRITABLE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const NO_EXECUTE: u64 = 1 << 63;
const UNCACHED: u64 = (1 << 3) | (1 << 4);
const LARGE_PAGE: u64 = 1 << 7;
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;
const PGE: usize = 1 << 7;
const LA57: usize = 1 << 12;
const EFER: u32 = 0xc000_0080;
const EFER_NXE: u32 = 1 << 11;
const USER_PML4_SLOT: usize = 2;
pub const USER_CODE: usize = USER_PML4_SLOT << 39;
pub const USER_DATA: usize = USER_CODE + PAGE_BYTES;
pub const USER_STACK_TOP: usize = USER_CODE + 4 * PAGE_BYTES;

#[repr(C, align(4096))]
struct Table([u64; ROWS]);

impl Table {
    const EMPTY: Self = Self([0; ROWS]);
}

#[repr(C)]
struct Tables {
    root: Table,
    pdpt: Table,
    directories: [Table; 4],
    small: [Table; SMALL_TABLES],
    user_pdpt: Table,
    user_directory: Table,
    user_pages: Table,
    user_code: Table,
    user_data: Table,
    user_stack: Table,
}

static mut TABLES: Tables = Tables {
    root: Table::EMPTY,
    pdpt: Table::EMPTY,
    directories: [const { Table::EMPTY }; 4],
    small: [const { Table::EMPTY }; SMALL_TABLES],
    user_pdpt: Table::EMPTY,
    user_directory: Table::EMPTY,
    user_pages: Table::EMPTY,
    user_code: Table::EMPTY,
    user_data: Table::EMPTY,
    user_stack: Table::EMPTY,
};

fn try_enable_nx() -> bool {
    let maximum = core::arch::x86_64::__cpuid(0x8000_0000).eax;
    if maximum < 0x8000_0001 || core::arch::x86_64::__cpuid(0x8000_0001).edx & (1 << 20) == 0 {
        return false;
    }
    let (mut low, high): (u32, u32);
    unsafe {
        asm!("rdmsr", in("ecx") EFER, out("eax") low, out("edx") high, options(nostack, nomem));
        low |= EFER_NXE;
        asm!("wrmsr", in("ecx") EFER, in("eax") low, in("edx") high, options(nostack, nomem));
    }
    true
}

fn map_user_program(tables: &mut Tables) -> bool {
    let image = crate::user::image();
    if image.is_empty() || image.len() > PAGE_BYTES || !try_enable_nx() {
        return false;
    }
    let parent = PRESENT | WRITABLE | USER;
    tables.root.0[USER_PML4_SLOT] = addr_of_mut!(tables.user_pdpt) as u64 | parent;
    tables.user_pdpt.0[0] = addr_of_mut!(tables.user_directory) as u64 | parent;
    tables.user_directory.0[0] = addr_of_mut!(tables.user_pages) as u64 | parent;
    let code = addr_of_mut!(tables.user_code).cast::<u8>();
    unsafe { core::ptr::copy_nonoverlapping(image.as_ptr(), code, image.len()) };
    tables.user_pages.0[0] = code as u64 | PRESENT | USER;
    tables.user_pages.0[1] =
        addr_of_mut!(tables.user_data) as u64 | PRESENT | USER | WRITABLE | NO_EXECUTE;
    tables.user_pages.0[3] =
        addr_of_mut!(tables.user_stack) as u64 | PRESENT | USER | WRITABLE | NO_EXECUTE;
    true
}

pub fn reset_user_stack() {
    let stack = unsafe { addr_of_mut!(TABLES.user_stack).cast::<u8>() };
    unsafe { core::ptr::write_bytes(stack, 0, PAGE_BYTES) };
}

pub fn restore_user_stack(bytes: &[u8; PAGE_BYTES]) {
    let stack = unsafe { addr_of_mut!(TABLES.user_stack).cast::<u8>() };
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), stack, PAGE_BYTES) };
}

pub fn save_user_memory(data: &mut [u8; PAGE_BYTES], stack: &mut [u8; PAGE_BYTES]) {
    unsafe {
        core::ptr::copy_nonoverlapping(
            addr_of_mut!(TABLES.user_data).cast::<u8>(),
            data.as_mut_ptr(),
            PAGE_BYTES,
        );
        core::ptr::copy_nonoverlapping(
            addr_of_mut!(TABLES.user_stack).cast::<u8>(),
            stack.as_mut_ptr(),
            PAGE_BYTES,
        );
    }
}

pub fn install_user_image(code: &[u8], data: &[u8]) {
    assert!(!code.is_empty() && code.len() <= PAGE_BYTES && data.len() <= PAGE_BYTES);
    for (source, backing) in [
        (code, unsafe { addr_of_mut!(TABLES.user_code).cast::<u8>() }),
        (data, unsafe { addr_of_mut!(TABLES.user_data).cast::<u8>() }),
    ] {
        unsafe {
            core::ptr::copy_nonoverlapping(source.as_ptr(), backing, source.len());
            backing
                .add(source.len())
                .write_bytes(0, PAGE_BYTES - source.len());
        }
    }
}

fn user_backing(address: usize, count: usize, write: bool) -> Option<*mut u8> {
    let end = address.checked_add(count)?;
    for (start, backing, writable) in [
        (
            USER_CODE,
            unsafe { addr_of_mut!(TABLES.user_code).cast::<u8>() },
            false,
        ),
        (
            USER_DATA,
            unsafe { addr_of_mut!(TABLES.user_data).cast::<u8>() },
            true,
        ),
        (
            USER_STACK_TOP - PAGE_BYTES,
            unsafe { addr_of_mut!(TABLES.user_stack).cast::<u8>() },
            true,
        ),
    ] {
        if address >= start && end <= start + PAGE_BYTES && (!write || writable) {
            return Some(unsafe { backing.add(address - start) });
        }
    }
    None
}

pub fn copy_user_bytes(address: usize, destination: &mut [u8]) -> bool {
    let Some(backing) = user_backing(address, destination.len(), false) else {
        return false;
    };
    // Read the supervisor mapping of a validated user buffer. This works even
    // with supervisor access prevention enabled on the user mappings themselves.
    unsafe { core::ptr::copy_nonoverlapping(backing, destination.as_mut_ptr(), destination.len()) };
    true
}

pub fn write_user_bytes(address: usize, bytes: &[u8]) -> bool {
    let Some(backing) = user_backing(address, bytes.len(), true) else {
        return false;
    };
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), backing, bytes.len()) };
    true
}

struct Map<'a> {
    tables: &'a mut Tables,
    used: usize,
}

impl Map<'_> {
    fn map(&mut self, range: Range<usize>, device: bool) -> Result<(), &'static str> {
        let mut at = range.start.max(PAGE_BYTES);
        let end = range.end.min(LIMIT);
        let flags = PRESENT | WRITABLE | if device { UNCACHED } else { 0 };
        while at < end {
            let dir = &mut self.tables.directories[at / GIB].0[(at % GIB) / LARGE];
            if at.is_multiple_of(LARGE)
                && end - at >= LARGE
                && (*dir == 0 || *dir & LARGE_PAGE != 0)
            {
                *dir = at as u64 | flags | LARGE_PAGE;
                at += LARGE;
                continue;
            }

            if *dir == 0 || *dir & LARGE_PAGE != 0 {
                let table = self
                    .tables
                    .small
                    .get_mut(self.used)
                    .ok_or("bootstrap table pool exhausted")?;
                self.used += 1;
                if *dir & LARGE_PAGE != 0 {
                    let base = *dir & ADDRESS;
                    let inherited = *dir & (PRESENT | WRITABLE | UNCACHED);
                    for (index, entry) in table.0.iter_mut().enumerate() {
                        *entry = (base + (index * PAGE_BYTES) as u64) | inherited;
                    }
                }
                *dir = table as *mut Table as u64 | PRESENT | WRITABLE;
            }

            // These addresses refer only to tables allocated above from the static pool.
            let table = unsafe { &mut *((*dir & ADDRESS) as *mut Table) };
            let page_limit = (at / LARGE + 1) * LARGE;
            while at < end.min(page_limit) {
                table.0[(at % LARGE) / PAGE_BYTES] = at as u64 | flags;
                at += PAGE_BYTES;
            }
        }
        Ok(())
    }

    fn covers(&self, start: usize, len: usize) -> bool {
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        if start < PAGE_BYTES || end > LIMIT {
            return false;
        }
        (start..end)
            .step_by(PAGE_BYTES)
            .chain(end.checked_sub(1))
            .all(|at| {
                let dir = self.tables.directories[at / GIB].0[(at % GIB) / LARGE];
                if dir & PRESENT == 0 {
                    return false;
                }
                if dir & LARGE_PAGE != 0 {
                    return true;
                }
                let table = unsafe { &*((dir & ADDRESS) as *const Table) };
                table.0[(at % LARGE) / PAGE_BYTES] & PRESENT != 0
            })
    }
}

#[repr(C, packed)]
struct DescriptorRegister {
    limit: u16,
    base: u64,
}

/// Switch once during boot, with hardware interrupts disabled and before using
/// the allocator. Keep the required boot and device mappings identity-mapped.
pub fn activate(info: BootInfo, stack: Range<usize>, entry: usize) -> Result<bool, &'static str> {
    let cr4: usize;
    unsafe { asm!("mov {}, cr4", out(reg) cr4, options(nostack, nomem, preserves_flags)) };
    if cr4 & LA57 != 0 {
        return Err("firmware uses five-level paging");
    }

    let base = addr_of_mut!(TABLES);
    if base as usize + size_of::<Tables>() > LIMIT {
        return Err("kernel tables above bootstrap limit");
    }
    let tables = unsafe { &mut *base };
    tables.root.0[0] = addr_of_mut!(tables.pdpt) as u64 | PRESENT | WRITABLE;
    for (index, directory) in tables.directories.iter_mut().enumerate() {
        tables.pdpt.0[index] = directory as *mut Table as u64 | PRESENT | WRITABLE;
    }
    let mut map = Map { tables, used: 0 };
    for region in info.memory_map.regions() {
        // Loader, runtime, boot-services, conventional, ACPI, and persistent RAM.
        if !matches!(region.kind, 1..=7 | 9 | 10 | 14) {
            continue;
        }
        let start = region.physical_start as usize;
        if !start.is_multiple_of(PAGE_BYTES) {
            return Err("unaligned firmware memory range");
        }
        let end = start.saturating_add((region.page_count as usize).saturating_mul(PAGE_BYTES));
        let device = region.attributes & 0xf == 1;
        map.map(start..end, device)?;
    }

    if let Some(fb) = info.framebuffer {
        let end = fb
            .base
            .checked_add(fb.stride * fb.height * 4)
            .ok_or("framebuffer address overflow")?;
        if end > LIMIT {
            return Err("framebuffer above bootstrap limit");
        }
        map.map(
            fb.base & !(PAGE_BYTES - 1)..end.next_multiple_of(PAGE_BYTES),
            true,
        )?;
    }

    let mut gdt = DescriptorRegister { limit: 0, base: 0 };
    let mut idt = DescriptorRegister { limit: 0, base: 0 };
    unsafe {
        asm!("sgdt [{}]", in(reg) &mut gdt, options(nostack, preserves_flags));
        asm!("sidt [{}]", in(reg) &mut idt, options(nostack, preserves_flags));
    }
    let gdt_start = gdt.base as usize;
    let gdt_size = usize::from(gdt.limit) + 1;
    let gdt_end = gdt_start
        .checked_add(gdt_size)
        .ok_or("GDT address overflow")?;
    if gdt_start < PAGE_BYTES || gdt_end > LIMIT {
        return Err("active GDT outside the low memory map");
    }
    // Some firmware places its active GDT in reserved pages absent from the RAM map.
    if !map.covers(gdt_start, gdt_size) {
        map.map(
            gdt_start & !(PAGE_BYTES - 1)..gdt_end.next_multiple_of(PAGE_BYTES),
            false,
        )?;
    }
    for (address, size, error) in [
        (entry, 1, "kernel entry outside the low memory map"),
        (
            activate as *const () as usize,
            1,
            "paging routine outside the low memory map",
        ),
        (
            stack.start,
            stack.len(),
            "kernel stack outside the low memory map",
        ),
        (
            base as usize,
            size_of::<Tables>(),
            "kernel page tables outside the low memory map",
        ),
        (
            info.memory_map.address(),
            info.memory_map.size,
            "firmware map buffer outside the low memory map",
        ),
        (
            info.frame_pool_base,
            FRAME_COUNT * PAGE_BYTES,
            "frame pool outside the low memory map",
        ),
        (
            idt.base as usize,
            usize::from(idt.limit) + 1,
            "kernel IDT outside the low memory map",
        ),
    ] {
        if !map.covers(address, size) {
            return Err(error);
        }
    }

    let user_ready = map_user_program(map.tables);
    let root = base as usize;
    // Changing CR4.PGE flushes global firmware entries before the new CR3 takes over.
    let no_global = cr4 & !PGE;
    let actual: usize;
    unsafe {
        asm!("mov cr4, {no_global}", "mov cr3, {root}", "mov cr4, {cr4}", "mov {actual}, cr3",
             no_global = in(reg) no_global, root = in(reg) root, cr4 = in(reg) cr4,
             actual = lateout(reg) actual, options(nostack, preserves_flags));
    }
    assert_eq!(actual & (ADDRESS as usize), root);
    Ok(user_ready)
}
