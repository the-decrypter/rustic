use crate::disk::{Disk, DiskFormat, SECTOR};
use crate::machine::log;

const ENTRIES: usize = 32;
pub(crate) const NAME: usize = 24;
const RECORD_BYTES: usize = 2 * SECTOR;
pub const FILE_BYTES: usize = RECORD_BYTES - 8 - NAME;
pub type Id = usize;
pub const ROOT: Id = 0;
const SNAPSHOT_MAGIC: &[u8; 8] = b"RUSTVOL1";

impl DiskFormat {
    fn record_sectors(self) -> u32 {
        match self {
            Self::Legacy => 1,
            Self::LargeFiles => 2,
        }
    }

    fn banks(self) -> [u32; 2] {
        let first = match self {
            Self::Legacy => 1,
            Self::LargeFiles => 256,
        };
        [first, first + self.record_sectors() * ENTRIES as u32 + 1]
    }

    fn file_limit(self) -> usize {
        self.record_sectors() as usize * SECTOR - 8 - NAME
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Empty,
    Folder,
    File,
}

#[derive(Clone, Copy)]
pub struct Entry {
    pub kind: Kind,
    pub parent: Id,
    name: [u8; NAME],
    name_len: usize,
    data: [u8; FILE_BYTES],
    data_len: usize,
}

impl Entry {
    const EMPTY: Self = Self {
        kind: Kind::Empty,
        parent: ROOT,
        name: [0; NAME],
        name_len: 0,
        data: [0; FILE_BYTES],
        data_len: 0,
    };

    pub fn name(&self) -> &[u8] {
        &self.name[..self.name_len]
    }
    pub fn data(&self) -> &[u8] {
        &self.data[..self.data_len]
    }

    fn with_name(mut self, name: &[u8]) -> Self {
        self.name.fill(0);
        self.name[..name.len()].copy_from_slice(name);
        self.name_len = name.len();
        self
    }

    fn encode(&self) -> [u8; RECORD_BYTES] {
        let mut sector = [0; RECORD_BYTES];
        sector[0] = match self.kind {
            Kind::Empty => 0,
            Kind::Folder => 1,
            Kind::File => 2,
        };
        sector[1] = self.parent as u8;
        sector[2] = self.name_len as u8;
        sector[4..6].copy_from_slice(&(self.data_len as u16).to_le_bytes());
        sector[8..8 + self.name_len].copy_from_slice(self.name());
        sector[8 + NAME..8 + NAME + self.data_len].copy_from_slice(self.data());
        sector
    }

    fn decode(sector: &[u8]) -> Option<Self> {
        let kind = match sector[0] {
            0 => return Some(Self::EMPTY),
            1 => Kind::Folder,
            2 => Kind::File,
            _ => return None,
        };
        let parent = usize::from(sector[1]);
        let name_len = usize::from(sector[2]);
        let data_len = usize::from(u16::from_le_bytes([sector[4], sector[5]]));
        if parent >= ENTRIES
            || name_len > NAME
            || data_len > sector.len() - 8 - NAME
            || (kind == Kind::Folder && data_len != 0)
            || !valid_name(&sector[8..8 + name_len])
        {
            return None;
        }
        let mut entry = Self {
            kind,
            parent,
            data_len,
            ..Self::EMPTY
        }
        .with_name(&sector[8..8 + name_len]);
        entry.data[..data_len].copy_from_slice(&sector[8 + NAME..8 + NAME + data_len]);
        Some(entry)
    }
}

pub(crate) fn valid_name(name: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= NAME
        && name != b"."
        && name != b".."
        && name.first() != Some(&b' ')
        && name.last() != Some(&b' ')
        && name
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b" ._-".contains(byte))
}

fn checksum(mut hash: u32, bytes: &[u8]) -> u32 {
    for byte in bytes {
        hash = (hash ^ u32::from(*byte)).wrapping_mul(0x01000193);
    }
    hash
}

