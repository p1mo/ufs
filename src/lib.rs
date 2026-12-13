//! Embed a directory at compile time, or walk one when the program runs.
//!
//! Both sources show up as [`Entry`] values inside one [`UFS`] collection.
//! `bind_dir!`, [`UFS::statics`], [`UFS::embedded`], [`UFS::bytes`], and
//! [`UFS::archive`] all return that type. Embedded bytes are borrowed from
//! the binary; on-disk bytes are read on demand. `content()` borrows embedded
//! and owned bytes, allocates only when it has to decompress or read disk, and
//! never panics because a file is missing. `bind_dir!` uses `include_bytes!`
//! for source files. Compressed bytes are a static literal, not a side cache.
//!
//! Compression is optional. ULZ1 (`compression-ulz1`, on by default) needs no
//! extra crate. LZ4, Zstandard, Brotli and Deflate are separate features.
//! `content()` detects the algorithm from the blob magic. Zip, tar, tar.gz,
//! tar.xz, tar.bz2, tar.zst and 7z are archive features, all read by hivepack.
//! cpio, iso, xar, udf and rar are the same crate, still opt-in.

#![cfg_attr(not(feature = "mmap"), forbid(unsafe_code))]
#![cfg_attr(feature = "mmap", deny(unsafe_code))]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod entry;
mod error;
#[cfg(feature = "remote")]
mod remote;
mod set;
mod statics;

#[cfg(any(feature = "tokio", feature = "smol"))]
#[cfg_attr(docsrs, doc(cfg(any(feature = "tokio", feature = "smol"))))]
pub use entry::async_io::EntryAsyncReader;
pub use entry::{Entry, EntryReader, MAX_DISK_READ};
pub use error::Error;
#[cfg(feature = "remote")]
#[cfg_attr(docsrs, doc(cfg(feature = "remote")))]
pub use remote::Remote;
pub use set::UFS;
#[cfg(any(feature = "tokio", feature = "smol"))]
#[cfg_attr(docsrs, doc(cfg(any(feature = "tokio", feature = "smol"))))]
pub use statics::WalkStream;
pub use statics::{DEFAULT_MAX_DEPTH, DEFAULT_MAX_FILES, Statics, Walker};
pub use ufs_base::archive::{
    ABSOLUTE_MAX_NESTING, ArchiveError, Limits, Nesting, Node, expand, expand_with,
    is_archive_bytes, is_archive_name,
};
pub use ufs_base::compress::{
    Algorithm, Level, MAX_UNCOMPRESSED, compress_algorithm, decompress, decompress_with_limit,
    looks_incompressible, payload_len,
};
#[cfg(feature = "compression-ulz1")]
pub use ufs_base::compress::{compress, compress_many, compress_with};

#[doc(hidden)]
pub use ufs_macros::bind_dir_impl;

/// Embed every regular file under a directory into the binary.
///
/// The path is the only required argument. It is relative to `CARGO_MANIFEST_DIR`
/// unless `absolute = true`. `..` is allowed, so a path may leave the crate
/// directory. `root = true` stores that directory's own name on each entry
/// (`../vendor/assets` becomes `assets/file.txt`).
///
/// Every named option is optional.
///
/// | Option | Default | Meaning |
/// | --- | --- | --- |
/// | `read` | `true` | Embed bytes. `false` records path and size only. |
/// | `root` | `false` | Prefix stored paths with the directory's own name. |
/// | `absolute` | `false` | Use `path` as given instead of joining it to the manifest dir. |
/// | `compress` | `false` | Level: `false`/`off`/`none`, `fast`/`min`, `true`/`balanced`/`default`, `max`/`best`/`high`. A string is accepted. With no `algorithm`, this is ULZ1 and needs `compression-ulz1`. Requires `read = true`. |
/// | `algorithm` | ULZ1 when compressing | `ulz1`, `lz4`, `zstd`, `brotli`, `deflate`. Alone it implies `compress = balanced`. `compress = false` together with `algorithm` is an error. The matching `compression-*` feature must be on. |
/// | `skip_compressed` | `true` | Leave png, jpg, mp3, zip and similar files uncompressed. |
/// | `include` | all files | Globs, for example `include = ["**/*.png"]`. |
/// | `exclude` | none | Globs. A match here wins over `include`. |
/// | `hidden` | `true` | `false` skips names that start with `.`. |
/// | `follow_symlinks` | `false` | Embed the symlink target. Cycles are an error. The target is read when embedding, so the stored bytes do not follow a later swap. |
/// | `archives` | `false` | Expand enabled archive formats into entries. Requires `read = true`. |
/// | `archive_entry` | `true` | With `archives`, also keep each archive file as an entry. |
/// | `max_files` | `100_000` | Most files embedded, archive members included. |
/// | `max_depth` | `64` | Most directory levels below the embedded directory. |
/// | `max_total` | 256 MiB | Most bytes embedded in total. |
/// | `max_file_size` | 64 MiB | Largest file or archive member (at most 64 MiB with `compress`). |
/// | `archive_max_files`, `archive_max_member`, `archive_max_total`, `archive_depth`, `archive_max_decoder_memory` | 100 000, 64 MiB, 256 MiB, 8, 256 MiB | Limits for expanding archives. |
///
/// The numeric options take whole numbers (`max_files = 1_000`), products
/// (`max_total = 64 * 1024 * 1024`), the binary suffixes `KiB`, `MiB` and `GiB`
/// (`max_file_size = 16MiB`), and the same forms in quotes (`"512MiB"`).
/// Zero is rejected except for `max_depth` and `archive_depth` (`0` means unlimited
/// nesting, still capped at 128). Byte limits stop at 1 TiB.
///
/// The same options can be set for every call from `[workspace.metadata.ufs]`,
/// then `[package.metadata.ufs]`, then `UFS_<OPTION>` in the environment
/// (`UFS_MAX_TOTAL=64MiB`). A call-site option wins.
///
/// Symlinks are skipped unless `follow_symlinks` is set. The walk refuses the
/// filesystem root, the crate root itself (unless `absolute`), and the Cargo
/// target directory.
///
/// ```
/// use ufs::bind_dir;
///
/// let assets = bind_dir!("examples/files");
/// let demo = assets.get("demo.txt").unwrap();
/// assert!(demo.content().unwrap().starts_with(b"Lorem ipsum"));
/// assert!(!demo.is_local());
/// #[cfg(feature = "compression-ulz1")]
/// {
/// let rooted = bind_dir!("examples/../examples/files", root = true, compress = fast);
/// let again = rooted.get("files/demo.txt").unwrap();
/// assert!(again.content().unwrap().starts_with(b"Lorem ipsum"));
/// }
/// ```
#[macro_export]
macro_rules! bind_dir {
    ($($tt:tt)*) => {
        $crate::bind_dir_impl! { @crate $crate; $($tt)* }
    };
}
