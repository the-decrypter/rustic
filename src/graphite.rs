use core::fmt::{self, Write};

use crate::files::{Action, Command, Files};
use crate::framebuffer::{Framebuffer, Rect};
use crate::machine::{Key, Motion, log};
use crate::storage::{Kind, ROOT};
use crate::windows::{App, State, Windows};

pub const LINE_LEN: usize = 48;
pub const HISTORY_LEN: usize = 8;

pub struct Line<'a> {
    pub remaining: &'a mut [u8],
}

impl Write for Line<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let size = text.len().min(self.remaining.len());
        let (output, rest) = core::mem::take(&mut self.remaining).split_at_mut(size);
        output.copy_from_slice(&text.as_bytes()[..size]);
        self.remaining = rest;
        Ok(())
    }
}

const TOOLBAR: [(&[u8], Command, usize); 5] = [
    (b"open", Command::Open, 32),
    (b"new file", Command::NewFile, 55),
    (b"folder", Command::NewFolder, 43),
    (b"rename", Command::Rename, 43),
    (b"delete", Command::Remove, 43),
];

#[derive(Clone, Copy)]
struct Drag {
    app: App,
    original: Rect,
    x: usize,
    y: usize,
    resize: bool,
}

// The desktop runs on the single foreground loop. Larger modes can draw directly.
static mut SCENE: [u32; 1920 * 1200] = [0; 1920 * 1200];

pub struct Desktop {
    fb: Framebuffer,
    s: usize,
    windows: Windows,
    x: usize,
    y: usize,
    pressed: bool,
    pointer: bool,
    drag: Option<Drag>,
    pub browser: crate::browser::Browser,
    pub calculator: crate::calculator::Calculator,
    launcher: bool,
    launcher_selected: usize,
}

impl Desktop {
    pub fn new(fb: Framebuffer, pointer: bool) -> Self {
        let s = if fb.width >= 960 && fb.height >= 600 {
            2
        } else {
            1
        };
        Self {
            fb,
            s,
            windows: Windows::new(fb.width, fb.height, s),
            x: fb.width / 8,
            y: fb.height / 2,
            pressed: false,
            pointer,
            drag: None,
            browser: crate::browser::Browser::new(),
            calculator: crate::calculator::Calculator::new(),
            launcher: false,
            launcher_selected: 0,
        }
    }

    pub fn full(&self) -> Rect {
        self.fb.clip
    }
    pub fn active(&self) -> Option<App> {
        self.windows.active()
    }
    pub fn key_damage(&self, key: Key) -> Rect {
        if self.active() == Some(App::Browser)
            && self.browser.editing()
            && matches!(key, Key::Character(_) | Key::Backspace | Key::Control(b'l'))
        {
            let r = self.windows.window(App::Browser).rect;
            return Rect::new(r.x, r.y + 35 * self.s, r.w, 19 * self.s);
        }
        self.active_rect()
    }
    pub fn active_rect(&self) -> Rect {
        self.active()
            .map_or(self.full(), |app| self.windows.window(app).rect)
    }
    pub fn rect(&self, app: App) -> Option<Rect> {
        let window = self.windows.window(app);
        (window.state == State::Visible).then_some(window.rect)
    }

    pub fn action(&mut self, action: Action, files: &Files) {
        match action {
            Action::Browse(id) => {
                let entry = files.storage.entry(id);
                let mut path = [0; 192];
                let name = files
                    .storage
                    .path_for(id, &mut path)
                    .map(|n| &path[..n])
                    .unwrap_or(entry.name());
                self.browser.local(name, entry.data());
                self.show(App::Browser);
            }
            Action::ShowText => self.windows.show(App::Editor),
            Action::CloseText => self.windows.close(App::Editor),
            Action::None | Action::Launch(_) => {}
        }
    }

    pub fn fit_apps(&mut self, files: &mut Files) {
        self.browser
            .fit(self.windows.window(App::Browser).rect, self.s);
        files.fit(self.files_rows());
        if self.rect(App::Editor).is_some() {
            files.editor.fit_view(self.editor_view());
        }
    }

