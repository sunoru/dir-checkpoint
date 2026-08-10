//! Header format:
//! offset | size | description
//! 0      | 6    | magic
//! 6      | 1    | kind
//! 7      | 1    | format_ver
//! 8      | 1    | platform
//! 9      | 1    | encoding_kind

use std::io::{self, BufRead, Write};

use crate::format::{
    DecodeError,
    cursor::{Reader, Writer},
};

const MAGIC: [u8; 6] = [0xDC, b'K', b'P', b'T', 0x1A, 0x0A];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointKind {
    Checkpoint,
    Stat,
}

impl CheckpointKind {
    pub fn peek(bytes: &[u8]) -> Result<Self, DecodeError> {
        Ok(peek_header(bytes)?.kind)
    }

    fn encode(self) -> u8 {
        match self {
            CheckpointKind::Checkpoint => 0,
            CheckpointKind::Stat => 1,
        }
    }

    fn decode(byte: u8) -> Result<Self, DecodeError> {
        match byte {
            0 => Ok(CheckpointKind::Checkpoint),
            1 => Ok(CheckpointKind::Stat),
            value => Err(DecodeError::UnknownHeaderFlag {
                name: "kind",
                value,
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform(u8);

impl Platform {
    pub const LINUX: Self = Self(1);
    pub const WINDOWS: Self = Self(2);
    pub const MACOS: Self = Self(3);
    pub const OTHER_UNIX: Self = Self(4);

    pub const CURRENT: Self = cfg_select! {
        target_os = "linux" => Self::LINUX,
        target_os = "macos" => Self::MACOS,
                    windows => Self::WINDOWS,
                       unix => Self::OTHER_UNIX,
    };

    fn encode(self) -> u8 {
        self.0
    }

    fn decode(byte: u8) -> Result<Self, DecodeError> {
        match byte {
            1 => Ok(Platform::LINUX),
            2 => Ok(Platform::WINDOWS),
            3 => Ok(Platform::MACOS),
            4 => Ok(Platform::OTHER_UNIX),
            value => Err(DecodeError::UnknownHeaderFlag {
                name: "platform",
                value,
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodingKind {
    Raw,
    Zstd,
}

impl EncodingKind {
    fn encode(self) -> u8 {
        match self {
            EncodingKind::Raw => 0,
            // level doesn't need to be encoded
            EncodingKind::Zstd => 1,
        }
    }

    fn decode(byte: u8) -> Result<Self, DecodeError> {
        match byte {
            0 => Ok(EncodingKind::Raw),
            1 => Ok(EncodingKind::Zstd),
            value => Err(DecodeError::UnknownHeaderFlag {
                name: "encoding",
                value,
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Encoding {
    pub(crate) kind: EncodingKind,
    pub(crate) compression_level: i32,
}

impl Encoding {
    pub fn raw() -> Self {
        Self {
            kind: EncodingKind::Raw,
            compression_level: 0,
        }
    }

    #[cfg(feature = "zstd")]
    pub fn zstd(level: i32) -> Self {
        Self {
            kind: EncodingKind::Zstd,
            compression_level: level,
        }
    }
    #[cfg(feature = "zstd")]
    pub fn zstd_default() -> Self {
        const ZSTD_DEFAULT_LEVEL: i32 = 1;
        Self::zstd(ZSTD_DEFAULT_LEVEL)
    }
}

impl Default for Encoding {
    fn default() -> Self {
        Self::raw()
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Header {
    pub(crate) kind: CheckpointKind,
    pub(crate) format_ver: u8,
    pub(crate) platform: Platform,
    pub(crate) encoding_kind: EncodingKind,
}

const HEADER_SIZE: usize = 10;

pub(crate) fn peek_header(bytes: &[u8]) -> Result<Header, DecodeError> {
    if bytes.len() < HEADER_SIZE {
        return Err(DecodeError::NotACheckpoint);
    }

    if bytes[0..MAGIC.len()] != MAGIC {
        return Err(DecodeError::NotACheckpoint);
    }

    let kind = CheckpointKind::decode(bytes[6])?;
    // Format version will be checked later by `Checkpoint::from_bytes`.
    let format_ver = bytes[7];
    let platform = Platform::decode(bytes[8])?;
    let encoding = EncodingKind::decode(bytes[9])?;

    Ok(Header {
        kind,
        format_ver,
        platform,
        encoding_kind: encoding,
    })
}

pub(crate) fn read_header(reader: &mut Reader<impl BufRead>) -> Result<Header, DecodeError> {
    let buf: [u8; HEADER_SIZE] = reader.take().map_err(|err| {
        if matches!(err, DecodeError::Corrupted) {
            DecodeError::NotACheckpoint
        } else {
            err
        }
    })?;
    peek_header(&buf)
}

pub(crate) fn write_header(writer: &mut Writer<impl Write>, header: Header) -> io::Result<()> {
    writer.write_all(&MAGIC)?;
    writer.write_all(&[
        header.kind.encode(),
        header.format_ver,
        header.platform.encode(),
        header.encoding_kind.encode(),
    ])?;
    Ok(())
}
