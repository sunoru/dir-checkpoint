use std::path::PathBuf;

use cap_std::fs::FileType;

use crate::{
    error::Result,
    stat::backend::{FileId, RawMtime},
};

pub trait WalkDirCallback: FnMut(PathBuf, FileId, RawMtime, FileType) -> Result<()> {}
impl<T: FnMut(PathBuf, FileId, RawMtime, FileType) -> Result<()>> WalkDirCallback for T {}
