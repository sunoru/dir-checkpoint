use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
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
