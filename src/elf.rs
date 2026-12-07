use crate::memory::PAGE_BYTES;
use crate::paging::USER_CODE;
use crate::storage::FILE_BYTES;

const HEADER_BYTES: usize = 64;
const PROGRAM_HEADER_BYTES: usize = 56;
const SAMPLE_OFFSET: usize = 128;
const IDENT: [u8; 7] = [0x7f, b'E', b'L', b'F', 2, 1, 1];

pub struct Executable<'a> {
    pub bytes: &'a [u8],
    pub entry_offset: usize,
}

fn field<const N: usize>(bytes: &[u8], offset: usize) -> Option<[u8; N]> {
    bytes.get(offset..offset.checked_add(N)?)?.try_into().ok()
}

pub fn load(bytes: &[u8]) -> Option<Executable<'_>> {
    if !bytes.starts_with(&IDENT)
        || u16::from_le_bytes(field(bytes, 16)?) != 2
        || u16::from_le_bytes(field(bytes, 18)?) != 62
        || u32::from_le_bytes(field(bytes, 20)?) != 1
        || usize::from(u16::from_le_bytes(field(bytes, 52)?)) != HEADER_BYTES
        || usize::from(u16::from_le_bytes(field(bytes, 54)?)) != PROGRAM_HEADER_BYTES
        || u16::from_le_bytes(field(bytes, 56)?) != 1
    {
        return None;
    }

    let entry = usize::try_from(u64::from_le_bytes(field(bytes, 24)?)).ok()?;
    let ph = usize::try_from(u64::from_le_bytes(field(bytes, 32)?)).ok()?;
    let header_end = ph.checked_add(PROGRAM_HEADER_BYTES)?;
    if ph < HEADER_BYTES {
        return None;
    }
    let program = bytes.get(ph..header_end)?;
    let offset = usize::try_from(u64::from_le_bytes(field(program, 8)?)).ok()?;
    let vaddr = usize::try_from(u64::from_le_bytes(field(program, 16)?)).ok()?;
    let file = usize::try_from(u64::from_le_bytes(field(program, 32)?)).ok()?;
    let memory = usize::try_from(u64::from_le_bytes(field(program, 40)?)).ok()?;
    let align = usize::try_from(u64::from_le_bytes(field(program, 48)?)).ok()?;
    // One read/execute PT_LOAD segment at the native user entry page.
    if u32::from_le_bytes(field(program, 0)?) != 1
        || u32::from_le_bytes(field(program, 4)?) != 5
        || vaddr != USER_CODE
        || offset < header_end
        || file == 0
        || file > memory
        || memory > PAGE_BYTES
        || (align > 1 && (!align.is_power_of_two() || offset % align != vaddr % align))
    {
        return None;
    }
    let entry_offset = entry.checked_sub(vaddr)?;
    if entry_offset >= file {
        return None;
    }
    Some(Executable {
        bytes: bytes.get(offset..offset.checked_add(file)?)?,
        entry_offset,
    })
}

pub fn sample(code: &[u8], file: &mut [u8; FILE_BYTES]) -> Option<usize> {
    let size = SAMPLE_OFFSET.checked_add(code.len())?;
    if code.is_empty() || size > file.len() {
        return None;
    }
    let mut write = |offset: usize, value: &[u8]| {
        file[offset..offset + value.len()].copy_from_slice(value);
    };
    write(0, &IDENT);
    write(16, &2u16.to_le_bytes());
    write(18, &62u16.to_le_bytes());
    write(20, &1u32.to_le_bytes());
    write(24, &(USER_CODE as u64).to_le_bytes());
    write(32, &(HEADER_BYTES as u64).to_le_bytes());
    write(52, &(HEADER_BYTES as u16).to_le_bytes());
    write(54, &(PROGRAM_HEADER_BYTES as u16).to_le_bytes());
    write(56, &1u16.to_le_bytes());
    write(64, &1u32.to_le_bytes());
    write(68, &5u32.to_le_bytes());
    write(72, &(SAMPLE_OFFSET as u64).to_le_bytes());
    write(80, &(USER_CODE as u64).to_le_bytes());
    write(96, &(code.len() as u64).to_le_bytes());
    write(104, &(code.len() as u64).to_le_bytes());
    write(112, &16u64.to_le_bytes());
    write(SAMPLE_OFFSET, code);
    Some(size)
}
