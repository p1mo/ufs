//! Compression used by embedded entries.
//!
//! Every blob starts with a 4-byte magic and a `u32` little-endian uncompressed
//! length, then an algorithm-specific payload. [`decompress`] looks at the magic,
//! so a reader does not need a side channel to know which algorithm wrote the
//! blob. ULZ1 is the zero-dependency default. LZ4, Zstandard, Brotli and raw
//! Deflate are optional and each has its own Cargo feature.

#[cfg_attr(
    not(any(
        feature = "compress-lz4",
        feature = "compress-zstd",
        feature = "compress-brotli",
        feature = "compress-deflate"
    )),
    allow(dead_code, unused_imports)
)]
mod backends;
#[cfg(feature = "compress-ulz1")]
mod ulz1;

/// Largest payload [`decompress`] will allocate, and the largest input
/// [`compress_algorithm`] accepts. ULZ1 stores the length as a `u32`; 64 MiB
/// stays well under that and matches the historical embed limit.
pub const MAX_UNCOMPRESSED: usize = 64 * 1024 * 1024;

/// How hard a compressor searches. ULZ1, Zstandard, Brotli and Deflate honor it.
/// LZ4 has one speed, so the level is ignored there. Every level of one
/// algorithm decodes with the same function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Prefer speed over ratio.
    Fast,
    /// Default effort. `compress = true` selects this.
    Balanced,
    /// Prefer ratio over speed.
    Max,
}

impl Level {
    /// How far ULZ1 walks a hash chain. Other codecs ignore `Level` or map it themselves.
    #[cfg(feature = "compress-ulz1")]
    pub(super) fn chain_limit(self) -> usize {
        match self {
            Level::Fast => 1,
            Level::Balanced => 32,
            Level::Max => 256,
        }
    }
}

/// Which codec produced a blob. The magic bytes are part of the on-disk format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Algorithm {
    /// Built-in LZ77. Feature `compress-ulz1` / `compression-ulz1`.
    Ulz1,
    /// LZ4 block. Feature `compress-lz4` / `compression-lz4`.
    Lz4,
    /// Zstandard. Feature `compress-zstd` / `compression-zstd`.
    Zstd,
    /// Brotli. Feature `compress-brotli` / `compression-brotli`.
    Brotli,
    /// Raw Deflate (no gzip wrapper). Feature `compress-deflate` / `compression-deflate`.
    Deflate,
}

impl Algorithm {
    /// Every algorithm this crate knows how to name, compiled in or not.
    pub const ALL: [Algorithm; 5] = [
        Algorithm::Ulz1,
        Algorithm::Lz4,
        Algorithm::Zstd,
        Algorithm::Brotli,
        Algorithm::Deflate,
    ];

    /// Short name accepted by `algorithm = ...` (`ulz1`, `lz4`, `zstd`, `brotli`, `deflate`).
    pub fn name(self) -> &'static str {
        match self {
            Algorithm::Ulz1 => "ulz1",
            Algorithm::Lz4 => "lz4",
            Algorithm::Zstd => "zstd",
            Algorithm::Brotli => "brotli",
            Algorithm::Deflate => "deflate",
        }
    }

    /// Cargo feature of the `ufs` crate that compiles this algorithm in.
    pub fn feature(self) -> &'static str {
        match self {
            Algorithm::Ulz1 => "compression-ulz1",
            Algorithm::Lz4 => "compression-lz4",
            Algorithm::Zstd => "compression-zstd",
            Algorithm::Brotli => "compression-brotli",
            Algorithm::Deflate => "compression-deflate",
        }
    }

    /// Four-byte magic at the start of a blob.
    pub fn magic(self) -> &'static [u8; 4] {
        match self {
            Algorithm::Ulz1 => b"ULZ1",
            Algorithm::Lz4 => b"ULZ4",
            Algorithm::Zstd => b"ULZS",
            Algorithm::Brotli => b"ULZB",
            Algorithm::Deflate => b"ULZD",
        }
    }

    /// Parse a name. Case-insensitive. Unknown names are `None`.
    pub fn from_name(name: &str) -> Option<Algorithm> {
        Algorithm::ALL
            .into_iter()
            .find(|algorithm| algorithm.name().eq_ignore_ascii_case(name))
    }

    /// The algorithm of a blob, or `None` when the magic is not one of ours.
    pub fn of_blob(bytes: &[u8]) -> Option<Algorithm> {
        let magic: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
        Algorithm::ALL
            .into_iter()
            .find(|algorithm| algorithm.magic() == &magic)
    }

    /// `true` when this build can encode and decode `self`.
    pub fn is_enabled(self) -> bool {
        match self {
            Algorithm::Ulz1 => cfg!(feature = "compress-ulz1"),
            Algorithm::Lz4 => cfg!(feature = "compress-lz4"),
            Algorithm::Zstd => cfg!(feature = "compress-zstd"),
            Algorithm::Brotli => cfg!(feature = "compress-brotli"),
            Algorithm::Deflate => cfg!(feature = "compress-deflate"),
        }
    }
}

