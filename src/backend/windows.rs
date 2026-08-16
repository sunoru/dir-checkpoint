pub(crate) mod diff;
pub(crate) mod replay;
pub(crate) mod scan;
pub(crate) mod types;
pub(crate) mod watch;
pub use types::FileTypeExt;

use std::{
    ffi::OsString,
    fmt::Debug,
    io::{BufRead, Write},
    mem::offset_of,
    os::windows::{ffi::OsStringExt, io::OwnedHandle},
    path::{Path, PathBuf},
    sync::Arc,
};

use windows::{
    Win32::{
        Foundation::{
            ERROR_INVALID_FUNCTION, ERROR_JOURNAL_DELETE_IN_PROGRESS, ERROR_JOURNAL_NOT_ACTIVE,
            ERROR_NOT_SUPPORTED, MAX_PATH, WIN32_ERROR,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
            FILE_SHARE_READ, FILE_SHARE_WRITE, GetVolumeNameForVolumeMountPointW,
            GetVolumePathNameW, OPEN_EXISTING,
        },
        System::{
            IO::DeviceIoControl,
            Ioctl::{
                CREATE_USN_JOURNAL_DATA, FSCTL_CREATE_USN_JOURNAL, FSCTL_QUERY_USN_JOURNAL,
                USN_JOURNAL_DATA_V1,
            },
        },
    },
    core::{HRESULT, HSTRING, PCWSTR},
};

use crate::{
    Checkpoint, Error, Result,
    backend::{scan::FileTree, windows::types::OwnedHandleExt},
    error::DecodeError,
    format::{
        DecodableV0, Encodable,
        cursor::{Reader, Writer},
    },
};

#[derive(Debug, Clone)]
pub(crate) struct CheckpointInner {
    usn_journal_id: u64,
    next_usn: i64,
    volume_path: VolumePath,
    file_tree: FileTree,
}

impl Checkpoint {
    /// Captures a checkpoint of the directory at `path`.
    ///
    /// It is achieved by looking up in the USN journal of the corresponding volume.
    ///
    /// If the USN journal does not exist, it will be automatically created. This is a persistent
    /// operation on the volume and may affect other software that interacts with it.
    /// See `Checkpoint::capture_if_journal_exists` if you want to avoid such behavior.
    ///
    /// # Errors
    /// This function requires admin privileges because it needs to open the volume to access the
    /// USN journal.
    pub fn capture(path: impl AsRef<Path>) -> Result<Self> {
        capture_checkpoint(path.as_ref(), true)
    }

    /// Captures a checkpoint of the directory at `path` only if the USN journal exists.
    ///
    /// # Errors
    /// This function requires admin privileges because it needs to open the volume to access the
    /// USN journal.
    pub fn capture_if_journal_exists(path: impl AsRef<Path>) -> Result<Self> {
        capture_checkpoint(path.as_ref(), false)
    }
}

fn is_win32_error(err: &windows::core::Error, code: WIN32_ERROR) -> bool {
    err.code() == HRESULT::from_win32(code.0)
}

/// Returns the journal data and bytes returned.
fn query_journal(volume_handle: &OwnedHandle) -> windows::core::Result<(USN_JOURNAL_DATA_V1, u32)> {
    // We only need V1 because the additional information in V2 (byte range track, etc.) is not
    // useful for our purpose.
    let mut journal_data = USN_JOURNAL_DATA_V1::default();
    let mut bytes_returned = 0;
    // SAFETY: The call to `DeviceIoControl` is safe because all pointers are either valid or null.
    unsafe {
        DeviceIoControl(
            volume_handle.raw(),
            FSCTL_QUERY_USN_JOURNAL,
            None,
            0,
            Some(&mut journal_data as *mut _ as *mut _),
            size_of::<USN_JOURNAL_DATA_V1>() as u32,
            Some(&mut bytes_returned),
            None,
        )?;
    }
    Ok((journal_data, bytes_returned))
}

