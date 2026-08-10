use std::{
    ffi::OsString,
    io::{BufRead, Write},
    os::fd::{AsFd, BorrowedFd},
    path::Path,
};

use cap_std::fs::Dir;
use rustix::fs::{AtFlags, Stat, fstat, statat};

use crate::{
    Error, FileType,
    error::{DecodeError, Result},
    format::{
        DecodableV0, Encodable,
        cursor::{Reader, Writer},
    },
    stat::RawEntry,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FileId {
    dev: u64,
    ino: u64,
}

impl FileId {
    #[allow(clippy::unnecessary_cast)]
    fn from_stat(st: &Stat) -> Self {
        Self {
            dev: st.st_dev as u64,
            ino: st.st_ino as u64,
        }
    }
    #[cfg(test)]
    pub(crate) fn mock(n: u64) -> Self {
        Self { dev: 0, ino: n }
    }
}

impl Encodable for FileId {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        writer.put(self.dev)?;
        writer.put(self.ino)
    }
}

impl DecodableV0 for FileId {
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> std::result::Result<Self, DecodeError> {
        let dev = reader.take()?;
        let ino = reader.take()?;
        Ok(Self { dev, ino })
    }
}

/// Timestamp used for both mtime and btime
///
/// Taken from statx, but exhaustive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct RawTimestamp {
    seconds: i64,
    nanoseconds: u32,
}

impl RawTimestamp {
    /// Unknown timestamp, used when the platform or the file system doesn't report a birth time.
    pub(crate) const UNKNOWN: Self = Self {
        seconds: -1,
        nanoseconds: 0,
    };

    #[cfg(test)]
    pub(crate) fn mock(t: i64) -> Self {
        Self {
            seconds: t,
            nanoseconds: 0,
        }
    }
}

impl Encodable for RawTimestamp {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        writer.put(self.seconds)?;
        writer.put(self.nanoseconds)
    }
}

impl DecodableV0 for RawTimestamp {
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> std::result::Result<Self, DecodeError> {
        let seconds = reader.take()?;
        let nanoseconds = reader.take()?;
        Ok(Self {
            seconds,
            nanoseconds,
        })
    }
}

// Linux-specific stuff
#[cfg(target_os = "linux")]
mod linux {
    use crate::FileType;

    use super::*;

    use libc::makedev;
    use rustix::fs::{AtFlags, Statx, StatxFlags, StatxTimestamp, statx};

    impl FileId {
        fn from_statx(st: &Statx) -> Self {
            Self {
                dev: makedev(st.stx_dev_major, st.stx_dev_minor),
                ino: st.stx_ino,
            }
        }
    }

    impl RawTimestamp {
        fn from_statx_timestamp(time: &StatxTimestamp) -> Self {
            Self {
                seconds: time.tv_sec,
                nanoseconds: time.tv_nsec,
            }
        }
    }

    #[derive(Debug, Clone)]
    pub(crate) struct ScanContext {
        pub(crate) has_birth_time: bool,
        pub(crate) use_statx: bool,
    }

    impl ScanContext {
        pub(crate) fn has_birth_time(&self) -> bool {
            self.has_birth_time
        }

        pub(crate) fn stat_entry(&self, dir: &Dir, file_name: OsString) -> Result<RawEntry> {
            if self.use_statx {
                statx_entry(dir.as_fd(), file_name)
            } else {
                stat_entry(dir.as_fd(), file_name)
            }
        }
    }

    const STATX_MASK: StatxFlags = StatxFlags::TYPE
        .union(StatxFlags::SIZE)
        .union(StatxFlags::MTIME)
        .union(StatxFlags::BTIME)
        .union(StatxFlags::INO);

    pub(super) fn statx_entry(fd: BorrowedFd<'_>, file_name: OsString) -> Result<RawEntry> {
        let st = statx(fd, &file_name, AtFlags::SYMLINK_NOFOLLOW, STATX_MASK)
            .map_err(|e| Error::io(&file_name, e.into()))?;
        let birth_time = if has_btime(&st) {
            RawTimestamp::from_statx_timestamp(&st.stx_btime)
        } else {
            RawTimestamp::UNKNOWN
        };
        Ok(RawEntry {
            file_name,
            file_id: FileId::from_statx(&st),
            modification_time: RawTimestamp::from_statx_timestamp(&st.stx_mtime),
            birth_time,
            size: st.stx_size,
            file_type: FileType::from_mode(st.stx_mode as libc::mode_t),
        })
    }