    pub fn files_rows(&self) -> usize {
        self.file_rows(self.windows.window(App::Files).rect).max(1)
    }

    fn editor_body(&self) -> Rect {
        let r = self.windows.window(App::Editor).rect;
        let s = self.s;
        Rect::new(
            r.x + 8 * s,
            r.y + 41 * s,
            r.w.saturating_sub(16 * s),
            r.h.saturating_sub(56 * s),
        )
    }

    pub fn editor_view(&self) -> (usize, usize) {
        let body = self.editor_body();
        (
            (body.w / (6 * self.s)).max(1),
            (body.h / (10 * self.s)).max(1),
        )
    }

    pub fn shortcut(&mut self, key: Key, files: &mut Files) -> bool {
        if self.launcher {
            match key {
                Key::Up => self.launcher_selected = self.launcher_selected.saturating_sub(1),
                Key::Down => {
                    self.launcher_selected = (self.launcher_selected + 1).min(App::ALL.len() - 1)
                }
                Key::Home => self.launcher_selected = 0,
                Key::End => self.launcher_selected = App::ALL.len() - 1,
                Key::Enter => {
                    self.launcher = false;
                    let app = App::ALL[self.launcher_selected];
                    if app == App::Editor {
                        let action = files.launch_editor();
                        self.action(action, files);
                    } else {
                        self.show(app);
                    }
                }
                Key::Escape | Key::Control(b' ') => self.launcher = false,
                _ => {}
            }
            return true;
        }
        match key {
            Key::Control(b'k') => self.show(App::Calculator),
            Key::Control(b' ') => {
                self.launcher = !self.launcher;
            }

            Key::Control(b'b') => self.show(App::Browser),
            Key::ShowTerminal => self.show(App::Terminal),
            Key::ShowFiles => self.show(App::Files),
            Key::Cycle => {
                self.windows.cycle();
                self.log_focus();
            }
            Key::Close => {
                if let Some(app) = self.active() {
                    self.close(app, files);
                }
            }
            Key::Maximize => {
                if let Some(app) = self.active() {
                    self.maximize(app);
                }
            }
            Key::Escape
                if self.active() == Some(App::Browser)
                    && (self.browser.editing() || self.browser.finding()) =>
            {
                return false;
            }
            Key::Escape if self.active() != Some(App::Files) || files.prompt().is_none() => {
                if let Some(app) = self.active() {
                    self.minimize(app);
                }
            }
            _ => return false,
        }
        true
    }

    fn show(&mut self, app: App) {
        self.windows.show(app);
        self.log_focus();
    }

    fn log_focus(&self) {
        if let Some(app) = self.active() {
            log(format_args!("graphite: focused {app:?}\n"));
        }
    }

    fn close(&mut self, app: App, files: &mut Files) {
        if app == App::Editor && files.editor.dirty {
            files.editor.message = b"save before closing";
            return;
        }
        self.windows.close(app);
        log(format_args!("graphite: closed {app:?}\n"));
    }

    fn minimize(&mut self, app: App) {
        self.windows.hide(app);
        log(format_args!("graphite: minimized {app:?}\n"));
    }

    fn maximize(&mut self, app: App) {
        self.windows.maximize(app);
        let state = if self.windows.window(app).restore.is_some() {
            "maximized"
        } else {
            "restored"
        };
        log(format_args!("graphite: {state} {app:?}\n"));
    }

    fn cursor(&self) -> Rect {
        Rect::new(self.x, self.y, 12, 16)
    }

