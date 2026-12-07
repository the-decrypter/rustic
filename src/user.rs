use core::arch::{asm, global_asm, naked_asm};
use core::mem::size_of;
use core::ptr::{addr_of, addr_of_mut, null_mut};
use core::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

use crate::paging::{USER_CODE, USER_STACK_TOP};
use crate::storage::Storage;
use crate::user_files;

const KERNEL_CODE: u16 = 0x08;
const KERNEL_DATA: u16 = 0x10;
const USER_DATA: u16 = 0x1b;
const USER_CS: u16 = 0x23;
const TSS_SELECTOR: u16 = 0x28;
const IRQ_STACK_BYTES: usize = 32 * 1024;
pub const PAGE_FAULT: usize = 0x100;
pub const TIMED_OUT: usize = 0x400;
pub const USER_FAULT: usize = 0x500;
pub const PREEMPTED: usize = 0x600;
const OUTPUT_CAPACITY: usize = 128;
pub(crate) static DEADLINE: AtomicU64 = AtomicU64::new(0);
pub(crate) static PREEMPT_CONTEXT: AtomicPtr<Context> = AtomicPtr::new(null_mut());
static mut OUTPUT: [u8; OUTPUT_CAPACITY] = [0; OUTPUT_CAPACITY];
static mut OUTPUT_LEN: usize = 0;

pub enum Program<'a> {
    Demo,
    Guard,
    Spin,
    File(crate::elf::Executable<'a>),
}

pub struct Outcome {
    pub status: usize,
    pub(crate) write: Option<user_files::PendingWrite>,
    output: [u8; OUTPUT_CAPACITY],
    len: usize,
}

impl Outcome {
    pub(crate) fn new() -> Self {
        Self {
            status: 0,
            write: None,
            output: [0; OUTPUT_CAPACITY],
            len: 0,
        }
    }

    pub fn output(&self) -> &str {
        core::str::from_utf8(&self.output[..self.len]).unwrap_or_default()
    }
}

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

// FXSAVE64 stores x87, MMX, XMM0–15, and MXCSR in a 16-byte aligned area.
#[repr(C, align(16))]
struct FloatState([u8; 512]);

impl FloatState {
    const INITIAL: Self = {
        let mut bytes = [0; 512];
        bytes[0] = 0x7f;
        bytes[1] = 0x03;
        bytes[24] = 0x80;
        bytes[25] = 0x1f;
        Self(bytes)
    };
}

static INITIAL_USER_FLOAT: FloatState = FloatState::INITIAL;
static mut SAVED_KERNEL_FLOAT: FloatState = FloatState::INITIAL;

