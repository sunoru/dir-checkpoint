use std::io::{BufRead, Write};

use crate::{
    error::DecodeError,
    format::{
        DecodableV0, Encodable,
        cursor::{Reader, Writer},
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileType {
    raw: backend::RawFileType,
}

mod backend {
    use super::*;

    #[cfg(unix)]
    mod unix {
        use super::*;

        impl FileType {
            pub(crate) const fn from_mode(mode: libc::mode_t) -> Self {
                Self {
                    raw: RawFileType(mode & libc::S_IFMT),
                }
            }

            fn is(&self, mask: libc::mode_t) -> bool {
                self.raw.0 == mask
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

        impl Encodable for FileType {
            fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
                writer.put(self.raw.0)
            }
        }

        impl DecodableV0 for FileType {
            fn decode_v0(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError> {
                Ok(Self {
                    raw: RawFileType(reader.take()?),
                })
            }
        }

        pub trait FileTypeExt {
            fn is_block_device(&self) -> bool;
            fn is_char_device(&self) -> bool;
            fn is_fifo(&self) -> bool;
            fn is_socket(&self) -> bool;
        }

        impl FileTypeExt for FileType {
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
        pub(crate) struct RawFileType(libc::mode_t);
    }
    #[cfg(unix)]
    pub use unix::FileTypeExt;
    #[cfg(unix)]
    pub(super) use unix::RawFileType;

    #[cfg(windows)]
    mod windows_impl {
        use super::*;

        use std::hash::Hash;

        use windows::{
            Wdk::Storage::FileSystem::{
                IO_REPARSE_TAG_LX_BLK, IO_REPARSE_TAG_LX_CHR, IO_REPARSE_TAG_LX_FIFO,
                IO_REPARSE_TAG_LX_SYMLINK,
            },
            Win32::{
                Storage::FileSystem::{
                    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
                    FILE_FLAGS_AND_ATTRIBUTES,
                },
                System::SystemServices::{
                    IO_REPARSE_TAG_AF_UNIX, IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK,
                },
            },
        };

        impl FileType {
            pub(crate) const fn from_raw(
                attrs: FILE_FLAGS_AND_ATTRIBUTES,
                reparse_tag: u32,
            ) -> Self {
                let reparse_tag = if attrs.contains(FILE_ATTRIBUTE_REPARSE_POINT) {
                    reparse_tag
                } else {
                    0
                };
                // Only keep the useful bits
                let attrs = FILE_FLAGS_AND_ATTRIBUTES(attrs.0 & FILE_ATTRIBUTE_DIRECTORY.0);
                Self {
                    raw: RawFileType { attrs, reparse_tag },
                }
            }

            fn is_directory(&self) -> bool {
                self.raw.attrs.contains(FILE_ATTRIBUTE_DIRECTORY)
            }

            pub fn is_dir(&self) -> bool {
                !self.is_symlink() && self.is_directory()
            }
            pub fn is_file(&self) -> bool {
                !self.is_symlink() && !self.is_directory()
            }

            fn has_tag(&self, tag: u32) -> bool {
                self.raw.reparse_tag == tag
            }

            pub fn is_symlink(&self) -> bool {
                self.has_tag(IO_REPARSE_TAG_SYMLINK)
                    || self.has_tag(IO_REPARSE_TAG_MOUNT_POINT)
                    || self.has_tag(IO_REPARSE_TAG_LX_SYMLINK as u32)
            }
        }

        impl Encodable for FileType {
            fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
                writer.put(self.raw.attrs.0)?;
                writer.put(self.raw.reparse_tag)
            }
        }

        impl DecodableV0 for FileType {
            fn decode_v0(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError> {
                Ok(Self {
                    raw: RawFileType {
                        attrs: FILE_FLAGS_AND_ATTRIBUTES(reader.take()?),
                        reparse_tag: reader.take()?,
                    },
                })
            }
        }

        pub trait FileTypeExt {
            fn is_symlink_dir(&self) -> bool;
            fn is_symlink_file(&self) -> bool;
            fn is_mount_point(&self) -> bool; // junction
            fn is_socket(&self) -> bool;
            // Somehow we have these because of WSL
            fn is_fifo(&self) -> bool;
            fn is_char_device(&self) -> bool;
            fn is_block_device(&self) -> bool;
        }
        impl FileTypeExt for FileType {
            fn is_symlink_dir(&self) -> bool {
                self.is_symlink() && self.is_directory()
            }

            fn is_symlink_file(&self) -> bool {
                self.is_symlink() && !self.is_directory()
            }

            fn is_mount_point(&self) -> bool {
                self.has_tag(IO_REPARSE_TAG_MOUNT_POINT)
            }

            fn is_socket(&self) -> bool {
                self.has_tag(IO_REPARSE_TAG_AF_UNIX)
            }

            fn is_fifo(&self) -> bool {
                self.has_tag(IO_REPARSE_TAG_LX_FIFO as u32)
            }

            fn is_char_device(&self) -> bool {
                self.has_tag(IO_REPARSE_TAG_LX_CHR as u32)
            }

            fn is_block_device(&self) -> bool {
                self.has_tag(IO_REPARSE_TAG_LX_BLK as u32)
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) struct RawFileType {
            attrs: FILE_FLAGS_AND_ATTRIBUTES,
            reparse_tag: u32,
        }

        impl Hash for RawFileType {
            fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
                self.attrs.0.hash(state);
                self.reparse_tag.hash(state);
            }
        }
    }

    #[cfg(windows)]
    pub use windows_impl::FileTypeExt;
    #[cfg(windows)]
    pub(super) use windows_impl::RawFileType;
}
pub use backend::FileTypeExt;
