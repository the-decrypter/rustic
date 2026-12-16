//! Native fixed-width browser backed by the SaBA reader in saba_text.rs.
use core::fmt::Write;

use crate::framebuffer::{Framebuffer, Rect};
use crate::graphite::Line;
use crate::machine::{self, Key};
use crate::storage::Storage;

const PORT: u16 = 0x2f8;
const HOME: &[u8] = br#"<h1>Graphite Library</h1><p>Open a page to start reading.</p><p><a href="rustic:guide">Getting started with Rustic</a></p><p><a href="https://example.org">Example Domain (live web)</a></p><p><a href="https://www.iana.org/domains/reserved">Internet domain names</a></p><p><a href="https://www.python.org/">Python.org (web with images)</a></p><p><a href="welcome.txt">Welcome note on this disk</a></p>"#;
const GUIDE:&[u8]=br#"<h1>Getting started</h1><p>Click Apps at the top left or choose an app on the shelf.</p><p>Files opens folders and documents. Use Ctrl+F to find a name. Editor saves with Ctrl+S and undoes edits with Ctrl+Z.</p><p>Browser opens underlined links. Ctrl+L opens an address. Use the arrow keys to scroll.</p><p>Calculator works with the mouse or keyboard. Press Enter for the result and C to clear.</p><p><a href="rustic:home">Return to the library</a></p>"#;
const CAP: usize = 8192;
const WIRE_CAP: usize = 24576;
const MAX_WIDTH: usize = 112;
const MAX_HEIGHT: usize = 72;

#[derive(Clone, Copy)]
struct HistoryEntry {
    address: [u8; 192],
    len: usize,
}

struct History {
    entries: [HistoryEntry; 8],
    len: usize,
}

impl History {
    const EMPTY: Self = Self {
        entries: [HistoryEntry {
            address: [0; 192],
            len: 0,
        }; 8],
        len: 0,
    };

    fn push(&mut self, entry: HistoryEntry) {
        if self.len == self.entries.len() {
            self.entries.rotate_left(1);
            self.len -= 1;
        }
        self.entries[self.len] = entry;
        self.len += 1;
    }

    fn pop(&mut self) -> Option<HistoryEntry> {
        self.len = self.len.checked_sub(1)?;
        Some(self.entries[self.len])
    }
}

// The same bounds position each label and handle its click.
const TOOLBAR: [(usize, &[u8]); 7] = [
    (0, b"Home"),
    (36, b"Guide"),
    (78, b"Back"),
    (114, b"Forward"),
    (168, b"Reload"),
    (216, b"Up"),
    (240, b"Down"),
];

pub struct Browser {
    address: [u8; 192],
    len: usize,
    editing: bool,
    finding: bool,
    searched: bool,
    hit: Option<usize>,
    hit_position: usize,
    hit_total: usize,
    draft: [u8; 192],
    draft_len: usize,
    raw: [u8; WIRE_CAP],
    photo: [u8; MAX_WIDTH * MAX_HEIGHT],
    photo_size: (usize, usize),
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
    anchor: Option<usize>,
    previous: History,
    next: History,
}
impl Browser {
    pub fn new() -> Self {
        let mut b = Self {
            address: [0; 192],
            len: 0,
            editing: false,
            finding: false,
            searched: false,
            hit: None,
            hit_position: 0,
            hit_total: 0,
            draft: [0; 192],
            draft_len: 0,
            raw: [0; WIRE_CAP],
            photo: [0; MAX_WIDTH * MAX_HEIGHT],
            photo_size: (0, 0),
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
            anchor: None,
            previous: History::EMPTY,
            next: History::EMPTY,
        };
        b.home();
        b
    }
    fn address(&mut self, s: &[u8]) {
        self.len = s.len().min(self.address.len());
        self.address[..self.len].copy_from_slice(&s[..self.len]);
    }
    pub fn local(&mut self, name: &[u8], data: &[u8]) {
        self.navigate(name);
        self.page(data);
    }
    fn page(&mut self, data: &[u8]) {
        self.page_at(data, b"");
    }

