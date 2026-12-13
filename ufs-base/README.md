# ufs-base

Shared core of `ufs`: compression and archive reading, with no filesystem I/O.

`ufs` and `ufs-macros` both use this crate so they run the same code. It is not a stable public API. Depend on `ufs`.

- Compression: ULZ1, plus optional LZ4, Zstandard, Brotli, and raw deflate.
- Archives, through hivepack: zip, tar, tar.gz, tar.xz, tar.bz2, tar.zst, and 7z. cpio, iso, xar, udf, and rar are optional.

Rust 1.93. License MIT OR Apache-2.0.
