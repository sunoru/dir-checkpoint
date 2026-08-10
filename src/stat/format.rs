use std::{
    io::{BufRead, BufReader, BufWriter, Read, Write},
    sync::Arc,
};

use crate::{
    CheckpointKind, FileType, StatCheckpoint,
    error::DecodeError,
    format::{
        EncodableCheckpoint,
        cursor::{Reader, Writer},
        header::Encoding,
    },
    stat::{
        StatEntries, StatEntry,
        backend::{FileId, RawTimestamp},
    },
};

/// Public APIs
impl StatCheckpoint {
    pub fn to_bytes(&self) -> Vec<u8> {
        self.to_bytes_with(Encoding::default())
    }

    pub fn to_bytes_with(&self, encoding: Encoding) -> Vec<u8> {
        let mut writer = Writer::new(Vec::new());
        self.encode(&mut writer, encoding)
            .expect("writing to Vec should be safe");
        writer.into_inner()
    }

    pub fn write_to(&self, writer: impl Write) -> std::io::Result<()> {
        self.write_to_with(writer, Encoding::default())
    }

    pub fn write_to_with(&self, writer: impl Write, encoding: Encoding) -> std::io::Result<()> {
        let buffered_writer = BufWriter::new(writer);
        let mut writer = Writer::new(buffered_writer);
        self.encode(&mut writer, encoding)?;
        writer.flush()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        Self::decode(&mut reader)
    }

    pub fn from_reader(reader: impl Read) -> Result<Self, DecodeError> {
        let buffered_reader = BufReader::new(reader);
        let mut reader = Reader::new(buffered_reader);
        Self::decode(&mut reader)
    }
}

impl EncodableCheckpoint for StatCheckpoint {
    const KIND: CheckpointKind = CheckpointKind::Stat;

    fn encode_payload(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        // metadata
        writer.encode(self.root_id)?;
        let has_birth_time = self.entries.has_birth_time;
        writer.put(has_birth_time)?;
        let entry_count = self.entries.entries.len() as u32;
        writer.put(entry_count)?;
        // entries
        for entry in &self.entries.entries {
            writer.encode_path(&entry.path)?;
            writer.encode(entry.file_id)?;
            if has_birth_time {
                writer.encode(entry.birth_time)?;
            }
            writer.encode(entry.modification_time)?;
            writer.put(entry.size)?;
            writer.encode(entry.file_type)?;
        }

        Ok(())
    }

