use crate::framebuffer::{Framebuffer, Rect};
use crate::graphite::Line;
use crate::machine::{Key, log};
use core::fmt::Write;

// Decimal entry is kept as text so typing "0.05" preserves both zeros.
pub struct Calculator {
    entry: [u8; 32],
    len: usize,
    accumulator: f64,
    operation: Option<u8>,
    fresh: bool,
    error: bool,
}
const KEYS: [&[u8]; 20] = [
    b"C", b"+/-", b"%", b"/", b"7", b"8", b"9", b"*", b"4", b"5", b"6", b"-", b"1", b"2", b"3",
    b"+", b"<", b"0", b".", b"=",
];
impl Calculator {
    pub fn new() -> Self {
        let mut entry = [0; 32];
        entry[0] = b'0';
        Self {
            entry,
            len: 1,
            accumulator: 0.0,
            operation: None,
            fresh: true,
            error: false,
        }
    }
    fn value(&self) -> f64 {
        core::str::from_utf8(&self.entry[..self.len])
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.0)
    }
    fn set(&mut self, n: f64) {
        if !n.is_finite() || n.abs() >= 1e12 {
            self.error = true;
            self.fresh = true;
            self.operation = None;
            return;
        }
        let mut buf = [0; 32];
        let mut line = Line {
            remaining: &mut buf,
        };
        let _ = write!(line, "{:.5}", n);
        let mut len = 32 - line.remaining.len();
        while len > 0 && buf[len - 1] == b'0' {
            len -= 1;
        }
        if len > 0 && buf[len - 1] == b'.' {
            len -= 1;
        }
        if &buf[..len] == b"-0" {
            buf[0] = b'0';
            len = 1;
        }
        self.entry[..len].copy_from_slice(&buf[..len]);
        self.len = len;
        self.fresh = true;
    }
    fn input(&mut self, key: &[u8]) {
        if key == b"C" {
            *self = Self::new();
            return;
        }
        if self.error {
            if key.len() == 1 && key[0].is_ascii_digit() {
                *self = Self::new();
            } else {
                return;
            }
        }
        match key {
            b"+" | b"-" | b"*" | b"/" | b"=" => {
                let mut value = self.value();
                if let Some(op) = self.operation
                    && !self.fresh
                {
                    value = match op {
                        b'+' => self.accumulator + value,
                        b'-' => self.accumulator - value,
                        b'*' => self.accumulator * value,
                        _ => self.accumulator / value,
                    };
                    self.set(value);
                    if self.error {
                        return;
                    }
                }
                self.accumulator = value;
                self.operation = if key == b"=" { None } else { Some(key[0]) };
                self.fresh = true;
                if key == b"=" {
                    log(format_args!(
                        "calculator: result {}\n",
                        core::str::from_utf8(&self.entry[..self.len]).unwrap_or("")
                    ));
                }
            }
            b"+/-" => {
                self.set(-self.value());
                self.fresh = false;
            }
            b"%" => {
                self.set(self.value() / 100.0);
                self.fresh = false;
            }
            b"<" => {
                self.len = self.len.saturating_sub(1);
                if self.len == 0 || &self.entry[..self.len] == b"-" {
                    self.entry[0] = b'0';
                    self.len = 1;
                }
                self.fresh = false;
            }
            [c] if c.is_ascii_digit() || *c == b'.' => {
                if self.fresh {
                    self.len = 1;
                    self.entry[0] = b'0';
                    self.fresh = false;
                }
                if *c == b'.' && self.entry[..self.len].contains(&b'.') {
                    return;
                }
                if self.len == 1 && self.entry[0] == b'0' && *c != b'.' {
                    self.len = 0;
                }
                if self.len < 12 {
                    self.entry[self.len] = *c;
                    self.len += 1;
                }
            }
            _ => {}
        }
    }
    pub fn key(&mut self, key: Key) {
        match key {
            Key::Enter => self.input(b"="),
            Key::Backspace => self.input(b"<"),
            Key::Delete | Key::Character(b'c' | b'C') => self.input(b"C"),
            Key::Character(c) => self.input(&[c]),
            _ => {}
        }
    }
    fn button(r: Rect, s: usize, i: usize) -> Rect {
        let w = r.w.saturating_sub(12 * s) / 4;
        let h = r.h.saturating_sub(63 * s) / 5;
        Rect::new(
            r.x + 6 * s + i % 4 * w,
            r.y + 53 * s + i / 4 * h,
            w.saturating_sub(2 * s),
            h.saturating_sub(2 * s),
        )
    }
    pub fn click(&mut self, r: Rect, s: usize, x: usize, y: usize) {
        for (i, label) in KEYS.iter().enumerate() {
            if Self::button(r, s, i).contains(x, y) {
                self.input(label);
                return;
            }
        }
    }
    pub fn draw(&self, fb: &Framebuffer, r: Rect, s: usize) {
        let text = if self.error {
            b"Math error".as_slice()
        } else {
            &self.entry[..self.len]
        };
        fb.rect(r.x + 5 * s, r.y + 19 * s, r.w - 10 * s, 29 * s, 27);
        fb.text(
            r.right().saturating_sub((text.len() * 12 + 10) * s),
            r.y + 25 * s,
            2 * s,
            text,
            235,
        );
        if let Some(op) = self.operation {
            fb.text(r.x + 9 * s, r.y + 31 * s, s, &[op], 164);
        }
        for (i, label) in KEYS.iter().enumerate() {
            let b = Self::button(r, s, i);
            fb.rect(
                b.x,
                b.y,
                b.w,
                b.h,
                if *label == b"=" {
                    100
                } else if i % 4 == 3 {
                    62
                } else {
                    44
                },
            );
            fb.text(
                b.x + b.w.saturating_sub(label.len() * 6 * s) / 2,
                b.y + b.h.saturating_sub(7 * s) / 2,
                s,
                label,
                232,
            );
        }
    }
}