pub struct Storage {
    entries: [Entry; ENTRIES],
    revisions: [u64; ENTRIES],
    disk: Option<Disk>,
    checkpoint: Option<(usize, u64)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileRevision {
    pub id: Id,
    version: u64,
}

impl Storage {
    pub fn open() -> Self {
        let disk = Disk::probe();
        let mut storage = Self {
            entries: [Entry::EMPTY; ENTRIES],
            revisions: [0; ENTRIES],
            disk,
            checkpoint: None,
        };
        if let Some(disk) = &storage.disk {
            let banks = disk.format().banks();
            for (index, bank) in banks.into_iter().enumerate() {
                if let Some((entries, sequence)) = Self::read_bank(disk, bank) {
                    if storage
                        .checkpoint
                        .is_none_or(|(_, latest)| sequence > latest)
                    {
                        storage.entries = entries;
                        storage.checkpoint = Some((index, sequence));
                    }
                }
            }
            if storage.checkpoint.is_none()
                && !banks.into_iter().all(|bank| {
                    let mut header = [0; SECTOR];
                    disk.read(bank, &mut header) && header == [0; SECTOR]
                })
            {
                log(format_args!(
                    "files: data disk has no valid snapshot; leaving it intact\n"
                ));
                storage.disk = None;
            }
        }
        if let Some((_, sequence)) = storage.checkpoint {
            log(format_args!(
                "files: loaded data disk snapshot {sequence}\n"
            ));
        } else {
            storage.entries[ROOT] = Entry {
                kind: Kind::Folder,
                ..Entry::EMPTY
            }
            .with_name(b"home");
            let docs = storage.insert(ROOT, b"documents", Kind::Folder).unwrap();
            storage.insert(ROOT, b"projects", Kind::Folder).unwrap();
            let welcome = storage.insert(ROOT, b"welcome.txt", Kind::File).unwrap();
            let shortcuts = storage.insert(docs, b"shortcuts.txt", Kind::File).unwrap();
            storage
                .write_entry(welcome, include_bytes!("../assets/welcome.txt"))
                .unwrap();
            storage
                .write_entry(shortcuts, include_bytes!("../assets/shortcuts.txt"))
                .unwrap();
        }
        log(format_args!(
            "files: {}\n",
            if storage.disk.is_some() {
                "data disk ready"
            } else {
                "session storage ready"
            }
        ));
        storage
    }

    fn read_bank(disk: &Disk, bank: u32) -> Option<([Entry; ENTRIES], u64)> {
        let mut sector = [0; SECTOR];
        if !disk.read(bank, &mut sector) || &sector[..8] != SNAPSHOT_MAGIC {
            return None;
        }
        let sequence = u64::from_le_bytes(sector[8..16].try_into().ok()?);
        let expected = u32::from_le_bytes(sector[16..20].try_into().ok()?);
        let mut hash = checksum(0x811c9dc5, &sequence.to_le_bytes());
        let mut entries = [Entry::EMPTY; ENTRIES];
        let sectors = disk.format().record_sectors();
        let mut record = [0; RECORD_BYTES];
        let record = &mut record[..sectors as usize * SECTOR];
        for (index, entry) in entries.iter_mut().enumerate() {
            let first = bank + 1 + index as u32 * sectors;
            for (offset, chunk) in record.chunks_exact_mut(SECTOR).enumerate() {
                if !disk.read(first + offset as u32, chunk.try_into().ok()?) {
                    return None;
                }
            }
            hash = checksum(hash, record);
            *entry = Entry::decode(record)?;
        }
        if hash != expected
            || sequence == 0
            || entries[ROOT].kind != Kind::Folder
            || entries[ROOT].parent != ROOT
            || entries[ROOT].name() != b"home"
        {
            return None;
        }
        for (index, entry) in entries.iter().enumerate().skip(1) {
            if entry.kind == Kind::Empty {
                continue;
            }
            if entries[1..index].iter().any(|sibling| {
                sibling.kind != Kind::Empty
                    && entry.parent == sibling.parent
                    && entry.name().eq_ignore_ascii_case(sibling.name())
            }) {
                return None;
            }
            let mut parent = entry.parent;
            for _ in 0..ENTRIES {
                if parent == ROOT || entries[parent].kind != Kind::Folder {
                    break;
                }
                parent = entries[parent].parent;
            }
            if parent != ROOT {
                return None;
            }
        }
        Some((entries, sequence))
    }

    pub fn persistent(&self) -> bool {
        self.disk.is_some()
    }

    pub fn file_limit(&self) -> usize {
        self.disk
            .as_ref()
            .map_or(DiskFormat::Legacy, Disk::format)
            .file_limit()
    }

    pub fn disk_capacity(&self) -> Option<u32> {
        self.disk.as_ref().map(Disk::capacity)
    }

    pub fn sector_checksum(&self, lba: u32) -> Option<u32> {
        let mut sector = [0; SECTOR];
        self.disk
            .as_ref()?
            .read(lba, &mut sector)
            .then(|| checksum(0x811c9dc5, &sector))
    }

