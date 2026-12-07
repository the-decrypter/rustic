use core::marker::PhantomData;
use core::ptr::{addr_of, addr_of_mut, null};

use crate::paging;
use crate::storage::Storage;

const FIRST_FD: usize = 3;
const HANDLE_COUNT: usize = 4;
const PATH_BYTES: usize = 96;

#[derive(Clone, Copy)]
struct Handle {
    bytes: *const u8,
    len: usize,
    cursor: usize,
}

impl Handle {
    const EMPTY: Self = Self {
        bytes: null(),
        len: 0,
        cursor: 0,
    };
}

static mut VOLUME: *const Storage = null();
static mut HANDLES: [Handle; HANDLE_COUNT] = [Handle::EMPTY; HANDLE_COUNT];

pub struct Scope<'a> {
    _volume: PhantomData<&'a Storage>,
}

/// Keep the immutable storage borrow alive until the synchronous user task exits.
/// The user process reaches these handles only through the non-reentrant syscall gate.
pub fn attach(volume: &Storage) -> Scope<'_> {
    unsafe {
        assert!(addr_of!(VOLUME).read().is_null());
        addr_of_mut!(HANDLES).write([Handle::EMPTY; HANDLE_COUNT]);
        addr_of_mut!(VOLUME).write(volume);
    }
    Scope {
        _volume: PhantomData,
    }
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        unsafe {
            addr_of_mut!(VOLUME).write(null());
            addr_of_mut!(HANDLES).write([Handle::EMPTY; HANDLE_COUNT]);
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
    let handles = unsafe { &mut *addr_of_mut!(HANDLES) };
    let Some(index) = handles.iter().position(|handle| handle.bytes.is_null()) else {
        return usize::MAX;
    };
    handles[index] = Handle {
        bytes: bytes.as_ptr(),
        len: bytes.len(),
        cursor: 0,
    };
    FIRST_FD + index
}

fn slot(descriptor: usize) -> Option<*mut Handle> {
    let index = descriptor.checked_sub(FIRST_FD)?;
    if index >= HANDLE_COUNT {
        return None;
    }
    let handle = unsafe { addr_of_mut!(HANDLES).cast::<Handle>().add(index) };
    (!unsafe { handle.read() }.bytes.is_null()).then_some(handle)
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
    let bytes = unsafe { core::slice::from_raw_parts(handle.bytes.add(handle.cursor), count) };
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