/// Compress `input` with ULZ1 at [`Level::Balanced`].
///
/// Requires the `compress-ulz1` feature. Returns an error when `input` is
/// larger than [`MAX_UNCOMPRESSED`].
#[cfg(feature = "compress-ulz1")]
pub fn compress(input: &[u8]) -> Result<Vec<u8>, &'static str> {
    ulz1::compress(input)
}

/// Compress `input` with ULZ1 at `level`.
#[cfg(feature = "compress-ulz1")]
pub fn compress_with(input: &[u8], level: Level) -> Result<Vec<u8>, &'static str> {
    ulz1::compress_with(input, level)
}

/// Compress each buffer with ULZ1 at `level`, preserving order.
#[cfg(feature = "compress-ulz1")]
pub fn compress_many(inputs: &[&[u8]], level: Level) -> Result<Vec<Vec<u8>>, &'static str> {
    ulz1::compress_many(inputs, level)
}

/// Compress `input` with `algorithm` at `level`.
///
/// The result is a self-delimiting blob: magic, declared length, payload.
/// An algorithm that was not compiled in is an error, not a panic.
pub fn compress_algorithm(
    input: &[u8],
    algorithm: Algorithm,
    level: Level,
) -> Result<Vec<u8>, &'static str> {
    if input.len() > MAX_UNCOMPRESSED {
        return Err("input exceeds compression limit");
    }
    if !algorithm.is_enabled() {
        return Err("compression algorithm not compiled in");
    }
    let payload = encode_payload(input, algorithm, level)?;
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(algorithm.magic());
    let len = u32::try_from(input.len()).map_err(|_| "input exceeds compression limit")?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Like [`compress_many`], for any [`Algorithm`].
pub fn compress_many_with(
    inputs: &[&[u8]],
    algorithm: Algorithm,
    level: Level,
) -> Result<Vec<Vec<u8>>, &'static str> {
    let n = inputs.len();
    if n == 0 {
        return Ok(Vec::new());
    }
    if n == 1 {
        return Ok(vec![compress_algorithm(inputs[0], algorithm, level)?]);
    }
    let workers = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .clamp(1, n);
    let chunk = n.div_ceil(workers);
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for start in (0..n).step_by(chunk) {
            let end = (start + chunk).min(n);
            let part = &inputs[start..end];
            handles.push(scope.spawn(move || {
                part.iter()
                    .map(|bytes| compress_algorithm(bytes, algorithm, level))
                    .collect::<Result<Vec<_>, _>>()
            }));
        }
        let mut out = Vec::with_capacity(n);
        for handle in handles {
            out.extend(handle.join().map_err(|_| "compressor thread panicked")??);
        }
        Ok(out)
    })
}

