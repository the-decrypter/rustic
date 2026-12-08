#![no_main]
#![no_std]

mod boot;
mod browser;
mod calculator;
mod disk;
mod elf;
mod files;
mod framebuffer;
mod graphite;
mod irq_input;
mod kernel;
mod machine;
mod memory;
mod paging;
mod saba_text;
mod scheduler;
mod storage;
mod user;
mod user_files;
mod windows;

use core::ffi::c_void;
use core::panic::PanicInfo;

#[unsafe(no_mangle)]
extern "efiapi" fn efi_main(image: *mut c_void, system: *mut boot::SystemTable) -> usize {
    machine::init_serial();
    machine::log(format_args!("rustic boot: starting\n"));
    // The entry point's arguments and tables are supplied by x86-64 UEFI.
    match unsafe { boot::leave_firmware(image, system) } {
        Ok(info) => kernel::enter(info),
        Err(status) => {
            machine::log(format_args!("rustic boot: firmware error {status:#x}\n"));
            status
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    machine::log(format_args!("rustic kernel: panic: {info}\n"));
    machine::halt()
}