fn capture_checkpoint(path: &Path, may_create_journal: bool) -> Result<Checkpoint> {
    let map_err = |err: windows::core::Error| Error::windows_io(path, err);

    let volume_path = get_volume(path).map_err(map_err)?;
    let volume_handle = open_volume(&volume_path, may_create_journal).map_err(map_err)?;
    let journal_data = ensure_journal(&volume_handle, path, may_create_journal)?;

    let inner = Arc::new(CheckpointInner {
        usn_journal_id: journal_data.UsnJournalID,
        next_usn: journal_data.NextUsn,
        volume_path,
        // The journal is queried before the scan so that anything that happens during the scan is
        // replayed by a later diff instead of being lost.
        file_tree: FileTree::scan(path)?,
    });
    Ok(Checkpoint { inner })
}

/// Queries the USN journal of the volume, creating it first if it doesn't exist yet and we may.
fn ensure_journal(
    volume_handle: &OwnedHandle,
    path: &Path,
    may_create_journal: bool,
) -> Result<USN_JOURNAL_DATA_V1> {
    let map_err = |err: windows::core::Error| Error::windows_io(path, err);

    let (journal_data, bytes_returned) = match query_journal(volume_handle) {
        Ok(ret) => ret,
        Err(e) if is_win32_error(&e, ERROR_JOURNAL_DELETE_IN_PROGRESS) => {
            // Journal is being deleted. User should try again later.
            return Err(Error::JournalNotAvailable);
        }
        Err(e) if is_win32_error(&e, ERROR_JOURNAL_NOT_ACTIVE) => {
            // USN journal is supported but not available.
            if may_create_journal {
                // 32 MiB / 8 MiB matches what Windows itself provisions and is a multiple of the cluster size.
                // This bounds how far back a checkpoint can be diffed before its records are trimmed.
                const JOURNAL_MAX_SIZE: u64 = 32 * 1024 * 1024;
                const JOURNAL_ALLOCATION_DELTA: u64 = 8 * 1024 * 1024;

                // NOTE: only reached when the journal does not exist. FSCTL_CREATE_USN_JOURNAL *modifies* an
                // existing journal, so calling this unconditionally would shrink other software's journal.
                let create_journal_data = CREATE_USN_JOURNAL_DATA {
                    MaximumSize: JOURNAL_MAX_SIZE,
                    AllocationDelta: JOURNAL_ALLOCATION_DELTA,
                };

                let mut bytes_returned = 0;
                // SAFETY: the input data is correctly constructed.
                unsafe {
                    DeviceIoControl(
                        volume_handle.raw(),
                        FSCTL_CREATE_USN_JOURNAL,
                        Some(&create_journal_data as *const _ as *const _),
                        size_of::<CREATE_USN_JOURNAL_DATA>() as u32,
                        None,
                        0,
                        Some(&mut bytes_returned),
                        None,
                    )
                    .map_err(map_err)?;
                }
                query_journal(volume_handle).map_err(map_err)?
            } else {
                return Err(Error::JournalNotAvailable);
            }
        }
        Err(e)
            if is_win32_error(&e, ERROR_INVALID_FUNCTION)
                || is_win32_error(&e, ERROR_NOT_SUPPORTED) =>
        {
            // The file system does not support USN journal.
            return Err(Error::UnsupportedFileSystem);
        }
        Err(e) => {
            return Err(map_err(e));
        }
    };
    let v1_valid = bytes_returned as usize
        >= offset_of!(USN_JOURNAL_DATA_V1, MaxSupportedMajorVersion) + size_of::<u16>();
    if !(v1_valid && journal_data.MaxSupportedMajorVersion >= 3) {
        // The file system does not support FILE_ID_128 which is required for our purpose.
        return Err(Error::UnsupportedFileSystem);
    }

    Ok(journal_data)
}

/// The volume name for a mount point.
///
/// Format: `\\?\Volume{GUID}`
#[derive(Debug, Clone)]
pub(crate) struct VolumePath(Vec<u16>);

impl Encodable for VolumePath {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        // The length should be a constant, but it doesn't hurt to save it (and u8 should be
        // enough).
        writer.put(self.0.len() as u8)?;
        writer.put_slice(self.0.as_slice())
    }
}

impl DecodableV0 for VolumePath {
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> std::result::Result<Self, DecodeError> {
        let len: u8 = reader.take()?;
        let v = reader.take_vec(len as usize)?;
        Ok(Self(v))
    }
}

impl From<&VolumePath> for PathBuf {
    fn from(v: &VolumePath) -> Self {
        Self::from(OsString::from_wide(&v.0))
    }
}

