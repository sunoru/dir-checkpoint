use std::{
    cmp::Ordering,
    path::{Path, PathBuf},
};

use cap_std::{
    ambient_authority,
    fs::{Dir, MetadataExt},
};

use crate::{error::Result, stat::backend::common::WalkDirCallback};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId {
    dev: u64,
    ino: u64,
}

#[derive(Debug, Clone)]
pub struct RawMtime {
    timespec: libc::timespec,
}

impl PartialOrd for RawMtime {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RawMtime {
    fn cmp(&self, other: &Self) -> Ordering {
        self.timespec
            .tv_sec
            .cmp(&other.timespec.tv_sec)
            .then(self.timespec.tv_nsec.cmp(&other.timespec.tv_nsec))
    }
}

impl PartialEq for RawMtime {
    fn eq(&self, other: &Self) -> bool {
        self.timespec.tv_sec == other.timespec.tv_sec
            && self.timespec.tv_nsec == other.timespec.tv_nsec
    }
}

impl Eq for RawMtime {}

fn scan(dir: &Dir, prefix: PathBuf, cb: &mut impl WalkDirCallback) -> Result<()> {
    for entry in dir.entries()? {
        let entry = entry?;
        let name = entry.file_name();
        let path = prefix.join(&name);
        let meta = dir.symlink_metadata(&name)?;
        let file_id = FileId {
            dev: meta.dev(),
            ino: meta.ino(),
        };
        let mtime = RawMtime {
            timespec: libc::timespec {
                tv_sec: meta.mtime(),
                tv_nsec: meta.mtime_nsec(),
            },
        };
        let file_type = meta.file_type();

        if file_type.is_dir() {
            cb(path.clone(), file_id, mtime, file_type)?;
            let subdir = dir.open_dir(name)?;
            scan(&subdir, path, cb)?;
        } else {
            cb(path, file_id, mtime, file_type)?;
        }
    }

    Ok(())
}

pub fn walk_dir(path: &Path, mut cb: impl WalkDirCallback) -> Result<()> {
    let root = Dir::open_ambient_dir(path, ambient_authority())?;
    scan(&root, PathBuf::new(), &mut cb)?;
    Ok(())
}
