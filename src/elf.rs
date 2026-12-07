use crate::memory::PAGE_BYTES;
use crate::paging::{USER_CODE, USER_DATA};
use crate::storage::FILE_BYTES;

const HEADER_BYTES: usize = 64;
const PROGRAM_HEADER_BYTES: usize = 56;
const SAMPLE_OFFSET: usize = HEADER_BYTES + 2 * PROGRAM_HEADER_BYTES;
const DATA_MEMORY_BYTES: usize = 64;
const IDENT: [u8; 7] = [0x7f, b'E', b'L', b'F', 2, 1, 1];

pub struct Executable<'a> {
    pub code: &'a [u8],
    pub data: &'a [u8],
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
    {
        return None;
    }

    let count = usize::from(u16::from_le_bytes(field(bytes, 56)?));
    let entry = usize::try_from(u64::from_le_bytes(field(bytes, 24)?)).ok()?;
    let ph = usize::try_from(u64::from_le_bytes(field(bytes, 32)?)).ok()?;
    if ph < HEADER_BYTES || !matches!(count, 1..=2) {
        return None;
    }
    let headers_end = ph.checked_add(count * PROGRAM_HEADER_BYTES)?;
    let mut code = None;
    let mut data = None;

    for program in bytes
        .get(ph..headers_end)?
        .chunks_exact(PROGRAM_HEADER_BYTES)
    {
        if u32::from_le_bytes(field(program, 0)?) != 1 {
            return None;
        }
        let flags = u32::from_le_bytes(field(program, 4)?);
        let offset = usize::try_from(u64::from_le_bytes(field(program, 8)?)).ok()?;
        let vaddr = usize::try_from(u64::from_le_bytes(field(program, 16)?)).ok()?;
        let file = usize::try_from(u64::from_le_bytes(field(program, 32)?)).ok()?;
        let memory = usize::try_from(u64::from_le_bytes(field(program, 40)?)).ok()?;
        let align = usize::try_from(u64::from_le_bytes(field(program, 48)?)).ok()?;
        if offset < headers_end
            || memory == 0
            || file > memory
            || memory > PAGE_BYTES
            || (align > 1 && (!align.is_power_of_two() || offset % align != vaddr % align))
        {
            return None;
        }
        let segment = bytes.get(offset..offset.checked_add(file)?)?;
        match (vaddr, flags) {
            (USER_CODE, 5) if code.is_none() && file > 0 => code = Some(segment),
            (USER_DATA, 6) if data.is_none() => data = Some(segment),
            _ => return None,
        }
    }
    let code = code?;
    let entry_offset = entry.checked_sub(USER_CODE)?;
    if entry_offset >= code.len() {
        return None;
    }
    Some(Executable {
        code,
        data: data.unwrap_or_default(),
        entry_offset,
    })
}

fn write_segment(
    header: &mut [u8],
    flags: u32,
    offset: usize,
    address: usize,
    file: usize,
    size: usize,
) {
    header[0..4].copy_from_slice(&1u32.to_le_bytes());
    header[4..8].copy_from_slice(&flags.to_le_bytes());
    header[8..16].copy_from_slice(&(offset as u64).to_le_bytes());
    header[16..24].copy_from_slice(&(address as u64).to_le_bytes());
    header[32..40].copy_from_slice(&(file as u64).to_le_bytes());
    header[40..48].copy_from_slice(&(size as u64).to_le_bytes());
    header[48..56].copy_from_slice(&16u64.to_le_bytes());
}

pub fn sample(code: &[u8], data: &[u8], file: &mut [u8; FILE_BYTES]) -> Option<usize> {
    let code_end = SAMPLE_OFFSET.checked_add(code.len())?;
    let data_offset = code_end.checked_next_multiple_of(16)?;
    let size = data_offset.checked_add(data.len())?;
    if code.is_empty() || data.len() > DATA_MEMORY_BYTES || size > file.len() {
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
    write(56, &2u16.to_le_bytes());
    write(SAMPLE_OFFSET, code);
    write(data_offset, data);
    write_segment(
        &mut file[64..120],
        5,
        SAMPLE_OFFSET,
        USER_CODE,
        code.len(),
        code.len(),
    );
    write_segment(
        &mut file[120..176],
        6,
        data_offset,
        USER_DATA,
        data.len(),
        DATA_MEMORY_BYTES,
    );
    Some(size)
}
