use core::ptr::{read_volatile, write_bytes, write_volatile};

pub const PAGE_BYTES: usize = 4096;
pub const FRAME_COUNT: usize = u64::BITS as usize;

pub struct FramePool {
    base: usize,
    used: u64,
}

struct Frame {
    address: usize,
    index: usize,
}

impl FramePool {
    /// `base` must describe an exclusively owned, identity-mapped LoaderData region
    /// of FRAME_COUNT writable pages that remains mapped after the EFI handoff.
    pub unsafe fn new(base: usize) -> Self {
        Self { base, used: 0 }
    }

    pub fn available(&self) -> usize {
        FRAME_COUNT - self.used.count_ones() as usize
    }

    fn take(&mut self) -> Option<Frame> {
        let index = self.used.trailing_ones() as usize;
        if index == FRAME_COUNT {
            return None;
        }
        self.used |= 1 << index;
        let address = self.base + index * PAGE_BYTES;
        unsafe { write_bytes(address as *mut u8, 0, PAGE_BYTES) };
        Some(Frame { address, index })
    }

    fn release(&mut self, frame: Frame) {
        assert_eq!(frame.address, self.base + frame.index * PAGE_BYTES);
        assert_ne!(self.used & (1 << frame.index), 0);
        self.used &= !(1 << frame.index);
    }

    pub fn check(&mut self) {
        let mut frames: [Option<Frame>; FRAME_COUNT] = core::array::from_fn(|_| self.take());
        assert!(self.take().is_none());
        for (index, frame) in frames.iter().enumerate() {
            let frame = frame.as_ref().expect("missing boot frame");
            let last = (frame.address + PAGE_BYTES - 1) as *mut u8;
            unsafe { write_volatile(last, index as u8 + 1) };
        }
        for (index, slot) in frames.iter_mut().enumerate() {
            let frame = slot.take().expect("missing boot frame");
            let last = (frame.address + PAGE_BYTES - 1) as *mut u8;
            assert_eq!(unsafe { read_volatile(last) }, index as u8 + 1);
            self.release(frame);
            let reused = self.take().expect("released boot frame was unavailable");
            assert_eq!(reused.index, index);
            assert_eq!(unsafe { read_volatile(last) }, 0);
            // Hold the frame until the rest of the original allocations are checked.
            *slot = Some(reused);
        }
        for frame in frames.into_iter().flatten() {
            self.release(frame);
        }
        assert_eq!(self.available(), FRAME_COUNT);
    }
}
