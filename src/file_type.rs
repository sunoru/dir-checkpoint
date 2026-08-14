use crate::backend;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileType {
    pub(crate) raw: backend::RawFileType,
}
