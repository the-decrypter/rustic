//! Native fixed-width browser backed by the SaBA reader in saba_text.rs.
use crate::framebuffer::{Framebuffer, Rect};
use crate::machine::{self, Key};
use crate::storage::Storage;

const PORT: u16 = 0x2f8;
const HOME: &[u8] = br#"<h1>Graphite Library</h1><p>Open a page to start reading.</p><p><a href="rustic:guide">Getting started with Rustic</a></p><p><a href="https://example.org">Example Domain (live web)</a></p><p><a href="https://www.iana.org/domains/reserved">Internet domain names</a></p><p><a href="welcome.txt">Welcome note on this disk</a></p>"#;
const GUIDE:&[u8]=br#"<h1>Getting started</h1><p>Click Apps at the top left or choose an app on the shelf.</p><p>Files opens folders and documents. Use Ctrl+F to find a name. Editor saves with Ctrl+S and undoes edits with Ctrl+Z.</p><p>Browser opens underlined links. Ctrl+L opens an address. Use the arrow keys to scroll.</p><p>Calculator works with the mouse or keyboard. Press Enter for the result and C to clear.</p><p><a href="rustic:home">Return to the library</a></p>"#;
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
    links: [crate::saba_text::Link; crate::saba_text::MAX_LINKS],
    link_count: usize,
    selected: Option<usize>,
    reveal: bool,
    previous: [[u8; 192]; 8],
    previous_len: [usize; 8],
    previous_count: usize,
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
            links: [crate::saba_text::Link::EMPTY; crate::saba_text::MAX_LINKS],
            link_count: 0,
            selected: None,
            reveal: false,
            previous: [[0; 192]; 8],
            previous_len: [0; 8],
            previous_count: 0,
        };
        b.home();
        b
    }
    fn address(&mut self, s: &[u8]) {
        self.len = s.len().min(self.address.len());
        self.address[..self.len].copy_from_slice(&s[..self.len]);
    }
    pub fn local(&mut self, name: &[u8], data: &[u8]) {
        self.remember();
        self.address(name);
        self.page(data);
    }
    fn page(&mut self, data: &[u8]) {
        self.waiting = false;
        self.selected = None;
        self.reveal = false;
        self.editing = false;
        self.scroll = 0;
        (self.used, self.link_count) =
            crate::saba_text::layout(data, &mut self.text, &mut self.links);
    }
    fn home(&mut self) {
        self.address(b"rustic:home");
        self.page(HOME);
    }
    fn follow(&mut self, index: usize, storage: &Storage) {
        if index >= self.link_count {
            return;
        }
        let link = self.links[index];
        let href = &link.url[..link.len];
        let mut address = [0; 192];
        let mut used = 0;
        // Host pages provide absolute web links. For disk pages, resolve a sibling in the same folder.
        if !href.starts_with(b"/")
            && !href.contains(&b':')
            && self.address[..self.len].starts_with(b"/")
            && let Some(i) = self.address[..self.len].iter().rposition(|&c| c == b'/')
        {
            used = i + 1;
            address[..used].copy_from_slice(&self.address[..used]);
        }
        if used + href.len() > address.len() {
            self.page(b"Address too long.");
            return;
        }
        address[used..used + href.len()].copy_from_slice(href);
        used += href.len();
        self.remember();
        self.address(&address[..used]);
        self.load(storage);
    }
    fn remember(&mut self) {
        if self.len == 0 || self.editing {
            return;
        }
        if self.previous_count > 0
            && self.previous[self.previous_count - 1][..self.previous_len[self.previous_count - 1]]
                == self.address[..self.len]
        {
            return;
        }
        if self.previous_count == 8 {
            self.previous.rotate_left(1);
            self.previous_len.rotate_left(1);
            self.previous_count -= 1;
        }
        self.previous[self.previous_count] = self.address;
        self.previous_len[self.previous_count] = self.len;
        self.previous_count += 1;
    }
    fn back(&mut self, storage: &Storage) {
        if self.previous_count > 0 {
            self.previous_count -= 1;
            self.address = self.previous[self.previous_count];
            self.len = self.previous_len[self.previous_count];
            self.load(storage);
        }
    }
    fn edit(&mut self) {
        if !self.waiting {
            self.remember();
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
        if address == b"rustic:guide" {
            self.page(GUIDE);
            return;
        }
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
                let mut source = &self.raw[..self.received];
                if source.first() == Some(&30)
                    && let Some(end) = source.iter().position(|&c| c == b'\n')
                {
                    let url = &source[1..end];
                    self.len = url.len().min(self.address.len());
                    self.address[..self.len].copy_from_slice(&url[..self.len]);
                    source = &source[end + 1..];
                }
                (self.used, self.link_count) =
                    crate::saba_text::layout(source, &mut self.text, &mut self.links);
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
        if self.waiting {
            return;
        }
        match key {
            Key::Tab if self.link_count > 0 => {
                self.selected = Some(self.selected.map_or(0, |i| (i + 1) % self.link_count));
                self.reveal = true;
            }
            Key::Enter if self.selected.is_some() => self.follow(self.selected.unwrap(), storage),
            Key::Control(b'l') => self.edit(),
            Key::Home => {
                self.remember();
                self.home();
            }
            Key::Backspace => self.back(storage),
            Key::Up => self.scroll = self.scroll.saturating_sub(1),
            Key::Down => self.scroll += 1,
            Key::PageDown => self.scroll += 6,
            Key::PageUp => self.scroll = self.scroll.saturating_sub(6),
            _ => {}
        }
    }
    pub fn click(&mut self, r: Rect, x: usize, y: usize, s: usize, storage: &Storage) {
        if self.waiting {
            return;
        }
        let dy = (y - r.y) / s;
        let dx = (x - r.x) / s;
        if (19..34).contains(&dy) {
            if dx < 41 {
                self.remember();
                self.home();
            } else if dx < 112 {
                self.remember();
                self.address(b"rustic:guide");
                self.load(storage);
            } else if dx < 155 {
                self.back(storage);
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
        } else if dy >= 59 && x >= r.x + 7 * s {
            let cols = (r.w.saturating_sub(18 * s) / (6 * s)).max(1);
            let row = (dy - 59) / 10 + self.scroll;
            let line = lines(&self.text[..self.used], cols).nth(row);
            if let Some(line) = line {
                let col = (x - r.x - 7 * s) / (6 * s);
                if col < line.len() {
                    let offset = line.as_ptr().addr() - self.text.as_ptr().addr() + col;
                    if let Some(index) = self.links[..self.link_count]
                        .iter()
                        .position(|l| l.start <= offset && offset < l.end)
                    {
                        self.follow(index, storage);
                    }
                }
            }
        }
    }
    pub fn fit(&mut self, r: Rect, s: usize) {
        let cols = (r.w.saturating_sub(18 * s) / (6 * s)).max(1);
        let rows = (r.h.saturating_sub(66 * s) / (10 * s)).max(1);
        if self.reveal
            && let Some(index) = self.selected
        {
            let offset = self.links[index].start;
            if let Some(row) = lines(&self.text[..self.used], cols).position(|line| {
                let start = line.as_ptr().addr() - self.text.as_ptr().addr();
                start + line.len() > offset
            }) {
                if row < self.scroll {
                    self.scroll = row;
                } else if row >= self.scroll + rows {
                    self.scroll = row + 1 - rows;
                }
            }
            self.reveal = false;
        }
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
            b"Home   Guide       Back   Up   Down",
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
            let y = r.y + (59 + n * 10) * s;
            fb.text(x, y, s, line, 218);
            let start = line.as_ptr().addr() - self.text.as_ptr().addr();
            for (i, link) in self.links[..self.link_count].iter().enumerate() {
                let left = start.max(link.start);
                let right = (start + line.len()).min(link.end);
                if right > left {
                    fb.rect(
                        x + (left - start) * 6 * s,
                        y + 8 * s,
                        (right - left) * 6 * s - s,
                        s,
                        if self.selected == Some(i) { 245 } else { 150 },
                    );
                }
            }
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
