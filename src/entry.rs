use std::borrow::Cow;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::error::Error;
use crate::set::UFS;
use ufs_base::archive::Limits;
use ufs_base::compress::Algorithm;

/// Largest file [`Entry::content`] will read from disk in one call, unless
/// [`Entry::with_max_read`] or [`crate::Statics::max_read`] says otherwise.
pub const MAX_DISK_READ: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone)]
enum Source {
    /// Uncompressed bytes baked into the binary.
    Bytes(&'static [u8]),
    /// Compressed payload. `Entry::size` is the uncompressed length.
    Compressed(&'static [u8]),
    /// Read from `Entry::path` when [`Entry::content`] is called.
    Disk,
    /// Read from this path. The stored [`Entry::path`] may be the symlink that
    /// was resolved when the entry was discovered, so a later swap of that
    /// link cannot change what is read.
    Linked(PathBuf),
    /// Discovered at compile time with `read = false`.
    Omitted,
    /// Bytes owned by this entry. Used for archive members.
    Owned(Vec<u8>),
}

/// One file, either embedded at compile time or found on disk.
///
/// The layout is not public. Use [`Entry::size`], [`Entry::depth`], [`Entry::path`]
/// and [`Entry::filename`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Entry {
    /// Uncompressed size in bytes, captured when the entry was discovered.
    pub(crate) size: u64,
    /// Number of parent directories in the entry's relative path.
    ///
    /// `demo.txt` is depth `0`. `nested/demo.txt` is depth `1`.
    /// For on-disk entries this is relative to the walk root, not the
    /// absolute path.
    pub(crate) depth: usize,
    /// Relative path for embedded entries, absolute path for on-disk entries.
    /// Embedded paths always use `/` separators.
    pub(crate) path: PathBuf,
    /// Final path component.
    pub(crate) filename: String,
    source: Source,
    /// Cap for [`Entry::content`] on a disk file. [`Entry::reader`] ignores it.
    max_read: u64,
}

impl Entry {
    /// Uncompressed size in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Number of parent directories in the relative path.
    pub fn depth(&self) -> usize {
        self.depth
    }

    /// Stored path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Final path component.
    pub fn filename(&self) -> &str {
        &self.filename
    }

    /// Cap [`Entry::content`] for a disk read. `0` rejects every non-empty file.
    /// [`Entry::reader`] does not use this limit.
    pub fn with_max_read(mut self, max_read: u64) -> Self {
        self.max_read = max_read;
        self
    }

    /// The codec of a compressed embed, if the magic is one this crate knows.
    pub fn algorithm(&self) -> Option<Algorithm> {
        match &self.source {
            Source::Compressed(bytes) => Algorithm::of_blob(bytes),
            _ => None,
        }
    }

    /// Path opened for a disk read: the resolved target of a followed symlink,
    /// otherwise [`Entry::path`].
    pub fn disk_path(&self) -> Option<&Path> {
        match &self.source {
            Source::Disk => Some(&self.path),
            Source::Linked(target) => Some(target),
            _ => None,
        }
    }

    pub(crate) fn linked(logical: PathBuf, target: PathBuf, depth: usize, size: u64) -> Self {
        let filename = logical
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            size,
            depth,
            path: logical,
            filename,
            source: Source::Linked(target),
            max_read: MAX_DISK_READ,
        }
    }

    /// Embedded, uncompressed file. `size` is `bytes.len()`.
    pub fn embedded(relative: &str, bytes: &'static [u8]) -> Self {
        let (path, filename, depth) = split_relative(relative);
        Self {
            size: bytes.len() as u64,
            depth,
            path,
            filename,
            source: Source::Bytes(bytes),
            max_read: MAX_DISK_READ,
        }
    }

    /// Embedded ULZ1 payload. `raw_size` is the uncompressed length.
    pub fn compressed(relative: &str, raw_size: u64, bytes: &'static [u8]) -> Self {
        let (path, filename, depth) = split_relative(relative);
        Self {
            size: raw_size,
            depth,
            path,
            filename,
            source: Source::Compressed(bytes),
            max_read: MAX_DISK_READ,
        }
    }

