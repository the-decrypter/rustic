use crate::machine::{Key, log};
use crate::storage::{FILE_BYTES, Id, Kind, ROOT, Storage};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    ShowText,
    CloseText,
    Launch(Id),
    Browse(Id),
}

#[derive(Clone, Copy)]
pub enum Command {
    Open,
    Find,
    NewFile,
    NewFolder,
    Rename,
    Remove,
    Copy,
    Cut,
    Paste,
}

#[derive(Clone, Copy)]
enum Clipboard {
    Copy(Id),
    Move(Id),
}

impl Clipboard {
    fn id(self) -> Id {
        match self {
            Self::Copy(id) | Self::Move(id) => id,
        }
    }
}

#[derive(Clone, Copy)]
enum PromptKind {
    New(Kind),
    Find,
    Rename(Id),
    Remove(Id),
}

struct Prompt {
    kind: PromptKind,
    name: [u8; 24],
    len: usize,
}

pub struct Listing {
    pub ids: [Id; 32],
    pub len: usize,
}

pub struct Files {
    pub storage: Storage,
    pub folder: Id,
    pub selected: usize,
    pub scroll: usize,
    prompt: Option<Prompt>,
    clipboard: Option<Clipboard>,
    pub message: &'static [u8],
    pub editor: Editor,
}

impl Files {
    pub fn new() -> Self {
        Self {
            storage: Storage::open(),
            folder: ROOT,
            selected: 0,
            scroll: 0,
            prompt: None,
            clipboard: None,
            message: b"",
            editor: Editor::new(),
        }
    }

    pub fn listing(&self) -> Listing {
        let mut list = Listing {
            ids: [ROOT; 32],
            len: 0,
        };
        for id in self.storage.children(self.folder) {
            list.ids[list.len] = id;
            list.len += 1;
        }
        list.ids[..list.len].sort_unstable_by(|&a, &b| {
            let a = self.storage.entry(a);
            let b = self.storage.entry(b);
            (a.kind == Kind::File)
                .cmp(&(b.kind == Kind::File))
                .then_with(|| {
                    a.name()
                        .iter()
                        .map(u8::to_ascii_lowercase)
                        .cmp(b.name().iter().map(u8::to_ascii_lowercase))
                })
        });
        list
    }

    fn selected_id(&self) -> Option<Id> {
        let list = self.listing();
        list.ids[..list.len].get(self.selected).copied()
    }

    pub fn preserve_selection<T>(&mut self, change: impl FnOnce(&mut Storage) -> T) -> T {
        let selected = self.selected_id();
        let result = change(&mut self.storage);
        if let Some(id) = selected {
            self.find(id);
        }
        result
    }

