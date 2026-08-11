use std::{
    io::{BufRead, Write},
    mem::MaybeUninit,
    path::Path,
};

use windows::{
    Win32::{
        Foundation::{HANDLE, MAX_PATH},
        Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
            FILE_SHARE_READ, FILE_SHARE_WRITE, GetVolumeNameForVolumeMountPointW,
            GetVolumePathNameW, OPEN_EXISTING,
        },
        System::{
            IO::DeviceIoControl,
            Ioctl::{FSCTL_QUERY_USN_JOURNAL, USN_JOURNAL_DATA_V1},
        },
    },
    core::{HSTRING, PCWSTR},
};

use crate::{
    Checkpoint, Diff, Error, Result,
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
}

impl Checkpoint {
    /// Captures a checkpoint of the directory at `path`.
    ///
    /// It is achieved by looking up in the USN journal of the corresponding volume.
    ///
    /// If the USN journal does not exist, it will be automatically created. See
    /// `Checkpoint::capture_if_journal_exists` if you want to avoid such behavior.
    ///
    /// # Safety
    /// This function requires admin privileges because it needs to open the volume to access the
    /// USN journal.
    pub fn capture(path: impl AsRef<Path>) -> Result<Self> {
        capture_checkpoint(path.as_ref(), true).map_err(|err| Error::windows_io(path, err))
    }

    /// Captures a checkpoint of the directory at `path` only if the USN journal exists.
    ///
    /// # Safety
    /// This function requires admin privileges because it needs to open the volume to access the
    /// USN journal.
    pub fn capture_if_journal_exists(path: impl AsRef<Path>) -> Result<Self> {
        capture_checkpoint(path.as_ref(), false).map_err(|err| Error::windows_io(path, err))
    }
}

fn capture_checkpoint(path: &Path, may_create_journal: bool) -> windows::core::Result<Checkpoint> {
    let volume_handle = open_volume_for_path(path, may_create_journal)?;
    // We only need V1 because the additional information in V2 (byte range track, etc.) is not
    // useful for our purpose.
    let mut journal_data: MaybeUninit<USN_JOURNAL_DATA_V1> = MaybeUninit::uninit();
    let mut bytes_returned = 0;
    // SAFETY: The call to `DeviceIoControl` is safe because all pointers are either valid or null.
    unsafe {
        DeviceIoControl(
            volume_handle,
            FSCTL_QUERY_USN_JOURNAL,
            None,
            0,
            Some(journal_data.as_mut_ptr() as *mut _),
            size_of::<USN_JOURNAL_DATA_V1>() as u32,
            Some(&mut bytes_returned),
            None,
        )?;
    }
    // SAFETY: the journal data has been filled.
    let journal_data = unsafe { journal_data.assume_init() };
    let inner = CheckpointInner {
        usn_journal_id: journal_data.UsnJournalID,
        next_usn: journal_data.NextUsn,
    };
    Ok(Checkpoint { inner })
}

/// Open the volume that contains `path`, optionally with write access if we may create a journal.
///
/// # Safety
/// It must be used with admin privileges.
fn open_volume_for_path(path: &Path, may_create_journal: bool) -> windows::core::Result<HANDLE> {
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

    let access = if may_create_journal {
        // We need write access if we want to create USN journal
        FILE_GENERIC_READ | FILE_GENERIC_WRITE
    } else {
        FILE_GENERIC_READ
    };
    // SAFETY: the volume path should be valid as long as the previous API calls succeeded.
    unsafe {
        CreateFileW(
            PCWSTR(volume_path.as_ptr()),
            access.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
}

/// Many tests for this module are ignored because they require admin privileges.
/// They have to be run manually with `cargo test -- --ignored` in an admin session.
#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::CloseHandle;

    use super::*;

    #[test]
    #[ignore = "requires admin privileges"]
    fn capture_real_directory() {
        let dir = env!("CARGO_MANIFEST_DIR");
        let _checkpoint = Checkpoint::capture(dir).unwrap();
        // TODO:
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn open_real_volume_handle() {
        let dir = env!("CARGO_MANIFEST_DIR");
        let handle = open_volume_for_path(Path::new(dir), true).unwrap();
        assert!(!handle.is_invalid());
        // SAFETY: close a handle that was just opened and is valid.
        unsafe {
            let _ = CloseHandle(handle);
        }
    }
}

impl Encodable for CheckpointInner {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        writer.put(self.usn_journal_id)?;
        writer.put(self.next_usn)
    }
}

impl DecodableV0 for CheckpointInner {
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> std::result::Result<Self, DecodeError> {
        let usn_journal_id = reader.take()?;
        let next_usn = reader.take()?;
        Ok(Self {
            usn_journal_id,
            next_usn,
        })
    }
}

impl CheckpointInner {
    pub(crate) fn diff(&self, _since: &Self) -> Result<Diff> {
        todo!()
    }
}
