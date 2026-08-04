#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileType {
    raw: backend::RawFileType,
}

mod backend {
    use super::*;

    #[cfg(unix)]
    mod unix {
        impl super::FileType {
            pub(crate) const fn from_mode(mode: libc::mode_t) -> Self {
                Self {
                    raw: RawFileType(mode & libc::S_IFMT),
                }
            }

            fn is(&self, mask: libc::mode_t) -> bool {
                self.raw.0 & mask == mask
            }
            pub fn is_dir(&self) -> bool {
                self.is(libc::S_IFDIR)
            }
            pub fn is_file(&self) -> bool {
                self.is(libc::S_IFREG)
            }
            pub fn is_symlink(&self) -> bool {
                self.is(libc::S_IFLNK)
            }
        }

        pub trait FileTypeExt {
            fn is_block_device(&self) -> bool;
            fn is_char_device(&self) -> bool;
            fn is_fifo(&self) -> bool;
            fn is_socket(&self) -> bool;
        }

        impl FileTypeExt for super::FileType {
            fn is_block_device(&self) -> bool {
                self.is(libc::S_IFBLK)
            }
            fn is_char_device(&self) -> bool {
                self.is(libc::S_IFCHR)
            }
            fn is_fifo(&self) -> bool {
                self.is(libc::S_IFIFO)
            }
            fn is_socket(&self) -> bool {
                self.is(libc::S_IFSOCK)
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub struct RawFileType(libc::mode_t);
    }
    #[cfg(unix)]
    pub use unix::{FileTypeExt, RawFileType};

    #[cfg(windows)]
    mod windows {
        pub trait FileTypeExt {}
        struct RawFileType;
    }

    #[cfg(windows)]
    pub use windows::{FileTypeExt, RawFileType};
}
pub use backend::FileTypeExt;
