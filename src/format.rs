use std::{
    io::{BufRead, Write},
    sync::Arc,
};

use crate::{
    Checkpoint,
    error::DecodeError,
    format::{
        cursor::{Reader, Writer},
        header::{Header, write_header},
    },
    stat::StatSnapshot,
};

pub(crate) mod cursor;
pub(crate) mod header;
pub(crate) mod path;

#[cfg(feature = "zstd")]
pub(crate) mod zstd_impl;

pub use header::{Encoding, EncodingKind, Platform};

/// The current version of the checkpoint format.
pub(crate) const CURRENT_VERSION: u8 = 0;

impl Checkpoint {
    pub(crate) fn encode_payload(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        writer.encode(self.snapshot.as_ref())?;
        writer.put(self.cursor.is_some())?;
        if let Some(_cursor) = &self.cursor {
            todo!("#3")
        }
        Ok(())
    }

    pub(crate) fn decode_payload_v0(
        reader: &mut Reader<impl BufRead>,
    ) -> Result<Self, DecodeError> {
        let snapshot: StatSnapshot = reader.decode_v0()?;
        let has_cursor: bool = reader.take()?;
        let cursor = if has_cursor {
            // #3
            return Err(DecodeError::Corrupted);
        } else {
            None
        };

        Ok(Self {
            snapshot: Arc::new(snapshot),
            cursor,
        })
    }