    fn page_at(&mut self, data: &[u8], fragment: &[u8]) {
        self.waiting = false;
        self.photo_size = (0, 0);
        self.finding = false;
        self.hit = None;
        self.selected = None;
        self.reveal = false;
        self.editing = false;
        self.scroll = 0;
        (self.used, self.link_count, self.anchor) =
            crate::saba_text::layout(data, &mut self.text, &mut self.links, fragment);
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
        let (current, _) = split_fragment(&self.address[..self.len]);
        let (file, fragment) = split_fragment(href);
        let mut resolved = [0; 192];
        let target = if href.starts_with(b"/")
            || (!file.contains(&b':')
                && (current.starts_with(b"/") || storage.file_at(current).is_some()))
        {
            let len = if file.is_empty() {
                resolved[..current.len()].copy_from_slice(current);
                Some(current.len())
            } else {
                resolve_disk_link(current, file, &mut resolved)
            };
            let Some(len) =
                len.filter(|&len| fragment.is_empty() || len + fragment.len() < resolved.len())
            else {
                self.page(b"Address too long.");
                return;
            };
            if fragment.is_empty() {
                &resolved[..len]
            } else {
                resolved[len] = b'#';
                resolved[len + 1..len + 1 + fragment.len()].copy_from_slice(fragment);
                &resolved[..len + 1 + fragment.len()]
            }
        } else {
            href
        };
        self.navigate(target);
        self.load(storage);
    }
    fn current_entry(&self) -> HistoryEntry {
        HistoryEntry {
            address: self.address,
            len: self.len,
        }
    }

    fn navigate(&mut self, address: &[u8]) {
        if self.address[..self.len] != *address {
            self.previous.push(self.current_entry());
            self.next.len = 0;
            self.address(address);
        }
    }

    fn travel(&mut self, forward: bool, storage: &Storage) {
        let current = self.current_entry();
        let (from, to) = if forward {
            (&mut self.next, &mut self.previous)
        } else {
            (&mut self.previous, &mut self.next)
        };
        if let Some(entry) = from.pop() {
            to.push(current);
            self.address(&entry.address[..entry.len]);
            self.load(storage);
        }
    }
    fn edit(&mut self) {
        self.finding = false;
        self.hit = None;
        if !self.waiting && !self.editing {
            self.draft_len = 0;
            self.editing = true;
        }
    }

