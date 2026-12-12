use core::ptr::write_volatile;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    pub const fn new(x: usize, y: usize, w: usize, h: usize) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(self) -> usize {
        self.x + self.w
    }
    pub fn bottom(self) -> usize {
        self.y + self.h
    }
    pub fn contains(self, x: usize, y: usize) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    pub fn overlap(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        Self::new(
            x,
            y,
            self.right().min(other.right()).saturating_sub(x),
            self.bottom().min(other.bottom()).saturating_sub(y),
        )
    }
    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self::new(
            x,
            y,
            self.right().max(other.right()) - x,
            self.bottom().max(other.bottom()) - y,
        )
    }
}

#[derive(Clone, Copy)]
pub enum PixelFormat {
    Rgb,
    Bgr,
}

#[derive(Clone, Copy)]
pub struct Framebuffer {
    pub base: usize,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub format: PixelFormat,
    pub clip: Rect,
}

impl Framebuffer {
    pub fn clipped(&self, rect: Rect) -> Self {
        Self {
            clip: self.clip.overlap(rect),
            ..*self
        }
    }

    pub fn present(&self, scene: &Self, damage: Rect) {
        let visible = self.clip.overlap(damage);
        for y in visible.y..visible.bottom() {
            let source = (scene.base as *const u32).wrapping_add(y * scene.stride + visible.x);
            let target = (self.base as *mut u32).wrapping_add(y * self.stride + visible.x);
            for x in 0..visible.w {
                // Only present already composited pixels to the device.
                unsafe { write_volatile(target.add(x), source.add(x).read()) };
            }
        }
    }

    pub fn rounded(&self, r: Rect, radius: usize, shade: u8) {
        let radius = radius.min(r.w / 2).min(r.h / 2);
        let visible = self.clip.overlap(r);
        for y in visible.y..visible.bottom() {
            let edge = (y - r.y).min(r.bottom() - 1 - y);
            let mut inset = 0;
            if edge < radius {
                let dy = radius - edge;
                while (radius - inset) * (radius - inset) + dy * dy > radius * radius {
                    inset += 1;
                }
            }
            self.rect(r.x + inset, y, r.w - 2 * inset, 1, shade);
        }
    }

    pub fn pixel(&self, x: usize, y: usize, rgb: u32) {
        if !self.clip.contains(x, y) {
            return;
        }
        let value = match self.format {
            PixelFormat::Rgb => ((rgb & 0xff) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 0xff),
            PixelFormat::Bgr => rgb,
        };
        let address = (self.base + (y * self.stride + x) * 4) as *mut u32;
        unsafe { write_volatile(address, value) };
    }

    pub fn rect(&self, x: usize, y: usize, width: usize, height: usize, gray: u8) {
        let shade = u32::from(gray) * 0x010101;
        let visible = self.clip.overlap(Rect::new(x, y, width, height));
        for row in visible.y..visible.bottom() {
            let address = (self.base + (row * self.stride + visible.x) * 4) as *mut u32;
            for col in 0..visible.w {
                unsafe { write_volatile(address.add(col), shade) };
            }
        }
    }

    pub fn text(&self, x: usize, y: usize, scale: usize, text: &[u8], shade: u8) {
        for (index, byte) in text.iter().copied().enumerate() {
            for (row, mask) in glyph(byte).into_iter().enumerate() {
                for col in 0..5 {
                    if mask & (16 >> col) != 0 {
                        self.rect(
                            x + (index * 6 + col) * scale,
                            y + row * scale,
                            scale,
                            scale,
                            shade,
                        );
                    }
                }
            }
        }
    }
}