    pub fn motion(&mut self, motion: Motion, files: &mut Files) -> (Rect, Action) {
        let old_cursor = self.cursor();
        self.pointer = true;
        self.x = self
            .x
            .saturating_add_signed(motion.x as isize)
            .min(self.fb.width - 1);
        self.y = self
            .y
            .saturating_add_signed(motion.y as isize)
            .min(self.fb.height - 1);
        let cursor_damage = old_cursor.union(self.cursor());
        if self.launcher && !motion.left && !self.pressed {
            for app in App::ALL {
                if self.launch_row(app).contains(self.x, self.y)
                    && self.launcher_selected != app as usize
                {
                    let old = self.launch_row(App::ALL[self.launcher_selected]);
                    self.launcher_selected = app as usize;
                    return (
                        cursor_damage.union(old).union(self.launch_row(app)),
                        Action::None,
                    );
                }
            }
        }
        if !motion.left && self.pressed {
            self.pressed = false;
            if let Some(drag) = self.drag.take() {
                let rect = self.windows.window(drag.app).rect;
                if rect != drag.original {
                    let action = if drag.resize { "resized" } else { "moved" };
                    log(format_args!(
                        "graphite: {action} {:?} {} {} {} {}\n",
                        drag.app, rect.x, rect.y, rect.w, rect.h
                    ));
                }
            }
            return (cursor_damage, Action::None);
        }
        if motion.left && !self.pressed {
            self.pressed = true;
            let action = self.click(files);
            return (self.full(), action);
        }
        if let Some(drag) = self.drag {
            let before = self.windows.window(drag.app).rect;
            self.windows.transform(
                drag.app,
                drag.original,
                self.x as i32 - drag.x as i32,
                self.y as i32 - drag.y as i32,
                drag.resize,
            );
            let after = self.windows.window(drag.app).rect;
            let damage = cursor_damage.union(shadow(before)).union(shadow(after));
            return (damage, Action::None);
        }
        (cursor_damage, Action::None)
    }

    fn click(&mut self, files: &mut Files) -> Action {
        let (x, y, s) = (self.x, self.y, self.s);
        if x < 51 * s && y < 16 * s {
            self.launcher = !self.launcher;
            return Action::None;
        }
        if self.launcher {
            self.launcher = false;
            for app in App::ALL {
                if self.launch_row(app).contains(x, y) {
                    if app == App::Editor {
                        return files.launch_editor();
                    }
                    self.show(app);
                    return Action::None;
                }
            }
            return Action::None;
        }
        for app in App::ALL {
            if self.dock_button(app).contains(x, y) {
                if self.active() == Some(app) {
                    self.minimize(app);
                } else {
                    if app == App::Editor && files.editor.id.is_none() {
                        self.show(App::Files);
                        return files.launch_editor();
                    }
                    self.show(app);
                }
                return Action::None;
            }
        }
        let Some(app) = self.windows.hit(x, y) else {
            return Action::None;
        };
        if self.active() != Some(app) {
            self.show(app);
        }
        let window = self.windows.window(app);
        let r = window.rect;
        if y < r.y + 16 * s {
            if x >= r.right().saturating_sub(14 * s) {
                self.close(app, files);
            } else if x >= r.right().saturating_sub(28 * s) {
                self.maximize(app);
            } else if x >= r.right().saturating_sub(42 * s) {
                self.minimize(app);
            } else if window.restore.is_none() {
                self.drag = Some(Drag {
                    app,
                    original: r,
                    x,
                    y,
                    resize: false,
                });
            }
            return Action::None;
        }
        if window.restore.is_none()
            && x >= r.right().saturating_sub(9 * s)
            && y >= r.bottom().saturating_sub(9 * s)
        {
            self.drag = Some(Drag {
                app,
                original: r,
                x,
                y,
                resize: true,
            });
            return Action::None;
        }
        if app == App::Editor && self.save_button(r).contains(x, y) {
            files.editor_key(Key::Control(b's'), self.editor_view());
        }
        if app == App::Calculator {
            self.calculator.click(r, s, x, y);
        }
        if app == App::Browser {
            self.browser.click(r, x, y, s, &files.storage);
        }
        if app != App::Files {
            return Action::None;
        }
        if self.home_button(r).contains(x, y) && files.prompt().is_none() {
            files.go(ROOT);
            return Action::None;
        }
        if self.up_button(r).contains(x, y) {
            files.parent();
            return Action::None;
        }
        for (button, _, action) in self.toolbar(r).chain(self.clipboard_buttons(r)) {
            if button.contains(x, y) {
                if matches!(action, Command::Paste) && !files.can_paste() {
                    return Action::None;
                }
                return files.command(action);
            }
        }
        let list = self.list_rect(r);
        if list.contains(x, y) {
            files.select((y - list.y) / (12 * s));
        }
        Action::None
    }

