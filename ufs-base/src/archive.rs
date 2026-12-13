//! Read zip, tar, tar.gz, tar.xz, tar.bz2, tar.zst, and 7z archives through
//! hivepack, plus the opt-in formats in `engine`.
//!
//! Members are materialized only after their declared size is checked.
//! Member paths are normalized to `/` separators. Paths that escape the
//! archive (`..`, NUL, a Windows drive prefix such as `C:`) are rejected; a
//! leading `/` is stripped, like GNU tar does. Symlinks and other non-regular
//! tar entries are skipped, not followed.
//!
//! # Format detection
//!
//! zip and 7z are recognised by their magic bytes. A bare gzip or xz stream is
//! only treated as an archive when the first decoded block is a tar header, so
//! an ordinary `notes.txt.gz` is a plain file and not an error. A file name that
//! says `.tar.gz`, `.tgz`, `.tar.xz` or `.txz` is trusted as written.

#[cfg(any(
    feature = "zip",
    feature = "tar",
    feature = "sevenz",
    feature = "cpio",
    feature = "iso",
    feature = "xar",
    feature = "udf",
    feature = "rar"
))]
mod engine;

/// Default for [`Limits::max_member`]: largest single member this crate will allocate.
pub const MAX_MEMBER: u64 = 64 * 1024 * 1024;
/// Default for [`Limits::max_total`]: largest total uncompressed payload of one expand.
pub const MAX_TOTAL: u64 = 256 * 1024 * 1024;
/// Default for [`Limits::max_files`]: most members one expand will return.
pub const MAX_FILES: usize = 100_000;
/// Default depth of [`Nesting`]: nested archives opened while expanding.
pub const MAX_NEST: u32 = 8;
/// Hard ceiling for [`Nesting::Unlimited`]. Every level costs recursion, and a chain of tiny
/// archives fits easily under the size limits, so even "unlimited" stops here: archives deeper
/// than this stay ordinary files.
pub const ABSOLUTE_MAX_NESTING: u32 = 128;

/// How many levels of archives inside archives are opened.
///
/// The root archive is always read when its format is enabled; this only controls the archives
/// found *inside* it. An archive beyond the allowed depth is returned as an ordinary file. The
/// size and count limits of [`Limits`] apply at every setting.
///
/// The `Option<usize>` conversion follows this table:
///
/// | `Option<usize>` | `Nesting` | Behavior |
/// |---|---|---|
/// | `None` | `Off` | no nested archive is opened |
/// | `Some(0)` | `Unlimited` | opened up to [`ABSOLUTE_MAX_NESTING`] levels |
/// | `Some(n)` | `Depth(n)` | opened up to `n` levels |
///
/// ```
/// use ufs_base::archive::Nesting;
/// assert_eq!(Nesting::from(None), Nesting::Off);
/// assert_eq!(Nesting::from(Some(0)), Nesting::Unlimited);
/// assert_eq!(Nesting::from(Some(3)), Nesting::Depth(3));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Nesting {
    /// Open the root archive only.
    Off,
    /// Open nested archives up to this many levels below the root.
    Depth(u32),
    /// Open nested archives up to [`ABSOLUTE_MAX_NESTING`] levels.
    Unlimited,
}

impl Nesting {
    /// May an archive found `depth` levels below the root (the root's own members are at depth
    /// 0) be opened?
    pub fn allows(self, depth: u32) -> bool {
        match self {
            Nesting::Off => false,
            Nesting::Depth(levels) => depth < levels.min(ABSOLUTE_MAX_NESTING),
            Nesting::Unlimited => depth < ABSOLUTE_MAX_NESTING,
        }
    }
}

impl From<Option<usize>> for Nesting {
    fn from(setting: Option<usize>) -> Self {
        match setting {
            None => Nesting::Off,
            Some(0) => Nesting::Unlimited,
            Some(levels) => Nesting::Depth(u32::try_from(levels).unwrap_or(u32::MAX)),
        }
    }
}

/// Safety limits applied while expanding an archive.
///
/// `Limits::default()` is what [`expand`] uses. Change fields on a default
/// value to tighten or relax them; the struct is `non_exhaustive`, so new
/// limits can be added later without breaking callers.
///
/// ```
/// let mut limits = ufs_base::archive::Limits::default();
/// limits.max_files = 1_000;
/// limits.max_total = 16 * 1024 * 1024;
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Limits {
    /// Largest archive file accepted, in bytes as stored (compressed).
    pub max_compressed: u64,
    /// Largest single decoded member, in bytes.
    pub max_member: u64,
    /// Largest sum of all decoded members of one [`expand_with`] call, in bytes.
    pub max_total: u64,
    /// Most members one call returns.
    pub max_files: usize,
    /// How many levels of archives inside archives are opened, see [`Nesting`].
    pub nesting: Nesting,
    /// Largest dictionary or model memory, in bytes, a 7z decoder may allocate.
    /// A 7z header can ask for gigabytes however small the file is.
    pub max_decoder_memory: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_compressed: MAX_MEMBER,
            max_member: MAX_MEMBER,
            max_total: MAX_TOTAL,
            max_files: MAX_FILES,
            nesting: Nesting::Depth(MAX_NEST),
            max_decoder_memory: MAX_TOTAL,
        }
    }
}

/// Why an archive could not be expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ArchiveError {
    /// Not an archive this build can read.
    Unsupported,
    /// A member path escapes the archive or is otherwise unsafe.
    UnsafePath(String),
    /// A size limit was exceeded. `what` names the measured quantity.
    TooLarge {
        /// What was measured, e.g. `"archive member"`.
        what: &'static str,
        /// The limit in bytes.
        limit: u64,
    },
    /// More members than [`Limits::max_files`].
    TooMany {
        /// The limit.
        limit: usize,
    },
    /// The archive is damaged or the decoder rejected it.
    Corrupt(String),
    /// The format is recognised but support for it was not compiled in.
    FeatureDisabled {
        /// Format name, e.g. `"zip"`.
        format: &'static str,
    },
}

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => f.write_str("not a supported archive"),
            Self::UnsafePath(reason) | Self::Corrupt(reason) => f.write_str(reason),
            Self::TooLarge { what, limit } => write!(f, "{what} exceeds the {limit} byte limit"),
            Self::TooMany { limit } => write!(f, "archive has more than {limit} files"),
            Self::FeatureDisabled { format } => {
                write!(
                    f,
                    "{format} archive support is not compiled in (feature disabled)"
                )
            }
        }
    }
}

