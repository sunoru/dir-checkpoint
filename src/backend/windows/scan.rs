use core::slice;
use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    io::{BufRead, Write},
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};

use cap_std::{ambient_authority, fs::Dir};
use smallvec::SmallVec;
use windows::{
    Win32::{
        Foundation::{ERROR_NO_MORE_FILES, HANDLE},
        Storage::FileSystem::{
            FILE_FLAGS_AND_ATTRIBUTES, FILE_ID_EXTD_DIR_INFO, FileIdExtdDirectoryInfo,
            FileIdExtdDirectoryRestartInfo, GetFileInformationByHandleEx,
        },
    },
    core::HRESULT,
};

use crate::{
    Error, FileType, Result,
    backend::{BUFFER_SIZE, Buffer, FileId, RawTimestamp, types::DirExt},
    error::DecodeError,
    format::{
        DecodableV0, Encodable,
        cursor::{Reader, Writer},
    },
    stat::MAX_DEPTH,
};

pub(crate) fn scan_dir<'a>(
    dir: &'a Dir,
    path: &'a Path,
    volume_serial_number: u64,
) -> Result<ScanDir<'a>> {
    let mut iter = ScanDir {
        handle: dir.raw_handle(),
        path,
        volume_serial_number,
        buffer: Box::new(Buffer::new()),
        state: ScanDirState::Done,
    };
    match iter.fill_buffer(true) {
        Ok(true) => {
            iter.state = ScanDirState::Batch { offset: 0 };
        }
        Ok(false) => {
            // No entries, default to empty iterator
        }
        Err(err) => {
            return Err(err);
        }
    }
    Ok(iter)
}

/// An iterator over the entries in a directory
///
/// It returns one `FileInfo` for each entry and the caller needs to retrieve necessary
/// information from it.
///
/// WARNING: the state of `HANDLE` will be modified so there can only be one `ScanDir` at a time
/// for each handle.
#[derive(Debug)]
pub(crate) struct ScanDir<'a> {
    handle: HANDLE,
    path: &'a Path,
    volume_serial_number: u64,
    buffer: Box<Buffer>,
    state: ScanDirState,
}

#[derive(Debug, Clone, Copy)]
enum ScanDirState {
    NeedFill,
    Batch { offset: usize },
    Done,
}

/// A wrapper of `FILE_ID_EXTD_DIR_INFO`
///
/// WARNING: it shouldn't be stored since it references the buffer which can be refilled.
pub(crate) struct FileInfo {
    info: *const FILE_ID_EXTD_DIR_INFO,
    volume_serial_number: u64,
}

impl<'a> Iterator for ScanDir<'a> {
    type Item = Result<FileInfo>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match self.state {
                ScanDirState::NeedFill => match self.fill_buffer(false) {
                    Ok(true) => {
                        // Buffer is filled
                        self.state = ScanDirState::Batch { offset: 0 };
                    }
                    Ok(false) => {
                        // No more entries
                        self.state = ScanDirState::Done;
                        return None;
                    }
                    Err(err) => {
                        self.state = ScanDirState::Done;
                        return Some(Err(err));
                    }
                },
                ScanDirState::Batch { offset } => {
                    if let Some(entry) = self.next_entry(offset) {
                        return Some(Ok(entry));
                    }
                }
                ScanDirState::Done => {
                    return None;
                }
            }
        }
    }
}

// SAFETY: ^1 (for most of unsafe blocks in ScanDir and FileInfo)
// `buffer[offset]` should be a valid structure.
// We use `read_unaligned`s to ensure the correctness because windows API doesn't
// guarantee the offset always has a 8 byte alignment and compiler optimization
// might introduce an UB.
impl<'a> ScanDir<'a> {
    fn fill_buffer(&mut self, restart: bool) -> Result<bool> {
        let class = if restart {
            FileIdExtdDirectoryRestartInfo
        } else {
            FileIdExtdDirectoryInfo
        };
        // SAFETY: the buffer has the right size
        let r = unsafe {
            GetFileInformationByHandleEx(
                self.handle,
                class,
                self.buffer.0.as_mut_ptr().cast(),
                BUFFER_SIZE as u32,
            )
        };
        match r {
            Ok(()) => Ok(true),
            Err(e) if e.code() == HRESULT::from_win32(ERROR_NO_MORE_FILES.0) => Ok(false),
            Err(e) => Err(Error::windows_io(self.path, e)),
        }
    }