    pub fn apply_program_write(
        &mut self,
        write: &crate::user_files::PendingWrite,
    ) -> Result<(), &'static [u8]> {
        let open_target = write.target().filter(|&id| self.editor.id == Some(id));
        if open_target.is_some() && self.editor.dirty {
            return Err(b"unsaved changes in Editor");
        }
        self.preserve_selection(|storage| write.commit(storage))?;
        if let Some(id) = open_target {
            let cursor = self.editor.cursor;
            self.editor.load(id, &self.storage);
            self.editor.cursor = cursor.min(self.editor.len);
        }
        Ok(())
    }

    pub fn fit(&mut self, rows: usize) {
        self.selected = self.selected.min(self.listing().len.saturating_sub(1));
        let rows = rows.max(1);
        self.scroll = self
            .scroll
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(rows));
    }

    pub fn select(&mut self, row: usize) {
        let row = self.scroll + row;
        if self.prompt.is_none() && row < self.listing().len {
            self.selected = row;
        }
    }

    fn find(&mut self, id: Id) {
        let list = self.listing();
        self.selected = list.ids[..list.len]
            .iter()
            .position(|&item| item == id)
            .unwrap_or(0);
    }

    pub fn go(&mut self, folder: Id) {
        self.folder = folder;
        self.selected = 0;
        self.scroll = 0;
        self.message = b"";
        self.prompt = None;
        let name = core::str::from_utf8(self.storage.entry(folder).name()).unwrap_or_default();
        log(format_args!("files: opened folder {name}\n"));
    }

    pub fn parent(&mut self) {
        if self.folder != ROOT && self.prompt.is_none() {
            let previous = self.folder;
            self.go(self.storage.entry(previous).parent);
            self.find(previous);
        }
    }

    pub fn prompt(&self) -> Option<(&'static [u8], &[u8])> {
        self.prompt.as_ref().map(|prompt| {
            let label: &[u8] = match prompt.kind {
                PromptKind::New(Kind::Folder) => b"new folder name",
                PromptKind::New(_) => b"new file name",
                PromptKind::Find => b"find in this folder",
                PromptKind::Rename(_) => b"rename to",
                PromptKind::Remove(_) => b"delete this item? y / n",
            };
            (label, &prompt.name[..prompt.len])
        })
    }

    pub fn command(&mut self, command: Command) -> Action {
        if self.prompt.is_some() {
            return Action::None;
        }
        let selected = self.selected_id();
        self.message = b"";
        let kind = match command {
            Command::Open => return selected.map_or(Action::None, |id| self.open(id)),
            Command::Find => PromptKind::Find,
            Command::NewFile => PromptKind::New(Kind::File),
            Command::NewFolder => PromptKind::New(Kind::Folder),
            Command::Rename => match selected {
                Some(id) => PromptKind::Rename(id),
                None => return Action::None,
            },
            Command::Remove => match selected {
                Some(id) => PromptKind::Remove(id),
                None => return Action::None,
            },
            Command::Copy | Command::Cut => {
                if let Some(id) = selected {
                    let copying = matches!(command, Command::Copy);
                    self.clipboard = Some(if copying {
                        Clipboard::Copy(id)
                    } else {
                        Clipboard::Move(id)
                    });
                    self.message = if copying {
                        b"copied. choose a folder"
                    } else {
                        b"cut. choose a folder"
                    };
                }
                return Action::None;
            }
            Command::Paste => {
                self.paste();
                return Action::None;
            }
        };
        let mut prompt = Prompt {
            kind,
            name: [0; 24],
            len: 0,
        };
        if let PromptKind::Remove(id) = kind {
            let name = self.storage.entry(id).name();
            prompt.len = name.len();
            prompt.name[..prompt.len].copy_from_slice(name);
        }
        self.prompt = Some(prompt);
        Action::None
    }

    pub fn launch_editor(&mut self) -> Action {
        if self.editor.id.is_some() {
            return Action::ShowText;
        }
        let existing = self.storage.children(ROOT).find(|&id| {
            self.storage
                .entry(id)
                .name()
                .eq_ignore_ascii_case(b"Notes.txt")
        });
        let result = match existing {
            Some(id) if self.storage.entry(id).kind == Kind::File => Ok(id),
            Some(_) => Err(b"Notes.txt is a folder" as &[u8]),
            None => self.storage.create_file(ROOT, b"Notes.txt", b""),
        };
        match result {
            Ok(id) => self.open(id),
            Err(message) => {
                self.message = message;
                Action::None
            }
        }
    }

    fn open(&mut self, id: Id) -> Action {
        match self.storage.entry(id).kind {
            Kind::Folder => {
                self.go(id);
                Action::None
            }
            Kind::File => {
                let name = self.storage.entry(id).name();
                if name.rsplit(|&c| c == b'.').next().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case(b"html") || ext.eq_ignore_ascii_case(b"htm")
                }) {
                    return Action::Browse(id);
                }
                if name[name.len().saturating_sub(4)..].eq_ignore_ascii_case(b".elf") {
                    return Action::Launch(id);
                }
                if self.editor.dirty && self.editor.id != Some(id) {
                    self.message = b"save the open note first";
                    return Action::ShowText;
                }
                if self.editor.id != Some(id) {
                    self.editor.load(id, &self.storage);
                }
                let name = core::str::from_utf8(self.storage.entry(id).name()).unwrap_or_default();
                let size = self.storage.entry(id).data().len();
                log(format_args!("files: opened file {name} ({size} bytes)\n"));
                Action::ShowText
            }
            Kind::Empty => Action::None,
        }
    }

    pub fn key(&mut self, key: Key, rows: usize) -> Action {
        if let Some(mut prompt) = self.prompt.take() {
            match (prompt.kind, key) {
                (_, Key::Escape) | (PromptKind::Remove(_), Key::Character(b'n' | b'N')) => {
                    return Action::None;
                }
                (PromptKind::Remove(id), Key::Character(b'y' | b'Y')) => return self.remove(id),
                (PromptKind::Remove(_), _) => {}
                (PromptKind::Find, Key::Enter) => {
                    self.find_prefix(&prompt.name[..prompt.len]);
                    return Action::None;
                }
                (_, Key::Enter) => {
                    let name = &prompt.name[..prompt.len];
                    let result = match prompt.kind {
                        PromptKind::New(kind) => self.storage.create(self.folder, name, kind),
                        PromptKind::Rename(id) => self.storage.rename(id, name).map(|_| id),
                        PromptKind::Remove(_) | PromptKind::Find => unreachable!(),
                    };
                    match result {
                        Ok(id) => {
                            self.find(id);
                            let message: &[u8] = if matches!(prompt.kind, PromptKind::Rename(_)) {
                                b"renamed"
                            } else {
                                b"created"
                            };
                            self.message = message;
                            let verb = core::str::from_utf8(message).unwrap_or_default();
                            let name = core::str::from_utf8(name).unwrap_or_default();
                            log(format_args!("files: {verb} {name}\n"));
                            return Action::None;
                        }
                        Err(message) => self.message = message,
                    }
                }
                (_, Key::Backspace) => prompt.len = prompt.len.saturating_sub(1),
                (_, Key::Character(byte)) if prompt.len < prompt.name.len() => {
                    prompt.name[prompt.len] = byte;
                    prompt.len += 1;
                }
                _ => {}
            }
            self.prompt = Some(prompt);
            return Action::None;
        }
        match key {
            Key::Backspace | Key::Left => self.parent(),
            Key::Up => self.selected = self.selected.saturating_sub(1),
            Key::Home | Key::DocumentHome => self.selected = 0,
            Key::End | Key::DocumentEnd => self.selected = self.listing().len.saturating_sub(1),
            Key::PageUp => self.selected = self.selected.saturating_sub(rows),
            Key::PageDown => {
                self.selected = (self.selected + rows).min(self.listing().len.saturating_sub(1))
            }
            Key::Down => {
                self.selected = (self.selected + 1).min(self.listing().len.saturating_sub(1))
            }
            Key::Enter | Key::Right => return self.command(Command::Open),
            Key::Control(b'n') => return self.command(Command::NewFile),
            Key::Control(b'f') => return self.command(Command::Find),
            Key::Control(b'c') => return self.command(Command::Copy),
            Key::Control(b'x') => return self.command(Command::Cut),
            Key::Control(b'v') => return self.command(Command::Paste),
            Key::NewFolder => return self.command(Command::NewFolder),
            Key::Rename => return self.command(Command::Rename),
            Key::Delete => return self.command(Command::Remove),
            _ => {}
        }
        Action::None
    }

    fn find_prefix(&mut self, prefix: &[u8]) {
        if prefix.is_empty() {
            return;
        }
        let listing = self.listing();
        let found = listing.ids[..listing.len].iter().position(|&id| {
            self.storage
                .entry(id)
                .name()
                .get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        });
        if let Some(index) = found {
            self.selected = index;
        } else {
            self.message = b"no matching name";
            log(format_args!("files: no matching name\n"));
        }
    }

    fn remove(&mut self, id: Id) -> Action {
        if self.editor.id == Some(id) && self.editor.dirty {
            self.message = b"save the open note first";
            return Action::None;
        }
        let was_open = self.editor.id == Some(id);
        let mut name = [0; 24];
        let len = self.storage.entry(id).name().len();
        name[..len].copy_from_slice(self.storage.entry(id).name());
        if let Err(message) = self.storage.remove(id) {
            self.message = message;
            return Action::None;
        }
        if was_open {
            self.editor = Editor::new();
        }
        if self.clipboard.is_some_and(|item| item.id() == id) {
            self.clipboard = None;
        }
        self.message = b"deleted";
        let name = core::str::from_utf8(&name[..len]).unwrap_or_default();
        log(format_args!("files: deleted {name}\n"));
        if was_open {
            Action::CloseText
        } else {
            Action::None
        }
    }

    pub fn can_paste(&self) -> bool {
        self.clipboard.is_some() && self.prompt.is_none()
    }

    fn paste(&mut self) {
        let Some(clipboard) = self.clipboard else {
            self.message = b"nothing to paste";
            return;
        };
        let moved = matches!(clipboard, Clipboard::Move(_));
        let result = if moved {
            self.storage.move_to(clipboard.id(), self.folder)
        } else {
            self.storage.copy_to(clipboard.id(), self.folder)
        };
        match result {
            Ok(id) => {
                if moved {
                    self.clipboard = None;
                }
                self.find(id);
                self.message = if moved { b"moved" } else { b"pasted" };
                let name = core::str::from_utf8(self.storage.entry(id).name()).unwrap_or_default();
                let directory = core::str::from_utf8(self.storage.entry(self.folder).name())
                    .unwrap_or_default();
                let verb = if moved { "moved" } else { "copied" };
                log(format_args!("files: {verb} {name} to {directory}\n"));
            }
            Err(error) => {
                self.message = error;
                let message = core::str::from_utf8(error).unwrap_or_default();
                log(format_args!("files: transfer blocked: {message}\n"));
            }
        }
    }

    pub fn editor_key(&mut self, key: Key, view: (usize, usize)) {
        if key == Key::Control(b's') {
            let Some(id) = self.editor.id else {
                return;
            };
            self.editor.message = match self.storage.write(id, &self.editor.data[..self.editor.len])
            {
                Ok(()) => {
                    self.editor.dirty = false;
                    let name =
                        core::str::from_utf8(self.storage.entry(id).name()).unwrap_or_default();
                    let len = self.editor.len;
                    log(format_args!("files: saved {name} ({len} bytes)\n"));
                    if self.storage.persistent() {
                        b"saved to data disk"
                    } else {
                        b"saved for this session"
                    }
                }
                Err(error) => error,
            };
        } else {
            self.editor.edit(key, view);
            if let Some(id) = self.editor.id {
                self.editor.dirty = self.editor.text() != self.storage.entry(id).data();
            }
        }
    }
}