    pub fn render(
        &self,
        damage: Rect,
        files: &Files,
        history: &[[u8; LINE_LEN]; HISTORY_LEN],
        line: &[u8],
    ) {
        let buffered = self.fb.width.saturating_mul(self.fb.height) <= 1920 * 1200;
        let target = if buffered {
            Framebuffer {
                base: core::ptr::addr_of_mut!(SCENE) as usize,
                stride: self.fb.width,
                ..self.fb
            }
        } else {
            self.fb
        };
        let fb = target.clipped(damage);
        if fb.clip.w == 0 || fb.clip.h == 0 {
            return;
        }
        let s = self.s;
        for y in fb.clip.y..fb.clip.bottom() {
            let tone = 21 + (y * 13 / fb.height) as u8;
            fb.rect(fb.clip.x, y, fb.clip.w, 1, tone);
            let ridge = fb.width.saturating_sub(y * fb.width / fb.height);
            fb.rect(ridge / 2, y, fb.width / 2, 1, tone + 9);
        }
        fb.rect(0, 0, fb.width, 15 * s, 17);
        fb.rect(0, 15 * s, fb.width, 1, 65);
        fb.text(7 * s, 4 * s, s, b"apps +", 240);
        fb.rect(52 * s, 3 * s, 1, 9 * s, 78);
        fb.text(
            59 * s,
            4 * s,
            s,
            self.active().map_or(b"desktop", App::title),
            187,
        );
        fb.text(
            fb.width.saturating_sub(132 * s),
            4 * s,
            s,
            b"f1 terminal  f2 files",
            162,
        );

        for app in self.windows.open() {
            let window = self.windows.window(app);
            if shadow(window.rect).overlap(fb.clip).w == 0
                || shadow(window.rect).overlap(fb.clip).h == 0
            {
                continue;
            }
            self.chrome(&fb, app, window.rect, window.restore.is_some());
            let inner = fb.clipped(window.rect);
            match app {
                App::Files => self.files(&inner, window.rect, files),
                App::Terminal => self.terminal(&inner, window.rect, history, line),
                App::Calculator => self.calculator.draw(&inner, window.rect, self.s),
                App::Browser => self.browser.draw(&inner, window.rect, self.s),
                App::Editor => self.editor(&inner, window.rect, files),
            }
        }
        self.dock(&fb);
        if self.launcher {
            self.draw_launcher(&fb);
        }
        if self.pointer {
            self.draw_cursor(&fb);
        }
        if buffered {
            self.fb.present(&target, fb.clip);
        }
    }