    /// Reads an entry from the buffer
    ///
    /// Returns `None` for "." and ".."
    fn next_entry(&mut self, offset: usize) -> Option<FileInfo> {
        // SAFETY: see ^1.
        let info = unsafe {
            self.buffer
                .as_ptr()
                .add(offset)
                .cast::<FILE_ID_EXTD_DIR_INFO>()
        };
        // SAFETY: see ^1.
        let next_offset = unsafe { (&raw const (*info).NextEntryOffset).read_unaligned() };
        if next_offset == 0 {
            self.state = ScanDirState::NeedFill;
        } else {
            self.state = ScanDirState::Batch {
                offset: offset + next_offset as usize,
            };
        }
        let info = FileInfo {
            info,
            volume_serial_number: self.volume_serial_number,
        };
        const DOT: u16 = '.' as u16;
        if matches!(info.raw_name(), [DOT] | [DOT, DOT]) {
            return None;
        }
        Some(info)
    }
}

impl FileInfo {
    pub(crate) fn raw_name(&self) -> &[u16] {
        // SAFETY: see ^1. Also, the windows API should return valid bytes for the name.
        unsafe {
            let len = (&raw const (*self.info).FileNameLength).read_unaligned() as usize;
            let ptr = (&raw const (*self.info).FileName).cast::<u16>();
            // Divide by 2 because `len` is in bytes but the os str is wide
            // This `ptr` is guaranteed to be aligned to 2 bytes.
            slice::from_raw_parts(ptr, len / 2)
        }
    }

    pub(crate) fn file_name(&self) -> OsString {
        OsString::from_wide(self.raw_name())
    }

    pub(crate) fn file_id(&self) -> FileId {
        // SAFETY: see ^1.
        let file_id = unsafe { (&raw const (*self.info).FileId).read_unaligned() };
        // All files under the root have the same volume serial number because we don't support
        // mount point for now. (#1)
        FileId {
            volume_serial_number: self.volume_serial_number,
            file_id,
        }
    }

    pub(crate) fn modification_time(&self) -> RawTimestamp {
        // SAFETY: see ^1.
        unsafe { RawTimestamp((&raw const (*self.info).LastWriteTime).read_unaligned()) }
    }

    pub(crate) fn birth_time(&self) -> RawTimestamp {
        // SAFETY: see ^1.
        unsafe { RawTimestamp((&raw const (*self.info).CreationTime).read_unaligned()) }
    }

    pub(crate) fn size(&self) -> u64 {
        // SAFETY: see ^1.
        unsafe { (&raw const (*self.info).EndOfFile).read_unaligned() as u64 }
    }

    pub(crate) fn file_type(&self) -> FileType {
        // SAFETY: see ^1.
        unsafe {
            let attrs = FILE_FLAGS_AND_ATTRIBUTES(
                (&raw const (*self.info).FileAttributes).read_unaligned(),
            );
            let reparse_tag = (&raw const (*self.info).ReparsePointTag).read_unaligned();
            FileType::from_raw(attrs, reparse_tag)
        }
    }
}

#[derive(Debug, Clone)]
#[cfg_attr(test, derive(Eq, PartialEq))]
struct FileEntry {
    name: OsString,
    file_type: FileType,
    parent_id: FileId,
}

type FileTreeMap = HashMap<FileId, SmallVec<[FileEntry; 1]>>;

#[derive(Debug, Clone)]
#[cfg_attr(test, derive(Eq, PartialEq))]
pub(crate) struct FileTree {
    root_id: FileId,
    files: FileTreeMap,
}

impl FileTree {
    pub(crate) fn scan(path: &Path) -> Result<Self> {
        let dir =
            Dir::open_ambient_dir(path, ambient_authority()).map_err(|e| Error::io(path, e))?;
        let root_id =
            FileId::read_dir_handle(dir.raw_handle()).map_err(|e| Error::windows_io(path, e))?;
        let mut files = HashMap::new();
        build_tree(&mut files, dir, root_id, path, 0)?;
        Ok(Self { root_id, files })
    }

    pub(crate) fn get_path(&self, id: FileId) -> Option<PathBuf> {
        let mut path = PathBuf::new();
        self.build_path(&mut path, id).then_some(path)
    }

    /// Builds a path from `id` to the root.
    ///
    /// If any of the parent directories has multiple entries (because of a hard link), the first
    /// one is used.
    ///
    /// Returns `false` if the chain doesn't reach the root, which happens while a diff is
    /// replayed if a parent directory has been moved out of the root.
    fn build_path(&self, path: &mut PathBuf, id: FileId) -> bool {
        if id == self.root_id {
            return true;
        }
        let Some(entry) = self.files.get(&id) else {
            return false;
        };
        if !self.build_path(path, entry[0].parent_id) {
            return false;
        }
        path.push(&entry[0].name);
        true
    }

    /// The path of the entry named `name` under `parent_id`, relative to the root.
    ///
    /// Returns `None` if `parent_id` is not (or no longer) under the root.
    pub(crate) fn path_of(&self, parent_id: FileId, name: &OsStr) -> Option<PathBuf> {
        let mut path = self.get_path(parent_id)?;
        path.push(name);
        Some(path)
    }