pub fn enable_float_state() {
    const CR0_MP: usize = 1 << 1;
    const CR0_EM_TS: usize = (1 << 2) | (1 << 3);
    const CR4_FX: usize = (1 << 9) | (1 << 10);
    const CR4_OSXSAVE: usize = 1 << 18;
    // The x86-64 baseline includes SSE2 and FXSAVE. Leave wider XSAVE
    // features disabled until the user context can preserve them.
    unsafe {
        asm!(
            "mov rax, cr0", "and rax, {cr0_mask}", "or rax, {mp}", "mov cr0, rax",
            "mov rax, cr4", "and rax, {cr4_mask}", "or rax, {fx}", "mov cr4, rax",
            cr0_mask = const !CR0_EM_TS as isize, mp = const CR0_MP,
            cr4_mask = const !CR4_OSXSAVE as isize, fx = const CR4_FX,
            out("rax") _, options(nostack),
        );
    }
}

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
    ".globl rustic_user_spin",
    ".globl rustic_user_end",
    "rustic_user_start:",
    "movq rax, xmm15", "test rax, rax", "jne 3f",
    // Verify that an invalid user pointer is rejected before printing the greeting.
    "mov eax, 2",
    "xor ecx, ecx",
    "mov edx, 1",
    "int 0x80",
    "cmp rax, -1",
    "jne 3f",
    "mov eax, 2",
    "lea rcx, [rip + 4f]",
    "mov edx, 20",
    "int 0x80",
    "cmp eax, 20",
    "jne 3f",
    "xor ecx, ecx",
    "mov edx, 6",
    "2:",
    "mov eax, edx",
    "imul eax, edx",
    "add ecx, eax",
    "dec edx",
    "jnz 2b",
    "movq xmm15, rcx",
    "mov eax, 1",
    "int 0x80",
    "ud2",
    "3:",
    "mov ecx, 2",
    "mov eax, 1",
    "int 0x80",
    "ud2",
    "4:",
    ".ascii \"hello from user mode\"",
    "rustic_user_guard:",
    "mov rcx, qword ptr [r8]",
    "mov eax, 1",
    "int 0x80",
    "ud2",
    "rustic_user_spin:",
    "5:",
    "pause",
    "jmp 5b",
    "rustic_user_end:",
    ".globl rustic_disk_program",
    ".globl rustic_disk_program_end",
    "rustic_disk_program:",
    "push 2", "pop rax",
    "lea rcx, [rip + 6f]",
    "mov edx, 16",
    "int 0x80",
    "cmp eax, 16",
    "jne 7f",
    "mov eax, 3",
    "movabs rcx, {file_name}",
    "mov edx, 11",
    "int 0x80",
    "test rax, rax",
    "js 7f",
    "mov r12, rax",
    "movabs r13, {result}",
    "cmp qword ptr [r13], 0", "jne 7f",
    // A read into the executable page must fail and leave the file cursor at zero.
    "mov eax, 4",
    "mov rcx, r12",
    "lea rdx, [rip + 6f]",
    "mov r8d, 1",
    "int 0x80",
    "cmp rax, -1",
    "jne 7f",
    // Read in two operations to exercise the cursor, then write the joined bytes.
    "mov eax, 4",
    "mov rcx, r12",
    "mov rdx, r13",
    "mov r8d, 8",
    "int 0x80",
    "cmp eax, 8",
    "jne 7f",
    "push 6", "pop rax", "int 0x80", "lea r14, [rax + 30]",
    "8:", "pause", "push 6", "pop rax", "int 0x80", "cmp rax, r14", "jb 8b",
    "mov eax, 4",
    "mov rcx, r12",
    "lea rdx, [r13 + 8]",
    "mov r8d, 10",
    "int 0x80",
    "cmp eax, 10",
    "jne 7f",
    "mov eax, 5",
    "mov rcx, r12",
    "int 0x80",
    "test rax, rax",
    "jne 7f",
    "mov eax, 4",
    "mov rcx, r12",
    "mov rdx, r13",
    "mov r8d, 1",
    "int 0x80",
    "cmp rax, -1",
    "jne 7f",
    "push 2", "pop rax",
    "mov rcx, r13",
    "mov edx, 18",
    "int 0x80",
    "cmp eax, 18",
    "jne 7f",
    "mov ecx, 42",
    "mov eax, 1",
    "int 0x80",
    "ud2",
    "7:",
    "mov ecx, 2",
    "mov eax, 1",
    "int 0x80",
    "ud2",
    "6:",
    ".ascii \"hello from disk\"",
    ".byte 10",
    "rustic_disk_program_end:",
    ".globl rustic_seek_program", ".globl rustic_seek_program_end",
    "rustic_seek_program:",
    "mov eax, 3", "movabs rcx, {file_name}", "mov edx, 11", "int 0x80",
    "test rax, rax", "js 12f", "mov r12, rax",
    // Seek to byte 15, then backwards four bytes relative to that position.
    "mov eax, 7", "mov rcx, r12", "mov edx, 15", "xor r8d, r8d", "int 0x80",
    "cmp rax, 15", "jne 12f",
    "mov eax, 7", "mov rcx, r12", "mov rdx, -4", "mov r8d, 1", "int 0x80",
    "cmp rax, 11", "jne 12f",
    // A negative target must fail without changing where the next read starts.
    "mov eax, 7", "mov rcx, r12", "mov rdx, -12", "int 0x80",
    "cmp rax, -1", "jne 12f",
    "movabs r13, {result}",
    "mov eax, 4", "mov rcx, r12", "mov rdx, r13", "mov r8d, 7", "int 0x80",
    "cmp rax, 7", "jne 12f",
    // The end position is valid, and a read beginning there returns zero.
    "mov eax, 7", "mov rcx, r12", "xor edx, edx", "mov r8d, 2", "int 0x80",
    "cmp rax, 18", "jl 12f",
    "mov eax, 4", "mov rcx, r12", "mov rdx, r13", "mov r8d, 1", "int 0x80",
    "test rax, rax", "jnz 12f",
    "mov eax, 2", "mov rcx, r13", "mov edx, 7", "int 0x80",
    "cmp rax, 7", "jne 12f",
    "mov ecx, 43", "jmp 13f",
    "12:", "mov ecx, 2",
    "13:", "mov eax, 1", "int 0x80", "ud2",
    "rustic_seek_program_end:",
    ".globl rustic_create_program", ".globl rustic_create_program_end",
    "rustic_create_program:",
    "mov eax, 8", "xor ecx, ecx", "mov edx, 8", "mov r8d, 23", "int 0x80",
    "cmp rax, -1", "jne 16f",
    "movabs rcx, {file_name}", "movzx r15d, byte ptr [rcx]",
    "movzx edx, byte ptr [rcx + 1]", "movzx r8d, byte ptr [rcx + 2]", "add rcx, 3",
    "mov eax, r15d", "int 0x80",
    "test rax, rax", "jnz 16f",
    "mov eax, r15d", "int 0x80", "cmp rax, -1", "jne 16f",
    "mov eax, 6", "int 0x80", "lea r14, [rax + 35]",
    "15:", "pause", "mov eax, 6", "int 0x80", "cmp rax, r14", "jb 15b",
    "xor ecx, ecx", "jmp 17f",
    "16:", "mov ecx, 2",
    "17:", "mov eax, 1", "int 0x80", "ud2",
    "rustic_create_program_end:",
    ".globl rustic_words_program", ".globl rustic_words_program_end",
    "rustic_words_program:",
    "mov eax, 10", "xor edx, edx", "int 0x80",
    "test rax, rax", "jz 18f",
    "cmp rax, 48", "ja 19f",
    "mov r12, rax", "mov rdx, rax", "xor ecx, ecx", "mov eax, 10", "int 0x80",
    "cmp rax, -1", "jne 19f",
    "movabs rcx, {words_buffer}", "mov rdx, r12", "mov eax, 10", "int 0x80",
    "cmp rax, r12", "jne 19f", "jmp 20f",
    "18:", "lea rcx, [rip + 22f]", "mov r12d, 14", "mov rdx, r12",
    "20:", "mov eax, 2", "int 0x80", "cmp rax, r12", "jne 19f",
    "mov ecx, 44", "jmp 21f",
    "19:", "mov ecx, 2",
    "21:", "mov eax, 1", "int 0x80", "ud2",
    "22:", ".ascii \"no launch text\"",
    "rustic_words_program_end:",
    ".globl rustic_stat_program", ".globl rustic_stat_program_end",
    "rustic_stat_program:",
    "mov eax, 11", "xor ecx, ecx", "mov edx, 11", "xor r8d, r8d", "int 0x80",
    "cmp rax, -1", "jne 23f",
    "movabs rcx, {file_name}", "mov eax, 11", "int 0x80",
    "cmp rax, 2", "jne 23f",
    "mov eax, 11", "mov r8d, 1", "int 0x80",
    "test rax, rax", "js 23f", "mov r12, rax",
    "mov eax, 3", "int 0x80", "test rax, rax", "js 23f",
    "mov rcx, rax", "xor edx, edx", "mov r8d, 2", "mov eax, 7", "int 0x80",
    "cmp rax, r12", "jne 23f",
    "mov ecx, 46", "jmp 24f",
    "23:", "mov ecx, 2",
    "24:", "mov eax, 1", "int 0x80", "ud2",
    "rustic_stat_program_end:",
    ".globl rustic_job_start", ".globl rustic_job_end",
    "rustic_job_start:",
    "mov r12, rcx", "lea r13, [rcx + 40]", "movabs rbx, {file_name}",
    "cmp qword ptr [rbx], 0", "jne 10f",
    "cmp qword ptr [rsp - 8], 0", "jne 10f",
    "mov [rbx], rcx", "mov [rsp - 8], rcx",
    // Both jobs start clean, keep different register values, and verify them after switching.
    "movq rax, xmm15", "test rax, rax", "jne 10f",
    "stmxcsr [rbx + 16]", "cmp dword ptr [rbx + 16], 0x1f80", "jne 10f",
    "movq xmm15, r12", "fild qword ptr [rbx]",
    "mov r15d, r12d", "shl r15d, 13", "or r15d, 0x1f80",
    "mov dword ptr [rbx + 16], r15d", "ldmxcsr [rbx + 16]",
    "mov eax, 6", "int 0x80", "lea r14, [rax + 140]",
    "9:", "pause", "mov eax, 6", "int 0x80", "cmp rax, r14", "jb 9b",
    "cmp [rbx], r12", "jne 10f",
    "cmp [rsp - 8], r12", "jne 10f",
    "movq rax, xmm15", "cmp rax, r12", "jne 10f",
    "fistp qword ptr [rbx + 8]", "cmp [rbx + 8], r12", "jne 10f",
    "stmxcsr [rbx + 16]", "cmp [rbx + 16], r15d", "jne 10f",
    "mov rcx, r13", "mov eax, 1", "int 0x80", "ud2",
    "10:", "mov ecx, 2", "mov eax, 1", "int 0x80", "ud2",
    "rustic_job_end:",
    ".text",
    file_name = const crate::paging::USER_DATA,
    result = const crate::paging::USER_DATA + 32,
    words_buffer = const crate::paging::USER_DATA + 16,
);

