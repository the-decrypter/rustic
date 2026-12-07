use crate::framebuffer::Framebuffer;

pub const LINE_LEN: usize = 48;
pub const HISTORY_LEN: usize = 8;

pub struct Desktop {
    fb: Framebuffer,
    scale: usize,
    bar: usize,
    width: usize,
    height: usize,
    x: usize,
    y: usize,
}

impl Desktop {
    pub fn new(fb: Framebuffer) -> Self {
        let scale = if fb.width >= 960 && fb.height >= 600 {
            2
        } else {
            1
        };
        let bar = 14 * scale;
        let width = (fb.width * 44 / 100).max(252 * scale).min(fb.width);
        let height = (fb.height * 31 / 100).max(142 * scale).min(fb.height);
        let x = (fb.width - width) / 2;
        let y = (fb.height - height) * 47 / 100;
        Self {
            fb,
            scale,
            bar,
            width,
            height,
            x,
            y,
        }
    }

    pub fn background(&self, terminal: bool) {
        let fb = &self.fb;
        for y in 0..fb.height {
            let diagonal = (fb.height - y) * fb.width / fb.height;
            for x in 0..fb.width {
                let position = x + fb.width - diagonal;
                let grain = ((x.wrapping_mul(2089) ^ y.wrapping_mul(4217)) >> 2) & 7;
                let mut gray = 21 + 16 * y.abs_diff(fb.height / 2) / fb.height + grain;
                if position > fb.width / 2 && position < fb.width * 3 / 2 {
                    gray += 12;
                }
                if position == fb.width / 2 || position == fb.width * 3 / 2 {
                    gray += 23;
                }
                fb.pixel(x, y, gray as u32 * 0x010101);
            }
        }
        let s = self.scale;
        fb.rect(0, 0, fb.width, self.bar, 17);
        fb.rect(0, self.bar, fb.width, 1, 66);
        fb.text(6 * s, 3 * s, s, b"rustic.", 240);
        fb.rect(52 * s, 3 * s, 1, 8 * s, 78);
        let scene: &[u8] = if terminal { b"terminal" } else { b"desktop" };
        fb.text(58 * s, 3 * s, s, scene, 176);
        fb.text(
            fb.width.saturating_sub(77 * s),
            3 * s,
            s,
            b"f1 terminal",
            176,
        );

        let dock_x = fb.width.saturating_sub(24 * s) / 2;
        let dock_y = fb.height.saturating_sub(29 * s);
        fb.rect(dock_x, dock_y, 24 * s, 22 * s, 84);
        fb.rect(dock_x + 1, dock_y + 1, 24 * s - 2, 22 * s - 2, 35);
        fb.rect(
            dock_x + 4 * s,
            dock_y + 3 * s,
            16 * s,
            14 * s,
            if terminal { 80 } else { 50 },
        );
        fb.text(dock_x + 6 * s, dock_y + 6 * s, s, b">_", 231);
        if terminal {
            fb.rect(dock_x + 11 * s, dock_y + 18 * s, 2 * s, s, 230);
        }
    }

    pub fn terminal(&self, history: &[[u8; LINE_LEN]; HISTORY_LEN], input: &[u8]) {
        let fb = &self.fb;
        let s = self.scale;
        if self.width < 48 * s || self.height < 60 * s {
            return;
        }
        let (x, y, w, h) = (self.x, self.y, self.width, self.height);
        fb.rect(x + 2 * s, y + 4 * s, w, h, 14);
        fb.rect(x, y, w, h, 81);
        fb.rect(x + 1, y + 1, w - 2, h - 2, 23);
        fb.rect(x + 1, y + 1, w - 2, 17 * s, 47);
        fb.text(x + 8 * s, y + 5 * s, s, b"terminal", 237);
        fb.text(x + w - 28 * s, y + 5 * s, s, b"esc", 165);
        let columns = (w / s - 16) / 6;
        let rows = ((h / s - 42) / 11).min(HISTORY_LEN);
        let first = history
            .iter()
            .position(|line| line[0] != 0)
            .unwrap_or(HISTORY_LEN);
        let first = first.max(HISTORY_LEN - rows);
        for (row, line) in history[first..].iter().enumerate() {
            let len = line.iter().position(|&byte| byte == 0).unwrap_or(LINE_LEN);
            fb.text(
                x + 8 * s,
                y + (25 + row * 11) * s,
                s,
                &line[..len.min(columns)],
                192,
            );
        }
        let prompt = y + (25 + (HISTORY_LEN - first) * 11) * s;
        let visible = &input[input.len().saturating_sub(columns - 3)..];
        fb.text(x + 8 * s, prompt, s, b"> ", 238);
        fb.text(x + 20 * s, prompt, s, visible, 238);
        fb.rect(
            x + (20 + 6 * visible.len()) * s,
            prompt + 8 * s,
            5 * s,
            s,
            224,
        );
    }
}
