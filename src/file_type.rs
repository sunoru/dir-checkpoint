use crate::backend;

/// The file type (file, dir, symlink, etc.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileType {
    pub(crate) raw: backend::RawFileType,
}
