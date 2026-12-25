pub(crate) mod stat;

use std::{
    fmt::Debug,
    hash::Hash,
    io::{BufRead, Write},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{
    FileType,
    error::DecodeError,
    format::{
        DecodableV0, Encodable,
        cursor::{Reader, Writer},
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FileId {
    pub(crate) dev: u64,
    pub(crate) ino: u64,
}

impl FileId {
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
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError> {
        let dev = reader.take()?;
        let ino = reader.take()?;
        Ok(Self { dev, ino })
    }
}

/// Timestamp used for both btime, mtime and ctime
///
/// Taken from statx, but exhaustive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct RawTimestamp {
    pub(crate) seconds: i64,
    pub(crate) nanoseconds: u32,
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
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError> {
        let seconds = reader.take()?;
        let nanoseconds = reader.take()?;
        Ok(Self {
            seconds,
            nanoseconds,
        })
    }
}

impl From<SystemTime> for RawTimestamp {
    fn from(value: SystemTime) -> Self {
        match value.duration_since(UNIX_EPOCH) {
            Ok(t) => Self {
                seconds: t.as_secs() as i64,
                nanoseconds: t.subsec_nanos(),
            },
            Err(e) => {
                let t = e.duration();
                let seconds = -(t.as_secs() as i64);
                let nanoseconds = t.subsec_nanos();
                if nanoseconds > 0 {
                    Self {
                        seconds: seconds - 1,
                        nanoseconds: 1_000_000_000 - nanoseconds,
                    }
                } else {
                    Self {
                        seconds,
                        nanoseconds,
                    }
                }
            }
        }
    }
}

impl FileType {
    #[allow(clippy::unnecessary_cast)]
    pub(crate) const fn from_mode(mode: libc::mode_t) -> Self {
        Self {
            raw: RawFileType((mode & libc::S_IFMT) as u32),
        }
    }

    fn is(&self, mask: libc::mode_t) -> bool {
        *self == Self::from_mode(mask)
    }

    /// Returns if the file type represents a directory
    pub fn is_dir(&self) -> bool {
        self.is(libc::S_IFDIR)
    }

    /// Returns if the file type represents a regular file
    pub fn is_file(&self) -> bool {
        self.is(libc::S_IFREG)
    }

    /// Returns if the file type represents a symlink
    pub fn is_symlink(&self) -> bool {
        self.is(libc::S_IFLNK)
    }
}

#[cfg(test)]
impl FileType {
    pub(crate) const fn dir() -> Self {
        Self::from_mode(libc::S_IFDIR)
    }
    pub(crate) const fn file() -> Self {
        Self::from_mode(libc::S_IFREG)
    }
}

impl Encodable for FileType {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        writer.put(self.raw.0)
    }
}

impl DecodableV0 for FileType {
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError> {
        Ok(Self {
            raw: RawFileType(reader.take()?),
        })
    }
}

/// A trait to provide methods for extended file types.
///
/// Note that the methods are different on different platforms.
pub trait FileTypeExt {
    /// Returns if the file type represents a block device.
    fn is_block_device(&self) -> bool;
    /// Returns if the file type represents a char device.
    fn is_char_device(&self) -> bool;
    /// Returns if the file type represents a fifo pipe.
    fn is_fifo(&self) -> bool;
    /// Returns if the file type represents a socket.
    fn is_socket(&self) -> bool;
}

impl FileTypeExt for FileType {
    fn is_block_device(&self) -> bool {
        self.is(libc::S_IFBLK)
    }
    fn is_char_device(&self) -> bool {
        self.is(libc::S_IFCHR)
    }
    fn is_fifo(&self) -> bool {
        self.is(libc::S_IFIFO)
    }
    fn is_socket(&self) -> bool {
        self.is(libc::S_IFSOCK)
    }
}

// Use `u32` instead of `libc::mode_t` because it's `u16` on FreeBSD but `u32` on OpenBSD, but we
// want to support `OTHER_UNIX` together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct RawFileType(u32);