    pub(crate) fn encode(
        &self,
        writer: &mut Writer<impl Write>,
        encoding: Encoding,
    ) -> std::io::Result<()> {
        let header = Header {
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
    pub(crate) fn decode(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError> {
        let header = header::read_header(reader)?;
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

/// Tests for the whole checkpoint: the header and the encodings around the payload. The payload of
/// the snapshot itself is tested in `crate::stat::format`.
#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;

    use crate::{format::header::HEADER_SIZE, stat::StatSnapshot};

    // Offsets in the header, see `header`.
    const FORMAT_VER: usize = 6;
    const PLATFORM: usize = 7;
    const ENCODING: usize = 8;

    /// Builds a checkpoint whose entries differ only by path.
    fn mock_paths<P: Into<PathBuf>>(
        paths: impl IntoIterator<Item = P>,
        has_birth_time: bool,
    ) -> Checkpoint {
        Checkpoint {
            snapshot: Arc::new(StatSnapshot::mock_paths(paths, has_birth_time)),
            cursor: None,
        }
    }

    #[test]
    fn write_to_matches_to_bytes() {
        let cpt = mock_paths(["a", "dir/b"], true);
        let mut buf = Vec::new();
        cpt.write_to(&mut buf).unwrap();
        assert_eq!(buf, cpt.to_bytes());

        let decoded = Checkpoint::from_reader(buf.as_slice()).unwrap();
        assert_eq!(decoded.snapshot, cpt.snapshot);
    }

    // --- Format stability ---

    /// Updating this requires a format version bump.
    #[cfg(unix)]
    #[test]
    fn golden_bytes() {
        let mut bytes = mock_paths(["dir", "dir/a"], false).to_bytes();
        // Manually set the only byte that is different on different unix platforms.
        bytes[PLATFORM] = 1;
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            concat!(
                "dc4b50541a0a0001000000000000000000000000000000000000010000000000",
                "0000000000000200000000000300646972000000000000000001000000000000",
                "0000000000000000000000000000000000000000000000000000000000000000",
                "0000800000030002002f61000000000000000002000000000000000000000000",
                "0000000000000000000000000000000000000000000000000000000080000000",
            )
        );
    }

    // --- Malformed input ---

    #[test]
    fn header_errors() {
        let valid = mock_paths(["a"], true).to_bytes();
        let patch = |i: usize, v: u8| {
            let mut bytes = valid.clone();
            bytes[i] = v;
            Checkpoint::from_bytes(&bytes)
        };
        let other_platform = if valid[PLATFORM] == 1 { 2 } else { 1 };

        assert!(matches!(patch(0, 0), Err(DecodeError::NotACheckpoint)));
        assert!(matches!(
            Checkpoint::from_bytes(&valid[..HEADER_SIZE - 1]),
            Err(DecodeError::NotACheckpoint)
        ));
        assert!(matches!(
            patch(PLATFORM, other_platform),
            Err(DecodeError::UnexpectedPlatform { .. })
        ));
        assert!(matches!(
            patch(PLATFORM, 0xFF),
            Err(DecodeError::UnknownHeaderFlag {
                name: "platform",
                ..
            })
        ));
        assert!(matches!(
            patch(ENCODING, 0xFF),
            Err(DecodeError::UnknownHeaderFlag {
                name: "encoding",
                ..
            })
        ));
        assert!(matches!(
            patch(FORMAT_VER, 0xFF),
            Err(DecodeError::UnsupportedVersion { .. })
        ));
    }

    #[test]
    fn truncated_input() {
        let bytes = mock_paths(["dir", "dir/a", "dir/b"], true).to_bytes();
        for n in 0..bytes.len() {
            assert!(
                Checkpoint::from_bytes(&bytes[..n]).is_err(),
                "accepted a {n}-byte prefix"
            );
        }
    }

    #[test]
    fn trailing_data() {
        let mut bytes = mock_paths(["a"], true).to_bytes();
        bytes.push(0);
        assert!(matches!(
            Checkpoint::from_bytes(&bytes),
            Err(DecodeError::TrailingData)
        ));
    }

    #[test]
    fn bit_flips_never_panic() {
        let bytes = mock_paths(["dir", "dir/a", "dir/b"], true).to_bytes();
        for i in 0..bytes.len() {
            for bit in 0..8 {
                let mut flipped = bytes.clone();
                flipped[i] ^= 1 << bit;
                let _ = Checkpoint::from_bytes(&flipped);
            }
        }
    }

    // --- Zstd ---

    #[cfg(feature = "zstd")]
    mod zstd {
        use crate::format::header::peek_header;

        use super::*;

        fn zstd_bytes(paths: &[&str]) -> Vec<u8> {
            mock_paths(paths.to_vec(), true).to_bytes_with(Encoding::zstd(1))
        }

        #[test]
        fn round_trip() {
            let cpt = mock_paths(["a", "dir/b", "dir/c"], true);
            for encoding in [
                Encoding::zstd_default(),
                Encoding::zstd(1),
                Encoding::zstd(19),
                // out of range in both directions; clamped rather than rejected
                Encoding::zstd(-1000),
                Encoding::zstd(1000),
            ] {
                let bytes = cpt.to_bytes_with(encoding);
                // the header stays readable without decompressing
                assert_eq!(
                    peek_header(&bytes).unwrap().encoding_kind,
                    EncodingKind::Zstd
                );

                let decoded = Checkpoint::from_bytes(&bytes).unwrap();
                assert_eq!(decoded.snapshot, cpt.snapshot);
            }
        }

        #[test]
        fn write_to_matches_to_bytes() {
            let cpt = mock_paths(["a", "dir/b"], true);
            let encoding = Encoding::zstd(3);
            let mut buf = Vec::new();
            cpt.write_to_with(&mut buf, encoding).unwrap();
            assert_eq!(buf, cpt.to_bytes_with(encoding));

            let decoded = Checkpoint::from_reader(buf.as_slice()).unwrap();
            assert_eq!(decoded.snapshot, cpt.snapshot);
        }

        #[test]
        fn shrinks_repetitive_payloads() {
            let paths: Vec<String> = (0..500).map(|i| format!("dir/file_{i}")).collect();
            let cpt = mock_paths(paths, true);
            assert!(cpt.to_bytes_with(Encoding::zstd(1)).len() < cpt.to_bytes().len() / 2);
        }

        #[test]
        fn trailing_data() {
            let mut bytes = zstd_bytes(&["a"]);
            bytes.push(0);
            assert!(matches!(
                Checkpoint::from_bytes(&bytes),
                Err(DecodeError::TrailingData)
            ));

            let mut bytes = zstd_bytes(&["a"]);
            bytes.extend_from_slice(&zstd_bytes(&["a"]));
            assert!(matches!(
                Checkpoint::from_bytes(&bytes),
                Err(DecodeError::TrailingData)
            ));
        }

        #[test]
        fn trailing_data_inside_the_frame() {
            let cpt = mock_paths(["a"], true);
            let mut payload = Vec::new();
            {
                let mut writer = Writer::new(&mut payload);
                cpt.encode_payload(&mut writer).unwrap();
            }
            payload.push(0);

            let mut bytes = cpt.to_bytes_with(Encoding::zstd(1));
            bytes.truncate(HEADER_SIZE);
            bytes.extend_from_slice(&::zstd::encode_all(payload.as_slice(), 1).unwrap());
            assert!(matches!(
                Checkpoint::from_bytes(&bytes),
                Err(DecodeError::TrailingData)
            ));
        }

        #[test]
        fn truncated_input() {
            let bytes = zstd_bytes(&["dir", "dir/a", "dir/b"]);
            for n in 0..bytes.len() {
                assert!(
                    Checkpoint::from_bytes(&bytes[..n]).is_err(),
                    "accepted a {n}-byte prefix"
                );
            }
        }

        #[test]
        fn bit_flips_never_panic() {
            let bytes = zstd_bytes(&["dir", "dir/a", "dir/b"]);
            for i in 0..bytes.len() {
                for bit in 0..8 {
                    let mut flipped = bytes.clone();
                    flipped[i] ^= 1 << bit;
                    let _ = Checkpoint::from_bytes(&flipped);
                }
            }
        }
    }
}