    fn decode_payload_v0(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError> {
        let root_id: FileId = reader.decode_v0()?;
        let has_birth_time: bool = reader.take()?;
        let entry_count: u32 = reader.take()?;
        const ENTRIES_MAX_CAP: u32 = 1_000_000;
        let mut entries = Vec::with_capacity(entry_count.min(ENTRIES_MAX_CAP) as usize);
        for _ in 0..entry_count {
            let path = reader.decode_path_v0()?;
            let file_id: FileId = reader.decode_v0()?;
            let birth_time = if has_birth_time {
                reader.decode_v0()?
            } else {
                RawTimestamp::UNKNOWN
            };
            let modification_time: RawTimestamp = reader.decode_v0()?;
            let size: u64 = reader.take()?;
            let file_type: FileType = reader.decode_v0()?;
            entries.push(StatEntry {
                path,
                file_id,
                birth_time,
                modification_time,
                size,
                file_type,
            });
        }

        Ok(StatCheckpoint {
            root_id,
            entries: Arc::new(StatEntries {
                entries,
                has_birth_time,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;

    use crate::test_utils::{TestDir, check_changes, check_diff, collect_changes, example_setup};

    fn mock_entry(path: impl Into<PathBuf>, file_id: u64, has_birth_time: bool) -> StatEntry {
        StatEntry {
            path: path.into(),
            file_id: FileId::mock(file_id),
            birth_time: if has_birth_time {
                RawTimestamp::mock(file_id as i64)
            } else {
                RawTimestamp::UNKNOWN
            },
            modification_time: RawTimestamp::mock(0),
            size: 0,
            file_type: FileType::file(),
        }
    }

    /// Builds a checkpoint whose entries differ only by path.
    fn mock_paths<P: Into<PathBuf>>(
        paths: impl IntoIterator<Item = P>,
        has_birth_time: bool,
    ) -> StatCheckpoint {
        let entries = paths
            .into_iter()
            .enumerate()
            .map(|(i, path)| mock_entry(path, i as u64 + 1, has_birth_time))
            .collect();
        StatCheckpoint {
            root_id: FileId::mock(0),
            entries: Arc::new(StatEntries::new(entries, has_birth_time)),
        }
    }

    #[track_caller]
    fn check_round_trip(cpt: &StatCheckpoint) {
        let decoded = StatCheckpoint::from_bytes(&cpt.to_bytes()).unwrap();
        assert_eq!(decoded.root_id, cpt.root_id);
        assert_eq!(decoded.entries.has_birth_time, cpt.entries.has_birth_time);
        assert_eq!(decoded.entries.entries, cpt.entries.entries);
    }

    // --- Round trip ---

    #[test]
    fn round_trip() {
        for paths in [
            vec![],
            vec!["a"],
            vec!["a", "b", "c"],
            // the previous path is a prefix of the next one
            vec!["dir", "dir/a", "dir/b"],
            // only the last byte differs
            vec!["dir/aa", "dir/ab"],
            // shared prefix shrinks again
            vec!["a/b/c/d", "a/b/c/e", "a/b/f"],
        ] {
            for has_birth_time in [true, false] {
                check_round_trip(&mock_paths(paths.iter().copied(), has_birth_time));
            }
        }
    }

    #[test]
    fn round_trip_real_dir() {
        let root = TestDir::new();
        example_setup(root.dir()).unwrap();
        let cpt = StatCheckpoint::capture(root.path()).unwrap();
        check_round_trip(&cpt);

        let decoded = StatCheckpoint::from_bytes(&cpt.to_bytes()).unwrap();
        check_diff!(cpt, decoded, []);
    }

    /// `Path` orders by component and `OsStr` by byte, but it shouldn't matter for our use.
    #[test]
    fn names_around_the_separator() {
        check_round_trip(&mock_paths(["a", "a b", "a!b", "a-b", "a.b", "a/b"], true));
    }

    /// The platforms support names that are not valid UTF-8 or UTF-16.
    #[cfg(unix)]
    #[test]
    fn ill_formed_name() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};

        let name = |bytes: Vec<u8>| PathBuf::from(OsString::from_vec(bytes));
        check_round_trip(&mock_paths(
            [
                name(vec![0xFF, 0xFE]),
                name(vec![b'a', 0x80]),
                name(vec![0xC3]),
            ],
            true,
        ));
    }

    #[cfg(windows)]
    #[test]
    fn ill_formed_name() {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt};

        let name = |units: &[u16]| PathBuf::from(OsString::from_wide(units));
        check_round_trip(&mock_paths(
            [
                name(&[0xD800]),
                name(&[0x0061, 0xDC00]),
                name(&[0xDBFF, 0x0062]),
            ],
            true,
        ));
    }

    #[test]
    fn write_to_matches_to_bytes() {
        let cpt = mock_paths(["a", "dir/b"], true);
        let mut buf = Vec::new();
        cpt.write_to(&mut buf).unwrap();
        assert_eq!(buf, cpt.to_bytes());

        let decoded = StatCheckpoint::from_reader(buf.as_slice()).unwrap();
        assert_eq!(decoded.entries.entries, cpt.entries.entries);
    }

    // --- Format stability ---

    /// Updating this requires a format version bump.
    #[cfg(unix)]
    #[test]
    fn golden_bytes() {
        let bytes = mock_paths(["dir", "dir/a"], false).to_bytes();
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            concat!(
                "dc4b50541a0a0100010000000000000000000000000000000000000200000000",
                "0003006469720000000000000000010000000000000000000000000000000000",
                "0000000000000000000000800000030002002f61000000000000000002000000",
                "00000000000000000000000000000000000000000000000000800000",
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
            StatCheckpoint::from_bytes(&bytes)
        };
        let other_platform = if valid[8] == 1 { 2 } else { 1 };

        assert!(matches!(patch(0, 0), Err(DecodeError::NotACheckpoint)));
        assert!(matches!(
            StatCheckpoint::from_bytes(&valid[..9]),
            Err(DecodeError::NotACheckpoint)
        ));
        assert!(matches!(
            patch(6, 0),
            Err(DecodeError::UnexpectedKind { .. })
        ));
        assert!(matches!(
            patch(6, 0xFF),
            Err(DecodeError::UnknownHeaderFlag { name: "kind", .. })
        ));
        assert!(matches!(
            patch(8, other_platform),
            Err(DecodeError::UnexpectedPlatform { .. })
        ));
        assert!(matches!(
            patch(8, 0xFF),
            Err(DecodeError::UnknownHeaderFlag {
                name: "platform",
                ..
            })
        ));
        assert!(matches!(
            patch(9, 0xFF),
            Err(DecodeError::UnknownHeaderFlag {
                name: "encoding",
                ..
            })
        ));
        assert!(matches!(
            patch(7, 0xFF),
            Err(DecodeError::UnsupportedVersion { .. })
        ));
    }

    #[test]
    fn truncated_input() {
        let bytes = mock_paths(["dir", "dir/a", "dir/b"], true).to_bytes();
        for n in 0..bytes.len() {
            assert!(
                StatCheckpoint::from_bytes(&bytes[..n]).is_err(),
                "accepted a {n}-byte prefix"
            );
        }
    }

    #[test]
    fn trailing_data() {
        let mut bytes = mock_paths(["a"], true).to_bytes();
        bytes.push(0);
        assert!(matches!(
            StatCheckpoint::from_bytes(&bytes),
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
                let _ = StatCheckpoint::from_bytes(&flipped);
            }
        }
    }

    /// Replaces the entry count of an empty checkpoint, then appends a forged payload.
    fn forge(entry_count: u32, tail: &[u8]) -> Vec<u8> {
        let mut bytes = mock_paths(Vec::<&str>::new(), true).to_bytes();
        bytes.truncate(bytes.len() - size_of::<u32>());
        bytes.extend_from_slice(&entry_count.to_le_bytes());
        bytes.extend_from_slice(tail);
        bytes
    }

    fn path_record(shared: u16, suffix_len: u16, suffix: &[u8]) -> Vec<u8> {
        let mut record = shared.to_le_bytes().to_vec();
        record.extend_from_slice(&suffix_len.to_le_bytes());
        record.extend_from_slice(suffix);
        record
    }

    #[test]
    fn malformed_payload() {
        let decode = |bytes: Vec<u8>| StatCheckpoint::from_bytes(&bytes);

        // an entry count far beyond the remaining bytes must not be allocated up front
        assert!(decode(forge(u32::MAX, &[])).is_err());
        // `shared` exceeds the length of the previous path
        assert!(matches!(
            decode(forge(1, &path_record(1, 0, &[]))),
            Err(DecodeError::Corrupted)
        ));
        // `shared + suffix_len` overflows u16
        assert!(decode(forge(1, &path_record(60000, 10000, b"x"))).is_err());
    }

    // --- Zstd ---

    #[cfg(feature = "zstd")]
    mod zstd {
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
                assert_eq!(CheckpointKind::peek(&bytes).unwrap(), CheckpointKind::Stat);
                assert_eq!(bytes[9], 1, "encoding byte should say zstd");

                let decoded = StatCheckpoint::from_bytes(&bytes).unwrap();
                assert_eq!(decoded.entries.entries, cpt.entries.entries);
                assert_eq!(decoded.root_id, cpt.root_id);
            }
        }

        #[test]
        fn write_to_matches_to_bytes() {
            let cpt = mock_paths(["a", "dir/b"], true);
            let encoding = Encoding::zstd(3);
            let mut buf = Vec::new();
            cpt.write_to_with(&mut buf, encoding).unwrap();
            assert_eq!(buf, cpt.to_bytes_with(encoding));

            let decoded = StatCheckpoint::from_reader(buf.as_slice()).unwrap();
            assert_eq!(decoded.entries.entries, cpt.entries.entries);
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
                StatCheckpoint::from_bytes(&bytes),
                Err(DecodeError::TrailingData)
            ));

            let mut bytes = zstd_bytes(&["a"]);
            bytes.extend_from_slice(&zstd_bytes(&["a"]));
            assert!(matches!(
                StatCheckpoint::from_bytes(&bytes),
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
            bytes.truncate(10);
            bytes.extend_from_slice(&::zstd::encode_all(payload.as_slice(), 1).unwrap());
            assert!(matches!(
                StatCheckpoint::from_bytes(&bytes),
                Err(DecodeError::TrailingData)
            ));
        }

        #[test]
        fn truncated_input() {
            let bytes = zstd_bytes(&["dir", "dir/a", "dir/b"]);
            for n in 0..bytes.len() {
                assert!(
                    StatCheckpoint::from_bytes(&bytes[..n]).is_err(),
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
                    let _ = StatCheckpoint::from_bytes(&flipped);
                }
            }
        }
    }

    #[test]
    fn unsorted_entries() {
        let encode = |entries: Vec<StatEntry>| {
            StatCheckpoint {
                root_id: FileId::mock(0),
                entries: Arc::new(StatEntries {
                    entries,
                    has_birth_time: true,
                }),
            }
            .to_bytes()
        };
        let entry = |path: &str, id: u64| mock_entry(path, id, true);

        for entries in [
            // unsorted
            vec![entry("b", 1), entry("a", 2)],
            // duplication
            vec![entry("a", 1), entry("a", 2)],
        ] {
            assert!(matches!(
                StatCheckpoint::from_bytes(&encode(entries)),
                Err(DecodeError::Corrupted)
            ));
        }
    }
}
