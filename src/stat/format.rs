use std::{
    io::{BufRead, Write},
    sync::Arc,
};

use crate::{
    FileType,
    backend::{FileId, RawTimestamp},
    error::DecodeError,
    format::{
        DecodableV0, Encodable,
        cursor::{Reader, Writer},
    },
    stat::{StatEntries, StatEntry, StatSnapshot},
};

impl Encodable for StatSnapshot {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        // metadata
        writer.encode(self.racy_threshold)?;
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
            writer.encode(entry.change_time)?;
            writer.put(entry.size)?;
            writer.encode(entry.file_type)?;
        }

        Ok(())
    }
}

impl DecodableV0 for StatSnapshot {
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError> {
        let racy_threshold: RawTimestamp = reader.decode_v0()?;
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
            let change_time: RawTimestamp = reader.decode_v0()?;
            let size: u64 = reader.take()?;
            let file_type: FileType = reader.decode_v0()?;
            entries.push(StatEntry {
                path,
                file_id,
                birth_time,
                modification_time,
                change_time,
                size,
                file_type,
            });
        }

        Ok(Self {
            racy_threshold,
            root_id,
            entries: Arc::new(StatEntries {
                entries,
                has_birth_time,
            }),
        })
    }
}

#[cfg(test)]
impl StatEntry {
    pub(crate) fn mock(
        path: impl Into<std::path::PathBuf>,
        file_id: u64,
        has_birth_time: bool,
    ) -> Self {
        Self {
            path: path.into(),
            file_id: FileId::mock(file_id),
            birth_time: if has_birth_time {
                RawTimestamp::mock(file_id as i64)
            } else {
                RawTimestamp::UNKNOWN
            },
            modification_time: RawTimestamp::mock(0),
            change_time: RawTimestamp::mock(0),
            size: 0,
            file_type: FileType::file(),
        }
    }
}

#[cfg(test)]
impl StatSnapshot {
    /// Builds a snapshot whose entries differ only by path.
    pub(crate) fn mock_paths<P: Into<std::path::PathBuf>>(
        paths: impl IntoIterator<Item = P>,
        has_birth_time: bool,
    ) -> Self {
        let entries = paths
            .into_iter()
            .enumerate()
            .map(|(i, path)| StatEntry::mock(path, i as u64 + 1, has_birth_time))
            .collect();
        Self {
            racy_threshold: RawTimestamp::mock(1),
            root_id: FileId::mock(0),
            entries: Arc::new(StatEntries::new(entries, has_birth_time)),
        }
    }
}

/// Tests for the payload of a snapshot. The header and the encodings around it are tested with
/// `Checkpoint` in `crate::format`.
#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;

    use crate::test_utils::{TestDir, check_changes, check_diff, collect_changes, example_setup};

    fn encode(snapshot: &StatSnapshot) -> Vec<u8> {
        let mut writer = Writer::new(Vec::new());
        writer
            .encode(snapshot)
            .expect("writing to Vec should be safe");
        writer.into_inner()
    }

    fn decode(bytes: &[u8]) -> Result<StatSnapshot, DecodeError> {
        let mut reader = Reader::new(bytes);
        let snapshot = reader.decode_v0()?;
        reader.finish()?;
        Ok(snapshot)
    }

    #[track_caller]
    fn check_round_trip(snapshot: &StatSnapshot) {
        let decoded = decode(&encode(snapshot)).unwrap();
        assert_eq!(&decoded, snapshot);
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
                check_round_trip(&StatSnapshot::mock_paths(
                    paths.iter().copied(),
                    has_birth_time,
                ));
            }
        }
    }

    #[test]
    fn round_trip_real_dir() {
        let root = TestDir::new();
        example_setup(root.dir()).unwrap();
        let snapshot = StatSnapshot::capture_without_racy(root.path()).unwrap();
        check_round_trip(&snapshot);

        let decoded = decode(&encode(&snapshot)).unwrap();
        check_diff!(snapshot, decoded, []);
    }

    /// `Path` orders by component and `OsStr` by byte, but it shouldn't matter for our use.
    #[test]
    fn names_around_the_separator() {
        check_round_trip(&StatSnapshot::mock_paths(
            ["a", "a b", "a!b", "a-b", "a.b", "a/b"],
            true,
        ));
    }

    /// The platforms support names that are not valid UTF-8 or UTF-16.
    #[cfg(unix)]
    #[test]
    fn ill_formed_name() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};

        let name = |bytes: Vec<u8>| PathBuf::from(OsString::from_vec(bytes));
        check_round_trip(&StatSnapshot::mock_paths(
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
        check_round_trip(&StatSnapshot::mock_paths(
            [
                name(&[0xD800]),
                name(&[0x0061, 0xDC00]),
                name(&[0xDBFF, 0x0062]),
            ],
            true,
        ));
    }

    // --- Malformed input ---

    /// Replaces the entry count of an empty snapshot, then appends a forged payload.
    fn forge(entry_count: u32, tail: &[u8]) -> Vec<u8> {
        let mut bytes = encode(&StatSnapshot::mock_paths(Vec::<&str>::new(), true));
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
        // an entry count far beyond the remaining bytes must not be allocated up front
        assert!(decode(&forge(u32::MAX, &[])).is_err());
        // `shared` exceeds the length of the previous path
        assert!(matches!(
            decode(&forge(1, &path_record(1, 0, &[]))),
            Err(DecodeError::Corrupted)
        ));
        // `shared + suffix_len` overflows u16
        assert!(decode(&forge(1, &path_record(60000, 10000, b"x"))).is_err());
    }

    #[test]
    fn unsorted_entries() {
        let encode_entries = |entries: Vec<StatEntry>| {
            encode(&StatSnapshot {
                racy_threshold: RawTimestamp::mock(1),
                root_id: FileId::mock(0),
                entries: Arc::new(StatEntries {
                    entries,
                    has_birth_time: true,
                }),
            })
        };
        let entry = |path: &str, id: u64| StatEntry::mock(path, id, true);

        for entries in [
            // unsorted
            vec![entry("b", 1), entry("a", 2)],
            // duplication
            vec![entry("a", 1), entry("a", 2)],
        ] {
            assert!(matches!(
                decode(&encode_entries(entries)),
                Err(DecodeError::Corrupted)
            ));
        }
    }
}
