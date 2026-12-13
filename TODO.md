# TODO

---

## Feature Flags
- [x] Put Rayon behind an optional feature flag (`parallel`). Without it, `par_iter()` / `IntoParallelIterator` are not exposed and internals (`read_all`, `expand_archives`, `Statics::files`) fall back to sequential code. *(`parallel` feature, on by default; `map_entries` / `map_dirs` fall back to sequential code)*
- [x] Put archive reading behind an optional feature flag. *(per format: `archive-zip`, `archive-tar`, `archive-7z`, umbrella `archives`)*
- [~] Put compression behind an optional feature flag. *(decision: not gated. ULZ1 has no dependencies, so a feature would only add `cfg` noise; revisit when a second algorithm brings dependencies)*
- [x] Allow individual archive formats to be enabled independently. *(`archive-zip`, `archive-tar`, `archive-7z`)*
- [x] Allow individual compression algorithms to be enabled independently. *(`compression-ulz1` is on by default; `compression-lz4`, `compression-zstd`, `compression-brotli`, `compression-deflate` are opt-in)*
- [x] Avoid unnecessary dependencies by only compiling enabled features. *(optional dependencies in `ufs-base`; `cargo tree --no-default-features` shows 4 crates, the default tree 72 instead of 93)*
- [x] Forward every `ufs` feature to `ufs-macros`. The macro crate currently always compiles `flate2`, `lzma-rs`, `sevenz-rust2`, `tar` and `zip`, even when `archives` is never used. *(`ufs-macros` has the same `archive-*` features and `ufs` forwards them)*
- [x] Trim dependency features: `sevenz-rust2` is built with `compress` although the crate only reads 7z; audit the default features of `zip`, `flate2` and `tar` the same way. *(done: `sevenz-rust2` without `compress`; `zip` without `deflate-zopfli`, `aes-crypto`, `time`; `tar` without `xattr`; `flate2` already minimal. Finer per-codec features for zip (zstd/bzip2 need C code) are possible but not added)*
- [x] Decide the `default` feature set. Keep today's behavior as the default for the 0.1.x line, and slim it down in the next minor release. *(default stays `parallel`, `archives`, `compression-ulz1`)*
- [x] Emit a clear `compile_error!` when a macro option needs a feature that is not enabled (for example `archives = true` without any `archive-*` feature). *(`bind_dir!(archives = true)` without a format feature: compile error naming the features)*
- [x] Add `async` / `tokio` features (see [Async Support](#async-support-sync--async)). *(`async` pulls `futures-core`. `tokio` and `smol` are the runtimes. When both are on, `tokio` wins.)*
- [~] Document the full feature matrix in the README and add `[package.metadata.docs.rs] all-features = true` with `doc(cfg(...))` badges. *(README has the feature table; docs.rs metadata and `doc(cfg)` on `parallel`, `tokio`/`smol` and `remote` are in.)*

## Compression & Performance
- [x] Enhance ULZ1 compression with additional high-performance compression and decompression crates. *(lz4_flex, zstd, brotli, flate2 raw deflate)*
- [x] Evaluate major, well-maintained Rust compression libraries. *(see [docs/compression.md](docs/compression.md); numbers are from 2026-11-29 and were not re-measured here)*
- [x] Prioritize compression speed, decompression speed, efficiency, and low resource overhead. *(ULZ1 stays the default; zstd is the documented all-rounder)*
- [x] Keep ULZ1 as the zero-dependency default. Other algorithms keep their own magic bytes so `Entry::content()` can detect the algorithm without a per-entry tag. *(`ULZ1` / `ULZ4` / `ULZS` / `ULZB` / `ULZD` plus a u32le length)*
- [x] Add an `algorithm` option to `bind_dir!` (see [Macro Improvements](#macro-improvements)). The generated code should only reference constructors that exist when the matching feature is on, so a missing feature becomes a normal compile error. *(compile error names `compression-*`)*
- [x] Add `decompress_with_limit` so runtime decompression uses the entry's declared size as its limit instead of the fixed `MAX_UNCOMPRESSED` (required once macro limits are configurable). *(`decompress_with_limit` added in ufs-base and re-exported; `Entry::content` already compares the declared size with the entry size)*
- [x] Look at embedding size: de-duplicate identical payloads (by content hash) and skip compression for already-compressed formats (png, jpg, zip, mp4, ...). *(equal blobs share one static; `skip_compressed` defaults to true via `looks_incompressible`. Tested)*
- [x] Add `criterion` benchmarks for every algorithm and level (ratio, compress speed, decompress speed). *(`ufs-base/benches/compress.rs`; `cargo test --all-targets` runs each once. Full timings in docs/compression.md are from the earlier measurement, not a new run)*

### Example Compression Features

| Feature Flag | Rust Crate | Algorithm |
|---|---|---|
| `compression-lz4` | `lz4_flex` | LZ4 |
| `compression-zstd` | `zstd` | Zstandard |
| `compression-brotli` | `brotli` | Brotli |
| `compression-deflate` | `flate2` | Deflate / Gzip |
| `compression-ulz1` | Internal | ULZ1 |

*Selected. `compression-ulz1` is on by default. Deflate is raw deflate, not a gzip wrapper. LZ4 has one speed.*

## Archive Support
- [x] Use `hivepack = "0.14.0"` for every archive format, including zip, tar, gzip, xz, bzip2, zstd and 7z. *(cpio, iso, xar, udf, rar stay opt-in. CPIO is a hand-built newc fixture. ISO and XAR are built in the test. UDF is `tests/fixtures/hello.udf`. RAR is a stored RAR 5 archive.)*
- [x] Support individual archive formats through separate project-level feature flags. *(see 7)*
- [x] Investigate additional archive formats supported by Rust crates (for example `tar.zst`, `tar.bz2`). *(`archive-tar-bz2` and `archive-tar-zst`, with round-trip tests)*
- [x] Avoid pulling in archive formats that are not explicitly enabled. *(optional dependencies per format)*
- [x] Replace the duplicated extension lists (`is_archive_name`) and magic-byte checks (`detect`) with one format table that is gated per feature. *(one `FORMATS` table in `ufs-base/src/archive.rs`)*
- [x] Replace the `String` errors in `archive.rs` with a structured error (`Escape`, `TooLarge`, `TooMany`, `Nesting`, `Unsupported`, `Corrupt`) so callers can match on them and the macro can format them. *(`ArchiveError`: `Unsupported`, `UnsafePath`, `TooLarge`, `TooMany`, `Corrupt`; no `Nesting` variant because deeper archives stay plain files)*
- [~] Add a compression-ratio limit (`max_ratio`) as an additional zip-bomb guard next to the size limits. *(decision: not added. Output is already bounded by `max_member` / `max_total`, so CPU and memory are bounded too; a ratio limit would also reject legitimate, highly compressible data such as zero-filled files)*

### Example Archive Features

| Feature Flag | Hivepack Feature | Archive Format |
|---|---|---|
| `archive-zip` | `zip` | ZIP |
| `archive-tar` | `tar` | TAR |
| `archive-7z` | `sevenz` | 7-Zip |
| `archive-rar` | `rar` | RAR (reading) |
| `archive-cpio` | `cpio` | CPIO |
| `archive-iso` | `iso` | ISO 9660 |
| `archive-udf` | `udf` | UDF |
| `archive-xar` | `xar` | XAR |

*Feature names checked against hivepack 0.14.0. `archive-tar-bz2` and `archive-tar-zst` are hivepack's `bzip2` and `zstd` features on top of `archive-tar`.*

### Possible Archive Backend Consolidation

- [x] Investigate whether all existing archive implementations and dependencies could be replaced with the latest `hivepack` version (`0.14.0`). *(yes, later: zip, tar, gzip, xz, bzip2, zstd and 7z readers are hivepack. The earlier "no" in `handoff/hivepack-evaluation.md` was overridden. UnRAR stays in hivepack's license metadata even with `rar` off, and `deny.toml` allows it. Writers stay dev-dependencies.)*

Potential benefits:
- Use hivepack as a unified backend for all supported archive formats.
- Replace individual archive crates wherever hivepack provides suitable functionality.
- Map project-level feature flags to the corresponding hivepack features.
- Reduce dependency duplication, maintenance overhead, and unnecessary compilation.
- Keep unsupported or unsuitable formats independently implemented where necessary.

## Nested Archive Reading & Depth Control
- [x] Add a configurable `Option<usize>` setting to control nested archive reading. *(`Limits::nesting: Nesting`)*
- [x] Always read the root archive when its format is enabled. *(`Nesting::Off` still reads the root; tested)*
- [x] Support the following depth behavior: *(`Nesting::from(Option<usize>)`: None = Off, Some(0) = Unlimited, Some(n) = Depth(n))*

| Setting | Behavior |
|---|---|
| `None` | Disable nested archive reading. |
| `Some(0)` | Unlimited nested archive reading. |
| `Some(1..)` | Read nested archives up to the specified depth. |

- [x] Replace the hard-coded `MAX_NEST = 8` in `archive.rs` with this setting. The default stays `Some(8)` so current behavior does not change. *(`MAX_NEST` stays as the default value)*
- [x] `Some(0)` (unlimited) is still bounded by the file-count, member-size and total-size limits. *(hard ceiling `ABSOLUTE_MAX_NESTING` = 128, tested with a 148-level chain)*
- [x] Decide what happens at the depth cap: keep the nested archive as a plain file (current behavior) or return an error. *(decision: keep it as a plain file, as before)*
- [x] Expose the setting in the macro (`archive_depth`), on `Statics`, and on `Entry::archive` / `UFS::expand_archives`. *(macro `archive_depth = none | unlimited | 0 | n`)*
- [x] Optional: an enum (`Off`, `Depth(n)`, `Unlimited`) may be clearer than `Option<usize>` where `0` means unlimited. Keep `Option<usize>` if the current API is preferred. *(implemented as `Nesting`)*

## Macro Improvements
- [x] Make all macro arguments optional, except for `path`, which must remain required. *(Already the case in `parse_args`; keep it covered by tests.)*
- [x] Replace the hand-written option parser (`seen: [bool; 6]` with magic slot numbers `0..5`, and a separate special case for `compress`) with one table-driven option registry (name, value kind, default, docs). The same table drives parsing, duplicate detection, "unknown option, did you mean ...?" errors and the option table in the `bind_dir!` docs. *(one `seen` list and per-name tables: `FLAG_OPTIONS`, `NUMERIC_OPTIONS`, `compress`; unknown options are reported before the value is checked)*
- [x] Parse real `proc_macro` tokens (string, integer and ident literals) instead of `input.to_string()` followed by a custom unescaper. This keeps spans, so errors can point at the exact option instead of the whole macro call. Make `take_string` / `take_raw_string` unnecessary. *(`ufs-macros/src/syntax.rs`; `compile_error!` tokens carry the option span)*
- [x] Emit byte data with `proc_macro::Literal::byte_string` (stable since Rust 1.79, MSRV is 1.85) instead of building a huge `b"..."` string with `format!` and re-parsing it. This should cut compile time and memory for large or compressed payloads. *(done with placeholder identifiers swapped for `Literal::byte_string` after parsing, so `render` stays unit-testable. Measured once: 24 MiB input, ~8 MB compressed output, rebuild after touching the file 1.42-1.47 s before, 0.96-0.97 s after; binary size unchanged)*
- [~] Build error messages from the active limits (they currently contain literal "64 MiB", "256 MiB", "100000 files", "8 levels", "64 levels"). *(macro and archive errors name the configured value; the walker's `Error::Limit(&'static str)` messages are generic)*
- [~] Rebuild tracking: a newly added file in the embedded directory does not trigger a rebuild, because only existing files are tracked with `include_bytes!`. Use `proc_macro::tracked_path` where available, or document / provide a `build.rs` helper (`cargo:rerun-if-changed=<dir>`). *(cannot be fixed on stable: `proc_macro::tracked_path` is unstable. Workaround for users documented in the README: a `build.rs` with `cargo:rerun-if-changed=<dir>`)*
- [x] Respect `CARGO_TARGET_DIR` and a configurable target path in the "refuse to embed target dir" check instead of assuming `<manifest>/target`. *(`target_dirs`: `CARGO_TARGET_DIR` / `CARGO_BUILD_TARGET_DIR` (relative paths against the cwd of `rustc`), `<crate>/target` and `<workspace root>/target`; a `target-dir` only in `.cargo/config.toml` is not detected, documented in the README)*
- [x] Add optional filters: `include = "**/*.png"`, `exclude = "**/*.tmp"`, `hidden = false` (skip dot-files), and a `follow_symlinks = false` switch (default stays "skip symlinks"). *(same knobs on `Statics`. A followed link is resolved at walk time and later read with `O_NOFOLLOW`)*
- [x] Add `algorithm = ulz1 | lz4 | zstd | ...` once more compression backends exist; `compress = fast | balanced | max` keeps working and means "ULZ1 at that level" by default.
- [x] Sort generated entries by path (already done for directory files, but archive members are appended afterwards) and let `UFS::get` use binary search or a lazily built index instead of a linear scan. *(macro output is sorted in `Path` order and `UFS::get` uses it)*
- [x] Add `trybuild` compile-fail tests so every macro error message and span is tested. *(not `trybuild` snapshots: those differ between rustc versions. `tests/compile_fail.rs` runs `cargo check` and asserts the error names the feature or the unknown option.)*

## Configurable Macro Limits
- [x] Make all hardcoded limits inside macros configurable and overridable by the user. *(numeric macro options for every embed and archive limit)*
- [x] Allow users to adjust internal limits through optional macro arguments or configuration options. *(see the options table in the README)*
- [x] Keep sensible default values while allowing users to customize them without modifying the library source code. *(`bind_dir!` options, and `Statics` / `Entry` / `UFS` limits)*
- [~] Introduce one shared `Limits` struct (with `Default`) instead of separate constants in `ufs-macros/src/lib.rs`, `archive.rs`, `compress.rs` and `statics.rs`. *(archive limits are one `Limits` struct; walk limits are `Statics::max_files/max_depth` and the macro keeps a private `Caps`; ULZ1 and the 512 MiB disk read are still constants)*
- [~] Reject nonsense values with a clear compile error (zero, overflow, above the absolute ceiling). The absolute ceilings stay fixed: ULZ1 stores its length as `u32`, and `usize` arithmetic must not overflow. *(overflow and non-numbers are rejected, and `max_file_size` is checked against the ULZ1 ceiling with `compress`; zero is still accepted)*
- [x] Accept plain integers and size units, for example `max_total = 512 * 1024 * 1024` or `max_total = "512MiB"`. *(whole numbers, products and `KiB` / `MiB` / `GiB` suffixes, quoted or not. Zero is rejected except `max_depth` and `archive_depth`. Byte ceiling 1 TiB)*

Current hardcoded limits and proposed overrides:

| Current limit | Where | Default | Proposed macro option |
|---|---|---|---|
| `MAX_FILES` | macro, `archive.rs`, `statics.rs` | 100,000 | `max_files` |
| `MAX_DEPTH` (directory depth) | macro, `statics.rs` | 64 | `max_depth` |
| `MAX_TOTAL` | macro, `archive.rs` | 256 MiB | `max_total` |
| `compress::MAX_UNCOMPRESSED` (per embedded file) | macro, `compress.rs` | 64 MiB | `max_file_size` |
| `archive::MAX_MEMBER` | `archive.rs` | 64 MiB | `max_member_size` |
| `archive::MAX_NEST` | `archive.rs` | 8 | `archive_depth` (see nested archive section) |
| `Entry::MAX_DISK_READ` (runtime only) | `entry.rs` | 512 MiB | `Statics::max_read(..)` builder method |

Also configurable (defaults stay as they are):

| Current default | Proposed option |
|---|---|
| `read = true` | `read` (already exists) |
| `archive_entry = true` | `archive_entry` (already exists) |
| Hash-chain depth of `fast` / `balanced` / `max` = 1 / 32 / 256 | stays tied to `compress` levels; the ULZ1 format constants (`MIN_MATCH`, `MAX_MATCH`, `MAX_DISTANCE`) are part of the file format and stay fixed |

- [x] Runtime counterpart: `Statics::new(path).limits(Limits { .. })`, `Entry::archive_with(limits)`, so runtime and compile-time limits behave the same. *(`Statics::limits/max_files/max_depth`, `Entry::archive_with`, `UFS::expand_archives_with`)*
- [x] Optional: allow workspace-wide defaults through an environment variable (`UFS_MAX_TOTAL=...`) or `[package.metadata.ufs]`. *(precedence: built-in, then `[workspace.metadata.ufs]`, then `[package.metadata.ufs]`, then `UFS_*`, then the call. Tested without setting the process environment)*
- [x] Add tests for every limit: at the limit passes, one over fails, and the error message names the configured value. *(archive, walk and macro limits, plus a disk read one byte over `with_max_read`. The default cap is `MAX_DISK_READ` (512 MiB); the test does not allocate 512 MiB. ULZ1 refuses an input one byte over 64 MiB.)*

## Async Support (Sync + Async)
The crate stays synchronous by default. Async is added on top through feature flags, without a second implementation of the security checks.

- [x] Keep the existing sync API unchanged and enabled without any async feature. Async is purely additive.
- [x] Split a sans-IO core (pure functions on bytes: decompress, archive detect / expand, path sanitize, limits) from thin I/O adapters. The sync adapter uses `std::fs`; the async adapter uses `tokio::fs`. Both call the same core, so the symlink, path-escape and size checks cannot drift apart. *(`open_options`, `check_path_kind`, `check_handle`, `check_compressed` in `entry.rs`)*
- [x] Do not make `bind_dir!` async. It runs at compile time and stays sync.

### Feature flags

| Feature Flag | Purpose |
|---|---|
| `async` | Pulls `futures-core`. No methods of its own. |
| `tokio` | `tokio::fs` + `spawn_blocking`. Implies `async`. `walk_stream` uses `read_dir` with 8-way concurrency. The public async reader is `tokio::io::AsyncRead`. |
| `smol` | Same methods when `tokio` is off, via `smol::unblock`. Implies `async`. Not a third `async-std` runtime. |

### API sketch
- [x] `Entry::content_async()` returns `Cow<[u8]>` like `content()`. Embedded (`Bytes`, `Owned`) and `Omitted` entries resolve immediately without spawning anything; only `Disk`, large `Compressed` payloads and archives do real async work.
- [x] `Entry::archive_async()`, `UFS::read_all_async(concurrency)`, `UFS::expand_archives_async(keep)`.
- [x] `Statics::load_async()` and `Statics::walk_stream()` returning `impl Stream<Item = Result<Entry, Error>>`. *(`walk_stream` on `tokio` is native `read_dir`. `load_async` stays on the blocking pool.)*
- [x] Naming: `_async` suffix on the existing types (simple, discoverable) vs a mirrored `ufs::asynch` module. Decide before the first release. *(`_async` suffix)*
- [x] Streaming reads for large files: `Entry::reader()` returns `impl Read` (sync) and `impl AsyncRead` (async), so a file no longer has to be loaded completely into memory (today up to 512 MiB). *(`reader()` ignores `max_read`; compressed embeds are still decoded up front)*
- [x] Phase 1 for the async walk: run the existing sync `Walker` inside `spawn_blocking` and send entries through a bounded channel. Phase 2: native `tokio::fs::read_dir` with bounded concurrency. *(phase 2 is `walk_stream` on `tokio`: at most 8 directory listings at once. `smol` without `tokio` still uses the sync walker on `smol::unblock`.)*

### Rules to follow
- [x] CPU-heavy work (ULZ1 / zstd decompression, archive expansion, compression, anything using Rayon) must run through `spawn_blocking` or a oneshot from `rayon::spawn`. Never call `par_iter()` directly on an async worker thread. Use a size threshold (for example 64 KiB) below which decompression runs inline. *(`INLINE_DECODE_MAX` = 64 KiB of compressed bytes. `benches/async_io.rs` compares sync and async; it does not retune the constant)*
- [x] Public futures and streams are `Send + 'static`-friendly. Avoid bare `async fn` in public traits; return `impl Future + Send` or use `trait-variant`. Add compile-time `assert_send_sync` tests for `Entry`, `UFS` and every returned future. *(`tests/async_io.rs` checks `content_async`, `read_all_async`, `load_async`, `WalkStream`, `EntryAsyncReader`. No public async trait)*
- [x] `tokio::fs::OpenOptions` supports `custom_flags` on Unix, so the async path can reuse the same no-follow open. Share one validation function (symlink check, regular file, size limit) between sync and async.
- [x] Document cancellation safety for each async method. Timeouts are the caller's responsibility (`tokio::time::timeout`), except for remote backends, which get configurable timeouts.
- [x] Remote reading (OpenDAL) is async-native. Build it on the `tokio` feature and offer the sync API through a blocking adapter. Detect an already running runtime (`Handle::try_current`) so the blocking adapter never calls `block_on` inside async code.
- [x] Parity tests: run the same fixtures (`examples/files`, `examples/archives`) through the sync and async APIs and compare results (`#[tokio::test]`). *(a scratch tree, not the example directories themselves: `load_async` matches `files()`, and embedded `content_async` matches the bytes)*
- [x] Doctests for both flavors, gated with `#[cfg(feature = "...")]`. *(the async doctest lives on `content_async`, which is compiled only with `tokio`)*
- [x] `criterion` benchmark: sync vs async overhead and the best `spawn_blocking` threshold. *(bench exists. The threshold stays 64 KiB; this session did not run a long enough measurement to replace it)*

### Tests & benchmarks
Covered by the three checked items at the end of "Rules to follow".

## Remote Filesystem Reading
- [x] Add optional remote filesystem support for reading arbitrary files, not just archives. *(`Remote`, feature `remote`)*
- [x] Evaluate **Apache OpenDAL (`opendal = "0.59.5"`)** as the unified remote storage backend. *(pinned `=0.59.5`; 0.60 needs rustc 1.95, above this crate's MSRV)*
- [x] Support remote files through the existing required `path` argument. *(decision: not via `bind_dir!` or `Statics::new`. Those stay local paths. `Remote::read` / `load` take a path relative to a prefix inside an operator)*
- [x] Provide a unified interface for local and remote file reading. *(remote downloads become `Entry::bytes` inside a `UFS`, so `content` and archive expansion match the local types)*
- [x] Allow each remote storage provider to be enabled independently through Cargo feature flags. *(no `remote-smb`: OpenDAL 0.59.5 has no SMB service)*
- [x] Keep remote filesystem dependencies optional.
- [x] Support arbitrary file types, including archives, images, documents, videos, audio, and binary files. *(bytes in, bytes out)*
- [x] Build the remote layer on the async support above (`remote-*` features imply `tokio`).

### Supported Remote Backends

| Feature Flag | OpenDAL Feature | Storage / Protocol |
|---|---|---|
| `remote-http` | `services-http` | HTTP / HTTPS |
| `remote-sftp` | `services-sftp` | SFTP |
| `remote-ftp` | `services-ftp` | FTP |
| `remote-webdav` | `services-webdav` | WebDAV |
| `remote-smb` | — | Not available. OpenDAL 0.59.5 has no SMB service. |
| `remote-s3` | `services-s3` | AWS S3, MinIO, Cloudflare R2 |
| `remote-gcs` | `services-gcs` | Google Cloud Storage |
| `remote-azure` | `services-azblob` | Azure Blob Storage |

### General File Reading
- [x] Read arbitrary files directly from remote storage without requiring manual downloads.
- [x] Support reading files as byte streams. *(`Remote::reader` → `opendal::Reader`)*
- [x] Support ranged reads and seeking wherever the backend allows them. *(`read_range`. Seeking past what a service supports is that service's error)*
- [x] Support listing remote directories and retrieving file metadata where available. *(`load` lists recursively; `stat` returns `opendal::Metadata`)*
- [x] Preserve the existing local filesystem reading functionality.
- [x] Allow existing and future file format readers to consume remote data. *(`open_archive` downloads, then `expand_with`)*
- [x] Use temporary caching as a fallback when a format requires seeking or the backend lacks the required capabilities. *(the archive path holds the object in memory for the expand. There is no on-disk cache)*
- [x] Apply the same `Limits` (max file size, max total, max files) to remote reads. *(`max_read`, `max_files`, `max_total`; archive `Limits` on `open_archive`)*

### Archive Integration
- [x] Integrate remote reading with the existing archive detection and extraction pipeline.
- [x] Reuse existing archive feature flags and nested archive depth configuration. *(`open_archive` takes `Limits`, so nesting is the same knob)*
- [x] Allow nested archives to be read directly from remote sources where supported. *(one download of the outer archive, then the local expander. Members are not fetched as separate objects)*

### Authentication & Reliability
- [x] Support provider-specific authentication and configuration. *(string pairs passed to `Operator::via_iter`)*
- [x] Support custom endpoints for S3-compatible storage. *(the `endpoint` option; not exercised against a live server here)*
- [x] Handle authentication failures, network errors, timeouts, and interrupted reads. *(OpenDAL errors become `Error::Io`. Each call has a timeout, default 60s. Dropping the future cancels the wait)*
- [x] Never expose credentials or access tokens in logs. *(`Debug` prints scheme, prefix and limits. `redact` strips secret-shaped `key=value` pairs. Tested)*
- [x] Respect individual backend capabilities instead of assuming every provider supports identical operations. *(calls are the ones OpenDAL models; a service that cannot range-read or list returns its own error. No capability probe)*
- [x] Add mock-based and integration tests for supported providers. *(`tests/remote.rs`: memory service, and `remote-http` against a local HTTP server. No live S3/SFTP/GCS/Azure in this environment.)*

## Crate Layout & Publishing
- [x] `ufs-macros` includes `../../src/archive.rs` and `../../src/compress.rs` with `#[path = ...]`. Files outside the crate directory are not part of the published package, so the published `ufs-macros` may not build. **Verify** with `cargo package --list -p ufs-macros` and `cargo publish --dry-run`. *(fixed: shared code now lives in `ufs-base`; `cargo package --workspace` verifies all three crates)*
- [x] Fix by moving the shared, sans-IO code (compress, archive, `Limits`, format table) into an internal crate (`ufs-base`) that both `ufs` and `ufs-macros` depend on. This also removes the `#[allow(dead_code)]` workarounds and makes feature forwarding straightforward. *(done as `ufs-base` (compress + archive). `Limits` and the format table follow with the limits work)*
- [x] Add `cargo package` / `cargo publish --dry-run` to CI for both crates. *(`package` job in `.github/workflows/ci.yml`; not run on GitHub yet)*

## Found and fixed during the production-readiness audit
- [x] **Critical (unreleased tree):** `ufs-macros` 0.1.6 could not have been published: `#[path = "../../src/..."]` points outside the package, so the packaged crate fails to build. crates.io currently has `ufs` up to 0.1.7 and `ufs-macros` up to 0.1.5, so no released version is affected. Fixed with `ufs-base`.
- [x] **Crate name decided by the owner: keep `ufs-base`.** An older `ufs-base` 0.1.0 exists on crates.io (an earlier, different "core for ufs"). It is untouched: `ufs` 0.1.5 / 0.1.6 and `ufs-macros` 0.1.4 require `^0.1.0`, which does not match 0.2.0, so they keep resolving the old crate. The new `ufs-base` is published as **0.2.0**.
- [x] `rust-version = "1.85"` was wrong; the real MSRV is 1.93 (see Testing & CI).
- [x] One ordinary `.gz` / `.xz` file made `archives = true` fail the whole walk or compile. A bare gzip/xz stream now counts as an archive only if a tar header follows.
- [x] Tar files without a `.tar` extension were never recognised on disk (the sniff buffer was 1 byte too short). Old v7 tars without the `ustar` magic are now recognised by header checksum.
- [x] `Limited` returned an error instead of EOF for a stream that ends exactly at the cap.
- [x] Windows drive prefixes (`C:`) in member names are rejected (they replace the base directory when joined on Windows). Docs no longer claim a leading `/` is rejected; it is stripped, like GNU tar.
- [x] The lazy walker and the parallel walk disagreed by one level on `MAX_DEPTH`; the parallel walk now also stops at the file limit while walking, not after indexing everything.
- [x] Added `#![warn(missing_docs)]` and fixed the two `cargo doc` warnings.
- [x] `compress_many` panics (`expect`) if a worker panics; return an error instead. *(worker panic is now returned as an error)*
- [x] 7z: a crafted header may declare a huge LZMA dictionary. *(`Limits::max_decoder_memory` (default 256 MiB). hivepack sizes its window to the output, so the reader also refuses a declared dictionary above the limit before decoding. Macro option `archive_max_decoder_memory`.)*
- [x] `read_one` rejects archives larger than 64 MiB (`MAX_MEMBER`) even at top level, while `Entry::content` reads up to 512 MiB. Decide, and make it part of `Limits`. *(new `Limits::max_compressed` (default unchanged, 64 MiB) separates it from the member limit)*
- [x] The macro assumes the target dir is `<manifest>/target`; wrong for workspace members, and a relative `CARGO_TARGET_DIR` is not resolved against the right base. *(see line 100)*
- [x] Duplicate member paths inside one archive are accepted silently (first wins in `UFS::get`). Decide: reject or document. *(decision: keep the behavior and document it (README, test): both nodes are returned in archive order, `UFS::get` returns the first)*
- [x] README still documents the deprecated `UFS::entry` / `UFS::r#static` and the old 1.85 MSRV. *(README updated; feature matrix follows with the feature flags)*

## Hardening & Correctness (found while reviewing the code)
- [x] `open_nofollow` hard-codes `0x20000` as `O_NOFOLLOW` for `target_os = "linux"`. The value differs between architectures (for example arm / aarch64 use another value), so the protection could silently not apply there. **Verify on aarch64**, then use `libc::O_NOFOLLOW` (a constant, no `unsafe` needed) or `rustix` / `cap-std`. *(fixed: `libc::O_NOFOLLOW`; a test proves the flag works on the test arch. Still to run on real aarch64 CI)*
- [x] No no-follow open exists for macOS / BSD (the code is Linux-only) or Windows. Use `cfg(unix)` with `libc::O_NOFOLLOW`, and a reparse-point check on Windows. *(Unix done via libc; Windows uses FILE_FLAG_OPEN_REPARSE_POINT + a handle check, compiled and tested only on Linux so far)*
- [x] `read_disk` checks `symlink_metadata` and then opens the file (time-of-check / time-of-use gap). After opening, check `file.metadata()` on the handle (regular file, size limit) instead. *(fixed: authoritative checks on the open handle; O_NONBLOCK so a swapped-in FIFO cannot hang the open)*
- [x] `UFS::get` scans all entries (O(n)). Use binary search on sorted entries or a lazily built index. *(binary search on sorted collections, linear scan otherwise)*
- [x] `Entry` has public fields (`size`, `depth`, `path`, `filename`). Switch to accessor methods and `#[non_exhaustive]` so the layout can change without a breaking release. *(0.2.0: fields are `pub(crate)`, accessors are the public API, `Entry` is `non_exhaustive`.)*
- [x] Reduce overlapping constructors (`UFS::embedded` / `UFS::entry`, `statics` / `r#static`) and mark duplicates as deprecated before 0.2. *(`UFS::entry` and `UFS::r#static` deprecated since 0.1.9)*
- [x] Add a streaming reader for large disk files (see Async Support) and an optional `mmap` feature. *(`Entry::reader` / `reader_async`; `Entry::map` behind `mmap`. An empty file is an error: `Mmap` has no anonymous map)*