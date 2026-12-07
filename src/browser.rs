//! Text extraction adapts show() from browserengineering/book, src/lab1.py.
//! The upstream MIT notice is in licenses/browser-engineering.txt.
use crate::framebuffer::{Framebuffer, Rect};
use crate::machine::{self, Key};
use crate::storage::Storage;

const PORT: u16 = 0x2f8;
const HOME: &[u8] = b"<h1>Welcome to Graphite Browser</h1><p>Read public websites and local HTML files.</p><p>Choose Web demo for a live HTTPS page. Click the address field to enter another site or a local file path.</p><p>Follow a numbered link by entering its number in the address field. Use Back to return to the previous site.</p>";
const CAP: usize = 8192;

pub struct Browser {
    address: [u8; 192],
    len: usize,
    editing: bool,
    raw: [u8; CAP],
    received: usize,
    waiting: bool,
    last_byte: u64,
    text: [u8; CAP],
    used: usize,
    scroll: usize,
}
impl Browser {
    pub fn new() -> Self {
        let mut b = Self {
            address: [0; 192],
            len: 0,
            editing: false,
            raw: [0; CAP],
            received: 0,
            waiting: false,
            last_byte: 0,
            text: [0; CAP],
            used: 0,
            scroll: 0,
        };
        b.home();
        b
    }
    fn address(&mut self, s: &[u8]) {
        self.len = s.len().min(self.address.len());
        self.address[..self.len].copy_from_slice(&s[..self.len]);
    }
    pub fn local(&mut self, name: &[u8], data: &[u8]) {
        self.address(name);
        self.page(data);
    }
    fn page(&mut self, data: &[u8]) {
        self.waiting = false;
        self.editing = false;
        self.scroll = 0;
        self.used = render_text(data, &mut self.text);
    }
    fn home(&mut self) {
        self.address(b"rustic:home");
        self.page(HOME);
    }
    fn edit(&mut self) {
        if !self.waiting {
            self.len = 0;
            self.editing = true;
        }
    }
    fn load(&mut self, storage: &Storage) {
        self.editing = false;
        if self.len > 0
            && self.len < self.address.len()
            && self.address[..self.len].iter().all(u8::is_ascii_digit)
        {
            self.address.copy_within(..self.len, 1);
            self.address[0] = b'@';
            self.len += 1;
        }
        let address = &self.address[..self.len];
        if address == b"rustic:home" || address.is_empty() {
            self.home();
            return;
        }
        if let Some(data) = storage.file_at(address) {
            self.page(data);
            machine::log(format_args!(
                "browser: opened local file ({} bytes)\n",
                data.len()
            ));
            return;
        }
        if address.starts_with(b"/") {
            self.page(b"Local file not found.");
            return;
        }
        if machine::input(PORT + 5) == 0xff {
            self.page(b"Web connection unavailable. Start the Windows browser bridge, or open a local HTML file.");
            return;
        }
        machine::out(PORT + 1, 0);
        machine::out(PORT + 3, 0x80);
        machine::out(PORT, 1);
        machine::out(PORT + 1, 0);
        machine::out(PORT + 3, 3);
        machine::out(PORT + 2, 7);
        machine::out(PORT + 4, 3);
        if !send(b"G") || !send(address) || !send(b"\n") {
            self.page(b"Web connection unavailable.");
            return;
        }
        self.page(b"Loading page...");
        self.received = 0;
        self.waiting = true;
        self.last_byte = machine::ticks();
    }
    pub fn editing(&self) -> bool {
        self.editing
    }
    pub fn poll(&mut self) -> bool {
        if !self.waiting {
            return false;
        }
        for _ in 0..128 {
            let status = machine::input(PORT + 5);
            if status == 0xff || status & 1 == 0 {
                break;
            }
            let byte = machine::input(PORT);
            self.last_byte = machine::ticks();
            if byte == 0 || self.received == CAP {
                self.used = render_text(&self.raw[..self.received], &mut self.text);
                self.waiting = false;
                machine::log(format_args!("browser: received {} bytes\n", self.received));
                return true;
            }
            self.raw[self.received] = byte;
            self.received += 1;
            if self.received % 8 == 0 {
                send(b"+\n");
            }
        }
        if machine::ticks().wrapping_sub(self.last_byte) > 2000 {
            self.page(b"Web connection timed out. Check the Windows browser bridge and try again.");
            return true;
        }
        false
    }
    pub fn key(&mut self, key: Key, storage: &Storage) {
        if self.editing {
            match key {
                Key::Character(c) if self.len < self.address.len() => {
                    self.address[self.len] = c;
                    self.len += 1;
                }
                Key::Backspace => self.len = self.len.saturating_sub(1),
                Key::Enter => self.load(storage),
                _ => {}
            }
            return;
        }
        match key {
            Key::Control(b'l') => self.edit(),
            Key::Home => self.home(),
            Key::Up => self.scroll = self.scroll.saturating_sub(1),
            Key::Down => self.scroll += 1,
            Key::PageDown => self.scroll += 6,
            Key::PageUp => self.scroll = self.scroll.saturating_sub(6),
            _ => {}
        }
    }
    pub fn click(&mut self, r: Rect, x: usize, y: usize, s: usize, storage: &Storage) {
        let dy = (y - r.y) / s;
        let dx = (x - r.x) / s;
        if (19..34).contains(&dy) {
            if dx < 41 {
                self.home();
            } else if dx < 112 {
                self.address(b"https://example.org");
                self.load(storage);
            } else if dx < 155 {
                self.address(b"@back");
                self.load(storage);
            } else if dx < 189 {
                self.key(Key::PageUp, storage);
            } else {
                self.key(Key::PageDown, storage);
            }
        } else if (36..53).contains(&dy) {
            if x + 34 * s >= r.right() {
                self.load(storage);
            } else {
                self.edit();
            }
        }
    }
    pub fn fit(&mut self, r: Rect, s: usize) {
        let cols = (r.w.saturating_sub(18 * s) / (6 * s)).max(1);
        let rows = (r.h.saturating_sub(66 * s) / (10 * s)).max(1);
        self.scroll = self.scroll.min(
            lines(&self.text[..self.used], cols)
                .count()
                .saturating_sub(rows),
        );
    }
    pub fn draw(&self, fb: &Framebuffer, r: Rect, s: usize) {
        let x = r.x + 7 * s;
        fb.text(
            x,
            r.y + 23 * s,
            s,
            b"Home   Web demo    Back   Up   Down",
            215,
        );
        fb.rect(x, r.y + 36 * s, r.w.saturating_sub(48 * s), 16 * s, 48);
        let cols = (r.w.saturating_sub(62 * s) / (6 * s)).max(1);
        let addr = &self.address[self.len.saturating_sub(cols)..self.len];
        fb.text(
            x + 4 * s,
            r.y + 40 * s,
            s,
            if self.editing && addr.is_empty() {
                b"Type address..."
            } else {
                addr
            },
            230,
        );
        fb.text(r.right() - 30 * s, r.y + 40 * s, s, b"Go", 230);
        let cols = (r.w.saturating_sub(18 * s) / (6 * s)).max(1);
        let rows = r.h.saturating_sub(66 * s) / (10 * s);
        for (n, line) in lines(&self.text[..self.used], cols)
            .skip(self.scroll)
            .take(rows)
            .enumerate()
        {
            fb.text(x, r.y + (59 + n * 10) * s, s, line, 218);
        }
    }
}
fn send(data: &[u8]) -> bool {
    for &byte in data {
        if !(0..16384).any(|_| machine::input(PORT + 5) & 0x20 != 0) {
            return false;
        }
        machine::out(PORT, byte);
    }
    true
}
fn lines(mut text: &[u8], cols: usize) -> impl Iterator<Item = &[u8]> {
    core::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let limit = cols.min(text.len());
        let chunk = &text[..limit];
        let (end, next) = if let Some(n) = chunk.iter().position(|&c| c == b'\n') {
            (n, n + 1)
        } else if text.len() > limit
            && let Some(n) = chunk.iter().rposition(|&c| c == b' ')
        {
            (n, n + 1)
        } else {
            (limit, limit)
        };
        let line = &text[..end];
        text = &text[next..];
        Some(line)
    })
}
fn render_text(html: &[u8], out: &mut [u8]) -> usize {
    let mut n = 0;
    let mut i = 0;
    while i < html.len() && n < out.len() {
        if html[i] == b'<'
            && let Some(end) = html[i..].iter().position(|&c| c == b'>')
        {
            let tag = &html[i + 1..i + end];
            i += end + 1;
            if (tag.starts_with(b"/") || tag.eq_ignore_ascii_case(b"br"))
                && n > 0
                && out[n - 1] != b'\n'
            {
                out[n] = b'\n';
                n += 1;
            }
            continue;
        }
        let c = html[i];
        i += 1;
        if c.is_ascii_whitespace() {
            if n > 0 && !out[n - 1].is_ascii_whitespace() {
                out[n] = b' ';
                n += 1;
            }
        } else if c.is_ascii_graphic() {
            out[n] = c;
            n += 1;
        }
    }
    n
}
