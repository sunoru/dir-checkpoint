use std::{
    cmp::Ordering,
    ffi::{OsStr, OsString},
    io::{BufRead, Write},
    path::{MAIN_SEPARATOR, Path, PathBuf},
};

use crate::{
    error::DecodeError,
    format::{
        DecodableV0, Encodable,
        cursor::{Reader, Writer},
    },
};

/// Native path unit
///
/// We have to use this because we shouldn't write WTF-8 bytes directly to the file on Windows,
/// i.e., they always need to be encoded to UTF-16 first.
type NativePathUnit = cfg_select! {
    unix => u8,
    windows => u16,
};

/// Path state
///
/// The path is encoded in three parts:
/// - shared: u16 - number of `NativePathUnit` for the shared prefix from the previous entry
/// - suffix_len: u16
/// - suffix: [NativePathUnit; suffix_len]
#[derive(Debug)]
pub(crate) struct PathState {
    prev_path_units: Vec<NativePathUnit>,
    /// Only used for validation in decoding
    prev_path: Option<PathBuf>,
}

impl PathState {
    pub(crate) fn new() -> Self {
        Self {
            prev_path_units: Vec::new(),
            prev_path: None,
        }
    }
}

fn common_prefix_len<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    // zip stops at the shortest length which is what we expect
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}

fn ord_key(x: &Path) -> impl Iterator<Item = u8> {
    x.as_os_str().as_encoded_bytes().iter().map(|b| {
        if *b == MAIN_SEPARATOR as u8 {
            b'\0'
        } else {
            *b
        }
    })
}

/// Path order
///
/// The order of paths is determined by their encoded bytes where the `MAIN_SEPARATOR`s are replaced by `\0`,
/// not the native units.
pub(crate) fn path_ord(a: &Path, b: &Path) -> Ordering {
    ord_key(a).cmp(ord_key(b))
}

fn to_native_units(path: &OsStr) -> Vec<NativePathUnit> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;

        path.as_bytes().to_vec()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;

        path.encode_wide().collect()
    }
}

fn from_native_units(units: Vec<NativePathUnit>) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;

        OsString::from_vec(units)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;

        OsString::from_wide(&units)
    }
}

fn usize_as_u16(n: usize) -> std::io::Result<u16> {
    u16::try_from(n).map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidInput, err))
}

impl<W: Write> Writer<W> {
    /// Encodes a path with a shared prefix from the previous entry
    pub(crate) fn encode_path(&mut self, path: &Path) -> std::io::Result<()> {
        let bytes = to_native_units(path.as_os_str());
        let shared = common_prefix_len(&bytes, &self.path_state.prev_path_units);
        let suffix = &bytes[shared..];
        self.put(usize_as_u16(shared)?)?;
        self.put(usize_as_u16(suffix.len())?)?;
        self.put_slice(suffix)?;
        self.path_state.prev_path_units = bytes;
        Ok(())
    }
}

impl<R: BufRead> Reader<R> {
    /// Decodes a path with a shared prefix from the previous entry
    pub(crate) fn decode_path_v0(&mut self) -> Result<PathBuf, DecodeError> {
        let shared: u16 = self.take()?;
        let suffix_len: u16 = self.take()?;
        let suffix: Vec<NativePathUnit> = cfg_select! {
            unix => self.take_bytes(suffix_len as usize)?.to_vec(),
            windows => self.take_vec(suffix_len as usize)?
        };

        let mut path_units = Vec::with_capacity(shared as usize + suffix_len as usize);
        let prev_path_units = &self.path_state.prev_path_units;
        if shared as usize > prev_path_units.len() {
            return Err(DecodeError::Corrupted);
        }
        path_units.extend_from_slice(&prev_path_units[..shared as usize]);
        path_units.extend(suffix);

        self.path_state.prev_path_units = path_units.clone();

        let path = PathBuf::from(from_native_units(path_units));
        if let Some(prev_path) = &self.path_state.prev_path
            && path_ord(prev_path, &path) != Ordering::Less
        {
            return Err(DecodeError::Corrupted);
        }
        self.path_state.prev_path = Some(path.clone());

        Ok(path)
    }
}

impl Encodable for &OsStr {
    fn encode(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        let encoded = to_native_units(self);
        writer.put(encoded.len() as u16)?;
        writer.put_slice(&encoded)
    }
}

impl DecodableV0 for OsString {
    fn decode_v0(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError> {
        let len: u16 = reader.take()?;
        let v = reader.take_vec(len as usize)?;
        Ok(from_native_units(v))
    }
}
