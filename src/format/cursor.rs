use std::io::{BufRead, ErrorKind, Read, Write};

use crate::{
    error::DecodeError,
    format::{DecodableV0, Encodable, path::PathState},
};

#[derive(Debug)]
pub(crate) struct Reader<R: BufRead> {
    inner: R,
    scratch: Vec<u8>,
    pub(super) path_state: PathState,
}

#[derive(Debug)]
pub(crate) struct Writer<W: Write> {
    inner: W,
    pub(super) path_state: PathState,
}

impl<R: BufRead> Read for Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl<W: Write> Write for Writer<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

impl<R: BufRead> Reader<R> {
    pub(crate) fn new(inner: R) -> Self {
        Self {
            inner,
            scratch: Vec::new(),
            path_state: PathState::new(),
        }
    }

    pub(crate) fn take<T: ToFromLeBytes>(&mut self) -> Result<T, DecodeError> {
        let mut bytes = T::zeroed();
        match self.read_exact(bytes.as_mut()) {
            Ok(()) => Ok(T::from_le_bytes(bytes)),
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => Err(DecodeError::Corrupted),
            Err(e) => Err(DecodeError::Io(e)),
        }
    }

    #[allow(unused)]
    pub(crate) fn take_bytes(&mut self, len: usize) -> Result<&[u8], DecodeError> {
        self.scratch.clear();
        let n = (&mut self.inner)
            .take(len as u64)
            .read_to_end(&mut self.scratch)?;
        if n != len {
            return Err(DecodeError::Corrupted);
        }
        Ok(self.scratch.as_slice())
    }

    #[allow(unused)]
    pub(crate) fn take_vec<T: ToFromLeBytes>(&mut self, len: usize) -> Result<Vec<T>, DecodeError> {
        let mut result = Vec::with_capacity(len);
        for _ in 0..len {
            result.push(self.take()?);
        }
        Ok(result)
    }

    #[cfg(feature = "zstd")]
    pub(crate) fn inner_mut(&mut self) -> &mut R {
        &mut self.inner
    }

    pub(crate) fn decode_v0<T: DecodableV0>(&mut self) -> Result<T, DecodeError> {
        T::decode_v0(self)
    }

    pub(crate) fn finish(&mut self) -> Result<(), DecodeError> {
        let mut byte = [0u8; 1];
        loop {
            return match self.inner.read(&mut byte) {
                Ok(0) => Ok(()),
                Ok(_) => Err(DecodeError::TrailingData),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => Err(DecodeError::Io(e)),
            };
        }
    }
}

impl<W: Write> Writer<W> {
    pub(crate) fn new(inner: W) -> Self {
        Self {
            inner,
            path_state: PathState::new(),
        }
    }

    pub(crate) fn into_inner(self) -> W {
        self.inner
    }

    pub(crate) fn put(&mut self, value: impl ToFromLeBytes) -> std::io::Result<()> {
        self.write_all(value.to_le_bytes().as_ref())
    }

    pub(crate) fn put_slice<T: ToFromLeBytes + Copy>(
        &mut self,
        value: &[T],
    ) -> std::io::Result<()> {
        for v in value {
            self.put(*v)?;
        }
        Ok(())
    }

    pub(crate) fn encode(&mut self, value: impl Encodable) -> std::io::Result<()> {
        value.encode(self)
    }
}

pub(crate) trait ToFromLeBytes {
    type Bytes: AsRef<[u8]> + AsMut<[u8]>;
    fn to_le_bytes(&self) -> Self::Bytes;
    fn from_le_bytes(bytes: Self::Bytes) -> Self;
    fn zeroed() -> Self::Bytes;
}

macro_rules! impl_le_bytes {
    ($t:ty) => {
        impl ToFromLeBytes for $t {
            type Bytes = [u8; std::mem::size_of::<$t>()];
            fn to_le_bytes(&self) -> Self::Bytes {
                <$t>::to_le_bytes(*self)
            }
            fn from_le_bytes(bytes: Self::Bytes) -> Self {
                <$t>::from_le_bytes(bytes)
            }
            fn zeroed() -> Self::Bytes {
                [0; std::mem::size_of::<$t>()]
            }
        }
    };
}

// Only implement for the types that we've used for at least once
impl_le_bytes!(u8);
impl_le_bytes!(u16);
impl_le_bytes!(u32);
impl_le_bytes!(u64);
impl_le_bytes!(i64);

impl ToFromLeBytes for bool {
    type Bytes = [u8; 1];
    fn to_le_bytes(&self) -> Self::Bytes {
        (*self as u8).to_le_bytes()
    }
    fn from_le_bytes(bytes: Self::Bytes) -> Self {
        u8::from_le_bytes(bytes) != 0
    }
    fn zeroed() -> Self::Bytes {
        [0]
    }
}

impl<const N: usize> ToFromLeBytes for [u8; N] {
    type Bytes = [u8; N];
    fn to_le_bytes(&self) -> Self::Bytes {
        *self
    }
    fn from_le_bytes(bytes: Self::Bytes) -> Self {
        bytes
    }
    fn zeroed() -> Self::Bytes {
        [0; N]
    }
}

// We deliberately don't implement `ToFromLeBytes` for `usize` since all "length"s in this project
// should be stored as explicit integer types (usually smaller ones like `u16` or `u32`).