unsafe extern "C" {
    static rustic_user_start: u8;
    static rustic_user_guard: u8;
    static rustic_user_spin: u8;
    static rustic_user_end: u8;
    static rustic_disk_program: u8;
    static rustic_disk_program_end: u8;
    static rustic_seek_program: u8;
    static rustic_seek_program_end: u8;
    static rustic_create_program: u8;
    static rustic_create_program_end: u8;
    static rustic_words_program: u8;
    static rustic_words_program_end: u8;
    static rustic_stat_program: u8;
    static rustic_stat_program_end: u8;
    static rustic_job_start: u8;
    static rustic_job_end: u8;
}

pub fn image() -> &'static [u8] {
    let entry = addr_of!(rustic_user_start);
    let size = addr_of!(rustic_user_end) as usize - entry as usize;
    unsafe { core::slice::from_raw_parts(entry, size) }
}

pub fn disk_image() -> &'static [u8] {
    let entry = addr_of!(rustic_disk_program);
    let size = addr_of!(rustic_disk_program_end) as usize - entry as usize;
    unsafe { core::slice::from_raw_parts(entry, size) }
}

pub fn seek_image() -> &'static [u8] {
    let entry = addr_of!(rustic_seek_program);
    let size = addr_of!(rustic_seek_program_end) as usize - entry as usize;
    unsafe { core::slice::from_raw_parts(entry, size) }
}

