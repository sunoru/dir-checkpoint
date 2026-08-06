use std::cmp::Ordering;

use cap_std::fs::{Dir, MetadataExt};

use crate::{FileType, error::Result, stat::RawEntry};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId {
    dev: u64,
    ino: u64,
}

#[cfg(test)]
impl FileId {
    pub fn mock(n: u64) -> Self {
        Self { dev: 0, ino: n }
    }
}

#[derive(Debug, Clone)]
pub struct RawMtime {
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

#[cfg(test)]
impl RawMtime {
    pub fn mock(t: i64) -> Self {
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
    iter: cap_std::fs::ReadDir,
}

impl<'a> Iterator for ReadDirStats<'a> {
    type Item = Result<RawEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        let entry = self.iter.next()?;
        Some(
            entry
                .and_then(|entry| {
                    let file_name = entry.file_name();
                    let meta = self.dir.symlink_metadata(&file_name)?;
                    let file_id = FileId {
                        dev: meta.dev(),
                        ino: meta.ino(),
                    };
                    let mtime = RawMtime {
                        timespec: libc::timespec {
                            tv_sec: meta.mtime(),
                            tv_nsec: meta.mtime_nsec(),
                        },
                    };
                    let file_type = FileType::from_mode(meta.mode() as libc::mode_t);
                    let size = meta.size();
                    Ok(RawEntry {
                        file_name,
                        file_id,
                        mtime,
                        size,
                        file_type,
                    })
                })
                .map_err(From::from),
        )
    }
}

pub fn read_dir_stats<'a>(dir: &'a Dir) -> Result<ReadDirStats<'a>> {
    let iter = dir.entries()?;
    Ok(ReadDirStats { dir, iter })
}
