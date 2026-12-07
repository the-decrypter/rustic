use core::marker::PhantomData;
use core::ptr::{addr_of, addr_of_mut, null};

use crate::paging;
use crate::storage::{FILE_BYTES, FileRevision, Kind, Storage, valid_name};

const FIRST_FD: usize = 3;
const HANDLE_COUNT: usize = 4;
const PATH_BYTES: usize = 96;
const ARG_BYTES: usize = 64;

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
    write: Option<PendingWrite>,
    argument: [u8; ARG_BYTES],
    argument_len: usize,
}

pub(crate) struct PendingWrite {
    path: [u8; PATH_BYTES],
    path_len: usize,
    bytes: [u8; FILE_BYTES],
    len: usize,
    expected: Option<FileRevision>,
}

impl PendingWrite {
    pub fn path(&self) -> &[u8] {
        &self.path[..self.path_len]
    }

    pub fn commit(&self, volume: &mut Storage) -> Result<(), &'static [u8]> {
        let data = &self.bytes[..self.len];
        match self.expected {
            Some(expected) => volume.replace_file_at(self.path(), expected, data),
            None => volume.create_file_at(self.path(), data).map(|_| ()),
        }
    }

    pub fn target(&self) -> Option<crate::storage::Id> {
        self.expected.map(|revision| revision.id)
    }
}

impl FileTable {
    pub fn new(argument: &[u8]) -> Self {
        let mut bytes = [0; ARG_BYTES];
        bytes[..argument.len()].copy_from_slice(argument);
        Self {
            handles: [Handle::EMPTY; HANDLE_COUNT],
            write: None,
            argument: bytes,
            argument_len: argument.len(),
        }
    }

    pub fn take_write(&mut self) -> Option<PendingWrite> {
        self.write.take()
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

fn read_path(address: usize, len: usize, path: &mut [u8; PATH_BYTES]) -> Option<&[u8]> {
    if len == 0 || len > path.len() || !paging::copy_user_bytes(address, &mut path[..len]) {
        return None;
    }
    Some(&path[..len])
}

pub fn open(path_address: usize, path_len: usize) -> usize {
    let mut buffer = [0; PATH_BYTES];
    let Some(path) = read_path(path_address, path_len, &mut buffer) else {
        return usize::MAX;
    };
    let Some(volume) = (unsafe { addr_of!(VOLUME).read().as_ref() }) else {
        return usize::MAX;
    };
    let Some(bytes) = volume.file_at(path) else {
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

pub fn stat(address: usize, len: usize, field: usize) -> usize {
    let mut buffer = [0; PATH_BYTES];
    let Some(path) = read_path(address, len, &mut buffer) else {
        return usize::MAX;
    };
    let volume = unsafe { &*VOLUME };
    let Some((kind, _, size)) = volume.stat(path) else {
        return usize::MAX;
    };
    match (kind, field) {
        (Kind::Folder, 0) => 1,
        (Kind::File, 0) => 2,
        (_, 1) => size,
        _ => usize::MAX,
    }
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

pub fn stage_write(address: usize, path_len: usize, len: usize, replace: bool) -> usize {
    let volume = unsafe { &*VOLUME };
    if !(1..=PATH_BYTES).contains(&path_len) || len > volume.file_limit() {
        return usize::MAX;
    }
    let Some(data_address) = address.checked_add(path_len) else {
        return usize::MAX;
    };
    let files = unsafe { &mut *HANDLES };
    let mut write = PendingWrite {
        path: [0; PATH_BYTES],
        path_len,
        bytes: [0; FILE_BYTES],
        len,
        expected: None,
    };
    let path = &mut write.path[..path_len];
    if files.write.is_some()
        || !paging::copy_user_bytes(address, path)
        || path.last() == Some(&b'/')
        || !path
            .split(|&byte| byte == b'/')
            .filter(|part| !part.is_empty())
            .all(valid_name)
        || (len != 0 && !paging::copy_user_bytes(data_address, &mut write.bytes[..len]))
    {
        return usize::MAX;
    }
    if replace {
        let Some(revision) = volume.file_revision(path) else {
            return usize::MAX;
        };
        write.expected = Some(revision);
    }
    files.write = Some(write);
    let operation = if replace { "update" } else { "creation" };
    crate::machine::log(format_args!("user: file {operation} staged\n"));
    0
}

pub fn launch_text(destination: usize, capacity: usize) -> usize {
    let files = unsafe { &*HANDLES };
    let len = files.argument_len;
    if capacity == 0 || len == 0 {
        return len;
    }
    if capacity < len || !paging::write_user_bytes(destination, &files.argument[..len]) {
        return usize::MAX;
    }
    len
}