    fn chrome(&self, fb: &Framebuffer, app: App, r: Rect, maximized: bool) {
        let s = self.s;
        if r.w < 50 * s || r.h < 40 * s {
            return;
        }
        let radius = if maximized { 0 } else { 7 * s };
        fb.rounded(Rect::new(r.x + 3, r.y + 5, r.w, r.h), radius, 15);
        fb.rounded(r, radius, 87);
        let inside = Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2);
        fb.rounded(inside, radius.saturating_sub(1), 25);
        let title = fb.clipped(Rect::new(r.x, r.y, r.w, 16 * s));
        title.rounded(
            inside,
            radius.saturating_sub(1),
            if self.active() == Some(app) { 54 } else { 39 },
        );
        fb.text(r.x + 7 * s, r.y + 5 * s, s, app.title(), 235);
        fb.text(r.right() - 37 * s, r.y + 5 * s, s, b"-", 186);
        let bx = r.right() - 24 * s;
        let by = r.y + 5 * s;
        frame(fb, Rect::new(bx, by, 6 * s, 6 * s), 173);
        if maximized {
            fb.rect(bx + 2 * s, by + 2 * s, 4 * s, 1, 173);
        }
        fb.text(r.right() - 10 * s, r.y + 4 * s, s, b"x", 182);
        if !maximized {
            for i in 1..=3 {
                fb.rect(r.right() - i * 2 - 2, r.bottom() - 4, 1, i * 2, 89);
            }
        }
    }

    fn dock_button(&self, app: App) -> Rect {
        let s = self.s;
        let width = 57 * s;
        Rect::new(
            self.fb.width.saturating_sub(width * App::ALL.len()) / 2 + app as usize * width,
            self.fb.height.saturating_sub(29 * s),
            width - 2 * s,
            21 * s,
        )
    }
    fn launch_row(&self, app: App) -> Rect {
        let s = self.s;
        Rect::new(7 * s, (22 + app as usize * 24) * s, 160 * s, 23 * s)
    }
    fn draw_launcher(&self, fb: &Framebuffer) {
        let s = self.s;
        let box_rect = Rect::new(3 * s, 17 * s, 168 * s, 128 * s);
        fill(fb, box_rect, 33);
        frame(fb, box_rect, 92);
        for app in App::ALL {
            let r = self.launch_row(app);
            let (name, detail): (&[u8], &[u8]) = match app {
                App::Files => (b"Files", b"Browse your data disk"),
                App::Terminal => (b"Terminal", b"Run commands and programs"),
                App::Editor => (b"Editor", b"Write and save notes"),
                App::Browser => (b"Browser", b"Read local and web pages"),
                App::Calculator => (b"Calculator", b"Work with numbers"),
            };
            if self.launcher_selected == app as usize {
                fill(fb, r, 52);
            }
            fb.text(r.x + 4 * s, r.y + 2 * s, s, name, 236);
            fb.text(r.x + 4 * s, r.y + 12 * s, s, detail, 158);
        }
    }
    fn dock(&self, fb: &Framebuffer) {
        let s = self.s;
        for app in App::ALL {
            let r = self.dock_button(app);
            fb.rounded(r, 6 * s, 91);
            fb.rounded(
                Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2),
                6 * s - 1,
                if self.active() == Some(app) { 68 } else { 39 },
            );
            let label: &[u8] = match app {
                App::Files => b"Files",
                App::Terminal => b"Terminal",
                App::Editor => b"Editor",
                App::Browser => b"Browser",
                App::Calculator => b"Calc",
            };
            fb.text(r.x + 4 * s, r.y + 7 * s, s, label, 226);
            if self.windows.window(app).state != State::Closed {
                fb.rect(r.x + 4 * s, r.bottom() - 2 * s, 10 * s, s, 184);
            }
        }
    }

    fn home_button(&self, r: Rect) -> Rect {
        Rect::new(
            r.x + 5 * self.s,
            r.y + 23 * self.s,
            43 * self.s,
            13 * self.s,
        )
    }
    fn up_button(&self, r: Rect) -> Rect {
        Rect::new(
            r.x + 5 * self.s,
            r.y + 39 * self.s,
            43 * self.s,
            13 * self.s,
        )
    }
    fn list_rect(&self, r: Rect) -> Rect {
        let s = self.s;
        Rect::new(
            r.x + 54 * s,
            r.y + 53 * s,
            r.w.saturating_sub(60 * s),
            r.h.saturating_sub(68 * s),
        )
    }
    fn file_rows(&self, r: Rect) -> usize {
        self.list_rect(r).h / (12 * self.s)
    }
    fn toolbar(&self, r: Rect) -> impl Iterator<Item = (Rect, &'static [u8], Command)> + use<> {
        let s = self.s;
        let mut x = r.x + 54 * s;
        TOOLBAR
            .into_iter()
            .map(move |(label, action, units)| {
                let rect = Rect::new(x, r.y + 36 * s, (units - 2) * s, 13 * s);
                x += units * s;
                (rect, label, action)
            })
            .take_while(move |(rect, _, _)| rect.right() <= r.right().saturating_sub(3 * s))
    }

    fn clipboard_buttons(
        &self,
        r: Rect,
    ) -> impl Iterator<Item = (Rect, &'static [u8], Command)> + use<> {
        let s = self.s;
        let labels: [(&[u8], Command); 3] = [
            (b"copy", Command::Copy),
            (b"cut", Command::Cut),
            (b"paste", Command::Paste),
        ];
        labels
            .into_iter()
            .enumerate()
            .map(move |(index, (label, action))| {
                let x = r.right().saturating_sub((128 - index * 39) * s);
                let y = r.bottom().saturating_sub(12 * s);
                (Rect::new(x, y, 37 * s, 11 * s), label, action)
            })
    }

    fn files(&self, fb: &Framebuffer, r: Rect, files: &Files) {
        let s = self.s;
        if r.w < 100 * s || r.h < 80 * s {
            return;
        }
        fb.rect(r.x + 1, r.y + 17 * s, 49 * s, r.h - 31 * s, 34);
        fb.rect(r.x + 50 * s, r.y + 17 * s, 1, r.h - 31 * s, 62);
        let home = self.home_button(r);
        let up = self.up_button(r);
        if files.folder == ROOT {
            fill(fb, home, 58);
        }
        fb.text(home.x + 4 * s, home.y + 3 * s, s, b"home", 215);
        fb.text(
            up.x + 4 * s,
            up.y + 3 * s,
            s,
            b"< up",
            if files.folder == ROOT { 109 } else { 211 },
        );
        let mode: &[u8] = if files.storage.persistent() {
            b"disk"
        } else {
            b"session"
        };
        fb.text(r.x + 7 * s, r.bottom() - 24 * s, s, mode, 153);
        let folder = files.storage.entry(files.folder).name();
        fb.text(r.x + 55 * s, r.y + 24 * s, s, b"/", 148);
        fb.text(r.x + 66 * s, r.y + 24 * s, s, folder, 222);
        for (button, label, _) in self.toolbar(r) {
            button_text(fb, button, label, s);
        }

        let list = self.list_rect(r);
        let list_fb = fb.clipped(list);
        let listing = files.listing();
        if listing.len == 0 {
            fb.text(list.x + 4 * s, list.y + 3 * s, s, b"empty folder", 151);
        }
        for (index, id) in listing.ids[..listing.len]
            .iter()
            .enumerate()
            .skip(files.scroll)
            .take(self.file_rows(r))
        {
            let y = list.y + (index - files.scroll) * 12 * s;
            let entry = files.storage.entry(*id);
            if index == files.selected {
                list_fb.rect(list.x, y, list.w, 12 * s, 53);
            } else {
                list_fb.rect(list.x, y + 12 * s - 1, list.w, 1, 42);
            }
            match entry.kind {
                Kind::Folder => folder_icon(&list_fb, list.x + 4 * s, y + 3 * s, s, 143),
                Kind::File => document_icon(&list_fb, list.x + 6 * s, y + 2 * s, s, 150),
                Kind::Empty => {}
            }
            let text_x = list.x + 21 * s;
            let text_y = y + 3 * s;
            let show_size = list.w >= 200 * s;
            let size_x = list.right().saturating_sub(64 * s);
            let name_right = if show_size {
                size_x - 4 * s
            } else {
                list.right()
            };
            let name_columns = (name_right.saturating_sub(text_x) / (6 * s)).max(1);
            let name = entry.name();
            if name.len() > name_columns && name_columns >= 4 {
                let end = name_columns - 3;
                list_fb.text(text_x, text_y, s, &name[..end], 220);
                list_fb.text(text_x + end * 6 * s, text_y, s, b"...", 220);
            } else {
                list_fb.text(text_x, text_y, s, name, 220);
            }
            if show_size && let Some(size) = files.storage.entry_size(*id) {
                let mut label = [b' '; 10];
                let unit = match (entry.kind, size) {
                    (Kind::Folder, 1) => "item",
                    (Kind::Folder, _) => "items",
                    (_, 1) => "byte",
                    _ => "bytes",
                };
                let _ = write!(
                    Line {
                        remaining: &mut label
                    },
                    "{size} {unit}"
                );
                list_fb.text(size_x, text_y, s, &label, 158);
            }
        }
        let buttons_x = r.right().saturating_sub(131 * s).max(r.x);
        status(
            &fb.clipped(Rect::new(r.x, r.y, buttons_x - r.x, r.h)),
            r,
            s,
            if files.message.is_empty() {
                if files.can_paste() {
                    b"ctrl+v to paste"
                } else {
                    b"enter to open"
                }
            } else {
                files.message
            },
        );
        fb.rect(
            buttons_x,
            r.bottom() - 13 * s,
            r.right() - buttons_x - 1,
            1,
            56,
        );
        for (button, label, action) in self.clipboard_buttons(r) {
            let enabled = if matches!(action, Command::Paste) {
                files.can_paste()
            } else {
                listing.len != 0 && files.prompt().is_none()
            };
            fill(fb, button, if enabled { 39 } else { 30 });
            frame(fb, button, if enabled { 67 } else { 49 });
            fb.text(
                button.x + 3 * s,
                button.y + 2 * s,
                s,
                label,
                if enabled { 207 } else { 120 },
            );
        }
        if let Some((label, name)) = files.prompt() {
            let w = (180 * s).min(r.w - 4 * s);
            let prompt = Rect::new(r.x + (r.w - w) / 2, r.y + 55 * s, w, 47 * s);
            fill(fb, prompt, 39);
            frame(fb, prompt, 111);
            fb.text(prompt.x + 6 * s, prompt.y + 7 * s, s, label, 235);
            fb.rect(
                prompt.x + 5 * s,
                prompt.y + 19 * s,
                prompt.w - 10 * s,
                19 * s,
                24,
            );
            fb.text(prompt.x + 9 * s, prompt.y + 24 * s, s, name, 231);
        }
    }

    fn save_button(&self, r: Rect) -> Rect {
        Rect::new(
            r.x + 6 * self.s,
            r.y + 20 * self.s,
            34 * self.s,
            13 * self.s,
        )
    }

    fn editor(&self, fb: &Framebuffer, r: Rect, files: &Files) {
        let s = self.s;
        if r.w < 100 * s || r.h < 80 * s {
            return;
        }
        let Some(id) = files.editor.id else {
            return;
        };
        let editor = &files.editor;
        button_text(fb, self.save_button(r), b"save", s);
        fb.text(
            r.x + 46 * s,
            r.y + 23 * s,
            s,
            files.storage.entry(id).name(),
            205,
        );
        if editor.dirty {
            fb.text(r.right() - 13 * s, r.y + 21 * s, s, b"+", 214);
        }
        fb.rect(r.x + 4 * s, r.y + 36 * s, r.w - 8 * s, 1, 52);
        let body = self.editor_body();
        let body_fb = fb.clipped(body);
        let (columns, rows) = self.editor_view();
        let positions = editor.visual_positions(columns);
        let (caret_row, caret_col, _) = positions.clone().nth(editor.cursor).unwrap_or_default();
        let first = editor.first_row;
        for (row, col, byte) in positions {
            if row >= first + rows {
                break;
            }
            if let Some(byte) = byte.filter(|&byte| row >= first && byte != b'\n') {
                body_fb.text(
                    body.x + col * 6 * s,
                    body.y + (row - first) * 10 * s,
                    s,
                    &[byte],
                    217,
                );
            }
        }
        if self.active() == Some(App::Editor) {
            body_fb.rect(
                body.x + caret_col * 6 * s,
                body.y + (caret_row - first) * 10 * s + 8 * s,
                5 * s,
                1,
                221,
            );
        }
        status(
            fb,
            r,
            s,
            if editor.message.is_empty() {
                b"ctrl+s to save"
            } else {
                editor.message
            },
        );
    }

    fn terminal(
        &self,
        fb: &Framebuffer,
        r: Rect,
        history: &[[u8; LINE_LEN]; HISTORY_LEN],
        input: &[u8],
    ) {
        let s = self.s;
        if r.w < 48 * s || r.h < 60 * s {
            return;
        }
        let columns = (r.w / s - 16) / 6;
        let rows = ((r.h / s - 42) / 11).min(HISTORY_LEN);
        let first = history
            .iter()
            .position(|line| line[0] != 0)
            .unwrap_or(HISTORY_LEN)
            .max(HISTORY_LEN - rows);
        for (row, line) in history[first..].iter().enumerate() {
            let len = line.iter().position(|&byte| byte == 0).unwrap_or(LINE_LEN);
            fb.text(
                r.x + 8 * s,
                r.y + (25 + row * 11) * s,
                s,
                &line[..len.min(columns)],
                192,
            );
        }
        let prompt = r.y + (25 + (HISTORY_LEN - first) * 11) * s;
        let visible = &input[input.len().saturating_sub(columns - 3)..];
        fb.text(r.x + 8 * s, prompt, s, b"> ", 238);
        fb.text(r.x + 20 * s, prompt, s, visible, 238);
        fb.rect(
            r.x + (20 + 6 * visible.len()) * s,
            prompt + 8 * s,
            5 * s,
            1,
            224,
        );
    }

    fn draw_cursor(&self, fb: &Framebuffer) {
        const SHAPE: [&[u8]; 14] = [
            b"#",
            b"##",
            b"#o#",
            b"#oo#",
            b"#ooo#",
            b"#oooo#",
            b"#ooooo#",
            b"#oooooo#",
            b"#ooo#####",
            b"#o#o#",
            b"## #o#",
            b"#  #o#",
            b"    #o#",
            b"    ###",
        ];
        for (y, row) in SHAPE.iter().enumerate() {
            for (x, byte) in row.iter().enumerate() {
                match byte {
                    b'#' => fb.pixel(self.x + x, self.y + y, 0x0a0a0a),
                    b'o' => fb.pixel(self.x + x, self.y + y, 0xf0f0f0),
                    _ => {}
                }
            }
        }
    }
}

