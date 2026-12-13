use std::{fmt::Debug, path::Path};

use cap_std::fs::Dir;

use crate::{
    Error,
    backend::{
        FileId, RawEntry,
        scan::{ScanDir, scan_dir},
        types::DirExt,
    },
    error::Result,
};

#[derive(Debug, Clone)]
pub(crate) struct ScanContext {
    volume_serial_number: u64,
}

impl ScanContext {
    pub(crate) fn has_birth_time(&self) -> bool {
        true
    }
}

/// The iterator over the entries in a directory
///
/// WARNING: each `Dir` can only have one `ReadDirStats` at a time.
#[derive(Debug)]
pub(crate) struct ReadDirStats<'a> {
    scan: ScanDir<'a>,
}

impl Iterator for ReadDirStats<'_> {
    type Item = Result<RawEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        Some(self.scan.next()?.map(|info| RawEntry {
            file_name: info.file_name(),
            file_id: info.file_id(),
            birth_time: info.birth_time(),
            modification_time: info.modification_time(),
            change_time: info.change_time(),
            size: info.size(),
            file_type: info.file_type(),
        }))
    }
}

impl ReadDirStats<'_> {}

pub(crate) fn read_dir_stats<'a>(
    ctx: &'a ScanContext,
    dir: &'a Dir,
    path: &'a Path,
) -> Result<ReadDirStats<'a>> {
    Ok(ReadDirStats {
        scan: scan_dir(dir, path, ctx.volume_serial_number)?,
    })
}

pub(crate) fn read_root(dir: &Dir, path: &Path) -> Result<(FileId, ScanContext)> {
    let root_id =
        FileId::read_dir_handle(dir.raw_handle()).map_err(|e| Error::windows_io(path, e))?;
    Ok((
        root_id,
        ScanContext {
            volume_serial_number: root_id.volume_serial_number,
        },
    ))
}