    /// Path and size only. [`Entry::content`] returns [`Error::MissingContent`].
    pub fn omitted(relative: &str, size: u64) -> Self {
        let (path, filename, depth) = split_relative(relative);
        Self {
            size,
            depth,
            path,
            filename,
            source: Source::Omitted,
            max_read: MAX_DISK_READ,
        }
    }

    pub(crate) fn local(absolute: PathBuf, depth: usize, size: u64) -> Self {
        let filename = absolute
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            size,
            depth,
            path: absolute,
            filename,
            source: Source::Disk,
            max_read: MAX_DISK_READ,
        }
    }

    /// Owned bytes with the same interface as [`Entry::embedded`].
    ///
    /// Use this when the buffer is not `'static`: a user struct, a decoded
    /// archive member, or anything else built at runtime.
    pub fn bytes(relative: &str, bytes: Vec<u8>) -> Self {
        let (path, filename, depth) = split_relative(relative);
        let size = bytes.len() as u64;
        Self {
            size,
            depth,
            path,
            filename,
            source: Source::Owned(bytes),
            max_read: MAX_DISK_READ,
        }
    }

    pub(crate) fn owned(path: PathBuf, depth: usize, bytes: Vec<u8>) -> Self {
        let filename = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let size = bytes.len() as u64;
        Self {
            size,
            depth,
            path,
            filename,
            source: Source::Owned(bytes),
            max_read: MAX_DISK_READ,
        }
    }

    /// `true` when the file name or payload looks like zip, tar, tar.gz, tar.xz, or 7z.
    pub fn is_archive(&self) -> bool {
        if ufs_base::archive::is_archive_name(&self.filename) {
            return true;
        }
        match &self.source {
            Source::Bytes(bytes) => ufs_base::archive::is_archive_bytes(bytes),
            Source::Owned(bytes) => ufs_base::archive::is_archive_bytes(bytes),
            Source::Disk => sniff_disk(&self.path),
            Source::Linked(target) => sniff_disk(target),
            Source::Compressed(_) | Source::Omitted => false,
        }
    }

    /// Read this entry as an archive. Members are ordinary [`Entry`] values in a [`UFS`].
    ///
    /// Paths look like `{archive}/{path inside}`. Nested archives are expanded
    /// up to 8 levels. The archive file itself is not in the returned list;
    /// [`UFS::archive`] keeps it, and so does `archive_entry = true`.
    pub fn archive(&self) -> Result<UFS, Error> {
        self.archive_with(&Limits::default())
    }

    /// Like [`Entry::archive`], with explicit [`Limits`].
    pub fn archive_with(&self, limits: &Limits) -> Result<UFS, Error> {
        if !self.is_archive() {
            return Err(Error::Archive(format!(
                "{} is not an archive",
                self.path.display()
            )));
        }
        let bytes = self.content()?;
        let nodes = ufs_base::archive::expand_with(bytes.as_ref(), &self.filename, false, limits)
            .map_err(|err| Error::Archive(err.to_string()))?;
        Ok(self.members_to_set(nodes))
    }

    pub(crate) fn members_to_set(&self, nodes: Vec<ufs_base::archive::Node>) -> UFS {
        let entries = nodes
            .into_iter()
            .map(|node| {
                let path = PathBuf::from(format!("{}/{}", self.path.display(), node.path));
                let depth = self.depth + 1 + node.path.matches('/').count();
                Entry::owned(path, depth, node.bytes)
            })
            .collect();
        UFS::from_entries(entries)
    }

    /// `true` when the bytes live on disk and are read by [`Entry::content`].
    pub fn is_local(&self) -> bool {
        matches!(self.source, Source::Disk | Source::Linked(_))
    }

    /// `true` when the embedded payload is ULZ1-compressed.
    pub fn is_compressed(&self) -> bool {
        matches!(self.source, Source::Compressed(_))
    }

    /// `true` when [`Entry::path`] is absolute.
    ///
    /// Embedded paths are relative, so this is `false` for them.
    pub fn is_absolute(&self) -> bool {
        self.path.is_absolute()
    }

    /// Filesystem metadata for an on-disk entry.
    ///
    /// Embedded entries return [`Error::NotOnDisk`] instead of stating a
    /// relative path, which could otherwise match an unrelated local file.
    pub fn metadata(&self) -> Result<std::fs::Metadata, Error> {
        let Some(path) = self.disk_path() else {
            return Err(Error::NotOnDisk);
        };
        let meta = std::fs::symlink_metadata(path)?;
        check_path_kind(path, meta.file_type())?;
        Ok(meta)
    }

    /// File bytes.
    ///
    /// Uncompressed embeds and owned buffers are borrowed (`Cow::Borrowed`).
    /// Nothing is copied and nothing is leaked. Compressed embeds and on-disk
    /// files return `Cow::Owned` because those bytes are produced on the call.
    /// On-disk reads do not follow symlinks and refuse files larger than
    /// [`Entry::with_max_read`] (default [`MAX_DISK_READ`]).
    pub fn content(&self) -> Result<Cow<'_, [u8]>, Error> {
        match &self.source {
            Source::Bytes(bytes) => Ok(Cow::Borrowed(bytes)),
            Source::Owned(bytes) => Ok(Cow::Borrowed(bytes)),
            Source::Compressed(bytes) => {
                check_compressed(bytes, self.size)?;
                let out = ufs_base::compress::decompress(bytes).map_err(Error::Decompress)?;
                Ok(Cow::Owned(out))
            }
            Source::Omitted => Err(Error::MissingContent),
            Source::Disk => Ok(Cow::Owned(read_disk(&self.path, self.max_read)?)),
            Source::Linked(target) => Ok(Cow::Owned(read_disk(target, self.max_read)?)),
        }
    }

    /// A streaming reader. Disk files are not loaded up front, and [`Entry::with_max_read`]
    /// does not apply: the caller decides how much to pull. Compressed embeds are
    /// decoded first, because the codec is not a stream format.
    pub fn reader(&self) -> Result<EntryReader<'_>, Error> {
        let inner = match &self.source {
            Source::Bytes(bytes) => ReaderInner::Memory(io::Cursor::new(Cow::Borrowed(bytes))),
            Source::Owned(bytes) => ReaderInner::Memory(io::Cursor::new(Cow::Borrowed(bytes))),
            Source::Compressed(_) => {
                ReaderInner::Memory(io::Cursor::new(Cow::Owned(self.content()?.into_owned())))
            }
            Source::Omitted => return Err(Error::MissingContent),
            Source::Disk | Source::Linked(_) => {
                let path = self.disk_path().ok_or(Error::NotOnDisk)?;
                let (file, len) = open_checked(path, None)?;
                ReaderInner::File(file.take(len))
            }
        };
        Ok(EntryReader { inner })
    }
}

