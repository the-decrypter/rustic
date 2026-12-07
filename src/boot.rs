use core::ffi::c_void;
use core::mem::size_of;
use core::ptr::{addr_of_mut, null_mut, read_unaligned};

use crate::framebuffer::{Framebuffer, PixelFormat, Rect};
use crate::memory::{FRAME_COUNT, PAGE_BYTES};

type Status = usize;
type Handle = *mut c_void;
const SUCCESS: Status = 0;
const ERROR: Status = 1 << (usize::BITS - 1);
const INVALID_PARAMETER: Status = ERROR | 2;
const UNSUPPORTED: Status = ERROR | 3;
const MAP_CAPACITY: usize = 256 * 1024;

#[repr(C)]
struct TableHeader {
    signature: u64,
    revision: u32,
    header_size: u32,
    crc32: u32,
    reserved: u32,
}

#[repr(C)]
pub struct SystemTable {
    header: TableHeader,
    firmware_vendor: *const u16,
    firmware_revision: u32,
    console_in_handle: Handle,
    console_in: *mut c_void,
    console_out_handle: Handle,
    console_out: *mut c_void,
    error_handle: Handle,
    error_out: *mut c_void,
    runtime: *mut c_void,
    boot: *const BootServices,
}

#[repr(C)]
struct BootServices {
    header: TableHeader,
    raise_tpl: usize,
    restore_tpl: usize,
    allocate_pages: unsafe extern "efiapi" fn(u32, u32, usize, *mut u64) -> Status,
    free_pages: unsafe extern "efiapi" fn(u64, usize) -> Status,
    get_memory_map:
        unsafe extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> Status,
    before_exit_boot_services: [usize; 21],
    exit_boot_services: unsafe extern "efiapi" fn(Handle, usize) -> Status,
    before_locate_protocol: [usize; 10],
    locate_protocol:
        unsafe extern "efiapi" fn(*const Guid, *mut c_void, *mut *mut c_void) -> Status,
}

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const GOP_GUID: Guid = Guid(
    0x9042a9de,
    0x23dc,
    0x4a38,
    [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a],
);

#[repr(C)]
struct GraphicsOutput {
    query_mode: usize,
    set_mode: usize,
    blt: usize,
    mode: *const GraphicsMode,
}

#[repr(C)]
struct GraphicsMode {
    max_mode: u32,
    mode: u32,
    info: *const ModeInfo,
    info_size: usize,
    framebuffer_base: u64,
    framebuffer_size: usize,
}

#[repr(C)]
struct ModeInfo {
    version: u32,
    width: u32,
    height: u32,
    format: u32,
    pixel_masks: [u32; 4],
    pixels_per_scan_line: u32,
}

#[repr(C)]
pub struct MemoryDescriptor {
    pub kind: u32,
    padding: u32,
    pub physical_start: u64,
    virtual_start: u64,
    pub page_count: u64,
    pub attributes: u64,
}

#[derive(Clone, Copy)]
pub struct MemoryMap {
    storage: *const u8,
    pub size: usize,
    stride: usize,
}

impl MemoryMap {
    pub fn address(self) -> usize {
        self.storage as usize
    }

    pub fn regions(self) -> impl Iterator<Item = MemoryDescriptor> {
        (0..self.size).step_by(self.stride).map(move |offset| {
            // The loader owns this map and validates its length and entry size before handoff.
            unsafe { read_unaligned(self.storage.add(offset).cast::<MemoryDescriptor>()) }
        })
    }
}

#[repr(C, align(16))]
struct AlignedMap([u8; MAP_CAPACITY]);

static mut MEMORY_MAP: AlignedMap = AlignedMap([0; MAP_CAPACITY]);

#[derive(Clone, Copy)]
pub struct BootInfo {
    pub framebuffer: Option<Framebuffer>,
    pub descriptors: usize,
    pub conventional_pages: u64,
    pub frame_pool_base: usize,
    pub memory_map: MemoryMap,
}