    fn go(&mut self, storage: &Storage) {
        if self.editing && self.draft_len != 0 {
            let draft = self.draft;
            self.navigate(&draft[..self.draft_len]);
        }
        self.load(storage);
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
        // Copy the address so the fragment can be borrowed while updating the document.
        let local_address = self.address;
        let (path, fragment) = split_fragment(&local_address[..self.len]);
        if let Some(data) = storage.file_at(path) {
            self.page_at(data, fragment);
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
        if !send(b"\nG") || !send(address) || !send(b"\n") {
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

    pub fn finding(&self) -> bool {
        self.finding
    }

    fn find_match(&mut self, forward: bool) {
        let query = &self.draft[..self.draft_len];
        if query.is_empty() {
            return;
        }
        let text = &self.text[..self.used];
        let matches = text
            .windows(query.len())
            .enumerate()
            .filter_map(|(index, window)| window.eq_ignore_ascii_case(query).then_some(index));
        self.hit = if forward {
            matches
                .clone()
                .find(|&index| self.hit.is_none_or(|last| index > last))
                .or_else(|| matches.clone().next())
        } else {
            matches
                .clone()
                .rev()
                .find(|&index| self.hit.is_none_or(|last| index < last))
                .or_else(|| matches.clone().next_back())
        };
        self.searched = true;
        self.anchor = self.hit;
        if let Some(offset) = self.hit {
            let mut position = 0;
            let mut total = 0;
            for match_offset in matches {
                total += 1;
                position += usize::from(match_offset <= offset);
            }
            self.hit_position = position;
            self.hit_total = total;
            machine::log(format_args!("browser: found text at {offset}\n"));
            machine::log(format_args!("browser: match {position}/{total}\n"));
        } else {
            machine::log(format_args!("browser: no match\n"));
        }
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
            if byte == 0 || self.received == WIRE_CAP {
                let mut source = &self.raw[..self.received];
                if source.first() == Some(&30)
                    && let Some(end) = source.iter().position(|&c| c == b'\n')
                {
                    let url = &source[1..end];
                    self.len = url.len().min(self.address.len());
                    self.address[..self.len].copy_from_slice(&url[..self.len]);
                    source = &source[end + 1..];
                }
                if let Some(boundary) = source.iter().position(|&c| c == 31) {
                    self.photo_size =
                        decode_photo(&source[boundary + 1..], &mut self.photo).unwrap_or((0, 0));
                    source = &source[..boundary];
                }
                if self.photo_size.0 != 0 {
                    machine::log(format_args!(
                        "browser: image {}x{}\n",
                        self.photo_size.0, self.photo_size.1
                    ));
                }
                (self.used, self.link_count, self.anchor) =
                    crate::saba_text::layout(source, &mut self.text, &mut self.links, b"");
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
        if self.finding {
            match key {
                Key::Enter | Key::Down | Key::Control(b'f') => self.find_match(true),
                Key::Up => self.find_match(false),
                Key::Escape => {
                    self.finding = false;
                    self.hit = None;
                }
                Key::Control(b'l') => self.edit(),
                Key::Character(c) if self.draft_len < self.draft.len() => {
                    self.draft[self.draft_len] = c;
                    self.draft_len += 1;
                    self.hit = None;
                    self.searched = false;
                }
                Key::Backspace => {
                    self.draft_len = self.draft_len.saturating_sub(1);
                    self.hit = None;
                    self.searched = false;
                }
                _ => {}
            }
            return;
        }
        if self.editing {
            match key {
                Key::Character(c) if self.draft_len < self.draft.len() => {
                    self.draft[self.draft_len] = c;
                    self.draft_len += 1;
                }
                Key::Backspace => self.draft_len = self.draft_len.saturating_sub(1),
                Key::Enter => self.go(storage),
                Key::Escape => self.editing = false,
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
            Key::Control(b'f') => {
                self.finding = true;
                self.draft_len = 0;
                self.searched = false;
                self.hit = None;
            }
            Key::Control(b'r') => self.load(storage),
            Key::Home => {
                self.navigate(b"rustic:home");
                self.home();
            }
            Key::Backspace | Key::Left => self.travel(false, storage),
            Key::Right => self.travel(true, storage),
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
            if let Some(button) = TOOLBAR
                .iter()
                .position(|(start, label)| dx >= *start && dx < start + label.len() * 6 + 10)
            {
                match button {
                    0 => {
                        self.navigate(b"rustic:home");
                        self.home();
                    }
                    1 => {
                        self.navigate(b"rustic:guide");
                        self.load(storage);
                    }
                    2 => self.travel(false, storage),
                    3 => self.travel(true, storage),
                    4 => self.load(storage),
                    5 => self.key(Key::PageUp, storage),
                    _ => self.key(Key::PageDown, storage),
                }
            }
        } else if (36..53).contains(&dy) {
            if self.finding {
                if x >= r.right().saturating_sub(66 * s) {
                    self.find_match(x >= r.right().saturating_sub(34 * s));
                }
            } else if x + 34 * s >= r.right() {
                self.go(storage);
            } else {
                self.edit();
            }
        } else if dy >= 59 && x >= r.x + 7 * s {
            let cols = (r.w.saturating_sub(18 * s) / (6 * s)).max(1);
            let row = (dy - 59) / 10 + self.scroll;
            let pictures = self.picture_rows();
            if row > 0 && row <= pictures {
                return;
            }
            let row = if row == 0 { 0 } else { row - pictures };
            let line = lines(&self.text[..self.used], cols).nth(row);
            if let Some(line) = line {
                let col = (x - r.x - 7 * s) / (6 * s) + usize::from(line.first() == Some(&2));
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
    fn picture_rows(&self) -> usize {
        if self.photo_size.0 == 0 {
            0
        } else {
            self.photo_size.1.div_ceil(10) + 1
        }
    }
    pub fn fit(&mut self, r: Rect, s: usize) {
        let cols = (r.w.saturating_sub(18 * s) / (6 * s)).max(1);
        let rows = (r.h.saturating_sub(66 * s) / (10 * s)).max(1);
        if let Some(offset) = self.anchor.take()
            && let Some(row) = lines(&self.text[..self.used], cols).position(|line| {
                line.as_ptr().addr() - self.text.as_ptr().addr() + line.len() > offset
            })
        {
            self.scroll = if row == 0 {
                0
            } else {
                row + self.picture_rows()
            };
        }
        if self.reveal
            && let Some(index) = self.selected
        {
            let offset = self.links[index].start;
            if let Some(row) = lines(&self.text[..self.used], cols).position(|line| {
                let start = line.as_ptr().addr() - self.text.as_ptr().addr();
                start + line.len() > offset
            }) {
                let row = if row == 0 {
                    0
                } else {
                    row + self.picture_rows()
                };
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
                .saturating_add(self.picture_rows())
                .saturating_sub(rows),
        );
    }
    pub fn draw(&self, fb: &Framebuffer, r: Rect, s: usize) {
        let x = r.x + 7 * s;
        for (index, (offset, label)) in TOOLBAR.iter().enumerate() {
            let shade =
                if (index == 2 && self.previous.len == 0) || (index == 3 && self.next.len == 0) {
                    124
                } else {
                    215
                };
            fb.text(x + offset * s, r.y + 23 * s, s, label, shade);
        }
        let field_margin = if self.finding { 76 } else { 48 };
        let field = Rect::new(
            x,
            r.y + 36 * s,
            r.w.saturating_sub(field_margin * s),
            16 * s,
        );
        fb.rounded(field, 6 * s, 47);
        let mut count = [0; 12];
        let count_len = if self.finding && self.hit.is_some() {
            let mut label = Line {
                remaining: &mut count,
            };
            let _ = write!(label, "{}/{}", self.hit_position, self.hit_total);
            12 - label.remaining.len()
        } else {
            0
        };
        let mut cols = (field.w.saturating_sub(14 * s) / (6 * s)).max(1);
        if count_len != 0 {
            cols = cols.saturating_sub(count_len + 1);
            fb.text(
                field.right().saturating_sub((4 + 6 * count_len) * s),
                r.y + 40 * s,
                s,
                &count[..count_len],
                190,
            );
        }
        let addr = if self.editing || self.finding {
            &self.draft[self.draft_len.saturating_sub(cols)..self.draft_len]
        } else {
            &self.address[self.len.saturating_sub(cols)..self.len]
        };
        fb.text(
            x + 4 * s,
            r.y + 40 * s,
            s,
            if self.finding && self.draft_len == 0 {
                b"Find in page..."
            } else if self.editing && addr.is_empty() {
                b"Type address..."
            } else {
                addr
            },
            230,
        );
        let controls_y = r.y + 40 * s;
        if !self.finding {
            fb.text(r.right() - 30 * s, controls_y, s, b"Go", 230);
        } else if self.searched && self.hit.is_none() {
            fb.text(r.right() - 62 * s, controls_y, s, b"No match", 175);
        } else {
            fb.text(r.right() - 62 * s, controls_y, s, b"Prev", 230);
            fb.text(r.right() - 30 * s, controls_y, s, b"Next", 230);
        }
        let cols = (r.w.saturating_sub(18 * s) / (6 * s)).max(1);
        let rows = r.h.saturating_sub(66 * s) / (10 * s);
        let view = fb.clipped(Rect::new(
            x,
            r.y + 59 * s,
            r.w.saturating_sub(14 * s),
            rows * 10 * s,
        ));
        let pictures = self.picture_rows();
        if pictures != 0 {
            let (w, h) = self.photo_size;
            let left = x + r.w.saturating_sub(14 * s).saturating_sub(w * s) / 2;
            // The image shares the page's scroll range, between the title and body.
            let top = r.y as isize + (70 - 10 * self.scroll as isize) * s as isize;
            for row in 0..h {
                let y = top + (row * s) as isize;
                if y < 0 || y as usize + s <= view.clip.y || y as usize >= view.clip.bottom() {
                    continue;
                }
                for col in 0..w {
                    let v = self.photo[row * w + col];
                    let red = u32::from(v >> 5) * 255 / 7;
                    let green = u32::from((v >> 2) & 7) * 255 / 7;
                    let blue = u32::from(v & 3) * 255 / 3;
                    for dy in 0..s {
                        for dx in 0..s {
                            view.pixel(
                                left + col * s + dx,
                                y as usize + dy,
                                (red << 16) | (green << 8) | blue,
                            );
                        }
                    }
                }
            }
        }
        for (n, line) in lines(&self.text[..self.used], cols).enumerate() {
            let row = if n == 0 { 0 } else { n + pictures };
            if row < self.scroll {
                continue;
            }
            if row - self.scroll >= rows {
                break;
            }
            let y = r.y + (59 + (row - self.scroll) * 10) * s;
            if n == 0 && !line.is_empty() {
                view.rect(x, y + 8 * s, r.w.saturating_sub(14 * s), 1, 84);
            }
            let heading = line.first() == Some(&2);
            let label = if heading { &line[1..] } else { line };
            let start = line.as_ptr().addr() - self.text.as_ptr().addr();
            let content_start = start + usize::from(heading);
            if let Some(hit) = self.hit {
                let left = content_start.max(hit);
                let right = (start + line.len()).min(hit + self.draft_len);
                if left < right {
                    view.rect(
                        x + (left - content_start) * 6 * s,
                        y,
                        (right - left) * 6 * s,
                        8 * s,
                        91,
                    );
                }
            }
            view.text(x, y, s, label, if heading || n == 0 { 251 } else { 211 });
            for (i, link) in self.links[..self.link_count].iter().enumerate() {
                let left = content_start.max(link.start);
                let right = (start + line.len()).min(link.end);
                if right > left {
                    view.rect(
                        x + (left - content_start) * 6 * s,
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
fn split_fragment(address: &[u8]) -> (&[u8], &[u8]) {
    address
        .iter()
        .position(|&byte| byte == b'#')
        .map_or((address, &[][..]), |i| (&address[..i], &address[i + 1..]))
}

// Resolve against the document's directory. Parent components cannot cross the disk root.
fn resolve_disk_link(document: &[u8], link: &[u8], out: &mut [u8; 192]) -> Option<usize> {
    let directory = if link.starts_with(b"/") {
        &[][..]
    } else {
        document
            .iter()
            .rposition(|&byte| byte == b'/')
            .map_or(&[][..], |end| &document[..end])
    };
    let mut len = 0;
    for part in directory
        .split(|&b| b == b'/')
        .chain(link.split(|&b| b == b'/'))
    {
        match part {
            b"" | b"." => {}
            b".." => {
                len = out[..len].iter().rposition(|&b| b == b'/').unwrap_or(0);
            }
            _ => {
                let end = len + 1 + part.len();
                if end > out.len() {
                    return None;
                }
                out[len] = b'/';
                out[len + 1..end].copy_from_slice(part);
                len = end;
            }
        }
    }
    if len == 0 {
        out[0] = b'/';
        len = 1;
    }
    Some(len)
}

fn decode_photo(payload: &[u8], out: &mut [u8]) -> Option<(usize, usize)> {
    fn byte(pair: &[u8]) -> Option<u8> {
        let [a, b] = pair else {
            return None;
        };
        let nibble = |n| match n {
            b'0'..=b'9' => Some(n - b'0'),
            b'a'..=b'f' => Some(n - b'a' + 10),
            _ => None,
        };
        Some(nibble(*a)? * 16 + nibble(*b)?)
    }
    let w = usize::from(byte(payload.get(..2)?)?);
    let h = usize::from(byte(payload.get(2..4)?)?);
    if w == 0
        || h == 0
        || w > MAX_WIDTH
        || h > MAX_HEIGHT
        || payload.len() != 4 + w * h * 2
        || out.len() < w * h
    {
        return None;
    }
    for (dst, src) in out.iter_mut().zip(payload[4..].chunks_exact(2)) {
        *dst = byte(src)?;
    }
    Some((w, h))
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