impl std::error::Error for ArchiveError {}

/// One regular file pulled out of an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// Path relative to the archive that was passed to [`expand`], using `/`.
    pub path: String,
    /// Decoded file contents.
    pub bytes: Vec<u8>,
}

/// `true` when the file name uses a supported archive extension and support for
/// that format is compiled in.
pub fn is_archive_name(name: &str) -> bool {
    kind_from_hint(name).is_some_and(Kind::enabled)
}

/// The name of the archive format `bytes` (with the file name `hint`) would be expanded as,
/// for example `"zip"`, `"tar"`, `"tar.gz"`, `"7z"`, `"cpio"` or `"rar"`. `None` when it
/// is not an archive, or its format is not compiled in.
pub fn format_name(bytes: &[u8], hint: &str) -> Option<&'static str> {
    detect(bytes, hint)
        .ok()
        .filter(|kind| kind.enabled())
        .map(|kind| kind.format().name)
}

/// How many leading bytes of a file [`is_archive_bytes`] needs to decide
/// reliably, including the first decoded block of a gzip or xz stream.
pub const SNIFF_LEN: usize = 64 * 1024;

/// `true` when `prefix` starts a gzip, xz, bzip2 or zstd stream, so that deciding whether it
/// holds a tar archive needs up to [`SNIFF_LEN`] bytes instead of a few.
pub fn is_compressed_stream(prefix: &[u8]) -> bool {
    prefix.starts_with(&GZ_MAGIC)
        || prefix.starts_with(&XZ_MAGIC)
        || prefix.starts_with(&BZ2_MAGIC)
        || prefix.starts_with(&ZSTD_MAGIC)
}

/// `true` when `bytes` starts with a zip or 7z signature, a tar header, or a
/// gzip / xz stream whose first decoded block is a tar header.
///
/// Any zip-based container (`.docx`, `.jar`, `.apk`, ...) counts as a zip.
/// A format whose Cargo feature is off never counts.
pub fn is_archive_bytes(bytes: &[u8]) -> bool {
    detect(bytes, "").is_ok_and(Kind::enabled)
}

/// Expand `bytes` into regular files with the default [`Limits`].
///
/// Nested archives are expanded too, up to [`MAX_NEST`] levels (see [`Nesting`]). When
/// `archive_entry` is set, each nested archive is also returned as its own node
/// (the bytes of that archive) in addition to its children. The top-level
/// archive is not included; the caller already has it.
///
/// The error is the [`ArchiveError`] message. Use [`expand_with`] to get the
/// structured error or to change the limits.
pub fn expand(bytes: &[u8], hint: &str, archive_entry: bool) -> Result<Vec<Node>, String> {
    expand_with(bytes, hint, archive_entry, &Limits::default()).map_err(|err| err.to_string())
}

/// Like [`expand`], with explicit [`Limits`] and a structured error.
pub fn expand_with(
    bytes: &[u8],
    hint: &str,
    archive_entry: bool,
    limits: &Limits,
) -> Result<Vec<Node>, ArchiveError> {
    #[cfg(any(
        feature = "zip",
        feature = "tar",
        feature = "sevenz",
        feature = "cpio",
        feature = "iso",
        feature = "xar",
        feature = "udf",
        feature = "rar"
    ))]
    {
        let mut out = Vec::new();
        let mut ctx = engine::Ctx { limits, total: 0 };
        engine::expand_into(bytes, hint, "", archive_entry, 0, &mut ctx, &mut out)?;
        Ok(out)
    }
    #[cfg(not(any(
        feature = "zip",
        feature = "tar",
        feature = "sevenz",
        feature = "cpio",
        feature = "iso",
        feature = "xar",
        feature = "udf",
        feature = "rar"
    )))]
    {
        let _ = (archive_entry, limits);
        Err(match detect(bytes, hint) {
            Ok(kind) => kind.disabled(),
            Err(err) => err,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Zip,
    Tar,
    TarGz,
    TarXz,
    TarBz2,
    TarZst,
    SevenZ,
    Cpio,
    Iso,
    Xar,
    Udf,
    Rar,
}

/// How a magic number decides the format.
#[derive(Clone, Copy)]
enum Sniff {
    /// The magic number alone says it is this format.
    Magic,
    /// A compression stream: it is this format only when a tar header follows, so an ordinary
    /// `notes.txt.gz` stays a plain file.
    TarInside,
}

/// One row per format: everything that used to be spread over `is_archive_name`, `detect` and
/// the error names.
struct Format {
    kind: Kind,
    /// Name used in errors.
    name: &'static str,
    /// File name endings, lower case.
    extensions: &'static [&'static str],
    /// Leading bytes. Empty for tar, which is recognised by its header block.
    magic: &'static [&'static [u8]],
    sniff: Sniff,
    /// Is the Cargo feature for this format on?
    enabled: bool,
}