pub fn create_image() -> &'static [u8] {
    let entry = addr_of!(rustic_create_program);
    let size = addr_of!(rustic_create_program_end) as usize - entry as usize;
    unsafe { core::slice::from_raw_parts(entry, size) }
}

pub fn words_image() -> &'static [u8] {
    let entry = addr_of!(rustic_words_program);
    let size = addr_of!(rustic_words_program_end) as usize - entry as usize;
    unsafe { core::slice::from_raw_parts(entry, size) }
}

pub fn stat_image() -> &'static [u8] {
    let entry = addr_of!(rustic_stat_program);
    let size = addr_of!(rustic_stat_program_end) as usize - entry as usize;
    unsafe { core::slice::from_raw_parts(entry, size) }
}

pub fn job_image() -> &'static [u8] {
    let entry = addr_of!(rustic_job_start);
    let size = addr_of!(rustic_job_end) as usize - entry as usize;
    unsafe { core::slice::from_raw_parts(entry, size) }
}

#[repr(C)]
pub(crate) struct Context {
    r15: u64,
    r14: u64,
    r13: u64,
    r12: u64,
    r11: u64,
    r10: u64,
    r9: u64,
    r8: u64,
    rdi: u64,
    rsi: u64,
    rbp: u64,
    rbx: u64,
    rdx: u64,
    rcx: u64,
    rax: u64,
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
    float: FloatState,
}

