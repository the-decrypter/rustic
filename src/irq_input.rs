use core::sync::atomic::{AtomicUsize, Ordering};

use crate::machine::{input, out};

const CONTROL: u16 = 0x64;
const DATA: u16 = 0x60;
const CAPACITY: usize = 128;
const AUXILIARY: usize = 1 << 8;
static SAMPLES: [AtomicUsize; CAPACITY] = [const { AtomicUsize::new(0) }; CAPACITY];
static WRITE_INDEX: AtomicUsize = AtomicUsize::new(0);
static READ_INDEX: AtomicUsize = AtomicUsize::new(0);
static KEYBOARD_IRQS: AtomicUsize = AtomicUsize::new(0);
static POINTER_IRQS: AtomicUsize = AtomicUsize::new(0);
static DROPPED: AtomicUsize = AtomicUsize::new(0);

pub struct Sample {
    pub byte: u8,
    pub auxiliary: bool,
}

pub fn send(port: u16, byte: u8) -> bool {
    for _ in 0..16_384 {
        let status = input(CONTROL);
        if status != 0xff && status & 2 == 0 {
            out(port, byte);
            return true;
        }
    }
    false
}

pub fn pending() -> bool {
    let status = input(CONTROL);
    status != 0xff && status & 1 != 0
}

pub fn read_controller() -> Option<Sample> {
    let status = input(CONTROL);
    if status == 0xff || status & 1 == 0 {
        return None;
    }
    let byte = input(DATA);
    (status & 0xc0 == 0).then_some(Sample {
        byte,
        auxiliary: status & 0x20 != 0,
    })
}

pub fn configure(pointer: bool) -> bool {
    // Leave the firmware's translation and clock configuration intact. Only change
    // the two controller bits that govern delivery of keyboard and auxiliary IRQs.
    for _ in 0..32 {
        if !pending() {
            break;
        }
        input(DATA);
    }
    if pending() || !send(CONTROL, 0x20) {
        return false;
    }
    for _ in 0..16_384 {
        if let Some(sample) = read_controller() {
            if sample.auxiliary {
                continue;
            }
            let enabled = if pointer { 3 } else { 1 };
            return send(CONTROL, 0x60) && send(DATA, (sample.byte & !3) | enabled);
        }
    }
    false
}

// The two interrupt gates serialize producers on the one running CPU. The
// foreground loop is the single consumer. Publish a slot before moving its index.
pub fn capture() {
    let Some(sample) = read_controller() else {
        return;
    };
    let count = if sample.auxiliary {
        &POINTER_IRQS
    } else {
        &KEYBOARD_IRQS
    };
    count.fetch_add(1, Ordering::Relaxed);
    let head = WRITE_INDEX.load(Ordering::Relaxed);
    let tail = READ_INDEX.load(Ordering::Acquire);
    if head.wrapping_sub(tail) == CAPACITY {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let encoded = usize::from(sample.byte) | if sample.auxiliary { AUXILIARY } else { 0 };
    SAMPLES[head % CAPACITY].store(encoded, Ordering::Relaxed);
    WRITE_INDEX.store(head.wrapping_add(1), Ordering::Release);
}

pub fn queued() -> bool {
    READ_INDEX.load(Ordering::Relaxed) != WRITE_INDEX.load(Ordering::Acquire)
}

pub fn take() -> Option<Sample> {
    let tail = READ_INDEX.load(Ordering::Relaxed);
    if tail == WRITE_INDEX.load(Ordering::Acquire) {
        return None;
    }
    let value = SAMPLES[tail % CAPACITY].load(Ordering::Relaxed);
    READ_INDEX.store(tail.wrapping_add(1), Ordering::Release);
    Some(Sample {
        byte: value as u8,
        auxiliary: value & AUXILIARY != 0,
    })
}

pub fn stats() -> (usize, usize, usize) {
    (
        KEYBOARD_IRQS.load(Ordering::Relaxed),
        POINTER_IRQS.load(Ordering::Relaxed),
        DROPPED.load(Ordering::Relaxed),
    )
}