fn glyph(byte: u8) -> [u8; 7] {
    match byte {
        b'A' => [14, 17, 17, 31, 17, 17, 17],
        b'B' => [30, 17, 17, 30, 17, 17, 30],
        b'C' => [14, 17, 16, 16, 16, 17, 14],
        b'D' => [30, 17, 17, 17, 17, 17, 30],
        b'E' => [31, 16, 16, 30, 16, 16, 31],
        b'F' => [31, 16, 16, 30, 16, 16, 16],
        b'G' => [14, 17, 16, 23, 17, 17, 14],
        b'H' => [17, 17, 17, 31, 17, 17, 17],
        b'I' => [14, 4, 4, 4, 4, 4, 14],
        b'J' => [7, 2, 2, 2, 18, 18, 12],
        b'K' => [17, 18, 20, 24, 20, 18, 17],
        b'L' => [16, 16, 16, 16, 16, 16, 31],
        b'M' => [17, 27, 21, 21, 17, 17, 17],
        b'N' => [17, 25, 21, 19, 17, 17, 17],
        b'O' => [14, 17, 17, 17, 17, 17, 14],
        b'P' => [30, 17, 17, 30, 16, 16, 16],
        b'Q' => [14, 17, 17, 17, 21, 18, 13],
        b'R' => [30, 17, 17, 30, 20, 18, 17],
        b'S' => [15, 16, 16, 14, 1, 1, 30],
        b'T' => [31, 4, 4, 4, 4, 4, 4],
        b'U' => [17, 17, 17, 17, 17, 17, 14],
        b'V' => [17, 17, 17, 17, 17, 10, 4],
        b'W' => [17, 17, 17, 21, 21, 21, 10],
        b'X' => [17, 17, 10, 4, 10, 17, 17],
        b'Y' => [17, 17, 10, 4, 4, 4, 4],
        b'Z' => [31, 1, 2, 4, 8, 16, 31],
        b'a' => [0, 0, 14, 1, 15, 17, 15],
        b'b' => [16, 16, 22, 25, 17, 17, 30],
        b'c' => [0, 0, 14, 17, 16, 17, 14],
        b'd' => [1, 1, 13, 19, 17, 17, 15],
        b'e' => [0, 0, 14, 17, 31, 16, 14],
        b'f' => [6, 9, 8, 28, 8, 8, 8],
        b'g' => [0, 15, 17, 17, 15, 1, 14],
        b'h' => [16, 16, 22, 25, 17, 17, 17],
        b'i' => [4, 0, 12, 4, 4, 4, 14],
        b'j' => [2, 0, 6, 2, 2, 18, 12],
        b'k' => [16, 16, 18, 20, 24, 20, 18],
        b'l' => [12, 4, 4, 4, 4, 4, 14],
        b'm' => [0, 0, 26, 21, 21, 21, 21],
        b'n' => [0, 0, 22, 25, 17, 17, 17],
        b'o' => [0, 0, 14, 17, 17, 17, 14],
        b'p' => [0, 30, 17, 17, 30, 16, 16],
        b'q' => [0, 15, 17, 17, 15, 1, 1],
        b'r' => [0, 0, 22, 25, 16, 16, 16],
        b's' => [0, 0, 15, 16, 14, 1, 30],
        b't' => [8, 8, 28, 8, 8, 9, 6],
        b'u' => [0, 0, 17, 17, 17, 19, 13],
        b'v' => [0, 0, 17, 17, 17, 10, 4],
        b'w' => [0, 0, 17, 17, 21, 21, 10],
        b'x' => [0, 0, 17, 10, 4, 10, 17],
        b'y' => [0, 17, 17, 17, 15, 1, 14],
        b'z' => [0, 0, 31, 2, 4, 8, 31],
        b'0' => [14, 17, 19, 21, 25, 17, 14],
        b'1' => [4, 12, 4, 4, 4, 4, 14],
        b'2' => [14, 17, 1, 2, 4, 8, 31],
        b'3' => [30, 1, 1, 14, 1, 1, 30],
        b'4' => [2, 6, 10, 18, 31, 2, 2],
        b'5' => [31, 16, 16, 30, 1, 1, 30],
        b'6' => [14, 16, 16, 30, 17, 17, 14],
        b'7' => [31, 1, 2, 4, 8, 8, 8],
        b'8' => [14, 17, 17, 14, 17, 17, 14],
        b'9' => [14, 17, 17, 15, 1, 1, 14],
        b' ' => [0; 7],
        b'.' => [0, 0, 0, 0, 0, 4, 4],
        b':' => [0, 0, 4, 4, 0, 4, 4],
        b'>' => [0, 16, 8, 4, 8, 16, 0],
        b'-' => [0, 0, 0, 14, 0, 0, 0],
        b'_' => [0, 0, 0, 0, 0, 0, 31],
        b'/' => [1, 2, 2, 4, 8, 8, 16],
        b'<' => [0, 1, 2, 4, 2, 1, 0],
        b'+' => [0, 4, 4, 31, 4, 4, 0],
        b'#' => [10, 10, 31, 10, 31, 10, 10],
        b'%' => [25, 26, 2, 4, 8, 11, 19],
        b'*' => [0, 21, 14, 31, 14, 21, 0],
        b'=' => [0, 0, 31, 0, 31, 0, 0],
        b'&' => [12, 18, 20, 8, 21, 18, 13],
        b'(' => [2, 4, 8, 8, 8, 4, 2],
        b')' => [8, 4, 2, 2, 2, 4, 8],
        b'!' => [4, 4, 4, 4, 4, 0, 4],
        b',' => [0, 0, 0, 0, 4, 4, 8],
        b'\'' => [4, 4, 8, 0, 0, 0, 0],
        b'[' => [14, 8, 8, 8, 8, 8, 14],
        b']' => [14, 2, 2, 2, 2, 2, 14],
        _ => [14, 17, 1, 2, 4, 0, 4],
    }
}
