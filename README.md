<div align="center">

# ufs

**A small Rust library for embedding directories and reading files from disk.**

[![Crates.io](https://img.shields.io/crates/v/ufs?style=for-the-badge)](https://crates.io/crates/ufs)
[![Documentation](https://img.shields.io/docsrs/ufs?style=for-the-badge)](https://docs.rs/ufs)
[![License](https://img.shields.io/crates/l/ufs?style=for-the-badge)](https://crates.io/crates/ufs)

</div>

`ufs` gives embedded assets, files on disk, archive members, owned buffers, and remote objects a shared interface. Embed a directory into your executable at compile time with `bind_dir!`, or discover files at runtime with `Statics`. Both produce a `UFS` collection of `Entry` values that can be read, streamed, filtered, processed in parallel, and optionally expanded from archives.

The crate is designed for applications that need a consistent way to work with files without maintaining separate code paths for embedded and filesystem-backed data.

## Features

- **Compile-time embedding:** `bind_dir!` discovers files while compiling and embeds their contents into the executable.
- **Runtime directory walking:** lazily walk a directory or collect its files into a `UFS` collection.
- **One file interface:** work with embedded entries, disk entries, archive members, static byte slices, and owned buffers through `Entry`.
- **Configurable compression:** ULZ1 is enabled by default; LZ4, Zstandard, Brotli, and Deflate are available through optional features.
- **Archive expansion:** inspect and expand ZIP, TAR, TAR.GZ, TAR.XZ, 7z, and additional opt-in formats, including nested archives.
- **Filtering and limits:** include/exclude globs, hidden-file handling, symlink policy, file-count limits, depth limits, and bounded reads.
- **Parallel processing:** use Rayon-backed directory collection, batch reads, archive expansion, and parallel iterators.
- **Async access:** optional Tokio and smol support for asynchronous reads and directory streams.
- **Remote sources:** optional OpenDAL-backed, read-only access to supported remote storage services.
- **Streaming and memory mapping:** read large files through readers, or map disk-backed entries when the `mmap` feature is enabled.

## Requirements

- Rust 1.93 or newer.
- Rust 2024 edition.

## Installation

Add `ufs` to your application's `Cargo.toml`:

```toml
[dependencies]
ufs = "0.2"
```

To use a smaller build, disable default features and enable only what you need:

```toml
[dependencies]
ufs = { version = "0.2", default-features = false }
```

See [Feature flags](#feature-flags) for the available options.

## Quick start: embed a directory

`bind_dir!` embeds regular files below a directory during compilation. By default, the path is resolved relative to the consuming crate's `CARGO_MANIFEST_DIR`.

```rust
use ufs::bind_dir;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let assets = bind_dir!("assets");

    let logo = assets
        .get("images/logo.svg")
        .expect("logo.svg is embedded");

    let bytes = logo.content()?;
    println!("{} bytes", bytes.len());

    Ok(())
}
```

The original asset files do not need to be present when the application runs. Their contents are compiled into the binary. The example path must exist in the consuming crate when it is compiled.

## Embedding options

The directory path is the only required argument. All named options are optional and can be combined:

```rust
use ufs::bind_dir;

let assets = bind_dir!(
    "assets",
    root = true,
    include = ["**/*.svg", "**/*.png"],
    exclude = ["**/draft/**"],
    hidden = false,
    compress = balanced,
    archives = true,
    archive_entry = true,
    max_files = 20_000,
    max_total = 128MiB,
);
```

| Option | Default | Description |
| --- | --- | --- |
| `read` | `true` | Embed file contents. When `false`, only the path and size are stored; `Entry::content()` returns `Error::MissingContent`. |
| `root` | `false` | Prefix stored paths with the selected directory's name. For example, `assets/logo.svg` instead of `logo.svg`. |
| `absolute` | `false` | Interpret the supplied path as an absolute path. When enabled, the path must be absolute. Otherwise, it is joined to `CARGO_MANIFEST_DIR`. |
| `include` | All files | Include only files matching one or more glob patterns, such as `**/*.png`. |
| `exclude` | None | Exclude files matching one or more glob patterns. Exclusions take precedence over inclusions. |
| `hidden` | `true` | Keep files and directories whose names start with `.`. Set to `false` to skip them. |
| `follow_symlinks` | `false` | Follow symlinks and embed their resolved targets. Symlink cycles are rejected. |
| `compress` | `false` | Compress embedded contents. Accepts `fast`, `balanced`, `max`, or `false`. Requires `read = true`. |
| `algorithm` | ULZ1 when compression is enabled | Select `ulz1`, `lz4`, `zstd`, `brotli`, or `deflate`. The matching compression feature must be enabled. Setting an algorithm without `compress` enables balanced compression. |
| `skip_compressed` | `true` | Avoid recompressing common already-compressed formats, such as PNG, JPEG, MP3, and ZIP files. |
| `archives` | `false` | Expand supported archives into entries during macro expansion. Requires `read = true` and the relevant archive feature. |
| `archive_entry` | `true` | When `archives = true`, keep the original archive entry alongside its members. |
| `max_files` | `100_000` | Maximum number of embedded files, including expanded archive members. |
| `max_depth` | `64` | Maximum directory nesting depth below the selected directory. |
| `max_total` | `256 MiB` | Maximum total amount of source data embedded. |
| `max_file_size` | `64 MiB` | Maximum size of an individual file or archive member. Compression payload limits also apply. |
| `archive_max_files` | `100_000` | Maximum number of members produced by one archive expansion. |
| `archive_max_member` | `64 MiB` | Maximum uncompressed size of one archive member. |
| `archive_max_total` | `256 MiB` | Maximum total uncompressed size produced by one archive expansion. |
| `archive_depth` | `8` | Maximum nesting depth when expanding archives inside archives. `0` allows nesting up to the crate's hard ceiling. |
| `archive_max_decoder_memory` | `256 MiB` | Maximum decoder memory permitted for formats such as 7z. |

### Compression levels

`compress` controls the encoder's search effort. The selected algorithm determines the payload format.

| Value | Meaning |
| --- | --- |
| `false`, `off`, `none` | Do not compress. |
| `true`, `balanced`, `default` | Balanced compression effort. |
| `fast`, `min` | Favor faster compression. |
| `max`, `best`, `high` | Spend more effort searching for smaller output. |

Examples:

```rust
let plain = bind_dir!("assets", compress = false);
let quick = bind_dir!("assets", compress = fast);
let balanced = bind_dir!("assets", compress = true);
let smaller = bind_dir!("assets", compress = max);

// Requires the `compression-zstd` feature.
let zstd_assets = bind_dir!("assets", algorithm = zstd);
```

`Entry::content()` transparently decodes compressed entries and returns the original bytes. Applications do not need to know which supported algorithm was used for an entry.

### Numeric option values

Size and count options accept integer values, arithmetic products, and binary size suffixes:

```rust
let assets = bind_dir!(
    "assets",
    max_files = 10_000,
    max_total = 64 * 1024 * 1024,
    max_file_size = 16MiB,
    archive_max_total = "512MiB",
);
```

Supported suffixes are `KiB`, `MiB`, and `GiB`. Quoted values are also accepted. Values are validated during macro expansion; byte limits cannot exceed 1 TiB.

### Path and traversal rules

- The default path is relative to `CARGO_MANIFEST_DIR`; `..` path components are allowed.
- `absolute = true` requires an absolute path.
- The filesystem root and Cargo's target directory cannot be embedded.
- The crate root itself is refused unless `absolute = true` is used.
- Symlinks are skipped by default. When `follow_symlinks = true`, targets are resolved while embedding.
- Stored embedded paths use `/` separators and are sorted by path.
- Directory traversal is bounded by the configured file-count and depth limits.

## Runtime directory walking

Use `Statics` when files should be discovered from the filesystem while the program runs. The root must be an existing real directory, not a symlink.

```rust
use ufs::Statics;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/assets");

    let walker = Statics::new(root)
        .include(["**/*.svg", "**/*.png"])
        .exclude(["**/draft/**"])
        .hidden(false)
        .max_files(20_000)
        .max_depth(32);

    for item in walker.walk()? {
        let entry = item?;
        println!("{} — {} bytes", entry.path().display(), entry.size());
    }

    Ok(())
}
```

`Statics::walk()` returns a lazy depth-first `Walker`. Each item is a `Result<Entry, Error>`, so filesystem errors can be handled as they are encountered. Directories are not returned as entries.

For a collected result, use `files()` or `load()`:

```rust
use ufs::{Statics, UFS};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/assets");

    // A sorted Vec<Entry>.
    let entries = Statics::new(root).files()?;

    // The same directory represented as a UFS collection.
    let files: UFS = Statics::new(root).load()?;

    // Convenience constructor for the same operation.
    let also_files = UFS::statics(root)?;

    println!("{} entries", entries.len());
    println!("{} entries", files.len());
    println!("{} entries", also_files.len());
    Ok(())
}
```

`Statics::files()` and `UFS::statics()` return entries sorted by their stored paths. Ordinary collection can process multiple top-level directories in parallel when the `parallel` feature is enabled. The lazy `walk()` API remains depth-first.

### Runtime walker options

`Statics` exposes configuration methods for:

| Method | Description |
| --- | --- |
| `include(patterns)` | Keep only relative paths matching the supplied glob patterns. |
| `exclude(patterns)` | Skip matching paths. Exclusions take precedence over inclusions. |
| `hidden(keep)` | Keep or skip dot-files and dot-directories. Defaults to `true`. |
| `follow_symlinks(follow)` | Follow symlinks when enabled. The default is to skip them; cycles are errors. |
| `max_files(count)` | Set the maximum number of returned entries, including archive members. |
| `max_depth(depth)` | Set the maximum directory nesting depth. |
| `max_read(bytes)` | Set the maximum size accepted by `Entry::content()` for files from this walk. |
| `archives(enabled)` | Expand supported archives while walking. |
| `archive_entry(keep)` | Keep each archive file as an entry alongside its expanded members. |
| `limits(limits)` | Supply explicit archive-expansion limits through `ufs::Limits`. |

Archive expansion is disabled for runtime walks unless `archives(true)` is selected. Runtime reads have a default per-file limit of 512 MiB; use `max_read` to choose a lower or higher limit for a particular walk.

## Working with `UFS` and `Entry`

`UFS` is the common collection type. It can contain entries from compile-time embedding, runtime directory walks, static byte slices, owned buffers, and expanded archives.

```rust
use ufs::{UFS, bind_dir};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let embedded: UFS = bind_dir!("assets");
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/assets");
    let on_disk: UFS = UFS::statics(root)?;
    let note: UFS = UFS::embedded("note.txt", b"hello");
    let generated: UFS = UFS::bytes("generated.json", br#"{"ready":true}"#.to_vec());

    let mut all = UFS::new();
    all.append(embedded);
    all.append(on_disk);
    all.append(note);
    all.append(generated);

    for entry in &all {
        println!("{}: {} bytes", entry.path().display(), entry.content()?.len());
    }

    Ok(())
}
```

### `UFS` collection methods

| Method | Description |
| --- | --- |
| `UFS::new()` | Create an empty collection. |
| `UFS::from_entries(entries)` | Build a collection from a `Vec<Entry>`, preserving its order. |
| `UFS::embedded(path, bytes)` | Create a collection containing one static, uncompressed entry. |
| `UFS::bytes(path, bytes)` | Create a collection containing one owned byte buffer. |
| `UFS::archive(path, bytes)` | Keep a static archive entry and expand its members, including supported nested archives. |
| `UFS::statics(path)` | Walk a runtime directory and collect its files. |
| `len()` / `is_empty()` | Inspect the number of entries. |
| `iter()` | Iterate over borrowed entries in collection order. |
| `get(path)` | Find an entry by its stored path. |
| `append(other)` | Move the entries from another collection onto the end. |
| `read_all()` | Read every entry in order. With `parallel`, disk reads and decompression use Rayon. |
| `expand_archives(keep)` | Expand archive entries in place, optionally retaining each original archive. |

`UFS` implements `Default`, `Clone`, `IntoIterator` for owned and borrowed collections, and `Extend<Entry>`. `get()` uses binary search when the collection is sorted by path and a linear search otherwise.

### `Entry`

An `Entry` represents one file. Its public information is accessed through methods. The public constructors `Entry::embedded()`, `Entry::compressed()`, `Entry::omitted()`, and `Entry::bytes()` create entries backed by static bytes, compressed static bytes, metadata without contents, and an owned buffer respectively:

| Method | Description |
| --- | --- |
| `size()` | Uncompressed size in bytes. |
| `depth()` | Number of parent directories in the stored path. |
| `path()` | Stored path. Embedded paths are relative; runtime filesystem paths are absolute. |
| `filename()` | Final path component. |
| `content()` | Return the file bytes as `Cow<[u8]>`, transparently decoding compressed entries. |
| `reader()` | Create a `Read` implementation for streaming access. |
| `metadata()` | Read filesystem metadata. Returns `Error::NotOnDisk` for embedded entries. |
| `is_local()` | Check whether the entry is backed by the filesystem. |
| `is_compressed()` | Check whether the entry stores a compressed payload. |
| `is_absolute()` | Check whether the stored path is absolute. |
| `is_archive()` | Check whether the entry appears to be a supported archive. |
| `archive()` | Expand one archive into a `UFS` containing its members. |
| `with_max_read(bytes)` | Set the maximum size accepted by `content()` for a disk-backed entry. |
| `algorithm()` | Return the detected compression algorithm for a compressed entry, if available. |
| `disk_path()` | Return the filesystem path used to read a disk-backed entry. |

Uncompressed embedded bytes and owned buffers are borrowed from the entry. Compressed payloads and disk-backed files return owned buffers because their contents must be decoded or read when requested. An entry created with `read = false` returns `Error::MissingContent` from `content()`.

## Archives

The default `archives` feature enables ZIP, TAR, TAR.GZ, TAR.XZ, and 7z support. Additional formats can be enabled individually; see [Archive feature flags](#feature-flags).

Archive members are exposed as normal `Entry` values. Their stored paths are prefixed with the archive filename, for example `bundle.zip/images/logo.svg`. Nested archives can be expanded subject to the configured depth and size limits.

### Expand archives while embedding

```rust
use ufs::bind_dir;

let files = bind_dir!("assets", archives = true);

let logo = files
    .get("bundle.zip/images/logo.svg")
    .expect("archive member is embedded");
let bytes = logo.content()?;
```

By default, the archive file is kept alongside its members. Set `archive_entry = false` to include only the expanded members:

```rust
let members_only = bind_dir!(
    "assets",
    archives = true,
    archive_entry = false,
);
```

### Expand archives at runtime

```rust
use ufs::Statics;

let files = Statics::new("assets")
    .archives(true)
    .archive_entry(false)
    .files()?;
```

You can also expand archive entries after collecting a directory:

```rust
use ufs::UFS;

let mut files = UFS::statics("assets")?;
files.expand_archives(true)?; // Keep each archive and its members.
```

`Entry::archive()` returns the members of one archive without the top-level archive entry. `UFS::archive()` and `UFS::expand_archives(true)` retain the archive entry as well as its members.

### Archive safety

Archive member paths are normalized and checked before entries are created. Paths that escape the archive, contain NUL bytes, or use Windows drive prefixes are rejected. Leading slashes are stripped. Symlinks and other non-regular TAR entries are skipped rather than followed. Nested archives are bounded by the configured depth limit and a hard maximum nesting depth.

## Compression

Compression is optional and selected through Cargo features. ULZ1 is enabled by default; the other algorithms can be enabled independently.

| Algorithm | Cargo feature | Macro value |
| --- | --- | --- |
| ULZ1 | `compression-ulz1` | `ulz1` |
| LZ4 | `compression-lz4` | `lz4` |
| Zstandard | `compression-zstd` | `zstd` |
| Brotli | `compression-brotli` | `brotli` |
| Deflate | `compression-deflate` | `deflate` |

Select the algorithm during embedding with `algorithm = ...`. The matching feature must be enabled. `Entry::content()` detects the stored payload format and decompresses it automatically.

The crate also re-exports compression helpers such as `decompress`, `decompress_with_limit`, `compress_algorithm`, `looks_incompressible`, and `payload_len`. The ULZ1-specific helpers `compress`, `compress_with`, and `compress_many` are available when `compression-ulz1` is enabled.

## Streaming and memory mapping

For files that should not be loaded into a single `Vec`, use `Entry::reader()`:

```rust
fn stream_entry(files: &ufs::UFS) -> Result<u64, Box<dyn std::error::Error>> {
    let entry = files.get("large-file.bin").expect("file exists");
    let mut reader = entry.reader()?;
    let copied = std::io::copy(&mut reader, &mut std::io::sink())?;
    Ok(copied)
}
```

Disk-backed readers open the file on demand. Compressed entries are decoded before they are exposed through the reader. The `max_read` limit applies to `content()`; streaming readers let the caller control how much data is read.

Enable `mmap` to map a disk-backed entry into memory:

```toml
[dependencies]
ufs = { version = "0.2", features = ["mmap"] }
```

```rust
let entry = files.get("large-file.bin").expect("file exists");
let mapping = entry.map()?;
let bytes: &[u8] = &mapping;
```

Memory mapping is available only for filesystem-backed entries. The configured read-size limit still applies. As with other memory-mapped files, do not truncate or replace the underlying file while the mapping is in use.

## Async access

Enable either `tokio` or `smol` for runtime-backed asynchronous APIs:

```toml
[dependencies]
ufs = { version = "0.2", features = ["tokio"] }
```

The async API includes:

- `Entry::content_async()` and `Entry::reader_async()` for asynchronous entry reads.
- `Entry::is_archive_async()` and `Entry::archive_async()` for archive inspection and expansion.
- `Statics::walk_stream()` for a cancellable stream of directory entries.
- `Statics::load_async()` for asynchronously collecting a directory.
- `UFS::read_all_async(concurrency)` for bounded concurrent batch reads.
- `UFS::expand_archives_async(keep)` for asynchronous archive expansion.

For example, once called from your Tokio or smol runtime:

```rust
async fn read_entries(files: &ufs::UFS) -> Result<(), ufs::Error> {
    let contents = files.read_all_async(8).await?;

    for bytes in contents {
        println!("{} bytes", bytes.len());
    }

    Ok(())
}
```

The `tokio` feature selects Tokio-backed filesystem operations. The `smol` feature uses smol for asynchronous execution. If both are enabled, the Tokio implementation is selected. Add the runtime and any stream utility crates your application uses as direct dependencies.

## Parallel processing

The default `parallel` feature enables Rayon-backed operations. To call the public parallel iterator methods from your application, add Rayon directly and import its prelude:

```toml
[dependencies]
ufs = { version = "0.2", features = ["parallel"] }
rayon = "1.12"
```

```rust
use rayon::prelude::*;
use ufs::UFS;

fn process(root: &str) -> Result<(), Box<dyn std::error::Error>> {
    let files = UFS::statics(root)?;

    let paths: Vec<String> = files
        .par_iter()
        .map(|entry| entry.path().display().to_string())
        .collect();

    let names: Vec<String> = files
        .into_par_iter()
        .map(|entry| entry.filename().to_owned())
        .collect();

    println!("{} paths and {} filenames", paths.len(), names.len());
    Ok(())
}
```

The parallel interfaces are:

- `UFS::par_iter()` yields borrowed `&Entry` values without consuming the collection.
- `(&ufs).into_par_iter()` also yields borrowed entries.
- `ufs.into_par_iter()` consumes the collection and yields owned `Entry` values.

Operations such as ordinary `Statics::files()` collection and `UFS::read_all()` also use Rayon internally when `parallel` is enabled. Ordered collections retain their original entry order.

## Remote storage

Enable `remote` support to read remote files through OpenDAL. Provider-specific features select the services available to `Remote::connect()`:

```toml
[dependencies]
ufs = { version = "0.2", features = ["remote-s3"] }
```

`Remote` is a read-only source. It can read an object, read a byte range, return a streaming reader, inspect metadata, or load a remote directory tree into a local `UFS` collection. Provider configuration is passed as key/value options to `Remote::connect()`.

```rust
use std::time::Duration;
use ufs::Remote;

async fn load_remote_assets() -> Result<(), ufs::Error> {
    let remote = Remote::connect(
        "s3",
        [
            ("bucket", "my-assets"),
            ("region", "eu-central-1"),
        ],
    )?
    .prefix("static")
    .max_files(10_000)
    .max_total(256 * 1024 * 1024)
    .timeout(Duration::from_secs(30));

    let assets = remote.load().await?;
    println!("Loaded {} remote entries", assets.len());

    Ok(())
}
```

The example must run inside a Tokio runtime. Supply the credentials and any additional options required by your selected storage provider. `Remote::load()` downloads the selected tree into owned entries; it enforces per-object, file-count, total-size, and timeout limits. `Remote::read()` and `Remote::reader()` can be used when the whole tree should not be loaded at once.

## Feature flags

The default feature set is:

```toml
default = ["parallel", "archives", "compression-ulz1"]
```

| Feature | Default | Description |
| --- | --- | --- |
| `parallel` | Yes | Enable Rayon-backed collection, batch operations, and parallel iterators. |
| `archives` | Yes | Enable the standard ZIP, TAR, and 7z archive support. |
| `archive-zip` | Through `archives` | Enable ZIP archive support. |
| `archive-tar` | Through `archives` | Enable TAR, TAR.GZ, and TAR.XZ support. |
| `archive-7z` | Through `archives` | Enable 7z archive support. |
| `archive-tar-bz2` | No | Add TAR.BZ2 support. |
| `archive-tar-zst` | No | Add TAR.ZST support. |
| `archive-cpio` | No | Enable CPIO archives. |
| `archive-iso` | No | Enable ISO images. |
| `archive-xar` | No | Enable XAR archives. |
| `archive-udf` | No | Enable UDF images. |
| `archive-rar` | No | Enable RAR archives. |
| `compression-ulz1` | Yes | Enable the built-in ULZ1 compression algorithm. |
| `compression-lz4` | No | Enable LZ4 compression. |
| `compression-zstd` | No | Enable Zstandard compression. |
| `compression-brotli` | No | Enable Brotli compression. |
| `compression-deflate` | No | Enable Deflate compression. |
| `async` | No | Enable the async stream interface dependency. Enable `tokio` or `smol` for runtime-backed APIs. |
| `tokio` | No | Enable Tokio-based asynchronous file access and directory streaming. |
| `smol` | No | Enable smol-based asynchronous access. |
| `mmap` | No | Enable memory mapping for disk-backed entries. |
| `remote` | No | Enable the OpenDAL remote source and its base memory service. |
| `remote-http` | No | Enable HTTP remote storage. |
| `remote-sftp` | No | Enable SFTP remote storage. |
| `remote-ftp` | No | Enable FTP remote storage. |
| `remote-webdav` | No | Enable WebDAV remote storage. |
| `remote-s3` | No | Enable Amazon S3-compatible storage. |
| `remote-gcs` | No | Enable Google Cloud Storage. |
| `remote-azure` | No | Enable Azure Blob Storage. |

Use `default-features = false` to opt out of the default feature set and explicitly select the capabilities your application needs.

## Configuration defaults

`bind_dir!` options can also be configured for a package or workspace instead of repeating them at every call site. The configuration is read in this order, from lower to higher precedence:

1. `[workspace.metadata.ufs]` in the workspace manifest.
2. `[package.metadata.ufs]` in the package manifest.
3. Environment variables named `UFS_<OPTION>`, such as `UFS_MAX_TOTAL=64MiB`.
4. Options written directly in the `bind_dir!` invocation.

Call-site options take precedence over all shared configuration.

## Limits and safety behavior

The crate applies explicit limits to directory traversal, disk reads, compression, and archive expansion. Defaults include:

| Operation | Default limit or behavior |
| --- | --- |
| Compile-time directory embedding | 100,000 files; 64 directory levels. |
| Compile-time embedded input | 64 MiB per file; 256 MiB total. |
| Runtime directory walking | 100,000 files; 64 directory levels. |
| `Entry::content()` for disk files | 512 MiB per file by default; configurable with `with_max_read()` or `Statics::max_read()`. |
| Compression/decompression | 64 MiB maximum uncompressed payload. |
| Archive expansion | 64 MiB per archive and member; 256 MiB total expanded data; 100,000 members; eight nested levels by default. |
| 7z decoder memory | 256 MiB by default. |
| Remote reads | 512 MiB per object, 100,000 files, and 256 MiB total by default; 60-second timeout. |

Limits can be tightened or relaxed through macro options, `Statics` configuration, `ufs::Limits` for archive operations, and the `Remote` builder methods. The archive nesting hard ceiling is 128 levels, even when unlimited nesting is requested.

Runtime directory roots must be real directories. Symlinks are skipped by default, archive paths are validated, and non-regular archive members are not materialized. Disk reads reject symlinks and non-regular files. On Unix, the final file open uses `O_NOFOLLOW` where available.

`Error` is marked `#[non_exhaustive]`; downstream `match` statements should include a wildcard arm so they remain compatible with future variants.

## API documentation

- [Crate documentation](https://docs.rs/ufs)
- [Crates.io](https://crates.io/crates/ufs)
- [Repository](https://github.com/p1mo/ufs)

## Development

Run the workspace test suite and the basic example from the repository root:

```sh
cargo test --workspace --all-targets
cargo run --example basic
```

## License

`ufs` is licensed under either of the following, at your option:

- [Apache License, Version 2.0](https://www.apache.org/licenses/LICENSE-2.0)
- [MIT License](https://opensource.org/license/mit/)