fn encode_payload(
    input: &[u8],
    algorithm: Algorithm,
    level: Level,
) -> Result<Vec<u8>, &'static str> {
    match algorithm {
        Algorithm::Ulz1 => {
            #[cfg(feature = "compress-ulz1")]
            {
                let blob = ulz1::compress_with(input, level)?;
                // `compress_with` already wrote the header. Keep only the tokens.
                Ok(blob.get(8..).unwrap_or_default().to_vec())
            }
            #[cfg(not(feature = "compress-ulz1"))]
            {
                let _ = (input, level);
                Err("compression algorithm not compiled in")
            }
        }
        Algorithm::Lz4 => {
            #[cfg(feature = "compress-lz4")]
            {
                backends::lz4_encode(input, level)
            }
            #[cfg(not(feature = "compress-lz4"))]
            {
                let _ = (input, level);
                Err("compression algorithm not compiled in")
            }
        }
        Algorithm::Zstd => {
            #[cfg(feature = "compress-zstd")]
            {
                backends::zstd_encode(input, level)
            }
            #[cfg(not(feature = "compress-zstd"))]
            {
                let _ = (input, level);
                Err("compression algorithm not compiled in")
            }
        }
        Algorithm::Brotli => {
            #[cfg(feature = "compress-brotli")]
            {
                backends::brotli_encode(input, level)
            }
            #[cfg(not(feature = "compress-brotli"))]
            {
                let _ = (input, level);
                Err("compression algorithm not compiled in")
            }
        }
        Algorithm::Deflate => {
            #[cfg(feature = "compress-deflate")]
            {
                backends::deflate_encode(input, level)
            }
            #[cfg(not(feature = "compress-deflate"))]
            {
                let _ = (input, level);
                Err("compression algorithm not compiled in")
            }
        }
    }
}

/// Decode a blob written by [`compress_algorithm`] (or the ULZ1 helpers).
///
/// Refuses to allocate more than [`MAX_UNCOMPRESSED`] bytes. A truncated or
/// inconsistent stream is an error, never a panic. A known magic whose
/// algorithm was not compiled in is also an error.
pub fn decompress(input: &[u8]) -> Result<Vec<u8>, &'static str> {
    decode(input, None)
}

/// Like [`decompress`], but refuses a blob whose header declares more than
/// `max_output` bytes, before allocating the payload.
pub fn decompress_with_limit(input: &[u8], max_output: usize) -> Result<Vec<u8>, &'static str> {
    decode(input, Some(max_output))
}

fn decode(input: &[u8], max_output: Option<usize>) -> Result<Vec<u8>, &'static str> {
    let raw_len = payload_len(input)?;
    if let Some(max_output) = max_output
        && raw_len > max_output
    {
        return Err("declared size exceeds the output limit");
    }
    let algorithm = Algorithm::of_blob(input).ok_or("not a compressed blob")?;
    if !algorithm.is_enabled() {
        return Err("compression algorithm not compiled in");
    }
    let payload = input.get(8..).ok_or("truncated header")?;
    let out = decode_payload(algorithm, payload, raw_len)?;
    if out.len() != raw_len {
        return Err("length mismatch");
    }
    Ok(out)
}