const EDIT_HISTORY: usize = 16;

#[derive(Clone, Copy)]
struct Edit {
    index: usize,
    byte: u8,
    before: usize,
    after: usize,
    inserted: bool,
}

impl Edit {
    const EMPTY: Self = Self {
        index: 0,
        byte: 0,
        before: 0,
        after: 0,
        inserted: false,
    };
}

pub struct Editor {
    pub id: Option<Id>,
    data: [u8; FILE_BYTES],
    len: usize,
    limit: usize,
    pub cursor: usize,
    pub first_row: usize,
    preferred_column: Option<(usize, usize)>,
    history: [Edit; EDIT_HISTORY],
    history_len: usize,
    applied_edits: usize,
    pub dirty: bool,
    pub message: &'static [u8],
}

impl Editor {
    fn new() -> Self {
        Self {
            id: None,
            data: [0; FILE_BYTES],
            len: 0,
            limit: FILE_BYTES,
            cursor: 0,
            first_row: 0,
            preferred_column: None,
            history: [Edit::EMPTY; EDIT_HISTORY],
            history_len: 0,
            applied_edits: 0,
            dirty: false,
            message: b"",
        }
    }

    fn load(&mut self, id: Id, storage: &Storage) {
        *self = Self::new();
        let bytes = storage.entry(id).data();
        self.id = Some(id);
        self.limit = storage.file_limit();
        self.data[..bytes.len()].copy_from_slice(bytes);
        self.len = bytes.len();
    }