impl Context {
    pub fn new(argument: u64, offset: usize) -> Self {
        Self {
            rcx: argument,
            rip: (USER_CODE + offset) as u64,
            cs: USER_CS as u64,
            rflags: 0x202,
            rsp: USER_STACK_TOP as u64,
            ss: USER_DATA as u64,
            float: FloatState::INITIAL,
            r15: 0,
            r14: 0,
            r13: 0,
            r12: 0,
            r11: 0,
            r10: 0,
            r9: 0,
            r8: 0,
            rdi: 0,
            rsi: 0,
            rbp: 0,
            rbx: 0,
            rdx: 0,
            rax: 0,
        }
    }
}

pub fn run_slice(
    context: &mut Context,
    volume: &Storage,
    files: &mut user_files::FileTable,
    outcome: &mut Outcome,
    ticks: u64,
) -> usize {
    let scope = user_files::attach(volume, files);
    unsafe {
        addr_of_mut!(OUTPUT).write(outcome.output);
        OUTPUT_LEN = outcome.len;
    }
    DEADLINE.store(
        crate::machine::ticks().saturating_add(ticks),
        Ordering::Release,
    );
    let context = core::ptr::from_mut(context);
    PREEMPT_CONTEXT.store(context, Ordering::Release);
    let result = unsafe { resume(context) };
    PREEMPT_CONTEXT.store(null_mut(), Ordering::Release);
    drop(scope);
    unsafe {
        outcome.output = addr_of!(OUTPUT).read();
        outcome.len = OUTPUT_LEN;
    }
    outcome.status = result;
    result
}

#[unsafe(naked)]
unsafe extern "efiapi" fn resume(_context: *mut Context) -> usize {
    naked_asm!(
        "push rbx", "push rbp", "push rsi", "push rdi", "push r12", "push r13", "push r14", "push r15",
        "pushfq", "cli", "mov [rip + {saved}], rsp", "mov rax, rcx",
        "fxsave64 [rip + {kernel_float}]", "fxrstor64 [rax + {float}]",
        "push qword ptr [rax+{ss}]", "push qword ptr [rax+{rsp}]", "push qword ptr [rax+{flags}]",
        "push qword ptr [rax+{cs}]", "push qword ptr [rax+{rip}]",
        "mov r15, [rax+{r15}]", "mov r14, [rax+{r14}]", "mov r13, [rax+{r13}]", "mov r12, [rax+{r12}]",
        "mov r11, [rax+{r11}]", "mov r10, [rax+{r10}]", "mov r9, [rax+{r9}]", "mov r8, [rax+{r8}]",
        "mov rdi, [rax+{rdi}]", "mov rsi, [rax+{rsi}]", "mov rbp, [rax+{rbp}]", "mov rbx, [rax+{rbx}]",
        "mov rdx, [rax+{rdx}]", "mov rcx, [rax+{rcx}]", "mov rax, [rax+{rax}]", "iretq",
        saved = sym SAVED_KERNEL_STACK,
        kernel_float = sym SAVED_KERNEL_FLOAT, float = const core::mem::offset_of!(Context, float),
        ss = const core::mem::offset_of!(Context, ss), rsp = const core::mem::offset_of!(Context, rsp),
        flags = const core::mem::offset_of!(Context, rflags), cs = const core::mem::offset_of!(Context, cs),
        rip = const core::mem::offset_of!(Context, rip), r15 = const core::mem::offset_of!(Context, r15),
        r14 = const core::mem::offset_of!(Context, r14), r13 = const core::mem::offset_of!(Context, r13),
        r12 = const core::mem::offset_of!(Context, r12), r11 = const core::mem::offset_of!(Context, r11),
        r10 = const core::mem::offset_of!(Context, r10), r9 = const core::mem::offset_of!(Context, r9),
        r8 = const core::mem::offset_of!(Context, r8), rdi = const core::mem::offset_of!(Context, rdi),
        rsi = const core::mem::offset_of!(Context, rsi), rbp = const core::mem::offset_of!(Context, rbp),
        rbx = const core::mem::offset_of!(Context, rbx), rdx = const core::mem::offset_of!(Context, rdx),
        rcx = const core::mem::offset_of!(Context, rcx), rax = const core::mem::offset_of!(Context, rax),
    );
}