/// Returns the path to the volume that contains `path`.
fn get_volume(path: &Path) -> windows::core::Result<VolumePath> {
    let path = HSTRING::from(path.as_os_str());

    let mut mount_point = [0u16; MAX_PATH as usize + 1];
    // SAFETY: it is safe to call with a valid path and a buffer of sufficient size.
    unsafe { GetVolumePathNameW(&path, &mut mount_point)? }

    const VOLUME_NAME_SIZE: usize = 50;
    let mut volume_name = [0u16; VOLUME_NAME_SIZE];
    // SAFETY: the mount point was retrieved from a correct previous API call and the buffer is of
    // sufficient size.
    unsafe {
        GetVolumeNameForVolumeMountPointW(PCWSTR(mount_point.as_ptr()), &mut volume_name)?;
    }
    // `volume_name` is now "\\?\Volume{guid}\" and we need to remove the trailing backslash.
    let len = volume_name
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(VOLUME_NAME_SIZE);
    let mut volume_path: Vec<u16> = volume_name[..len].to_vec();
    if volume_path.last() == Some(&(b'\\' as u16)) {
        volume_path.pop();
    }
    // Don't forget the null terminator.
    volume_path.push(0);

    Ok(VolumePath(volume_path))
}

/// Open the volume, optionally with write access if we may create a journal.
///
/// # Errors
/// It must be used with admin privileges.
fn open_volume(
    volume_path: &VolumePath,
    may_create_journal: bool,
) -> windows::core::Result<OwnedHandle> {
    let access = if may_create_journal {
        // We need write access if we want to create USN journal
        FILE_GENERIC_READ | FILE_GENERIC_WRITE
    } else {
        FILE_GENERIC_READ
    };
    // SAFETY: the volume path should be valid as long as the previous API calls succeeded.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(volume_path.0.as_ptr()),
            access.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )?
    };
    Ok(OwnedHandle::from_handle(handle))
}

impl Encodable for CheckpointInner {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        writer.put(self.usn_journal_id)?;
        writer.put(self.next_usn)?;
        writer.encode(&self.volume_path)?;
        writer.encode(&self.file_tree)
    }
}

impl DecodableV0 for CheckpointInner {
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> std::result::Result<Self, DecodeError> {
        let usn_journal_id = reader.take()?;
        let next_usn = reader.take()?;
        let volume_path = reader.decode_v0()?;
        let file_tree = reader.decode_v0()?;
        Ok(Self {
            usn_journal_id,
            next_usn,
            volume_path,
            file_tree,
        })
    }
}

pub(crate) const BUFFER_SIZE: usize = 32 * 1024;
#[repr(align(8))]
#[derive(Clone)]
pub(crate) struct Buffer([u8; BUFFER_SIZE]);

impl Debug for Buffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Buffer").finish()
    }
}

impl Buffer {
    pub(crate) fn new() -> Self {
        Self([0u8; BUFFER_SIZE])
    }

    pub(crate) fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    pub(crate) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

/// Many tests for this module are ignored because they require admin privileges.
/// They have to be run manually with `cargo test -- --ignored` in an admin session.
#[cfg(test)]
mod tests {
    use super::*;

    use std::os::windows::io::AsRawHandle;

    #[test]
    #[ignore = "requires admin privileges"]
    fn capture_real_directory() {
        let dir = env!("CARGO_MANIFEST_DIR");
        let checkpoint = Checkpoint::capture(dir).unwrap();
        let serialized = checkpoint.to_bytes();
        let deserialized = Checkpoint::from_bytes(&serialized).unwrap();
        assert_eq!(
            checkpoint.inner.usn_journal_id,
            deserialized.inner.usn_journal_id
        );
        assert_eq!(checkpoint.inner.next_usn, deserialized.inner.next_usn);
        assert_eq!(
            checkpoint.inner.volume_path.0,
            deserialized.inner.volume_path.0
        );
        assert_eq!(checkpoint.inner.file_tree, deserialized.inner.file_tree);
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn open_real_volume_handle() {
        let dir = env!("CARGO_MANIFEST_DIR");
        let volume_path = get_volume(Path::new(dir)).unwrap();
        let handle = open_volume(&volume_path, true).unwrap();
        assert!(!handle.as_raw_handle().is_null());
    }
}