    pub(crate) fn contains(&self, id: &FileId) -> bool {
        self.root_id == *id || self.files.contains_key(id)
    }

    pub(crate) fn root_id(&self) -> FileId {
        self.root_id
    }

    /// The type of a file, which is the same for all of its hard links.
    pub(crate) fn file_type(&self, id: FileId) -> Option<FileType> {
        Some(self.files.get(&id)?[0].file_type)
    }

    /// Adds an entry while a diff is replayed.
    ///
    /// A file that already has an entry at the same place is left alone, so that replaying a
    /// record twice is harmless.
    pub(crate) fn insert(
        &mut self,
        id: FileId,
        parent_id: FileId,
        name: OsString,
        file_type: FileType,
    ) {
        let entries = self.files.entry(id).or_default();
        if entries
            .iter()
            .any(|entry| entry.parent_id == parent_id && entry.name == name)
        {
            return;
        }
        entries.push(FileEntry {
            name,
            file_type,
            parent_id,
        });
    }

    /// Removes the entry at `parent_id`/`name` while a diff is replayed and returns its type.
    ///
    /// The children of a removed directory are kept: they are no longer reachable from the root
    /// so `get_path` already reports them as gone, and dropping them would need a reverse index
    /// that is only useful here.
    pub(crate) fn remove(
        &mut self,
        id: FileId,
        parent_id: FileId,
        name: &OsStr,
    ) -> Option<FileType> {
        let entries = self.files.get_mut(&id)?;
        let index = entries
            .iter()
            .position(|entry| entry.parent_id == parent_id && entry.name == name)?;
        let entry = entries.remove(index);
        if entries.is_empty() {
            self.files.remove(&id);
        }
        Some(entry.file_type)
    }

    // #1
    pub(crate) fn volume_serial_number(&self) -> u64 {
        self.root_id.volume_serial_number
    }
}

fn build_tree(
    files: &mut FileTreeMap,
    dir: Dir,
    parent_id: FileId,
    parent_path: &Path,
    depth: usize,
) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::TooDeep { limit: MAX_DEPTH });
    }
    // (#1)
    for info in scan_dir(&dir, parent_path, parent_id.volume_serial_number)? {
        let info = info?;
        let file_id = info.file_id();
        let file_type = info.file_type();
        let name = info.file_name();
        if info.file_type().is_dir() {
            let path = parent_path.join(&name);
            let dir = dir.open_dir(&name).map_err(|e| Error::io(&path, e))?;
            files.entry(file_id).or_default().push(FileEntry {
                name,
                file_type,
                parent_id,
            });
            build_tree(files, dir, file_id, &path, depth + 1)?;
        } else {
            files.entry(file_id).or_default().push(FileEntry {
                name,
                file_type,
                parent_id,
            });
        }
    }

    Ok(())
}

impl Encodable for FileEntry {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        writer.encode(self.name.as_os_str())?;
        writer.encode(self.file_type)?;
        writer.encode(self.parent_id)
    }
}

impl DecodableV0 for FileEntry {
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> std::prelude::v1::Result<Self, DecodeError> {
        let name = reader.decode_v0()?;
        let file_type = reader.decode_v0()?;
        let parent_id = reader.decode_v0()?;
        Ok(Self {
            name,
            file_type,
            parent_id,
        })
    }
}

impl Encodable for FileTree {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        writer.encode(self.root_id)?;
        let file_id_count = self.files.len() as u32;
        writer.put(file_id_count)?;
        let file_count: u32 = self.files.iter().map(|(_, v)| v.len() as u32).sum();
        writer.put(file_count)?;
        for (id, entries) in self.files.iter() {
            for entry in entries {
                writer.encode(id)?;
                writer.encode(entry)?;
            }
        }
        Ok(())
    }
}

impl DecodableV0 for FileTree {
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> std::result::Result<Self, DecodeError> {
        let root_id = reader.decode_v0()?;
        let file_id_count: u32 = reader.take()?;
        let file_count: u32 = reader.take()?;
        let mut files: FileTreeMap = HashMap::with_capacity(file_id_count as usize);
        for _ in 0..file_count {
            let id = reader.decode_v0()?;
            let entry: FileEntry = reader.decode_v0()?;
            files.entry(id).or_default().push(entry);
        }
        let tree = Self { root_id, files };
        // validate
        if tree.files.len() != file_id_count as usize {
            return Err(DecodeError::Corrupted);
        }
        for entries in tree.files.values() {
            for entry in entries {
                if !tree.contains(&entry.parent_id) {
                    return Err(DecodeError::Corrupted);
                }
            }
        }
        Ok(tree)
    }
}