unsafe fn graphics(services: &BootServices) -> Option<Framebuffer> {
    let mut interface = null_mut();
    let result = unsafe { (services.locate_protocol)(&GOP_GUID, null_mut(), &mut interface) };
    if result != SUCCESS {
        return None;
    }
    let gop = unsafe { interface.cast::<GraphicsOutput>().as_ref()? };
    let mode = unsafe { gop.mode.as_ref()? };
    if mode.info_size < size_of::<ModeInfo>() {
        return None;
    }
    let info = unsafe { mode.info.as_ref()? };
    let format = match info.format {
        0 => PixelFormat::Rgb,
        1 => PixelFormat::Bgr,
        _ => return None,
    };
    let width = info.width as usize;
    let height = info.height as usize;
    let stride = info.pixels_per_scan_line as usize;
    let byte_count = height.checked_mul(stride)?.checked_mul(4)?;
    if width == 0
        || height == 0
        || stride < width
        || byte_count > mode.framebuffer_size
        || mode.framebuffer_base == 0
        || !mode.framebuffer_base.is_multiple_of(4)
    {
        return None;
    }
    Some(Framebuffer {
        base: mode.framebuffer_base as usize,
        width,
        height,
        stride,
        format,
        clip: Rect::new(0, 0, width, height),
    })
}

pub unsafe fn leave_firmware(image: Handle, system: *mut SystemTable) -> Result<BootInfo, Status> {
    let table = unsafe { system.as_ref() }.ok_or(INVALID_PARAMETER)?;
    let services = unsafe { table.boot.as_ref() }.ok_or(INVALID_PARAMETER)?;
    let framebuffer = unsafe { graphics(services) };
    let mut frame_pool_base = u64::from(u32::MAX);
    // AllocateMaxAddress with EfiLoaderData. The kernel takes ownership of this region.
    let status = unsafe { (services.allocate_pages)(1, 2, FRAME_COUNT, &mut frame_pool_base) };
    if status != SUCCESS {
        return Err(status);
    }
    if frame_pool_base < PAGE_BYTES as u64 || !frame_pool_base.is_multiple_of(PAGE_BYTES as u64) {
        unsafe { (services.free_pages)(frame_pool_base, FRAME_COUNT) };
        return Err(UNSUPPORTED);
    }

    let mut attempted_exit = false;
    let fail = |status, attempted_exit| {
        if attempted_exit {
            crate::machine::log(format_args!("rustic boot: handoff failed {status:#x}\n"));
            crate::machine::halt();
        }
        unsafe { (services.free_pages)(frame_pool_base, FRAME_COUNT) };
        Err(status)
    };
    // After the first ExitBootServices attempt, only memory-map services may be used.
    let storage = addr_of_mut!(MEMORY_MAP).cast::<u8>();
    for _ in 0..4 {
        let mut map_size = MAP_CAPACITY;
        let mut key = 0;
        let mut stride = 0;
        let mut version = 0;
        let status = unsafe {
            (services.get_memory_map)(&mut map_size, storage, &mut key, &mut stride, &mut version)
        };
        if status != SUCCESS {
            return fail(status, attempted_exit);
        }
        if version != 1
            || stride < size_of::<MemoryDescriptor>()
            || map_size > MAP_CAPACITY
            || !map_size.is_multiple_of(stride)
        {
            return fail(UNSUPPORTED, attempted_exit);
        }
        let mut conventional_pages = 0u64;
        for offset in (0..map_size).step_by(stride) {
            let descriptor =
                unsafe { read_unaligned(storage.add(offset).cast::<MemoryDescriptor>()) };
            if descriptor.kind == 7 {
                conventional_pages = conventional_pages.saturating_add(descriptor.page_count);
            }
        }

        attempted_exit = true;
        let status = unsafe { (services.exit_boot_services)(image, key) };
        match status {
            SUCCESS => {
                return Ok(BootInfo {
                    framebuffer,
                    descriptors: map_size / stride,
                    conventional_pages,
                    frame_pool_base: frame_pool_base as usize,
                    memory_map: MemoryMap {
                        storage,
                        size: map_size,
                        stride,
                    },
                });
            }
            INVALID_PARAMETER => continue,
            _ => return fail(status, attempted_exit),
        }
    }
    fail(INVALID_PARAMETER, attempted_exit)
}