const XZ_MAGIC: [u8; 6] = [0xFD, b'7', b'z', b'X', b'Z', 0x00];
const GZ_MAGIC: [u8; 2] = [0x1F, 0x8B];
const BZ2_MAGIC: [u8; 3] = *b"BZh";
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// Order matters: `detect` takes the first row whose magic number matches.
const FORMATS: [Format; 12] = [
    Format {
        kind: Kind::Zip,
        name: "zip",
        extensions: &[".zip"],
        magic: &[b"PK\x03\x04", b"PK\x05\x06", b"PK\x07\x08"],
        sniff: Sniff::Magic,
        enabled: cfg!(feature = "zip"),
    },
    Format {
        kind: Kind::SevenZ,
        name: "7z",
        extensions: &[".7z"],
        magic: &[&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]],
        sniff: Sniff::Magic,
        enabled: cfg!(feature = "sevenz"),
    },
    Format {
        kind: Kind::TarXz,
        name: "tar.xz",
        extensions: &[".tar.xz", ".txz"],
        magic: &[&XZ_MAGIC],
        sniff: Sniff::TarInside,
        enabled: cfg!(feature = "tar"),
    },
    Format {
        kind: Kind::TarGz,
        name: "tar.gz",
        extensions: &[".tar.gz", ".tgz"],
        magic: &[&GZ_MAGIC],
        sniff: Sniff::TarInside,
        enabled: cfg!(feature = "tar"),
    },
    Format {
        kind: Kind::TarBz2,
        name: "tar.bz2",
        extensions: &[".tar.bz2", ".tbz2", ".tbz"],
        magic: &[&BZ2_MAGIC],
        sniff: Sniff::TarInside,
        enabled: cfg!(feature = "tar-bz2"),
    },
    Format {
        kind: Kind::TarZst,
        name: "tar.zst",
        extensions: &[".tar.zst", ".tzst"],
        magic: &[&ZSTD_MAGIC],
        sniff: Sniff::TarInside,
        enabled: cfg!(feature = "tar-zst"),
    },
    Format {
        kind: Kind::Tar,
        name: "tar",
        extensions: &[".tar"],
        magic: &[],
        sniff: Sniff::Magic,
        enabled: cfg!(feature = "tar"),
    },
    Format {
        kind: Kind::Cpio,
        name: "cpio",
        extensions: &[".cpio"],
        // newc / odc / binary-portable. Binary-endian cpio is recognised by name only.
        magic: &[b"070701", b"070702", b"070707"],
        sniff: Sniff::Magic,
        enabled: cfg!(feature = "cpio"),
    },
    Format {
        kind: Kind::Xar,
        name: "xar",
        extensions: &[".xar", ".pkg"],
        magic: &[b"xar!"],
        sniff: Sniff::Magic,
        enabled: cfg!(feature = "xar"),
    },
    Format {
        kind: Kind::Rar,
        name: "rar",
        extensions: &[".rar"],
        magic: &[b"Rar!\x1a\x07\x00", b"Rar!\x1a\x07\x01\x00"],
        sniff: Sniff::Magic,
        enabled: cfg!(feature = "rar"),
    },
    Format {
        kind: Kind::Iso,
        name: "iso",
        // The ISO signature sits at byte 32 769, past a cheap prefix sniff.
        extensions: &[".iso"],
        magic: &[],
        sniff: Sniff::Magic,
        enabled: cfg!(feature = "iso"),
    },
    Format {
        kind: Kind::Udf,
        name: "udf",
        extensions: &[".udf"],
        magic: &[],
        sniff: Sniff::Magic,
        enabled: cfg!(feature = "udf"),
    },
];

impl Kind {
    fn format(self) -> &'static Format {
        FORMATS
            .iter()
            .find(|format| format.kind == self)
            .expect("every Kind has a row in FORMATS")
    }

    /// `true` when the Cargo feature for this format is on.
    fn enabled(self) -> bool {
        self.format().enabled
    }

    #[cfg(not(all(
        feature = "zip",
        feature = "tar",
        feature = "sevenz",
        feature = "tar-bz2",
        feature = "tar-zst",
        feature = "cpio",
        feature = "iso",
        feature = "xar",
        feature = "udf",
        feature = "rar"
    )))]
    fn disabled(self) -> ArchiveError {
        ArchiveError::FeatureDisabled {
            format: self.format().name,
        }
    }
}

/// The format a file name claims, regardless of which features are on.
fn kind_from_hint(hint: &str) -> Option<Kind> {
    let hint = hint.to_ascii_lowercase();
    FORMATS
        .iter()
        .find(|format| format.extensions.iter().any(|ext| hint.ends_with(ext)))
        .map(|format| format.kind)
}

fn detect(bytes: &[u8], hint: &str) -> Result<Kind, ArchiveError> {
    for format in &FORMATS {
        if !format.magic.iter().any(|magic| bytes.starts_with(magic)) {
            continue;
        }
        match format.sniff {
            Sniff::Magic => return Ok(format.kind),
            Sniff::TarInside if holds_tar(format.kind, bytes) => return Ok(format.kind),
            Sniff::TarInside => {}
        }
    }
    if looks_like_tar_block(bytes) {
        return Ok(Kind::Tar);
    }
    kind_from_hint(hint).ok_or(ArchiveError::Unsupported)
}

/// Does the first decoded block of this compression stream look like a tar header? Without the
/// matching Cargo feature there is no decoder, so no.
fn holds_tar(kind: Kind, bytes: &[u8]) -> bool {
    match kind {
        #[cfg(feature = "tar")]
        Kind::TarGz => looks_like_tar_block(&engine::gz_prefix(bytes)),
        #[cfg(feature = "tar")]
        Kind::TarXz => looks_like_tar_block(&engine::xz_prefix(bytes)),
        #[cfg(feature = "tar-bz2")]
        Kind::TarBz2 => looks_like_tar_block(&engine::bz2_prefix(bytes)),
        #[cfg(feature = "tar-zst")]
        Kind::TarZst => looks_like_tar_block(&engine::zst_prefix(bytes)),
        _ => {
            let _ = bytes;
            false
        }
    }
}

/// Size of one tar header block.
const TAR_BLOCK: usize = 512;

/// `true` when `block` starts with a tar header: the `ustar` magic, or a valid
/// header checksum for old v7-style archives.
fn looks_like_tar_block(block: &[u8]) -> bool {
    if block.len() >= 262 && &block[257..262] == b"ustar" {
        return true;
    }
    if block.len() < TAR_BLOCK {
        return false;
    }
    let field = &block[148..156];
    let digits: Vec<u8> = field
        .iter()
        .copied()
        .skip_while(|byte| *byte == b' ')
        .take_while(|byte| (b'0'..=b'7').contains(byte))
        .collect();
    if digits.is_empty() {
        return false;
    }
    let Ok(text) = std::str::from_utf8(&digits) else {
        return false;
    };
    let Ok(stored) = u32::from_str_radix(text, 8) else {
        return false;
    };
    let sum: u32 = block[..TAR_BLOCK]
        .iter()
        .enumerate()
        .map(|(index, byte)| {
            if (148..156).contains(&index) {
                u32::from(b' ')
            } else {
                u32::from(*byte)
            }
        })
        .sum();
    sum == stored
}

#[cfg(all(
    test,
    feature = "zip",
    feature = "tar",
    feature = "sevenz",
    feature = "tar-bz2",
    feature = "tar-zst"
))]
mod tests {
    use super::engine::{Limited, sanitize};
    use super::*;
    use std::io::{self, Cursor, Read, Write};

    fn zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            for (name, data) in files {
                writer
                    .start_file(
                        *name,
                        zip::write::SimpleFileOptions::default()
                            .compression_method(zip::CompressionMethod::Deflated),
                    )
                    .unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    fn tar_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (name, data) in files {
            let mut header = tar::Header::new_gnu();
            header.set_path(*name).unwrap();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append(&header, *data).unwrap();
        }
        builder.into_inner().unwrap()
    }