    /// Write a fresh snapshot to the inactive bank and publish its header last.
    fn save(&mut self) -> Result<(), &'static [u8]> {
        let Some(disk) = &self.disk else {
            return Ok(());
        };
        let (index, sequence) = match self.checkpoint {
            None => (0, 1),
            Some((active, seq)) => (
                1 - active,
                seq.checked_add(1)
                    .ok_or(b"disk sequence exhausted" as &[u8])?,
            ),
        };
        let sectors = disk.format().record_sectors();
        let bank = disk.format().banks()[index];
        let mut hash = checksum(0x811c9dc5, &sequence.to_le_bytes());
        for (index, entry) in self.entries.iter().enumerate() {
            let record = entry.encode();
            let record = &record[..sectors as usize * SECTOR];
            hash = checksum(hash, record);
            let first = bank + 1 + index as u32 * sectors;
            for (offset, chunk) in record.chunks_exact(SECTOR).enumerate() {
                if !disk.write(first + offset as u32, chunk.try_into().unwrap()) {
                    return Err(b"disk write failed");
                }
            }
        }
        let mut header = [0; SECTOR];
        header[..8].copy_from_slice(SNAPSHOT_MAGIC);
        header[8..16].copy_from_slice(&sequence.to_le_bytes());
        header[16..20].copy_from_slice(&hash.to_le_bytes());
        if !disk.flush() || !disk.write(bank, &header) || !disk.flush() {
            return Err(b"disk save failed");
        }
        self.checkpoint = Some((index, sequence));
        log(format_args!("files: saved data disk snapshot {sequence}\n"));
        Ok(())
    }

    pub fn entry(&self, id: Id) -> &Entry {
        &self.entries[id]
    }

