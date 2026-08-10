use std::io::{BufRead, BufReader, Write};

use crate::{
    error::DecodeError,
    format::{EncodableCheckpoint, cursor::Reader, cursor::Writer},
};

fn clamp_level(level: i32) -> i32 {
    let range = zstd::compression_level_range();
    level.clamp(*range.start(), *range.end())
}

pub(super) fn encode_payload(
    checkpoint: &impl EncodableCheckpoint,
    writer: impl Write,
    compression_level: i32,
) -> std::io::Result<()> {
    let mut encoder = zstd::Encoder::new(writer, clamp_level(compression_level))?;
    encoder.include_checksum(true)?;
    let mut writer = Writer::new(&mut encoder);
    checkpoint.encode_payload(&mut writer)?;
    encoder.finish()?;
    Ok(())
}

pub(super) fn decode_payload<C: EncodableCheckpoint>(
    reader: &mut Reader<impl BufRead>,
    format_ver: u8,
) -> Result<C, DecodeError> {
    let result = {
        let decoder = zstd::Decoder::with_buffer(reader.inner_mut())?.single_frame();
        let mut payload_reader = Reader::new(BufReader::new(decoder));
        let result = C::decode_payload(&mut payload_reader, format_ver)?;
        payload_reader.finish()?;
        result
    };
    reader.finish()?;
    Ok(result)
}