/// Synchronous reader from [`Entry::reader`].
pub struct EntryReader<'a> {
    inner: ReaderInner<'a>,
}

enum ReaderInner<'a> {
    Memory(io::Cursor<Cow<'a, [u8]>>),
    File(io::Take<std::fs::File>),
}

impl Read for EntryReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.inner {
            ReaderInner::Memory(cursor) => cursor.read(buf),
            ReaderInner::File(file) => file.read(buf),
        }
    }
}

fn read_disk(path: &Path, max_read: u64) -> Result<Vec<u8>, Error> {
    let (file, len) = open_checked(path, Some(max_read))?;
    let capacity = usize::try_from(len).map_err(|_| too_large(max_read))?;
    let mut buf = Vec::new();
    buf.try_reserve(capacity).map_err(|_| too_large(max_read))?;
    file.take(len).read_to_end(&mut buf)?;
    Ok(buf)
}

fn too_large(limit: u64) -> Error {
    Error::TooLarge {
        what: "file",
        limit,
    }
}

pub(crate) fn open_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT
        options.custom_flags(0x0020_0000);
    }
    options
}

pub(crate) fn check_path_kind(path: &Path, kind: std::fs::FileType) -> Result<(), Error> {
    if kind.is_symlink() {
        return Err(Error::InvalidPath(format!(
            "refusing to follow symlink {}",
            path.display()
        )));
    }
    if !kind.is_file() {
        return Err(Error::InvalidPath(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    Ok(())
}

/// `max_read` of `None` does not cap the file. Returns the length from the open handle.
pub(crate) fn check_handle(
    path: &Path,
    meta: &std::fs::Metadata,
    max_read: Option<u64>,
) -> Result<u64, Error> {
    let kind = meta.file_type();
    if kind.is_symlink() || !kind.is_file() {
        return Err(Error::InvalidPath(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    let len = meta.len();
    if let Some(limit) = max_read
        && len > limit
    {
        return Err(too_large(limit));
    }
    Ok(len)
}

pub(crate) fn check_compressed(blob: &[u8], size: u64) -> Result<(), Error> {
    let declared = ufs_base::compress::payload_len(blob).map_err(Error::Decompress)?;
    if declared as u64 != size {
        return Err(Error::Decompress("decompressed size does not match entry"));
    }
    Ok(())
}

pub(crate) fn open_checked(
    path: &Path,
    max_read: Option<u64>,
) -> Result<(std::fs::File, u64), Error> {
    let kind = std::fs::symlink_metadata(path)?.file_type();
    check_path_kind(path, kind)?;
    let file = open_options().open(path)?;
    let len = check_handle(path, &file.metadata()?, max_read)?;
    Ok((file, len))
}

/// Open for reading without following a symlink in the final path component.
///
/// On Unix this passes `O_NOFOLLOW` (the value differs between architectures,
/// so it comes from `libc`) and `O_NONBLOCK`, so a FIFO that was swapped in
/// cannot block the open. On Windows it opens the reparse point itself instead
/// of its target. Callers must still check the handle with `File::metadata`.
fn open_nofollow(path: &Path) -> Result<std::fs::File, Error> {
    open_options().open(path).map_err(Error::from)
}

fn split_relative(relative: &str) -> (PathBuf, String, usize) {
    let relative = relative.trim_matches('/');
    let depth = if relative.is_empty() {
        0
    } else {
        relative.matches('/').count()
    };
    let filename = relative.rsplit('/').next().unwrap_or("").to_string();
    (PathBuf::from(relative), filename, depth)
}

/// Decide from the first bytes of a file on disk whether it is an archive.
///
/// Reads a few hundred bytes, and up to [`SNIFF_LEN`](ufs_base::archive::SNIFF_LEN)
/// only when the file looks like a gzip or xz stream.
pub(crate) fn sniff_disk(path: &std::path::Path) -> bool {
    use ufs_base::archive::{SNIFF_LEN, is_archive_bytes, is_compressed_stream};

    let Ok(mut file) = open_nofollow(path) else {
        return false;
    };
    match file.metadata() {
        Ok(meta) if meta.file_type().is_file() => {}
        _ => return false,
    }
    let mut buf = Vec::with_capacity(512);
    if file.by_ref().take(512).read_to_end(&mut buf).is_err() {
        return false;
    }
    if is_compressed_stream(&buf) {
        let rest = (SNIFF_LEN - buf.len()) as u64;
        if file.take(rest).read_to_end(&mut buf).is_err() {
            return false;
        }
    }
    is_archive_bytes(&buf)
}

#[cfg(feature = "mmap")]
#[allow(unsafe_code)]
#[path = "mmap.rs"]
mod mmap;

#[cfg(any(feature = "tokio", feature = "smol"))]
#[path = "entry_async.rs"]
pub(crate) mod async_io;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_entries_do_not_touch_disk() {
        let entry = Entry::embedded("nested/demo.txt", b"hi");
        assert_eq!(entry.filename, "demo.txt");
        assert_eq!(entry.depth, 1);
        assert_eq!(entry.size, 2);
        assert!(!entry.is_local());
        assert!(matches!(entry.content().unwrap(), Cow::Borrowed(bytes) if bytes == b"hi"));
        assert!(matches!(entry.metadata(), Err(Error::NotOnDisk)));

        let omitted = Entry::omitted("demo.txt", 4);
        assert!(matches!(omitted.content(), Err(Error::MissingContent)));
    }

    #[test]
    fn disk_read_stops_at_the_configured_cap() {
        let dir = std::env::temp_dir().join(format!("ufs-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, b"abcd").unwrap();
        let capped = Entry::local(path.clone(), 0, 4).with_max_read(3);
        let err = capped.content().unwrap_err();
        assert!(matches!(err, Error::TooLarge { limit: 3, .. }), "{err}");
        let open = Entry::local(path, 0, 4);
        assert_eq!(open.max_read, MAX_DISK_READ);
        assert_eq!(MAX_DISK_READ, 512 * 1024 * 1024);
        assert_eq!(open.content().unwrap().as_ref(), b"abcd");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "compression-ulz1")]
    #[test]
    fn compressed_roundtrip_and_reject() {
        let raw = b"aaaaaaa-aaaaaaa-aaaaaaa";
        static BLOB: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        let blob = BLOB.get_or_init(|| crate::compress(raw).unwrap());
        let entry = Entry::compressed("a.txt", raw.len() as u64, blob);
        assert!(entry.is_compressed());
        assert_eq!(entry.content().unwrap().as_ref(), raw);

        let bad = Entry::compressed("a.txt", 1, b"not-ulz1");
        assert!(bad.content().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn disk_read_refuses_symlink() {
        let dir = std::env::temp_dir().join(format!("ufs-entry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let real = dir.join("real.txt");
        std::fs::write(&real, b"secret").unwrap();
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let entry = Entry::local(link, 0, 6);
        assert!(entry.content().is_err());
        assert!(entry.metadata().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn accessors_match_fields() {
        let entry = Entry::embedded("nested/demo.txt", b"hi");
        assert_eq!(entry.size(), entry.size);
        assert_eq!(entry.depth(), 1);
        assert_eq!(entry.path(), Path::new("nested/demo.txt"));
        assert_eq!(entry.filename(), "demo.txt");
    }

    #[cfg(unix)]
    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ufs-entry-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Proves the `O_NOFOLLOW` value is right for the architecture the tests run on.
    #[cfg(unix)]
    #[test]
    fn open_nofollow_rejects_a_symlink_final_component() {
        let dir = scratch("nofollow");
        let real = dir.join("real.txt");
        std::fs::write(&real, b"data").unwrap();
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(open_nofollow(&real).is_ok());
        assert!(open_nofollow(&link).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A FIFO swapped in for a regular file must not block the open.
    #[cfg(unix)]
    #[test]
    fn open_does_not_block_on_a_fifo() {
        let dir = scratch("fifo");
        let fifo = dir.join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        if !matches!(made, Ok(status) if status.success()) {
            let _ = std::fs::remove_dir_all(&dir);
            return; // no mkfifo on this system
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let opened = open_nofollow(&path).and_then(|file| Ok(file.metadata()?));
            let _ = tx.send(opened.map(|meta| meta.file_type().is_file()));
        });
        let outcome = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("open blocked on a FIFO");
        assert!(matches!(outcome, Ok(false)));
        let entry = Entry::local(fifo, 0, 0);
        assert!(matches!(entry.content(), Err(Error::InvalidPath(_))));
        assert!(!entry.is_archive());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "archive-tar")]
    #[cfg(unix)]
    #[test]
    fn tar_on_disk_is_detected_without_an_extension() {
        let dir = scratch("sniff");
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_path("inner.txt").unwrap();
        header.set_size(2);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append(&header, &b"hi"[..]).unwrap();
        let bytes = builder.into_inner().unwrap();
        let path = dir.join("bundle.dat");
        std::fs::write(&path, &bytes).unwrap();
        let entry = Entry::local(path, 0, bytes.len() as u64);
        assert!(entry.is_archive());
        assert!(Entry::bytes("bundle.dat", bytes).is_archive());
        let inside = entry.archive().unwrap();
        assert_eq!(
            inside.iter().next().unwrap().content().unwrap().as_ref(),
            b"hi"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