fn decode_payload(
    algorithm: Algorithm,
    payload: &[u8],
    raw_len: usize,
) -> Result<Vec<u8>, &'static str> {
    match algorithm {
        Algorithm::Ulz1 => {
            #[cfg(feature = "compress-ulz1")]
            {
                // Rebuild the header the ULZ1 decoder expects and let it check
                // that it consumed every token.
                let mut blob = Vec::with_capacity(8 + payload.len());
                blob.extend_from_slice(Algorithm::Ulz1.magic());
                blob.extend_from_slice(&(raw_len as u32).to_le_bytes());
                blob.extend_from_slice(payload);
                ulz1::decompress(&blob)
            }
            #[cfg(not(feature = "compress-ulz1"))]
            {
                let _ = (payload, raw_len);
                Err("compression algorithm not compiled in")
            }
        }
        Algorithm::Lz4 => {
            #[cfg(feature = "compress-lz4")]
            {
                backends::lz4_decode(payload, raw_len)
            }
            #[cfg(not(feature = "compress-lz4"))]
            {
                let _ = (payload, raw_len);
                Err("compression algorithm not compiled in")
            }
        }
        Algorithm::Zstd => {
            #[cfg(feature = "compress-zstd")]
            {
                backends::zstd_decode(payload, raw_len)
            }
            #[cfg(not(feature = "compress-zstd"))]
            {
                let _ = (payload, raw_len);
                Err("compression algorithm not compiled in")
            }
        }
        Algorithm::Brotli => {
            #[cfg(feature = "compress-brotli")]
            {
                backends::brotli_decode(payload, raw_len)
            }
            #[cfg(not(feature = "compress-brotli"))]
            {
                let _ = (payload, raw_len);
                Err("compression algorithm not compiled in")
            }
        }
        Algorithm::Deflate => {
            #[cfg(feature = "compress-deflate")]
            {
                backends::deflate_decode(payload, raw_len)
            }
            #[cfg(not(feature = "compress-deflate"))]
            {
                let _ = (payload, raw_len);
                Err("compression algorithm not compiled in")
            }
        }
    }
}

/// Declared uncompressed length, without allocating the payload.
///
/// Works for every known magic, whether or not that algorithm is compiled in.
pub fn payload_len(input: &[u8]) -> Result<usize, &'static str> {
    if input.len() < 8 || Algorithm::of_blob(input).is_none() {
        return Err("not a compressed blob");
    }
    let len_bytes: [u8; 4] = input
        .get(4..8)
        .ok_or("truncated header")?
        .try_into()
        .map_err(|_| "truncated header")?;
    let raw_len = u32::from_le_bytes(len_bytes) as usize;
    if raw_len > MAX_UNCOMPRESSED {
        return Err("uncompressed size exceeds limit");
    }
    Ok(raw_len)
}

