use std::{
    fmt::Debug,
    hash::Hash,
    io::{BufRead, Write},
    mem::MaybeUninit,
    os::windows::io::{AsRawHandle, OwnedHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use cap_std::fs::Dir;
use windows::{
    Wdk::Storage::FileSystem::{
        IO_REPARSE_TAG_LX_BLK, IO_REPARSE_TAG_LX_CHR, IO_REPARSE_TAG_LX_FIFO,
        IO_REPARSE_TAG_LX_SYMLINK,
    },
    Win32::{
        Foundation::{FILETIME, HANDLE},
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_ATTRIBUTE_TAG_INFO, FILE_FLAGS_AND_ATTRIBUTES, FILE_ID_128, FILE_ID_INFO,
            FILE_INFO_BY_HANDLE_CLASS, FileIdInfo, GetFileInformationByHandle,
            GetFileInformationByHandleEx,
        },
        System::SystemServices::{
            IO_REPARSE_TAG_AF_UNIX, IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK,
        },
    },
};

use crate::{
    FileType,
    error::DecodeError,
    format::{
        DecodableV0, Encodable,
        cursor::{Reader, Writer},
    },
};

pub(crate) trait RawHandleExt {
    fn raw_handle(&self) -> HANDLE;
}

impl RawHandleExt for Dir {
    fn raw_handle(&self) -> HANDLE {
        HANDLE(self.as_raw_handle())
    }
}

impl RawHandleExt for OwnedHandle {
    fn raw_handle(&self) -> HANDLE {
        HANDLE(self.as_raw_handle())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FileId {
    pub(crate) volume_serial_number: u64,
    pub(crate) file_id: FILE_ID_128,
}

/// Reads a handle into a given class
///
/// # Safety
///
/// `T` must correspond to `class`
pub(crate) unsafe fn read_handle_info<T>(
    handle: HANDLE,
    class: FILE_INFO_BY_HANDLE_CLASS,
) -> windows::core::Result<T> {
    let mut info = MaybeUninit::<T>::uninit();
    // SAFETY: the invocation should be valid when `T` is the type of `class`, the handle is alive, and
    // the buffer has the right size.
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            class,
            info.as_mut_ptr().cast(),
            size_of::<T>() as u32,
        )?;
        Ok(info.assume_init())
    }
}

/// Reads the handle info that has 64-bit file ID with `GetFileInformationByHandle`.
pub(crate) fn read_handle_info_id64(
    handle: HANDLE,
) -> windows::core::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: the handle is alive
    unsafe {
        GetFileInformationByHandle(handle, info.as_mut_ptr())?;
        Ok(info.assume_init())
    }
}

pub(crate) fn join_u32(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | (low as u64)
}

impl FileId {
    pub(crate) fn new(volume_serial_number: u64, file_id: FILE_ID_128) -> Self {
        Self {
            volume_serial_number,
            file_id,
        }
    }

    /// Create a FileId from a 64-bit ID
    pub(crate) fn from_id64(volume_serial_number: u64, file_id: u64) -> Self {
        let file_id = FILE_ID_128 {
            Identifier: (file_id as u128).to_le_bytes(),
        };
        Self::new(volume_serial_number, file_id)
    }

    pub(crate) fn read_handle(handle: HANDLE) -> windows::core::Result<Self> {
        // SAFETY: FileIdInfo gives FILE_ID_INFO
        let info: FILE_ID_INFO = unsafe { read_handle_info(handle, FileIdInfo)? };
        Ok(Self {
            volume_serial_number: info.VolumeSerialNumber,
            file_id: info.FileId,
        })
    }

    #[cfg(test)]
    pub(crate) fn mock(n: u64) -> Self {
        Self {
            volume_serial_number: 0,
            file_id: FILE_ID_128 {
                Identifier: (n as u128).to_ne_bytes(),
            },
        }
    }
}

impl Eq for FileId {}
impl Hash for FileId {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // We don't care about the volume serial number for now (#1)
        // self.volume_serial_number.hash(state);

        // And for FILE_ID_128, we could just use a simpler hash function:
        // xor the upper 64 bits with the lower 64 bits.
        // This is possible because:
        // - On NTFS, the upper 64 bits are always 0, and the lower 64 bits are unique;
        // - On ReFS, the upper 64 bits are unique, and the lower 64 bits are an index of the
        //   parent directory.
        let result: [u8; 8] =
            std::array::from_fn(|i| self.file_id.Identifier[i] ^ self.file_id.Identifier[8 + i]);
        state.write_u64(u64::from_ne_bytes(result));
    }
}

impl Encodable for FileId {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        writer.put(self.volume_serial_number)?;
        writer.put(self.file_id.Identifier)
    }
}

impl DecodableV0 for FileId {
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError> {
        let volume_serial_number = reader.take()?;
        let file_id = reader.take()?;
        Ok(Self {
            volume_serial_number,
            file_id: FILE_ID_128 {
                Identifier: file_id,
            },
        })
    }
}

/// Timestamp used for both btime, mtime and ctime
///
/// `i64` is the number of 100ns intervals since 1601-01-01
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct RawTimestamp(pub(crate) i64);

impl RawTimestamp {
    pub(crate) const UNKNOWN: Self = Self(0);

    #[cfg(test)]
    pub(crate) fn mock(t: i64) -> Self {
        Self(t)
    }
}

impl Encodable for RawTimestamp {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        writer.put(self.0)
    }
}

impl DecodableV0 for RawTimestamp {
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError> {
        Ok(Self(reader.take()?))
    }
}