    pub fn text(&self) -> &[u8] {
        &self.data[..self.len]
    }

    pub fn visual_positions(
        &self,
        columns: usize,
    ) -> impl Iterator<Item = (usize, usize, Option<u8>)> + Clone + '_ {
        self.text()
            .iter()
            .copied()
            .map(Some)
            .chain(core::iter::once(None))
            .scan((0, 0), move |(row, column), byte| {
                let position = (*row, *column, byte);
                if byte == Some(b'\n') || *column + 1 == columns {
                    *row += 1;
                    *column = 0;
                } else {
                    *column += 1;
                }
                Some(position)
            })
    }

    fn move_by_row(&mut self, columns: usize, step: isize) {
        let mut positions = self.visual_positions(columns);
        let Some((row, column, _)) = positions.nth(self.cursor) else {
            return;
        };
        let last = positions.last().map_or(row, |(last, _, _)| last);
        let target = row.saturating_add_signed(step).min(last);
        if target == row {
            return;
        }
        let goal = self
            .preferred_column
            .filter(|&(width, _)| width == columns)
            .map_or(column, |(_, column)| column);
        self.preferred_column = Some((columns, goal));
        let next = self
            .visual_positions(columns)
            .enumerate()
            .skip_while(|(_, (row, _, _))| *row < target)
            .take_while(|(_, (row, column, _))| *row == target && *column <= goal)
            .last();
        if let Some((index, _)) = next {
            self.cursor = index;
        }
    }

    pub fn fit_view(&mut self, (columns, rows): (usize, usize)) {
        let mut positions = self.visual_positions(columns);
        let caret = positions.nth(self.cursor).map_or(0, |(row, _, _)| row);
        let last = positions.last().map_or(caret, |(row, _, _)| row);
        let lower = (caret + 1).saturating_sub(rows);
        let upper = caret.min((last + 1).saturating_sub(rows));
        self.first_row = self.first_row.clamp(lower, upper);
    }

    fn edit(&mut self, key: Key, (columns, rows): (usize, usize)) {
        let step = match key {
            Key::Up => -1,
            Key::Down => 1,
            Key::PageUp => -(rows as isize),
            Key::PageDown => rows as isize,
            _ => 0,
        };
        if step != 0 {
            self.move_by_row(columns, step);
            return;
        }
        self.preferred_column = None;
        match key {
            Key::Left => self.cursor = self.cursor.saturating_sub(1),
            Key::Right => self.cursor = (self.cursor + 1).min(self.len),
            Key::Home => {
                self.cursor = self.text()[..self.cursor]
                    .iter()
                    .rposition(|&byte| byte == b'\n')
                    .map_or(0, |index| index + 1);
            }
            Key::End => {
                self.cursor = self.text()[self.cursor..]
                    .iter()
                    .position(|&byte| byte == b'\n')
                    .map_or(self.len, |offset| self.cursor + offset);
            }
            Key::DocumentHome => self.cursor = 0,
            Key::DocumentEnd => self.cursor = self.len,
            Key::Backspace if self.cursor > 0 => self.delete(self.cursor - 1),
            Key::Delete if self.cursor < self.len => self.delete(self.cursor),
            Key::Control(b'z') => self.undo(),
            Key::Control(b'y') => self.redo(),
            Key::Enter => self.insert(b'\n'),
            Key::Character(byte) => self.insert(byte),
            _ => {}
        }
    }

    fn insert(&mut self, byte: u8) {
        if self.len == self.limit {
            self.message = b"note is full";
            return;
        }
        self.record_edit(Edit {
            index: self.cursor,
            byte,
            before: self.cursor,
            after: self.cursor + 1,
            inserted: true,
        });
    }

    fn delete(&mut self, index: usize) {
        self.record_edit(Edit {
            index,
            byte: self.data[index],
            before: self.cursor,
            after: index,
            inserted: false,
        });
    }

    fn record_edit(&mut self, edit: Edit) {
        if self.applied_edits == self.history.len() {
            self.history.rotate_left(1);
            self.applied_edits -= 1;
        }
        self.history[self.applied_edits] = edit;
        self.applied_edits += 1;
        self.history_len = self.applied_edits;
        self.apply_edit(edit, true);
    }

    fn undo(&mut self) {
        if self.applied_edits != 0 {
            self.applied_edits -= 1;
            self.apply_edit(self.history[self.applied_edits], false);
        }
    }

    fn redo(&mut self) {
        if self.applied_edits < self.history_len {
            self.apply_edit(self.history[self.applied_edits], true);
            self.applied_edits += 1;
        }
    }

    fn apply_edit(&mut self, edit: Edit, forward: bool) {
        if edit.inserted == forward {
            self.data.copy_within(edit.index..self.len, edit.index + 1);
            self.data[edit.index] = edit.byte;
            self.len += 1;
        } else {
            self.data.copy_within(edit.index + 1..self.len, edit.index);
            self.len -= 1;
        }
        self.cursor = if forward { edit.after } else { edit.before };
        self.message = b"";
    }
}