/// `true` when compressing `bytes` (named `name`) is unlikely to shrink them.
///
/// The check looks at the extension and at a handful of magic numbers for
/// images, audio, video and archives. It is a heuristic for `bind_dir!`: a
/// false positive stores the file uncompressed, which is always safe.
pub fn looks_incompressible(name: &str, bytes: &[u8]) -> bool {
    let file = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let lower = file.to_ascii_lowercase();
    const EXTENSIONS: &[&str] = &[
        ".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif", ".mp4", ".m4v", ".mov", ".webm", ".mkv",
        ".avi", ".zip", ".gz", ".tgz", ".xz", ".txz", ".bz2", ".tbz2", ".zst", ".tzst", ".7z",
        ".rar", ".ogg", ".opus", ".woff", ".woff2", ".mp3", ".flac", ".docx", ".xlsx", ".pptx",
        ".pdf", ".jar", ".apk", ".wasm",
    ];
    if EXTENSIONS.iter().any(|ext| lower.ends_with(ext)) {
        return true;
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || bytes.starts_with(b"OggS")
        || bytes.starts_with(b"wOFF")
        || bytes.starts_with(b"ID3")
        || bytes.starts_with(b"PK\x03\x04")
        || bytes.starts_with(b"PK\x05\x06")
        || bytes.starts_with(&[0x1F, 0x8B])
        || bytes.starts_with(b"BZh")
        || bytes.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0x00])
        || bytes.starts_with(&[0x28, 0xB5, 0x2F, 0xFD])
        || bytes.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C])
        || bytes.starts_with(b"Rar!\x1a\x07")
        || bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3])
    {
        return true;
    }
    bytes.len() >= 12 && &bytes[4..8] == b"ftyp"
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    #[test]
    fn names_and_magics_round_trip() {
        for algorithm in Algorithm::ALL {
            assert_eq!(Algorithm::from_name(algorithm.name()), Some(algorithm));
            assert_eq!(
                Algorithm::from_name(&algorithm.name().to_ascii_uppercase()),
                Some(algorithm)
            );
            let mut header = algorithm.magic().to_vec();
            header.extend_from_slice(&0u32.to_le_bytes());
            assert_eq!(Algorithm::of_blob(&header), Some(algorithm));
            assert_eq!(payload_len(&header).unwrap(), 0);
        }
        assert!(Algorithm::from_name("lzma").is_none());
        assert!(Algorithm::of_blob(b"nope").is_none());
        assert!(payload_len(b"ULZ1").is_err());
    }

    #[test]
    fn every_enabled_algorithm_round_trips_and_rejects_a_lie() {
        let inputs: [&[u8]; 6] = [
            b"",
            b"a",
            b"hello hello hello hello",
            &[b'a'; 200],
            b"The quick brown fox jumps over the lazy dog. The quick brown fox.",
            &[0, 1, 2, 3, 255, 254, 7, 8, 9, 10, 11, 12, 13],
        ];
        for algorithm in Algorithm::ALL {
            if !algorithm.is_enabled() {
                let err = compress_algorithm(b"abc", algorithm, Level::Fast).unwrap_err();
                assert_eq!(err, "compression algorithm not compiled in");
                continue;
            }
            for input in inputs {
                for level in [Level::Fast, Level::Balanced, Level::Max] {
                    let blob = compress_algorithm(input, algorithm, level).unwrap();
                    assert_eq!(Algorithm::of_blob(&blob), Some(algorithm));
                    assert_eq!(payload_len(&blob).unwrap(), input.len());
                    assert_eq!(decompress(&blob).unwrap(), input);
                    assert_eq!(decompress_with_limit(&blob, input.len()).unwrap(), input);
                    if !input.is_empty() {
                        assert!(decompress_with_limit(&blob, input.len() - 1).is_err());
                    }
                }
            }
            let blob = compress_algorithm(b"abcdef", algorithm, Level::Balanced).unwrap();
            for lie in [0u32, 5, 7, 1_000_000] {
                let mut forged = blob.clone();
                forged[4..8].copy_from_slice(&lie.to_le_bytes());
                assert!(
                    decompress(&forged).is_err(),
                    "{algorithm:?} accepted declared length {lie}"
                );
            }
            assert!(decompress(&blob[..blob.len().saturating_sub(1)]).is_err());
        }
    }

    #[test]
    fn garbage_with_a_valid_header_does_not_panic() {
        for algorithm in Algorithm::ALL {
            if !algorithm.is_enabled() {
                continue;
            }
            let mut blob = algorithm.magic().to_vec();
            blob.extend_from_slice(&32u32.to_le_bytes());
            blob.extend_from_slice(&[0xA5; 40]);
            let _ = decompress(&blob);
            if let Ok(out) = decompress_with_limit(&blob, 16) {
                assert!(out.len() <= 16);
            }
        }
    }

    #[test]
    fn incompressible_heuristics() {
        assert!(looks_incompressible("a/photo.PNG", b"not really"));
        assert!(looks_incompressible("notes.txt", b"\x89PNG\r\n\x1a\nrest"));
        assert!(!looks_incompressible("notes.txt", b"hello"));
        assert!(looks_incompressible("clip.MP3", b"no id3"));
        assert!(looks_incompressible("x.bin", &[0xFF, 0xD8, 0xFF, 0x00]));
    }

    #[cfg(feature = "compress-ulz1")]
    #[test]
    fn ulz1_helpers_match_the_dispatcher() {
        let raw = b"abcabcabcabcabcabc----zzzzzzzz";
        let via_helper = compress_with(raw, Level::Max).unwrap();
        let via_dispatch = compress_algorithm(raw, Algorithm::Ulz1, Level::Max).unwrap();
        assert_eq!(via_helper, via_dispatch);
        assert_eq!(decompress(&via_helper).unwrap(), raw);
    }
}