    fn has_btime(st: &Statx) -> bool {
        st.stx_mask & StatxFlags::BTIME.bits() != 0
    }

    pub(crate) fn read_root(dir: &Dir, path: &Path) -> Result<(FileId, ScanContext)> {
        match statx(dir.as_fd(), "", AtFlags::EMPTY_PATH, STATX_MASK) {
            Ok(st) => {
                let file_id = FileId::from_statx(&st);
                let has_birth_time = has_btime(&st);
                Ok((
                    file_id,
                    ScanContext {
                        has_birth_time,
                        use_statx: true,
                    },
                ))
            }
            Err(rustix::io::Errno::NOSYS) => {
                let st = fstat(dir.as_fd()).map_err(|e| Error::io(path, e.into()))?;
                let file_id = FileId {
                    ino: st.st_ino,
                    dev: st.st_dev,
                };
                Ok((
                    file_id,
                    ScanContext {
                        has_birth_time: false,
                        use_statx: false,
                    },
                ))
            }
            Err(e) => Err(Error::io(path, e.into())),
        }
    }
}
#[cfg(target_os = "linux")]
pub(crate) use linux::{ScanContext, read_root};

// Other unix - apple, freebsd, etc.
#[cfg(not(target_os = "linux"))]
mod other {
    use super::*;

    #[derive(Debug, Clone)]
    pub(crate) struct ScanContext;

    // These platforms support `stat.st_birthtime`
    const HAS_BIRTH_TIME: bool = cfg!(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
    ));

    impl ScanContext {
        pub(crate) fn has_birth_time(&self) -> bool {
            HAS_BIRTH_TIME
        }

        pub(crate) fn stat_entry(&self, dir: &Dir, file_name: OsString) -> Result<RawEntry> {
            stat_entry(dir.as_fd(), file_name)
        }
    }

    pub(crate) fn read_root(dir: &Dir, path: &Path) -> Result<(FileId, ScanContext)> {
        let stat = fstat(dir.as_fd()).map_err(|e| Error::io(path, e.into()))?;
        let file_id = FileId::from_stat(&stat);
        Ok((file_id, ScanContext))
    }
}
#[cfg(not(target_os = "linux"))]
pub(crate) use other::{ScanContext, read_root};

// Everything is cast explicitly to support all platforms
#[allow(clippy::unnecessary_cast)]
fn stat_entry(fd: BorrowedFd<'_>, file_name: OsString) -> Result<RawEntry> {
    let st = statat(fd, &file_name, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|e| Error::io(&file_name, e.into()))?;
    #[cfg(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
    ))]
    let birth_time = RawTimestamp {
        seconds: st.st_birthtime as i64,
        nanoseconds: st.st_birthtime_nsec as u32,
    };
    #[cfg(not(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
    )))]
    let birth_time = RawTimestamp::UNKNOWN;

    Ok(RawEntry {
        file_name,
        file_id: FileId::from_stat(&st),
        modification_time: RawTimestamp {
            seconds: st.st_mtime as i64,
            nanoseconds: st.st_mtime_nsec as u32,
        },
        birth_time,
        size: st.st_size as u64,
        file_type: FileType::from_mode(st.st_mode as libc::mode_t),
    })
}

#[derive(Debug)]
pub(crate) struct ReadDirStats<'a> {
    ctx: &'a ScanContext,
    dir: &'a Dir,
    path: &'a Path,
    iter: cap_std::fs::ReadDir,
}

impl Iterator for ReadDirStats<'_> {
    type Item = Result<RawEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        let entry = self.iter.next()?.map_err(|e| Error::io(self.path, e));
        Some(entry.and_then(|entry| {
            let file_name = entry.file_name();
            self.ctx.stat_entry(self.dir, file_name)
        }))
    }
}

pub(super) fn read_dir_stats<'a>(
    ctx: &'a ScanContext,
    dir: &'a Dir,
    path: &'a Path,
) -> Result<ReadDirStats<'a>> {
    let iter = dir.entries().map_err(|e| Error::io(path, e))?;
    Ok(ReadDirStats {
        ctx,
        dir,
        iter,
        path,
    })
}