    #[test]
    fn reads_zip_tar_tgz_txz() {
        let files = [("dir/hello.txt", &b"hello"[..]), ("solo.txt", &b"solo"[..])];
        for (label, bytes) in [
            ("pack.zip", zip_bytes(&files)),
            ("pack.tar", tar_bytes(&files)),
            ("pack.tgz", gzip(&tar_bytes(&files))),
            ("pack.txz", xz(&tar_bytes(&files))),
        ] {
            let nodes = expand(&bytes, label, false).unwrap();
            assert_eq!(nodes.len(), 2, "{label}");
            let hello = nodes.iter().find(|n| n.path == "dir/hello.txt").unwrap();
            assert_eq!(hello.bytes, b"hello");
        }
    }

    #[test]
    fn reads_7z() {
        let dir = std::env::temp_dir().join(format!("ufs-7z-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("hello.txt"), b"hello-7z").unwrap();
        let archive = dir.join("pack.7z");
        let mut writer = sevenz_rust2::ArchiveWriter::create(&archive).unwrap();
        writer.push_source_path(&src, |_| true).unwrap();
        writer.finish().unwrap();
        let bytes = std::fs::read(&archive).unwrap();
        let nodes = expand(&bytes, "pack.7z", false).unwrap();
        assert!(
            nodes.iter().any(|n| n.bytes == b"hello-7z"),
            "{:?}",
            nodes.iter().map(|n| &n.path).collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Property tests: whatever the bytes, `expand` returns instead of panicking and
    /// everything it returns respects the limits and the path rules.
    mod properties {
        use super::*;
        use proptest::prelude::*;
        use std::sync::OnceLock;

        fn small_limits() -> Limits {
            limits(|l| {
                l.max_compressed = 1 << 20;
                l.max_member = 128 * 1024;
                l.max_total = 256 * 1024;
                l.max_files = 64;
                l.nesting = Nesting::Depth(2);
                l.max_decoder_memory = 16 * 1024 * 1024;
            })
        }

        fn sevenz_sample() -> Vec<u8> {
            let mut writer = sevenz_rust2::ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
            for (name, data) in [("a.txt", &b"alpha"[..]), ("dir/b.txt", &b"bravo bravo"[..])] {
                writer
                    .push_archive_entry(sevenz_rust2::ArchiveEntry::new_file(name), Some(data))
                    .unwrap();
            }
            writer.finish().unwrap().into_inner()
        }

        /// One valid archive per format, with the hint that names it.
        fn samples() -> &'static [(Vec<u8>, &'static str)] {
            static SAMPLES: OnceLock<Vec<(Vec<u8>, &'static str)>> = OnceLock::new();
            SAMPLES.get_or_init(|| {
                let files = [("a.txt", &b"alpha"[..]), ("dir/b.txt", &b"bravo bravo"[..])];
                let tar = tar_bytes(&files);
                let inner = zip_bytes(&files);
                vec![
                    (zip_bytes(&files), "s.zip"),
                    (tar.clone(), "s.tar"),
                    (gzip(&tar), "s.tgz"),
                    (xz(&tar), "s.txz"),
                    (sevenz_sample(), "s.7z"),
                    (zip_bytes(&[("inner.zip", &inner[..])]), "nested.zip"),
                ]
            })
        }

        /// Independent of the implementation: `C:`-style first components.
        fn drive_like(part: &str) -> bool {
            let bytes = part.as_bytes();
            bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
        }

        fn assert_safe_path(path: &str) -> Result<(), TestCaseError> {
            prop_assert!(!path.is_empty());
            prop_assert!(!path.starts_with('/'));
            prop_assert!(!path.contains('\\') && !path.contains('\0'));
            for part in path.split('/') {
                prop_assert!(!part.is_empty() && part != "." && part != "..", "{path:?}");
            }
            prop_assert!(!drive_like(path.split('/').next().unwrap()), "{path:?}");
            Ok(())
        }

        fn assert_within_limits(nodes: &[Node], limits: &Limits) -> Result<(), TestCaseError> {
            prop_assert!(nodes.len() <= limits.max_files);
            let mut total = 0u64;
            for node in nodes {
                prop_assert!(node.bytes.len() as u64 <= limits.max_member);
                total += node.bytes.len() as u64;
                assert_safe_path(&node.path)?;
            }
            // Nested archives may be returned as well as their members, so the sum of
            // the returned bytes can exceed `max_total` by at most that second copy.
            prop_assert!(total <= limits.max_total.saturating_mul(2));
            Ok(())
        }

        proptest! {
            #[test]
            fn sanitize_never_returns_an_unsafe_path(name in "[a-zA-Z0-9./\\\\:\u{0}-]{0,24}") {
                if let Ok(path) = sanitize(&name) {
                    assert_safe_path(&path)?;
                }
            }

            #[test]
            fn expand_never_panics_on_arbitrary_bytes(
                bytes in proptest::collection::vec(any::<u8>(), 0..2048),
                hint in prop_oneof![Just("a.zip"), Just("a.tar"), Just("a.tgz"), Just("a.txz"), Just("a.7z"), Just("a.bin")],
            ) {
                let l = small_limits();
                if let Ok(nodes) = expand_with(&bytes, hint, true, &l) {
                    assert_within_limits(&nodes, &l)?;
                }
                let _ = is_archive_bytes(&bytes);
            }

            /// Real magic bytes followed by garbage reach the actual parsers.
            #[test]
            fn expand_never_panics_on_magic_plus_garbage(
                magic in prop_oneof![
                    Just(b"PK\x03\x04".to_vec()),
                    Just(vec![0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0, 4]),
                    Just(vec![0x1F, 0x8B, 8, 0]),
                    Just(vec![0xFD, b'7', b'z', b'X', b'Z', 0]),
                ],
                tail in proptest::collection::vec(any::<u8>(), 0..1024),
            ) {
                let mut bytes = magic;
                bytes.extend(tail);
                let l = small_limits();
                if let Ok(nodes) = expand_with(&bytes, "x.bin", true, &l) {
                    assert_within_limits(&nodes, &l)?;
                }
            }

            /// Bit flips and truncation of valid archives of every format.
            #[test]
            fn expand_never_panics_on_mutated_archives(
                which in 0usize..6,
                flips in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..8),
                cut in proptest::option::of(any::<prop::sample::Index>()),
            ) {
                let (original, hint) = &samples()[which];
                let mut bytes = original.clone();
                for (index, byte) in flips {
                    let at = index.index(bytes.len());
                    bytes[at] ^= byte;
                }
                if let Some(cut) = cut {
                    bytes.truncate(cut.index(bytes.len()));
                }
                let l = small_limits();
                if let Ok(nodes) = expand_with(&bytes, hint, true, &l) {
                    assert_within_limits(&nodes, &l)?;
                }
            }

            /// The unmutated samples must keep expanding, so the mutation test is not
            /// passing only because every sample is broken.
            #[test]
            fn samples_are_valid(which in 0usize..6) {
                let (bytes, hint) = &samples()[which];
                let nodes = expand_with(bytes, hint, false, &small_limits()).unwrap();
                prop_assert!(!nodes.is_empty());
            }
        }
    }

    /// A tiny 7z can declare a huge LZMA2 dictionary. The decoder must refuse it
    /// before allocating, and the limit must be adjustable.
    #[test]
    fn sevenz_dictionary_memory_is_limited() {
        use sevenz_rust2::encoder_options::Lzma2Options;
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderConfiguration};

        let mut options = Lzma2Options::from_level(1);
        options.set_dictionary_size(32 * 1024 * 1024);
        let mut writer = ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
        writer.set_content_methods(vec![EncoderConfiguration::from(options)]);
        writer
            .push_archive_entry(ArchiveEntry::new_file("a.txt"), Some(&b"tiny"[..]))
            .unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        assert!(bytes.len() < 1024, "the archive itself is tiny");

        // Default limit (256 MiB) allows a 32 MiB dictionary.
        let nodes = expand(&bytes, "d.7z", false).unwrap();
        assert_eq!(nodes[0].bytes, b"tiny");

        // A lower limit refuses it, naming the limit.
        let strict = limits(|l| l.max_decoder_memory = 8 * 1024 * 1024);
        assert_eq!(
            expand_with(&bytes, "d.7z", false, &strict).unwrap_err(),
            ArchiveError::TooLarge {
                what: "7z decoder memory",
                limit: 8 * 1024 * 1024
            }
        );
    }

    #[test]
    fn repeated_member_paths_are_returned_in_archive_order() {
        let bytes = tar_bytes(&[("same.txt", &b"first"[..]), ("same.txt", &b"second"[..])]);
        let nodes = expand(&bytes, "dup.tar", false).unwrap();
        let seen: Vec<_> = nodes
            .iter()
            .map(|n| (n.path.as_str(), n.bytes.as_slice()))
            .collect();
        assert_eq!(
            seen,
            [("same.txt", &b"first"[..]), ("same.txt", &b"second"[..])]
        );
    }

    #[test]
    fn rejects_zip_slip_and_skips_tar_symlink() {
        let hostile = zip_bytes(&[("../secret.txt", b"nope")]);
        assert!(expand(&hostile, "bad.zip", false).is_err());

        let mut builder = tar::Builder::new(Vec::new());
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_path("link.txt").unwrap();
        link.set_link_name("/etc/passwd").unwrap();
        link.set_size(0);
        link.set_cksum();
        builder.append(&link, std::io::empty()).unwrap();
        let mut file = tar::Header::new_gnu();
        file.set_path("ok.txt").unwrap();
        file.set_size(2);
        file.set_cksum();
        builder.append(&file, &b"ok"[..]).unwrap();
        let bytes = builder.into_inner().unwrap();
        let nodes = expand(&bytes, "links.tar", false).unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].path, "ok.txt");
    }

    #[test]
    fn rejects_huge_declared_tar_size() {
        let mut header = tar::Header::new_gnu();
        header.set_path("big.txt").unwrap();
        header.set_size(MAX_MEMBER + 1);
        header.set_cksum();
        let mut builder = tar::Builder::new(Vec::new());
        builder.append(&header, std::io::repeat(0).take(0)).unwrap();
        let bytes = builder.into_inner().unwrap();
        assert!(expand(&bytes, "big.tar", false).is_err());
    }

    #[test]
    fn archive_entry_keeps_nested_archive() {
        let inner = zip_bytes(&[("note.txt", b"note")]);
        let outer = zip_bytes(&[("inner.zip", &inner), ("side.txt", b"side")]);
        let flat = expand(&outer, "outer.zip", false).unwrap();
        assert!(flat.iter().any(|n| n.path == "inner.zip/note.txt"));
        assert!(!flat.iter().any(|n| n.path == "inner.zip"));
        let kept = expand(&outer, "outer.zip", true).unwrap();
        assert!(kept.iter().any(|n| n.path == "inner.zip"));
        assert!(kept.iter().any(|n| n.path == "inner.zip/note.txt"));
        assert!(kept.iter().any(|n| n.path == "side.txt"));
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn xz(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        lzma_rs::xz_compress(&mut &bytes[..], &mut out).unwrap();
        out
    }

    /// The trimmed `zip` feature set must still read every codec it could read before.
    #[test]
    fn zip_codecs_stay_readable() {
        let payload: Vec<u8> = (0..20_000u32).flat_map(|n| n.to_le_bytes()).collect();
        for method in [
            zip::CompressionMethod::Stored,
            zip::CompressionMethod::Deflated,
            zip::CompressionMethod::Bzip2,
            zip::CompressionMethod::Zstd,
        ] {
            let mut cursor = Cursor::new(Vec::new());
            {
                let mut writer = zip::ZipWriter::new(&mut cursor);
                let options = zip::write::SimpleFileOptions::default().compression_method(method);
                writer.start_file("data.bin", options).unwrap();
                writer.write_all(&payload).unwrap();
                writer.finish().unwrap();
            }
            let bytes = cursor.into_inner();
            let nodes = expand(&bytes, "codec.zip", false)
                .unwrap_or_else(|err| panic!("{method:?}: {err}"));
            assert_eq!(nodes.len(), 1, "{method:?}");
            assert_eq!(nodes[0].bytes, payload, "{method:?}");
        }
    }

    fn sample_tar() -> Vec<u8> {
        tar_bytes(&[("dir/hello.txt", &b"hello"[..])])
    }

    #[test]
    fn plain_gzip_and_xz_are_not_archives() {
        let text = b"just some text, definitely not a tar file".to_vec();
        let gz = gzip(&text);
        let xz = xz(&text);
        assert!(!is_archive_bytes(&gz));
        assert!(!is_archive_bytes(&xz));
        // Without a tar hint in the name they are rejected cleanly, not mis-parsed.
        assert!(expand(&gz, "notes.txt.gz", false).is_err());
        assert!(expand(&xz, "notes.txt.xz", false).is_err());
    }

    #[test]
    fn compressed_tar_is_detected_by_content_without_a_name() {
        let tar = sample_tar();
        assert!(is_archive_bytes(&tar));
        assert!(is_archive_bytes(&gzip(&tar)));
        assert!(is_archive_bytes(&xz(&tar)));
        for bytes in [gzip(&tar), xz(&tar), tar.clone()] {
            let nodes = expand(&bytes, "blob.bin", false).unwrap();
            assert_eq!(nodes.len(), 1);
            assert_eq!(nodes[0].path, "dir/hello.txt");
        }
    }

    #[test]
    fn truncated_prefix_of_a_compressed_tar_is_still_detected() {
        let mut data = Vec::new();
        for i in 0..2_000u32 {
            data.extend_from_slice(format!("line {i}\n").as_bytes());
        }
        let tar = tar_bytes(&[("big.txt", &data[..])]);
        let gz = gzip(&tar);
        assert!(gz.len() > 64);
        assert!(is_archive_bytes(&gz[..gz.len().min(64 * 1024)]));
        assert!(is_archive_bytes(&gz[..gz.len() / 2]));
    }

    #[test]
    fn old_style_tar_without_ustar_magic_is_detected() {
        let mut header = tar::Header::new_old();
        header.set_path("old.txt").unwrap();
        header.set_size(3);
        header.set_mode(0o644);
        header.set_cksum();
        let mut builder = tar::Builder::new(Vec::new());
        builder.append(&header, &b"old"[..]).unwrap();
        let bytes = builder.into_inner().unwrap();
        assert_ne!(&bytes[257..262], b"ustar");
        assert!(is_archive_bytes(&bytes));
        assert_eq!(expand(&bytes, "old.bin", false).unwrap()[0].bytes, b"old");
    }

    #[test]
    fn short_or_zeroed_blocks_are_not_tar() {
        assert!(!is_archive_bytes(&[]));
        assert!(!is_archive_bytes(&[0u8; 512]));
        assert!(!is_archive_bytes(&[b'a'; 511]));
        // ustar magic exactly at the minimum length that can hold it
        let mut short = vec![0u8; 262];
        short[257..262].copy_from_slice(b"ustar");
        assert!(is_archive_bytes(&short));
    }

    #[test]
    fn limited_allows_a_stream_that_ends_exactly_at_the_cap() {
        let mut ok = Vec::new();
        Limited::new(Cursor::new(vec![7u8; 10]), 10)
            .read_to_end(&mut ok)
            .unwrap();
        assert_eq!(ok.len(), 10);
        let mut over = Vec::new();
        let err = Limited::new(Cursor::new(vec![7u8; 11]), 10)
            .read_to_end(&mut over)
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn sanitize_normalizes_and_rejects_unsafe_names() {
        assert_eq!(sanitize("a/b.txt").unwrap(), "a/b.txt");
        assert_eq!(sanitize("./a//b.txt").unwrap(), "a/b.txt");
        assert_eq!(sanitize("a\\b.txt").unwrap(), "a/b.txt");
        assert_eq!(sanitize("/etc/passwd").unwrap(), "etc/passwd");
        assert!(sanitize("a/../b").is_err());
        assert!(sanitize("..").is_err());
        assert!(sanitize("").is_err());
        assert!(sanitize("/").is_err());
        assert!(sanitize("bad\0name").is_err());
        assert!(sanitize("C:/windows/x").is_err());
        assert!(sanitize("c:\\x").is_err());
        // A colon later in the path is an ordinary file name character.
        assert_eq!(sanitize("a/C:/x").unwrap(), "a/C:/x");
    }

    fn limits(edit: impl FnOnce(&mut Limits)) -> Limits {
        let mut limits = Limits::default();
        edit(&mut limits);
        limits
    }

    #[test]
    fn default_limits_match_the_documented_constants() {
        let limits = Limits::default();
        assert_eq!(limits.max_compressed, MAX_MEMBER);
        assert_eq!(limits.max_member, MAX_MEMBER);
        assert_eq!(limits.max_total, MAX_TOTAL);
        assert_eq!(limits.max_files, MAX_FILES);
        assert_eq!(limits.nesting, Nesting::Depth(MAX_NEST));
        assert_eq!(limits.max_decoder_memory, MAX_TOTAL);
    }

    #[test]
    fn max_files_passes_at_the_limit_and_fails_one_over() {
        let files = [("a", &b"1"[..]), ("b", &b"2"[..]), ("c", &b"3"[..])];
        for (name, bytes) in [("x.tar", tar_bytes(&files)), ("x.zip", zip_bytes(&files))] {
            let at = limits(|l| l.max_files = 3);
            assert_eq!(expand_with(&bytes, name, false, &at).unwrap().len(), 3);
            let over = limits(|l| l.max_files = 2);
            assert_eq!(
                expand_with(&bytes, name, false, &over).unwrap_err(),
                ArchiveError::TooMany { limit: 2 },
                "{name}"
            );
        }
    }

    #[test]
    fn max_member_passes_at_the_limit_and_fails_one_over() {
        let files = [("a", &b"0123456789"[..])];
        for (name, bytes) in [("x.tar", tar_bytes(&files)), ("x.zip", zip_bytes(&files))] {
            let at = limits(|l| l.max_member = 10);
            assert!(expand_with(&bytes, name, false, &at).is_ok(), "{name}");
            let over = limits(|l| l.max_member = 9);
            assert_eq!(
                expand_with(&bytes, name, false, &over).unwrap_err(),
                ArchiveError::TooLarge {
                    what: "archive member",
                    limit: 9
                },
                "{name}"
            );
        }
    }

    #[test]
    fn max_total_passes_at_the_limit_and_fails_one_over() {
        let files = [("a", &b"123456"[..]), ("b", &b"abcdef"[..])];
        for (name, bytes) in [("x.tar", tar_bytes(&files)), ("x.zip", zip_bytes(&files))] {
            let at = limits(|l| l.max_total = 12);
            assert!(expand_with(&bytes, name, false, &at).is_ok(), "{name}");
            let over = limits(|l| l.max_total = 11);
            assert_eq!(
                expand_with(&bytes, name, false, &over).unwrap_err(),
                ArchiveError::TooLarge {
                    what: "expanded archive",
                    limit: 11
                },
                "{name}"
            );
        }
    }

    #[test]
    fn max_compressed_passes_at_the_limit_and_fails_one_over() {
        let bytes = zip_bytes(&[("a", &b"1"[..])]);
        let len = bytes.len() as u64;
        let at = limits(|l| l.max_compressed = len);
        assert!(expand_with(&bytes, "x.zip", false, &at).is_ok());
        let over = limits(|l| l.max_compressed = len - 1);
        assert_eq!(
            expand_with(&bytes, "x.zip", false, &over).unwrap_err(),
            ArchiveError::TooLarge {
                what: "compressed archive",
                limit: len - 1
            }
        );
    }

    #[test]
    fn stream_cap_of_compressed_tar_is_reported_as_too_large() {
        let tar = tar_bytes(&[("a", &b"12345"[..])]);
        let small = limits(|l| l.max_total = 100);
        for (name, bytes) in [("x.tgz", gzip(&tar)), ("x.txz", xz(&tar))] {
            assert_eq!(
                expand_with(&bytes, name, false, &small).unwrap_err(),
                ArchiveError::TooLarge {
                    what: "expanded archive",
                    limit: 100
                },
                "{name}"
            );
        }
    }

    #[test]
    fn nesting_controls_how_deep_archives_are_opened() {
        let inner = zip_bytes(&[("f.txt", &b"deep"[..])]);
        let outer = zip_bytes(&[("inner.zip", &inner[..])]);

        // Off: the root archive is still read, the archive inside it stays a plain file.
        let off = limits(|l| l.nesting = Nesting::Off);
        let nodes = expand_with(&outer, "outer.zip", false, &off).unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].path, "inner.zip");
        assert_eq!(nodes[0].bytes, inner);
        let none = limits(|l| l.nesting = None.into());
        assert_eq!(
            expand_with(&outer, "outer.zip", false, &none).unwrap(),
            nodes
        );

        let one = limits(|l| l.nesting = Nesting::Depth(1));
        let nodes = expand_with(&outer, "outer.zip", false, &one).unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].path, "inner.zip/f.txt");
        let nodes = expand_with(&outer, "outer.zip", true, &one).unwrap();
        let paths: Vec<_> = nodes.iter().map(|n| n.path.as_str()).collect();
        assert_eq!(paths, ["inner.zip/f.txt", "inner.zip"]);

        let unlimited = limits(|l| l.nesting = Some(0).into());
        let nodes = expand_with(&outer, "outer.zip", false, &unlimited).unwrap();
        assert_eq!(nodes[0].path, "inner.zip/f.txt");
    }

    #[test]
    fn nesting_allows_matches_the_table() {
        assert!(!Nesting::Off.allows(0));
        assert!(Nesting::Depth(2).allows(0) && Nesting::Depth(2).allows(1));
        assert!(!Nesting::Depth(2).allows(2));
        assert!(Nesting::Unlimited.allows(ABSOLUTE_MAX_NESTING - 1));
        assert!(!Nesting::Unlimited.allows(ABSOLUTE_MAX_NESTING));
        assert!(!Nesting::Depth(u32::MAX).allows(ABSOLUTE_MAX_NESTING));
    }

    /// A chain of tiny archives fits under every size limit, so "unlimited" needs its own ceiling.
    #[test]
    fn unlimited_nesting_stops_at_the_hard_ceiling() {
        let mut bytes = tar_bytes(&[("leaf.txt", &b"leaf"[..])]);
        for _ in 0..(ABSOLUTE_MAX_NESTING + 20) {
            bytes = tar_bytes(&[("l.tar", &bytes[..])]);
        }
        let unlimited = limits(|l| {
            l.nesting = Nesting::Unlimited;
            l.max_total = u64::MAX / 4;
            l.max_member = u64::MAX / 4;
            l.max_compressed = u64::MAX / 4;
        });
        let nodes = expand_with(&bytes, "chain.tar", false, &unlimited).unwrap();
        assert_eq!(nodes.len(), 1);
        assert!(
            is_archive_bytes(&nodes[0].bytes),
            "the remainder is still an archive"
        );
        assert_eq!(
            nodes[0].path.matches("l.tar").count() as u32,
            ABSOLUTE_MAX_NESTING + 1
        );
    }

    #[test]
    fn structured_and_string_errors_agree() {
        let bytes = tar_bytes(&[("a", &b"1"[..]), ("b", &b"2"[..])]);
        let over = limits(|l| l.max_files = 1);
        let structured = expand_with(&bytes, "x.tar", false, &over).unwrap_err();
        assert_eq!(structured.to_string(), "archive has more than 1 files");
        assert_eq!(
            expand(b"plain text", "notes.txt", false).unwrap_err(),
            ArchiveError::Unsupported.to_string()
        );
        let hostile = expand_with(
            &zip_bytes(&[("../x", &b"1"[..])]),
            "x.zip",
            false,
            &Limits::default(),
        );
        assert!(matches!(hostile, Err(ArchiveError::UnsafePath(_))));
    }

    #[cfg(feature = "tar-bz2")]
    #[test]
    fn reads_tar_bz2_by_name_and_by_content() {
        let tar = tar_bytes(&[("hello.txt", b"hello-bz2")]);
        let mut compressed = Vec::new();
        {
            let mut encoder =
                bzip2::write::BzEncoder::new(&mut compressed, bzip2::Compression::fast());
            encoder.write_all(&tar).unwrap();
            encoder.finish().unwrap();
        }
        assert!(is_archive_name("pack.tar.bz2") && is_archive_name("pack.tbz2"));
        assert!(is_archive_bytes(&compressed));
        assert!(!is_archive_bytes(b"BZh9not-really-tar"));
        let nodes = expand_with(&compressed, "pack.tar.bz2", false, &Limits::default()).unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].path, "hello.txt");
        assert_eq!(nodes[0].bytes, b"hello-bz2");
        let tiny = limits(|limits| limits.max_member = 4);
        assert!(matches!(
            expand_with(&compressed, "pack.tar.bz2", false, &tiny),
            Err(ArchiveError::TooLarge { .. })
        ));
    }

    #[cfg(feature = "tar-zst")]
    #[test]
    fn reads_tar_zst_by_name_and_by_content() {
        let tar = tar_bytes(&[("hello.txt", b"hello-zst")]);
        let compressed = zstd::stream::encode_all(std::io::Cursor::new(tar), 1).unwrap();
        assert!(is_archive_name("pack.tar.zst") && is_archive_name("pack.tzst"));
        assert!(is_archive_bytes(&compressed));
        let nodes = expand_with(&compressed, "pack.tar.zst", false, &Limits::default()).unwrap();
        assert_eq!(nodes[0].bytes, b"hello-zst");
    }

    #[cfg(feature = "cpio")]
    #[test]
    fn reads_newc_cpio_and_rejects_escape() {
        let ok = newc_cpio(&[("hello.txt", b"hello-cpio"), ("dir/inner.txt", b"inner")]);
        assert!(is_archive_name("pack.cpio"));
        assert!(is_archive_bytes(&ok));
        let nodes = expand_with(&ok, "pack.cpio", false, &Limits::default()).unwrap();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].bytes, b"hello-cpio");
        assert_eq!(nodes[1].path, "dir/inner.txt");

        let escaped = newc_cpio(&[("../x", b"no")]);
        assert!(matches!(
            expand_with(&escaped, "a.cpio", false, &Limits::default()),
            Err(ArchiveError::UnsafePath(_))
        ));
        let drive = newc_cpio(&[("C:/x", b"no")]);
        assert!(matches!(
            expand_with(&drive, "a.cpio", false, &Limits::default()),
            Err(ArchiveError::UnsafePath(_))
        ));
        let absolute = newc_cpio(&[("/etc/passwd", b"root")]);
        let nodes = expand_with(&absolute, "a.cpio", false, &Limits::default()).unwrap();
        assert_eq!(nodes[0].path, "etc/passwd");
    }

    /// `newc` cpio: hex header, name, 4-byte padding, data, 4-byte padding, trailer.
    #[cfg(feature = "cpio")]
    fn newc_cpio(files: &[(&str, &[u8])]) -> Vec<u8> {
        fn push(out: &mut Vec<u8>, name: &str, data: &[u8]) {
            let namesize = name.len() + 1;
            let header = format!(
                "070701{:08X}{:08X}{:08X}{:08X}{:08X}{:08X}{:08X}{:08X}{:08X}{:08X}{:08X}{:08X}{:08X}",
                1u32,
                0o100644u32,
                0,
                0,
                1,
                0,
                data.len() as u32,
                0,
                0,
                0,
                0,
                namesize as u32,
                0,
            );
            let start = out.len();
            out.extend(header.as_bytes());
            out.extend(name.as_bytes());
            out.push(0);
            pad4(out, start);
            out.extend(data);
            pad4(out, start);
        }
        fn pad4(out: &mut Vec<u8>, start: usize) {
            while !(out.len() - start).is_multiple_of(4) {
                out.push(0);
            }
        }
        let mut out = Vec::new();
        for (name, data) in files {
            push(&mut out, name, data);
        }
        push(&mut out, "TRAILER!!!", b"");
        out
    }

    #[cfg(any(feature = "iso", feature = "xar", feature = "udf", feature = "rar"))]
    mod fixtures;
}

