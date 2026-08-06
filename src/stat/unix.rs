use std::{cmp::Ordering, path::Path};

use cap_std::fs::{Dir, MetadataExt};

use crate::{Error, FileType, error::Result, stat::RawEntry};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FileId {
    dev: u64,
    ino: u64,
}

impl FileId {
    fn from_meta(meta: &cap_std::fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }

    #[cfg(test)]
    pub(crate) fn mock(n: u64) -> Self {
        Self { dev: 0, ino: n }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct RawMtime {
    timespec: libc::timespec,
}

impl PartialOrd for RawMtime {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RawMtime {
    fn cmp(&self, other: &Self) -> Ordering {
        self.timespec
            .tv_sec
            .cmp(&other.timespec.tv_sec)
            .then(self.timespec.tv_nsec.cmp(&other.timespec.tv_nsec))
    }
}

impl PartialEq for RawMtime {
    fn eq(&self, other: &Self) -> bool {
        self.timespec.tv_sec == other.timespec.tv_sec
            && self.timespec.tv_nsec == other.timespec.tv_nsec
    }
}

impl Eq for RawMtime {}

impl RawMtime {
    fn from_meta(meta: &cap_std::fs::Metadata) -> Self {
        Self {
            timespec: libc::timespec {
                tv_sec: meta.mtime(),
                tv_nsec: meta.mtime_nsec(),
            },
        }
    }
    #[cfg(test)]
    pub(crate) fn mock(t: i64) -> Self {
        Self {
            timespec: libc::timespec {
                tv_sec: t,
                tv_nsec: 0,
            },
        }
    }
}

#[derive(Debug)]
pub(crate) struct ReadDirStats<'a> {
    dir: &'a Dir,
    path: &'a Path,
    iter: cap_std::fs::ReadDir,
}

impl<'a> Iterator for ReadDirStats<'a> {
    type Item = Result<RawEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        let entry = self.iter.next()?.map_err(|e| Error::io(self.path, e));
        Some(entry.and_then(|entry| {
            let file_name = entry.file_name();
            let meta = self
                .dir
                .symlink_metadata(&file_name)
                .map_err(|e| Error::io(self.path.join(&file_name), e))?;
            let file_id = FileId::from_meta(&meta);
            let mtime = RawMtime::from_meta(&meta);
            let file_type = FileType::from_meta(&meta);
            let size = meta.size();
            Ok(RawEntry {
                file_name,
                file_id,
                mtime,
                size,
                file_type,
            })
        }))
    }
}

pub(super) fn read_dir_stats<'a>(dir: &'a Dir, path: &'a Path) -> Result<ReadDirStats<'a>> {
    let iter = dir.entries().map_err(|e| Error::io(path, e))?;
    Ok(ReadDirStats { dir, iter, path })
}

pub(super) fn read_root_id(dir: &Dir, path: &Path) -> Result<FileId> {
    let meta = dir.dir_metadata().map_err(|e| Error::io(path, e))?;
    Ok(FileId::from_meta(&meta))
}