#[unsafe(naked)]
pub(crate) extern "efiapi" fn preempt() {
    // Push the integer frame in reverse order. The CPU already saved RIP through SS.
    naked_asm!(
        "push rax", "push rcx", "push rdx", "push rbx", "push rbp", "push rsi", "push rdi",
        "push r8", "push r9", "push r10", "push r11", "push r12", "push r13", "push r14", "push r15",
        "cld", "mov rsi, rsp", "mov rdi, [rip + {target}]", "fxsave64 [rdi + {float}]",
        "mov ecx, {words}", "rep movsq",
        "mov eax, {status}", "jmp {finish}", target = sym PREEMPT_CONTEXT,
        float = const core::mem::offset_of!(Context, float),
        words = const core::mem::offset_of!(Context, float) / size_of::<u64>(),
        status = const PREEMPTED, finish = sym finish,
    );
}

pub fn run(program: Program<'_>, volume: &Storage, argument: &[u8]) -> Outcome {
    let offset_of = |entry: *const u8| entry as usize - addr_of!(rustic_user_start) as usize;
    let (image, data, offset, probe): (&[u8], &[u8], usize, usize) = match program {
        Program::Demo => (image(), &[], 0, 0),
        Program::Guard => (
            image(),
            &[],
            offset_of(addr_of!(rustic_user_guard)),
            addr_of!(KERNEL_SENTINEL) as usize,
        ),
        Program::Spin => (image(), &[], offset_of(addr_of!(rustic_user_spin)), 0),
        Program::File(file) => (file.code, file.data, file.entry_offset, 0),
    };
    crate::paging::prepare_foreground(image, data);
    unsafe {
        OUTPUT_LEN = 0;
    }
    let deadline = crate::machine::ticks().saturating_add(crate::machine::TIMER_HZ / 2);
    DEADLINE.store(deadline, Ordering::Release);
    let mut files = user_files::FileTable::new(argument);
    let handles = user_files::attach(volume, &mut files);
    let status = unsafe { enter(USER_CODE + offset, USER_STACK_TOP, probe) };
    drop(handles);
    Outcome {
        status,
        write: files.take_write(),
        output: unsafe { addr_of!(OUTPUT).read() },
        len: unsafe { OUTPUT_LEN },
    }
}

extern "efiapi" fn capture_output(address: usize, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let prior = unsafe { OUTPUT_LEN };
    if count > OUTPUT_CAPACITY - prior {
        return usize::MAX;
    }
    let mut bytes = [0; OUTPUT_CAPACITY];
    let source = &mut bytes[..count];
    if !crate::paging::copy_user_bytes(address, source) {
        return usize::MAX;
    }
    for b in source.iter_mut() {
        if !b.is_ascii_graphic() && !matches!(*b, b' ' | b'\n') {
            *b = b'?';
        }
    }
    unsafe {
        core::ptr::copy_nonoverlapping(
            source.as_ptr(),
            addr_of_mut!(OUTPUT).cast::<u8>().add(prior),
            count,
        );
        OUTPUT_LEN = prior + count;
    }
    count
}

