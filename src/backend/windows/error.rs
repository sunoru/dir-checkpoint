use std::path::Path;

use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, NTSTATUS, RtlNtStatusToDosError, STATUS_DELETE_PENDING,
};

use crate::Error;

impl Error {
    pub(crate) fn windows_io(path: impl AsRef<Path>, source: windows::core::Error) -> Self {
        Self::io(path, source.into())
    }

    pub(crate) fn nt_io(path: impl AsRef<Path>, status: NTSTATUS) -> Self {
        let code = if status == STATUS_DELETE_PENDING {
            // The file will be deleted when it's closed
            ERROR_FILE_NOT_FOUND.0
        } else {
            // SAFETY: it only maps the code.
            unsafe { RtlNtStatusToDosError(status) }
        };
        Self::io(path, std::io::Error::from_raw_os_error(code as i32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_kind_is_not_found() {
        use windows::Win32::Foundation::{
            STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND,
        };

        for status in [
            STATUS_OBJECT_NAME_NOT_FOUND,
            STATUS_OBJECT_PATH_NOT_FOUND,
            STATUS_DELETE_PENDING,
        ] {
            let err = Error::nt_io("", status);
            let io_err = match err {
                Error::Io { source, .. } => source,
                _ => panic!("should be an IO error"),
            };
            assert_eq!(io_err.kind(), std::io::ErrorKind::NotFound);
        }
    }
}
