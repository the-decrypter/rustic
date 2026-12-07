use core::arch::{asm, global_asm, naked_asm};
use core::mem::size_of;
use core::ptr::{addr_of, addr_of_mut};

use crate::paging::{USER_CODE, USER_STACK_TOP};

const KERNEL_CODE: u16 = 0x08;
const KERNEL_DATA: u16 = 0x10;
const USER_DATA: u16 = 0x1b;
const USER_CS: u16 = 0x23;
const TSS_SELECTOR: u16 = 0x28;
const IRQ_STACK_BYTES: usize = 32 * 1024;
pub const PAGE_FAULT: usize = 0x100;

#[repr(C, packed)]
struct TaskState {
    reserved0: u32,
    rsp: [u64; 3],
    reserved1: u64,
    ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    iomap_base: u16,
}

#[repr(C, packed)]
struct GdtPtr {
    limit: u16,
    address: u64,
}

#[repr(align(16))]
struct PrivilegeStack([u8; IRQ_STACK_BYTES]);

static mut GDT: [u64; 7] = [
    0,
    0x00af9a000000ffff,
    0x00cf92000000ffff,
    0x00cff2000000ffff,
    0x00affa000000ffff,
    0,
    0,
];
static mut TSS: TaskState = TaskState {
    reserved0: 0,
    rsp: [0; 3],
    reserved1: 0,
    ist: [0; 7],
    reserved2: 0,
    reserved3: 0,
    iomap_base: size_of::<TaskState>() as u16,
};
static mut INTERRUPT_STACK: PrivilegeStack = PrivilegeStack([0; IRQ_STACK_BYTES]);
static mut SAVED_KERNEL_STACK: usize = 0;
static KERNEL_SENTINEL: u64 = 0x0072_7573_7469_6300;

pub fn install_segments() {
    let stack_top = unsafe {
        addr_of_mut!(INTERRUPT_STACK.0)
            .cast::<u8>()
            .add(IRQ_STACK_BYTES)
    } as u64;
    let tss = addr_of_mut!(TSS) as u64;
    let limit = (size_of::<TaskState>() - 1) as u64;
    let low = limit | ((tss & 0x00ff_ffff) << 16) | (0x89 << 40) | ((tss & 0xff00_0000) << 32);
    let table = addr_of_mut!(GDT).cast::<u64>();
    unsafe {
        addr_of_mut!(TSS.rsp)
            .cast::<u64>()
            .write_unaligned(stack_top);
        table.add(5).write(low);
        table.add(6).write(tss >> 32);
    }
    let descriptor = GdtPtr {
        limit: (size_of::<[u64; 7]>() - 1) as u16,
        address: table as u64,
    };
    unsafe {
        asm!(
            "lgdt [{gdt}]", "push {code}", "lea rax, [rip + 2f]", "push rax", "retfq", "2:",
            "mov ax, {data}", "mov ss, ax", "mov ds, ax", "mov es, ax",
            "mov ax, {task}", "ltr ax",
            gdt = in(reg) &descriptor, code = const KERNEL_CODE, data = const KERNEL_DATA,
            task = const TSS_SELECTOR, out("rax") _, options(preserves_flags),
        );
    }
}

global_asm!(
    ".section .text$rustic_user,\"xr\"",
    ".globl rustic_user_start",
    ".globl rustic_user_guard",
    ".globl rustic_user_end",
    "rustic_user_start:",
    "xor ecx, ecx",
    "mov edx, 6",
    "2:",
    "mov eax, edx",
    "imul eax, edx",
    "add ecx, eax",
    "dec edx",
    "jnz 2b",
    "mov eax, 1",
    "int 0x80",
    "ud2",
    "rustic_user_guard:",
    "mov rcx, qword ptr [r8]",
    "mov eax, 1",
    "int 0x80",
    "ud2",
    "rustic_user_end:",
    ".text",
);

unsafe extern "C" {
    static rustic_user_start: u8;
    static rustic_user_guard: u8;
    static rustic_user_end: u8;
}

pub fn image() -> &'static [u8] {
    let entry = addr_of!(rustic_user_start);
    let size = addr_of!(rustic_user_end) as usize - entry as usize;
    unsafe { core::slice::from_raw_parts(entry, size) }
}

pub fn run(guard: bool) -> usize {
    let (offset, probe) = if guard {
        (
            addr_of!(rustic_user_guard) as usize - addr_of!(rustic_user_start) as usize,
            addr_of!(KERNEL_SENTINEL) as usize,
        )
    } else {
        (0, 0)
    };
    crate::paging::reset_user_stack();
    unsafe { enter(USER_CODE + offset, USER_STACK_TOP, probe) }
}

#[unsafe(naked)]
unsafe extern "efiapi" fn enter(_entry: usize, _stack: usize, _probe: usize) -> usize {
    naked_asm!(
        "push rbx", "push rbp", "push rsi", "push rdi", "push r12", "push r13", "push r14", "push r15",
        "pushfq", "cli", "mov [rip + {saved}], rsp", "mov rax, [rsp]", "and eax, 0x202", "or eax, 2",
        "push {user_data}", "push rdx", "push rax", "push {user_code}", "push rcx",
        "xor eax, eax", "xor ebx, ebx", "xor ecx, ecx", "xor edx, edx", "xor esi, esi", "xor edi, edi",
        "xor ebp, ebp", "xor r9d, r9d", "xor r10d, r10d", "xor r11d, r11d", "xor r12d, r12d",
        "xor r13d, r13d", "xor r14d, r14d", "xor r15d, r15d", "iretq",
        saved = sym SAVED_KERNEL_STACK, user_data = const USER_DATA, user_code = const USER_CS,
    );
}

#[unsafe(naked)]
pub(crate) extern "efiapi" fn syscall_entry() {
    naked_asm!(
        "test byte ptr [rsp+8], 3", "jz {fatal}",
        "cmp eax, 1", "jne 2f", "movzx eax, cl", "jmp {finish}",
        "2:", "mov eax, 0x300", "jmp {finish}",
        finish = sym finish, fatal = sym crate::machine::exception_entry,
    );
}

#[unsafe(naked)]
pub(crate) extern "efiapi" fn page_fault_entry() {
    naked_asm!(
        "test byte ptr [rsp+16], 3", "jz {fatal}",
        "mov eax, dword ptr [rsp]", "and eax, 0xff", "or eax, {fault}", "jmp {finish}",
        fault = const PAGE_FAULT, finish = sym finish, fatal = sym crate::machine::exception_entry,
    );
}

#[unsafe(naked)]
pub(crate) extern "efiapi" fn protection_fault_entry() {
    naked_asm!(
        "test byte ptr [rsp+16], 3", "jz {fatal}", "mov eax, 0x200", "jmp {finish}",
        finish = sym finish, fatal = sym crate::machine::exception_entry,
    );
}

#[unsafe(naked)]
extern "efiapi" fn finish() {
    naked_asm!(
        "mov rdx, [rip + {saved}]", "test rdx, rdx", "jz {fatal}", "mov rsp, rdx",
        "mov qword ptr [rip + {saved}], 0", "mov dx, {data}", "mov ss, dx", "mov ds, dx", "mov es, dx",
        "popfq", "pop r15", "pop r14", "pop r13", "pop r12", "pop rdi", "pop rsi", "pop rbp", "pop rbx", "ret",
        saved = sym SAVED_KERNEL_STACK, data = const KERNEL_DATA, fatal = sym crate::machine::exception_entry,
    );
}