fn shadow(r: Rect) -> Rect {
    Rect::new(r.x, r.y, r.w + 3, r.h + 5)
}
fn fill(fb: &Framebuffer, r: Rect, gray: u8) {
    fb.rect(r.x, r.y, r.w, r.h, gray);
}
fn frame(fb: &Framebuffer, r: Rect, gray: u8) {
    if r.w == 0 || r.h == 0 {
        return;
    }
    fb.rect(r.x, r.y, r.w, 1, gray);
    fb.rect(r.x, r.bottom() - 1, r.w, 1, gray);
    fb.rect(r.x, r.y, 1, r.h, gray);
    fb.rect(r.right() - 1, r.y, 1, r.h, gray);
}
fn folder_icon(fb: &Framebuffer, x: usize, y: usize, s: usize, gray: u8) {
    fb.rect(x + s, y, 5 * s, 2 * s, gray);
    fb.rect(x, y + 2 * s, 13 * s, 6 * s, gray);
    fb.rect(x + s, y + 3 * s, 11 * s, 4 * s, gray.saturating_sub(40));
}
fn document_icon(fb: &Framebuffer, x: usize, y: usize, s: usize, gray: u8) {
    frame(fb, Rect::new(x, y, 9 * s, 9 * s), gray);
    fb.rect(x + 2 * s, y + 3 * s, 5 * s, 1, gray);
    fb.rect(x + 2 * s, y + 5 * s, 5 * s, 1, gray);
}
fn button_text(fb: &Framebuffer, r: Rect, label: &[u8], s: usize) {
    fill(fb, r, 39);
    frame(fb, r, 67);
    fb.text(r.x + 4 * s, r.y + 3 * s, s, label, 207);
}
fn status(fb: &Framebuffer, r: Rect, s: usize, message: &[u8]) {
    fb.rect(r.x + 1, r.bottom() - 13 * s, r.w - 2, 1, 56);
    fb.text(r.x + 6 * s, r.bottom() - 9 * s, s, message, 164);
}
