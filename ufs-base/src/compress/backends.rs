//! Encoders and decoders other than ULZ1. Each function takes or returns the
//! payload only; the parent writes the 8-byte header and checks the length.

use super::Level;

pub(super) fn exact(out: Vec<u8>, raw_len: usize) -> Result<Vec<u8>, &'static str> {
    if out.len() == raw_len {
        Ok(out)
    } else {
        Err("length mismatch")
    }
}

#[cfg(feature = "compress-lz4")]
pub(super) fn lz4_encode(input: &[u8], _level: Level) -> Result<Vec<u8>, &'static str> {
    // LZ4 block has one speed. The level is accepted so every algorithm shares a signature.
    Ok(lz4_flex::block::compress(input))
}

#[cfg(feature = "compress-lz4")]
pub(super) fn lz4_decode(payload: &[u8], raw_len: usize) -> Result<Vec<u8>, &'static str> {
    exact(
        lz4_flex::block::decompress(payload, raw_len).map_err(|_| "corrupt lz4 data")?,
        raw_len,
    )
}

#[cfg(feature = "compress-zstd")]
pub(super) fn zstd_encode(input: &[u8], level: Level) -> Result<Vec<u8>, &'static str> {
    let level = match level {
        Level::Fast => 1,
        Level::Balanced => 3,
        Level::Max => 19,
    };
    zstd::bulk::compress(input, level).map_err(|_| "zstd compression failed")
}

#[cfg(feature = "compress-zstd")]
pub(super) fn zstd_decode(payload: &[u8], raw_len: usize) -> Result<Vec<u8>, &'static str> {
    // `bulk::decompress` fails when the output would not fit in `raw_len`.
    exact(
        zstd::bulk::decompress(payload, raw_len).map_err(|_| "corrupt zstd data")?,
        raw_len,
    )
}

#[cfg(feature = "compress-brotli")]
pub(super) fn brotli_encode(input: &[u8], level: Level) -> Result<Vec<u8>, &'static str> {
    let params = brotli::enc::BrotliEncoderParams {
        quality: match level {
            Level::Fast => 1,
            Level::Balanced => 5,
            Level::Max => 11,
        },
        lgwin: 22,
        ..brotli::enc::BrotliEncoderParams::default()
    };
    let mut out = Vec::new();
    let mut reader = input;
    brotli::BrotliCompress(&mut reader, &mut out, &params)
        .map_err(|_| "brotli compression failed")?;
    Ok(out)
}

#[cfg(feature = "compress-brotli")]
pub(super) fn brotli_decode(payload: &[u8], raw_len: usize) -> Result<Vec<u8>, &'static str> {
    use std::io::Read;
    let mut out = Vec::new();
    out.try_reserve(raw_len).map_err(|_| "out of memory")?;
    // One byte past the declared length, so a stream that is too long fails `exact`.
    brotli::Decompressor::new(payload, 4096)
        .take(raw_len as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|_| "corrupt brotli data")?;
    exact(out, raw_len)
}

#[cfg(feature = "compress-deflate")]
pub(super) fn deflate_encode(input: &[u8], level: Level) -> Result<Vec<u8>, &'static str> {
    use std::io::Write;
    let level = match level {
        Level::Fast => flate2::Compression::fast(),
        Level::Balanced => flate2::Compression::default(),
        Level::Max => flate2::Compression::best(),
    };
    let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), level);
    encoder
        .write_all(input)
        .map_err(|_| "deflate compression failed")?;
    encoder.finish().map_err(|_| "deflate compression failed")
}

#[cfg(feature = "compress-deflate")]
pub(super) fn deflate_decode(payload: &[u8], raw_len: usize) -> Result<Vec<u8>, &'static str> {
    use std::io::Read;
    let mut out = Vec::new();
    out.try_reserve(raw_len).map_err(|_| "out of memory")?;
    flate2::read::DeflateDecoder::new(payload)
        .take(raw_len as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|_| "corrupt deflate data")?;
    exact(out, raw_len)
}
