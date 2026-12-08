use crate::framebuffer::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum App {
    Files,
    Terminal,
    Editor,
    Browser,
    Calculator,
}

impl App {
    pub const ALL: [Self; 5] = [
        Self::Files,
        Self::Terminal,
        Self::Editor,
        Self::Browser,
        Self::Calculator,
    ];
    pub fn title(self) -> &'static [u8] {
        match self {
            Self::Files => b"files",
            Self::Terminal => b"terminal",
            Self::Editor => b"text editor",
            Self::Browser => b"browser",
            Self::Calculator => b"calculator",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Closed,
    Minimized,
    Visible,
}

#[derive(Clone, Copy)]
pub struct Window {
    pub rect: Rect,
    pub state: State,
    pub restore: Option<Rect>,
}

pub struct Windows {
    windows: [Window; 5],
    order: [App; 5],
    area: Rect,
    minimum: (usize, usize),
}

impl Windows {
    pub fn new(width: usize, height: usize, scale: usize) -> Self {
        let area = Rect::new(
            8,
            16 * scale + 2,
            width.saturating_sub(16),
            height.saturating_sub(46 * scale + 2),
        );
        let minimum = ((272 * scale).min(area.w), (112 * scale).min(area.h));
        let initial = |w: usize, h: usize, x_bias: usize, y_bias: usize| {
            let w = w.max(minimum.0).min(area.w);
            let h = h.max(minimum.1).min(area.h);
            Window {
                rect: Rect::new(
                    area.x + (area.w - w) * x_bias / 100,
                    area.y + (area.h - h) * y_bias / 100,
                    w,
                    h,
                ),
                state: State::Closed,
                restore: None,
            }
        };
        let mut state = Self {
            windows: [
                initial(width * 54 / 100, height * 43 / 100, 47, 38),
                initial(width * 48 / 100, height * 35 / 100, 64, 63),
                initial(width * 46 / 100, height * 39 / 100, 74, 46),
                initial(width * 64 / 100, height * 56 / 100, 72, 28),
                initial(200 * scale, 172 * scale, 22, 56),
            ],
            order: App::ALL,
            area,
            minimum,
        };
        state.show(App::Files);
        state
    }

    pub fn window(&self, app: App) -> Window {
        self.windows[app as usize]
    }
    pub fn open(&self) -> impl DoubleEndedIterator<Item = App> + '_ {
        self.order
            .iter()
            .copied()
            .filter(|&app| self.window(app).state == State::Visible)
    }
    pub fn active(&self) -> Option<App> {
        self.open().next_back()
    }
    pub fn hit(&self, x: usize, y: usize) -> Option<App> {
        self.open()
            .rev()
            .find(|&app| self.window(app).rect.contains(x, y))
    }
    pub fn show(&mut self, app: App) {
        self.windows[app as usize].state = State::Visible;
        let index = self.order.iter().position(|&item| item == app).unwrap();
        self.order[index..].rotate_left(1);
    }
    pub fn hide(&mut self, app: App) {
        self.windows[app as usize].state = State::Minimized;
    }
    pub fn close(&mut self, app: App) {
        self.windows[app as usize].state = State::Closed;
    }

    pub fn cycle(&mut self) {
        let next = self.open().next();
        if let Some(app) = next {
            self.show(app);
        }
    }

    pub fn maximize(&mut self, app: App) {
        let window = &mut self.windows[app as usize];
        if let Some(restore) = window.restore.take() {
            window.rect = restore;
        } else {
            window.restore = Some(window.rect);
            window.rect = self.area;
        }
    }

    pub fn transform(&mut self, app: App, original: Rect, dx: i32, dy: i32, resize: bool) {
        let window = &mut self.windows[app as usize];
        if window.restore.is_some() {
            return;
        }
        let adjust = |value: usize, delta: i32| value.saturating_add_signed(delta as isize);
        window.rect = if resize {
            Rect::new(
                original.x,
                original.y,
                adjust(original.w, dx).clamp(self.minimum.0, self.area.right() - original.x),
                adjust(original.h, dy).clamp(self.minimum.1, self.area.bottom() - original.y),
            )
        } else {
            Rect::new(
                adjust(original.x, dx).clamp(self.area.x, self.area.right() - original.w),
                adjust(original.y, dy).clamp(self.area.y, self.area.bottom() - original.h),
                original.w,
                original.h,
            )
        };
    }
}
