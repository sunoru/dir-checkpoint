use std::io::{BufRead, Write};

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

#[cfg(feature = "zstd")]
pub(crate) mod zstd_impl;

pub use header::{CheckpointKind, Encoding, EncodingKind, Platform};

/// The current version of the checkpoint format.
pub(crate) const CURRENT_VERSION: u8 = 0;

pub(crate) trait EncodableCheckpoint: Sized {
    const KIND: CheckpointKind;

    fn encode_payload(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()>;
    fn decode_payload_v0(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError>;

    fn encode(&self, writer: &mut Writer<impl Write>, encoding: Encoding) -> std::io::Result<()> {
        let header = Header {
            kind: Self::KIND,
            format_ver: CURRENT_VERSION,
            platform: Platform::CURRENT,
            encoding_kind: encoding.kind,
        };
        write_header(writer, header)?;

        match encoding.kind {
            EncodingKind::Raw => self.encode_payload(writer),
            EncodingKind::Zstd => {
                cfg_select! {
                    feature = "zstd" => zstd_impl::encode_payload(self, writer, encoding.compression_level),
                    _ => Err(unsupported_encoding_io(encoding.kind)),
                }
            }
        }
    }

    /// Decodes a payload of the given format version.
    fn decode_payload(
        reader: &mut Reader<impl BufRead>,
        format_ver: u8,
    ) -> Result<Self, DecodeError> {
        match format_ver {
            0 => Self::decode_payload_v0(reader),
            decoded => Err(DecodeError::UnsupportedVersion {
                max_supported: CURRENT_VERSION,
                decoded,
            }),
        }
    }

    /// Decodes a whole checkpoint, including the check that nothing follows the payload.
    fn decode(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError> {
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
        if header.format_ver > CURRENT_VERSION {
            return Err(DecodeError::UnsupportedVersion {
                max_supported: CURRENT_VERSION,
                decoded: header.format_ver,
            });
        }

        match header.encoding_kind {
            EncodingKind::Raw => {
                let result = Self::decode_payload(reader, header.format_ver)?;
                reader.finish()?;
                Ok(result)
            }
            EncodingKind::Zstd => {
                cfg_select! {
                    feature = "zstd" => zstd_impl::decode_payload(reader, header.format_ver),
                    _ => Err(DecodeError::UnsupportedEncoding {
                        kind: header.encoding_kind,
                    }),
                }
            }
        }
    }
}

/// Reported when a checkpoint asks for an encoding that this build was not compiled with.
#[cfg(not(feature = "zstd"))]
fn unsupported_encoding_io(encoding_kind: EncodingKind) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        DecodeError::UnsupportedEncoding {
            kind: encoding_kind,
        },
    )
}

pub(crate) trait Encodable {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()>;
}

impl<T: Encodable + ?Sized> Encodable for &T {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        (**self).encode(writer)
    }
}

pub(crate) trait DecodableV0: Sized {
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError>;
}
