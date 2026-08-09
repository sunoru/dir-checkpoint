use std::io::{Read, Write};

use crate::{
    error::DecodeError,
    format::{
        cursor::{Reader, Writer},
        header::{Header, write_header},
    },
};

pub(crate) mod cursor;
pub(crate) mod header;
pub(crate) mod path;

pub use header::{CheckpointKind, Compression, Encoding, Platform};

/// The current version of the checkpoint format.
pub(crate) const CURRENT_VERSION: u8 = 0;

pub(crate) trait EncodableCheckpoint: Sized {
    const KIND: CheckpointKind;

    fn encode_payload(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()>;
    fn decode_payload_v0(reader: &mut Reader<impl Read>) -> Result<Self, DecodeError>;

    fn encode(
        &self,
        writer: &mut Writer<impl Write>,
        encoding: impl Into<Compression>,
    ) -> std::io::Result<()> {
        let Compression {
            encoding,
            level: _compression_level,
        } = encoding.into();
        let header = Header {
            kind: Self::KIND,
            format_ver: CURRENT_VERSION,
            platform: Platform::CURRENT,
            encoding,
        };
        write_header(writer, header)?;
        let writer = match encoding {
            Encoding::Raw => writer,
            Encoding::Zstd => {
                // TODO: implement
                unimplemented!();
            }
        };
        self.encode_payload(writer)
    }

    fn decode(reader: &mut Reader<impl Read>) -> Result<Self, DecodeError> {
        let header = header::read_header(reader)?;
        if header.kind != Self::KIND {
            return Err(DecodeError::UnexpectedKind {
                expected: Self::KIND,
                actual: header.kind,
            });
        }
        if header.platform != Platform::CURRENT {
            return Err(DecodeError::UnexpectedPlatform {
                expected: Platform::CURRENT,
                actual: header.platform,
            });
        }
        match header.format_ver {
            0 => Self::decode_payload_v0(reader),
            decoded => Err(DecodeError::UnsupportedVersion {
                max_supported: CURRENT_VERSION,
                decoded,
            }),
        }
    }
}

pub(crate) trait Encodable {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()>;
}

pub(crate) trait DecodableV0: Sized {
    fn decode_v0(reader: &mut Reader<impl Read>) -> Result<Self, DecodeError>;
}
