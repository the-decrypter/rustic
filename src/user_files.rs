use core::marker::PhantomData;
use core::ptr::{addr_of, addr_of_mut, null};

use crate::paging;
use crate::storage::{FILE_BYTES, Storage, valid_name};

const FIRST_FD: usize = 3;
const HANDLE_COUNT: usize = 4;
const PATH_BYTES: usize = 96;

#[derive(Clone, Copy)]
struct Handle {
    bytes: [u8; FILE_BYTES],
    open: bool,
    len: usize,
    cursor: usize,
}

impl Handle {
    const EMPTY: Self = Self {
        bytes: [0; FILE_BYTES],
        open: false,
        len: 0,
        cursor: 0,
    };
}

static mut VOLUME: *const Storage = null();
pub(crate) struct FileTable {
    handles: [Handle; HANDLE_COUNT],
    create: Option<PendingCreate>,
}

pub(crate) struct PendingCreate {
    path: [u8; PATH_BYTES],
    path_len: usize,
    bytes: [u8; FILE_BYTES],
    len: usize,
}

impl PendingCreate {
    pub fn path(&self) -> &[u8] {
        &self.path[..self.path_len]
    }

    pub fn commit(&self, volume: &mut Storage) -> Result<(), &'static [u8]> {
        volume.create_file_at(self.path(), &self.bytes[..self.len])?;
        Ok(())
    }
}

impl FileTable {
    pub fn new() -> Self {
        Self {
            handles: [Handle::EMPTY; HANDLE_COUNT],
            create: None,
        }
    }

    pub fn take_create(&mut self) -> Option<PendingCreate> {
        self.create.take()
    }
}

static mut HANDLES: *mut FileTable = core::ptr::null_mut();

pub struct Scope<'a> {
    _volume: PhantomData<&'a Storage>,
    _handles: PhantomData<&'a mut FileTable>,
}

/// Keep both borrows alive while the task runs through the non-reentrant syscall gate.
pub fn attach<'a>(volume: &'a Storage, handles: &'a mut FileTable) -> Scope<'a> {
    unsafe {
        assert!(addr_of!(VOLUME).read().is_null());
        addr_of_mut!(HANDLES).write(handles);
        addr_of_mut!(VOLUME).write(volume);
    }
    Scope {
        _volume: PhantomData,
        _handles: PhantomData,
    }
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        unsafe {
            addr_of_mut!(VOLUME).write(null());
            addr_of_mut!(HANDLES).write(core::ptr::null_mut());
        }
    }
}

pub fn open(path_address: usize, path_len: usize) -> usize {
    let mut path = [0; PATH_BYTES];
    if path_len == 0
        || path_len > PATH_BYTES
        || !paging::copy_user_bytes(path_address, &mut path[..path_len])
    {
        return usize::MAX;
    }
    let Some(volume) = (unsafe { addr_of!(VOLUME).read().as_ref() }) else {
        return usize::MAX;
    };
    let Some(bytes) = volume.file_at(&path[..path_len]) else {
        return usize::MAX;
    };
    let handles = unsafe { &mut (*HANDLES).handles };
    let Some(index) = handles.iter().position(|handle| !handle.open) else {
        return usize::MAX;
    };
    let handle = &mut handles[index];
    handle.bytes[..bytes.len()].copy_from_slice(bytes);
    handle.len = bytes.len();
    handle.cursor = 0;
    handle.open = true;
    FIRST_FD + index
}

fn slot(descriptor: usize) -> Option<*mut Handle> {
    let index = descriptor.checked_sub(FIRST_FD)?;
    if index >= HANDLE_COUNT {
        return None;
    }
    let handle = unsafe { addr_of_mut!((*HANDLES).handles).cast::<Handle>().add(index) };
    unsafe { (*handle).open }.then_some(handle)
}

pub fn read(descriptor: usize, destination: usize, maximum: usize) -> usize {
    let Some(slot) = slot(descriptor) else {
        return usize::MAX;
    };
    let handle = unsafe { &mut *slot };
    let count = (handle.len - handle.cursor).min(maximum);
    if count == 0 {
        return 0;
    }
    let bytes = &handle.bytes[handle.cursor..handle.cursor + count];
    if !paging::write_user_bytes(destination, bytes) {
        return usize::MAX;
    }
    handle.cursor += count;
    count
}

pub fn close(descriptor: usize) -> usize {
    let Some(handle) = slot(descriptor) else {
        return usize::MAX;
    };
    unsafe { handle.write(Handle::EMPTY) };
    0
}

pub fn seek(descriptor: usize, offset: isize, origin: usize) -> usize {
    let Some(slot) = slot(descriptor) else {
        return usize::MAX;
    };
    let handle = unsafe { &mut *slot };
    let base = match origin {
        0 => 0usize,
        1 => handle.cursor,
        2 => handle.len,
        _ => return usize::MAX,
    };
    let Some(target) = base
        .checked_add_signed(offset)
        .filter(|&next| next <= handle.len)
    else {
        return usize::MAX;
    };
    handle.cursor = target;
    target
}

pub fn stage_create(address: usize, path_len: usize, len: usize) -> usize {
    if !(1..=PATH_BYTES).contains(&path_len) || len > FILE_BYTES {
        return usize::MAX;
    }
    let Some(data_address) = address.checked_add(path_len) else {
        return usize::MAX;
    };
    let files = unsafe { &mut *HANDLES };
    let mut create = PendingCreate {
        path: [0; PATH_BYTES],
        path_len,
        bytes: [0; FILE_BYTES],
        len,
    };
    let path = &mut create.path[..path_len];
    if files.create.is_some()
        || !paging::copy_user_bytes(address, path)
        || path.last() == Some(&b'/')
        || !path
            .split(|&byte| byte == b'/')
            .filter(|part| !part.is_empty())
            .all(valid_name)
        || (len != 0 && !paging::copy_user_bytes(data_address, &mut create.bytes[..len]))
    {
        return usize::MAX;
    }
    files.create = Some(create);
    crate::machine::log(format_args!("user: file creation staged\n"));
    0
}