extern "efiapi" fn syscall(first: usize, second: usize, third: usize, number: usize) -> usize {
    match number {
        2 => capture_output(first, second),
        3 => user_files::open(first, second),
        4 => user_files::read(first, second, third),
        5 => user_files::close(first),
        6 => crate::machine::ticks() as usize,
        7 => user_files::seek(first, second as isize, third),
        8 => user_files::stage_write(first, second, third, false),
        9 => user_files::stage_write(first, second, third, true),
        10 => user_files::launch_text(first, second),
        11 => user_files::stat(first, second, third),
        _ => usize::MAX,
    }
}

#[unsafe(naked)]
unsafe extern "efiapi" fn enter(_entry: usize, _stack: usize, _probe: usize) -> usize {
    naked_asm!(
        "push rbx", "push rbp", "push rsi", "push rdi", "push r12", "push r13", "push r14", "push r15",
        "pushfq", "cli", "mov [rip + {saved}], rsp", "mov rax, [rsp]", "and eax, 0x202", "or eax, 2",
        "fxsave64 [rip + {kernel_float}]", "fxrstor64 [rip + {initial_float}]",
        "push {user_data}", "push rdx", "push rax", "push {user_code}", "push rcx",
        "xor eax, eax", "xor ebx, ebx", "xor ecx, ecx", "xor edx, edx", "xor esi, esi", "xor edi, edi",
        "xor ebp, ebp", "xor r9d, r9d", "xor r10d, r10d", "xor r11d, r11d", "xor r12d, r12d",
        "xor r13d, r13d", "xor r14d, r14d", "xor r15d, r15d", "iretq",
        saved = sym SAVED_KERNEL_STACK, user_data = const USER_DATA, user_code = const USER_CS,
        kernel_float = sym SAVED_KERNEL_FLOAT, initial_float = sym INITIAL_USER_FLOAT,
    );
}

#[unsafe(naked)]
pub(crate) extern "efiapi" fn syscall_entry() {
    naked_asm!(
        "test byte ptr [rsp+8], 3", "jz {fatal}",
        "cmp eax, 1", "jne 2f", "movzx eax, cl", "jmp {finish}",
        "2:", "push rcx", "push rdx", "push r8", "push r9", "push r10", "push r11", "push rbx",
        "mov rbx, rsp", "and rsp, -16", "sub rsp, 32", "mov r9, rax", "cld", "call {dispatch}", "mov rsp, rbx",
        "pop rbx", "pop r11", "pop r10", "pop r9", "pop r8", "pop rdx", "pop rcx", "iretq",
        dispatch = sym syscall, finish = sym finish, fatal = sym crate::machine::exception_entry,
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

macro_rules! user_exception {
    ($handler:ident, $offset:literal) => {
        #[unsafe(naked)]
        pub(crate) extern "efiapi" fn $handler() {
            naked_asm!(
                "test byte ptr [rsp+{cs_offset}], 3", "jz {fatal}", "mov eax, {status}", "jmp {finish}",
                cs_offset = const $offset, status = const USER_FAULT,
                finish = sym finish, fatal = sym crate::machine::exception_entry,
            );
        }
    };
}
user_exception!(user_fault_entry, 8);
user_exception!(user_fault_with_error_entry, 16);

#[unsafe(naked)]
pub(crate) extern "efiapi" fn finish() {
    naked_asm!(
        "mov rdx, [rip + {saved}]", "test rdx, rdx", "jz {fatal}", "mov rsp, rdx",
        "fxrstor64 [rip + {kernel_float}]",
        "mov qword ptr [rip + {saved}], 0", "mov dx, {data}", "mov ss, dx", "mov ds, dx", "mov es, dx",
        "popfq", "pop r15", "pop r14", "pop r13", "pop r12", "pop rdi", "pop rsi", "pop rbp", "pop rbx", "ret",
        saved = sym SAVED_KERNEL_STACK, data = const KERNEL_DATA, fatal = sym crate::machine::exception_entry,
        kernel_float = sym SAVED_KERNEL_FLOAT,
    );
}