    pub fn children(&self, folder: Id) -> impl Iterator<Item = Id> + '_ {
        self.entries
            .iter()
            .enumerate()
            .skip(1)
            .filter_map(move |(id, entry)| {
                (entry.kind != Kind::Empty && entry.parent == folder).then_some(id)
            })
    }

    pub fn file_at(&self, path: &[u8]) -> Option<&[u8]> {
        self.file_entry_at(path).map(Entry::data)
    }

    pub fn file_entry_at(&self, path: &[u8]) -> Option<&Entry> {
        let entry = self.entry(self.resolve(path)?);
        (entry.kind == Kind::File).then_some(entry)
    }

    /// Report the byte length of a file or the immediate item count of a directory.
    pub fn stat(&self, path: &[u8]) -> Option<(Kind, &[u8], usize)> {
        let id = self.resolve(path)?;
        let entry = self.entry(id);
        Some((entry.kind, entry.name(), self.entry_size(id)?))
    }

    pub fn entry_size(&self, id: Id) -> Option<usize> {
        match self.entry(id).kind {
            Kind::File => Some(self.entry(id).data_len),
            Kind::Folder => Some(self.children(id).count()),
            Kind::Empty => None,
        }
    }

    pub fn file_revision(&self, path: &[u8]) -> Option<FileRevision> {
        let id = self.resolve(path)?;
        (self.entry(id).kind == Kind::File).then(|| FileRevision {
            id,
            version: self.revisions[id],
        })
    }

    pub fn replace_file_at(
        &mut self,
        path: &[u8],
        expected: FileRevision,
        data: &[u8],
    ) -> Result<(), &'static [u8]> {
        if self.file_revision(path) != Some(expected) {
            return Err(b"file changed before update");
        }
        self.write(expected.id, data)
    }

    pub fn path_for(&self, mut id: Id, out: &mut [u8]) -> Option<usize> {
        let mut first = out.len();
        for _ in 0..self.entries.len() {
            if id == ROOT {
                let len = out.len() - first;
                out.copy_within(first.., 0);
                return Some(len);
            }
            let entry = self.entry(id);
            first = first.checked_sub(entry.name().len() + 1)?;
            out[first] = b'/';
            out[first + 1..first + 1 + entry.name().len()].copy_from_slice(entry.name());
            id = entry.parent;
        }
        None
    }
    fn resolve(&self, path: &[u8]) -> Option<Id> {
        let mut id = ROOT;
        for name in path
            .split(|&byte| byte == b'/')
            .filter(|name| !name.is_empty())
        {
            if self.entry(id).kind != Kind::Folder {
                return None;
            }
            id = self
                .children(id)
                .find(|&child| self.entry(child).name().eq_ignore_ascii_case(name))?;
        }
        Some(id)
    }

    pub fn create_file_at(&mut self, path: &[u8], data: &[u8]) -> Result<Id, &'static [u8]> {
        let (directory, name) = match path.iter().rposition(|&byte| byte == b'/') {
            Some(split) => (&path[..split], &path[split + 1..]),
            None => (&[][..], path),
        };
        let parent = self
            .resolve(directory)
            .filter(|&id| self.entry(id).kind == Kind::Folder)
            .ok_or(b"destination folder not found" as &[u8])?;
        self.create_file(parent, name, data)
    }

    pub fn create_file(
        &mut self,
        parent: Id,
        name: &[u8],
        data: &[u8],
    ) -> Result<Id, &'static [u8]> {
        if data.len() > self.file_limit() {
            return Err(b"file is too large");
        }
        let id = self.insert(parent, name, Kind::File)?;
        self.entries[id].data[..data.len()].copy_from_slice(data);
        self.entries[id].data_len = data.len();
        self.commit(id, Entry::EMPTY)?;
        Ok(id)
    }

    fn check_name(
        &self,
        folder: Id,
        name: &[u8],
        exclude: Option<Id>,
    ) -> Result<(), &'static [u8]> {
        if !valid_name(name) {
            return Err(b"invalid name");
        }
        if self
            .children(folder)
            .any(|id| Some(id) != exclude && self.entry(id).name().eq_ignore_ascii_case(name))
        {
            return Err(b"name already exists");
        }
        Ok(())
    }

    pub fn create(&mut self, parent: Id, name: &[u8], kind: Kind) -> Result<Id, &'static [u8]> {
        let id = self.insert(parent, name, kind)?;
        self.commit(id, Entry::EMPTY)?;
        Ok(id)
    }

    fn insert(&mut self, parent: Id, name: &[u8], kind: Kind) -> Result<Id, &'static [u8]> {
        self.check_name(parent, name, None)?;
        let id = self
            .entries
            .iter()
            .position(|entry| entry.kind == Kind::Empty)
            .ok_or(b"volume is full" as &[u8])?;
        self.entries[id] = Entry {
            parent,
            kind,
            ..Entry::EMPTY
        }
        .with_name(name);
        Ok(id)
    }

    pub fn rename(&mut self, id: Id, name: &[u8]) -> Result<(), &'static [u8]> {
        self.check_name(self.entry(id).parent, name, Some(id))?;
        let before = self.entries[id];
        self.entries[id] = before.with_name(name);
        self.commit(id, before)
    }

    fn check_transfer(&self, id: Id, parent: Id) -> Result<(), &'static [u8]> {
        if id == ROOT
            || self.entry(id).kind == Kind::Empty
            || self.entry(parent).kind != Kind::Folder
        {
            return Err(b"invalid source or folder");
        }
        let mut ancestor = parent;
        while ancestor != ROOT {
            if ancestor == id {
                return Err(b"cannot transfer into itself");
            }
            ancestor = self.entry(ancestor).parent;
        }
        self.check_name(parent, self.entry(id).name(), None)
    }

    pub fn move_to(&mut self, id: Id, parent: Id) -> Result<Id, &'static [u8]> {
        self.check_transfer(id, parent)?;
        let before = self.entries[id];
        self.entries[id].parent = parent;
        self.commit(id, before)?;
        Ok(id)
    }

    pub fn copy_to(&mut self, id: Id, parent: Id) -> Result<Id, &'static [u8]> {
        self.check_transfer(id, parent)?;
        // Build the complete subtree before committing. A full disk or failed snapshot
        // leaves the original volume and its directory links in place.
        let mut candidate = self.entries;
        let mut queue = [(ROOT, ROOT); ENTRIES];
        let mut count = 1;
        let mut cursor = 0;
        queue[0] = (id, parent);
        let mut root_copy = ROOT;
        while cursor < count {
            let (original, destination) = queue[cursor];
            let slot = candidate
                .iter()
                .position(|entry| entry.kind == Kind::Empty)
                .ok_or(b"volume is full" as &[u8])?;
            candidate[slot] = Entry {
                parent: destination,
                ..self.entries[original]
            };
            if cursor == 0 {
                root_copy = slot;
            }
            for child in self.children(original) {
                queue[count] = (child, slot);
                count += 1;
            }
            cursor += 1;
        }
        let previous = core::mem::replace(&mut self.entries, candidate);
        if let Err(error) = self.save() {
            self.entries = previous;
            return Err(error);
        }
        Ok(root_copy)
    }

    pub fn remove(&mut self, id: Id) -> Result<(), &'static [u8]> {
        if self.children(id).next().is_some() {
            return Err(b"folder is not empty");
        }
        let before = core::mem::replace(&mut self.entries[id], Entry::EMPTY);
        self.commit(id, before)
    }

    pub fn write(&mut self, id: Id, data: &[u8]) -> Result<(), &'static [u8]> {
        let before = self.entries[id];
        self.write_entry(id, data)?;
        self.commit(id, before)
    }

    fn commit(&mut self, id: Id, before: Entry) -> Result<(), &'static [u8]> {
        if let Err(error) = self.save() {
            self.entries[id] = before;
            return Err(error);
        }
        self.revisions[id] = self.revisions[id].wrapping_add(1);
        Ok(())
    }

    fn write_entry(&mut self, id: Id, data: &[u8]) -> Result<(), &'static [u8]> {
        if self.entries[id].kind != Kind::File || data.len() > self.file_limit() {
            return Err(b"file is too large");
        }
        self.entries[id].data.fill(0);
        self.entries[id].data[..data.len()].copy_from_slice(data);
        self.entries[id].data_len = data.len();
        Ok(())
    }
}