/// Behavior when a format's Cargo feature is off. Run with
/// `cargo test -p ufs-base --no-default-features` (and any subset of features).
#[cfg(test)]
mod feature_off {
    use super::*;

    const ZIP_MAGIC: &[u8] = b"PK\x03\x04rest";
    const SEVENZ_MAGIC: &[u8] = &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0, 4];

    #[test]
    fn disabled_formats_are_not_archives_and_say_why() {
        let none = Limits::default();
        let cases: [(&str, &[u8], &str, bool); 3] = [
            ("zip", ZIP_MAGIC, "a.zip", cfg!(feature = "zip")),
            ("7z", SEVENZ_MAGIC, "a.7z", cfg!(feature = "sevenz")),
            ("tar", &[], "a.tar", cfg!(feature = "tar")),
        ];
        for (format, bytes, name, enabled) in cases {
            assert_eq!(is_archive_name(name), enabled, "{name}");
            if bytes.is_empty() {
                continue;
            }
            assert_eq!(is_archive_bytes(bytes), enabled, "{format} by content");
            if !enabled {
                assert_eq!(
                    expand_with(bytes, name, false, &none).unwrap_err(),
                    ArchiveError::FeatureDisabled { format },
                    "{format}"
                );
            }
        }
    }

    #[test]
    fn disabled_tar_family_reports_the_exact_format() {
        if cfg!(feature = "tar") {
            return;
        }
        for (name, format) in [("a.tar", "tar"), ("a.tgz", "tar.gz"), ("a.txz", "tar.xz")] {
            assert!(!is_archive_name(name));
            assert_eq!(
                expand_with(b"anything", name, false, &Limits::default()).unwrap_err(),
                ArchiveError::FeatureDisabled { format },
            );
        }
        // Without the decoders a bare gzip or xz stream cannot be checked, so it is a plain file.
        assert!(!is_archive_bytes(&[0x1F, 0x8B, 8, 0]));
        assert!(!is_archive_bytes(&[0xFD, b'7', b'z', b'X', b'Z', 0]));
    }

    #[test]
    fn unrelated_bytes_stay_unsupported() {
        assert_eq!(
            expand_with(b"plain text", "notes.txt", false, &Limits::default()).unwrap_err(),
            ArchiveError::Unsupported
        );
        assert!(!is_archive_bytes(b"plain text"));
    }

    #[test]
    fn feature_disabled_message_is_readable() {
        let text = ArchiveError::FeatureDisabled { format: "zip" }.to_string();
        assert!(
            text.contains("zip") && text.contains("not compiled in"),
            "{text}"
        );
    }

    #[test]
    fn optional_formats_follow_their_features() {
        assert_eq!(is_archive_name("a.tar.bz2"), cfg!(feature = "tar-bz2"));
        assert_eq!(is_archive_name("a.tbz2"), cfg!(feature = "tar-bz2"));
        assert_eq!(is_archive_name("a.tar.zst"), cfg!(feature = "tar-zst"));
        assert_eq!(is_archive_name("a.tzst"), cfg!(feature = "tar-zst"));
        assert_eq!(is_archive_name("a.cpio"), cfg!(feature = "cpio"));
        assert_eq!(is_archive_name("a.iso"), cfg!(feature = "iso"));
        assert_eq!(is_archive_name("a.xar"), cfg!(feature = "xar"));
        assert_eq!(is_archive_name("a.udf"), cfg!(feature = "udf"));
        assert_eq!(is_archive_name("a.rar"), cfg!(feature = "rar"));
    }
}