impl From<SystemTime> for RawTimestamp {
    fn from(value: SystemTime) -> Self {
        // The magic number is seconds from 1601-01-01 to unix epoch
        let epoch = UNIX_EPOCH - Duration::from_secs(11644473600);
        let duration_to_filetime =
            move |t: Duration| t.as_secs() as i64 * 10_000_000 + t.subsec_nanos() as i64 / 100;
        match value.duration_since(epoch) {
            Ok(t) => Self(duration_to_filetime(t)),
            Err(e) => {
                let t = e.duration();
                Self(-duration_to_filetime(t))
            }
        }
    }
}

impl From<FILETIME> for RawTimestamp {
    fn from(value: FILETIME) -> Self {
        Self(join_u32(value.dwHighDateTime, value.dwLowDateTime) as i64)
    }
}

impl FileType {
    pub(crate) const fn from_raw(attrs: FILE_FLAGS_AND_ATTRIBUTES, reparse_tag: u32) -> Self {
        let reparse_tag = if attrs.contains(FILE_ATTRIBUTE_REPARSE_POINT) {
            reparse_tag
        } else {
            0
        };
        // Only keep the useful bits
        let attrs = FILE_FLAGS_AND_ATTRIBUTES(attrs.0 & FILE_ATTRIBUTE_DIRECTORY.0);
        Self {
            raw: RawFileType { attrs, reparse_tag },
        }
    }

    fn is_directory(&self) -> bool {
        self.raw.attrs.contains(FILE_ATTRIBUTE_DIRECTORY)
    }

    /// Special files that are neither regular files nor directories, like on Unix
    fn is_special(&self) -> bool {
        self.is_socket() || self.is_fifo() || self.is_char_device() || self.is_block_device()
    }

    /// Returns if the file type represents a directory
    pub fn is_dir(&self) -> bool {
        !self.is_symlink() && self.is_directory()
    }

    /// Returns if the file type represents a regular file
    pub fn is_file(&self) -> bool {
        !self.is_symlink() && !self.is_directory() && !self.is_special()
    }

    fn has_tag(&self, tag: u32) -> bool {
        self.raw.reparse_tag == tag
    }

    /// Returns if the file type represents a symlink
    pub fn is_symlink(&self) -> bool {
        self.has_tag(IO_REPARSE_TAG_SYMLINK)
            || self.has_tag(IO_REPARSE_TAG_MOUNT_POINT)
            || self.has_tag(IO_REPARSE_TAG_LX_SYMLINK as u32)
    }
}

impl From<FILE_ATTRIBUTE_TAG_INFO> for FileType {
    fn from(value: FILE_ATTRIBUTE_TAG_INFO) -> Self {
        Self::from_raw(
            FILE_FLAGS_AND_ATTRIBUTES(value.FileAttributes),
            value.ReparseTag,
        )
    }
}

#[cfg(test)]
impl FileType {
    pub(crate) const fn dir() -> Self {
        Self::from_raw(FILE_ATTRIBUTE_DIRECTORY, 0)
    }
    pub(crate) const fn file() -> Self {
        Self::from_raw(FILE_FLAGS_AND_ATTRIBUTES(0), 0)
    }
}

impl Encodable for FileType {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        writer.put(self.raw.attrs.0)?;
        writer.put(self.raw.reparse_tag)
    }
}

impl DecodableV0 for FileType {
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError> {
        Ok(Self {
            raw: RawFileType {
                attrs: FILE_FLAGS_AND_ATTRIBUTES(reader.take()?),
                reparse_tag: reader.take()?,
            },
        })
    }
}

/// A trait to provide methods for extended file types.
///
/// Note that the methods are different on different platforms.
pub trait FileTypeExt {
    /// Returns if the file type represents a symlink to a directory.
    fn is_symlink_dir(&self) -> bool;
    /// Returns if the file type represents a symlink to a regular file.
    fn is_symlink_file(&self) -> bool;
    /// Returns if the file type represents a mount point.
    fn is_mount_point(&self) -> bool;
    /// Returns if the file type represents a socket.
    fn is_socket(&self) -> bool;

    // Somehow we have these because of WSL
    /// Returns if the file type represents a fifo pipe (on WSL).
    fn is_fifo(&self) -> bool;
    /// Returns if the file type represents a char device (on WSL).
    fn is_char_device(&self) -> bool;
    /// Returns if the file type represents a block device (on WSL).
    fn is_block_device(&self) -> bool;
}

impl FileTypeExt for FileType {
    fn is_symlink_dir(&self) -> bool {
        self.is_symlink() && self.is_directory()
    }

    fn is_symlink_file(&self) -> bool {
        self.is_symlink() && !self.is_directory()
    }

    fn is_mount_point(&self) -> bool {
        self.has_tag(IO_REPARSE_TAG_MOUNT_POINT)
    }

    fn is_socket(&self) -> bool {
        self.has_tag(IO_REPARSE_TAG_AF_UNIX)
    }

    fn is_fifo(&self) -> bool {
        self.has_tag(IO_REPARSE_TAG_LX_FIFO as u32)
    }

    fn is_char_device(&self) -> bool {
        self.has_tag(IO_REPARSE_TAG_LX_CHR as u32)
    }

    fn is_block_device(&self) -> bool {
        self.has_tag(IO_REPARSE_TAG_LX_BLK as u32)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RawFileType {
    attrs: FILE_FLAGS_AND_ATTRIBUTES,
    reparse_tag: u32,
}

impl Hash for RawFileType {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.attrs.0.hash(state);
        self.reparse_tag.hash(state);
    }
}
