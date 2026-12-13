//! Async reads. Sync checks ([`super::open_options`], [`super::check_handle`]) stay in one place.
//!
//! `tokio` is used when that feature is on, including when `smol` is on too.
//! `smol` alone runs the same checks through `smol::unblock`. Dropping a future
//! is cancel-safe for the caller: an in-flight background decompression runs to
//! completion and its result is discarded. Disk reads stop when the future is
//! dropped. Timeouts are the caller's job.

use std::borrow::Cow;
#[cfg(all(feature = "smol", not(feature = "tokio")))]
use std::io::Read;
use std::path::Path;
use std::pin::Pin;
use std::task::{Context, Poll};

#[cfg(feature = "tokio")]
use tokio::io::{AsyncRead, AsyncReadExt, ReadBuf};
use ufs_base::archive::{Limits, is_archive_name};

use super::{Entry, Source, check_compressed, sniff_disk};
#[cfg(feature = "tokio")]
use super::{check_handle, check_path_kind, open_options};
use crate::error::Error;
use crate::set::UFS;

/// Compressed payloads shorter than this are decoded on the calling task.
/// Larger ones go to the blocking pool, which costs more than decoding a small buffer.
pub const INLINE_DECODE_MAX: usize = 64 * 1024;

pub(crate) async fn blocking<T, F>(work: F) -> Result<T, Error>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    #[cfg(feature = "tokio")]
    {
        tokio::task::spawn_blocking(work).await.map_err(|error| {
            Error::Io(std::io::Error::other(format!(
                "background task failed: {error}"
            )))
        })
    }
    #[cfg(all(feature = "smol", not(feature = "tokio")))]
    {
        Ok(smol::unblock(work).await)
    }
}

#[cfg(feature = "tokio")]
async fn open_checked_async(
    path: &Path,
    max_read: Option<u64>,
) -> Result<(tokio::fs::File, u64), Error> {
    check_path_kind(path, tokio::fs::symlink_metadata(path).await?.file_type())?;
    let file = tokio::fs::OpenOptions::from(open_options())
        .open(path)
        .await?;
    let len = check_handle(path, &file.metadata().await?, max_read)?;
    Ok((file, len))
}

#[cfg(feature = "tokio")]
async fn read_disk_async(path: &Path, max_read: u64) -> Result<Vec<u8>, Error> {
    let (file, len) = open_checked_async(path, Some(max_read)).await?;
    let capacity = usize::try_from(len).map_err(|_| Error::TooLarge {
        what: "file",
        limit: max_read,
    })?;
    let mut buf = Vec::new();
    buf.try_reserve(capacity).map_err(|_| Error::TooLarge {
        what: "file",
        limit: max_read,
    })?;
    file.take(len).read_to_end(&mut buf).await?;
    Ok(buf)
}

async fn read_disk_runtime(path: &Path, max_read: u64) -> Result<Vec<u8>, Error> {
    #[cfg(feature = "tokio")]
    {
        read_disk_async(path, max_read).await
    }
    #[cfg(all(feature = "smol", not(feature = "tokio")))]
    {
        let path = path.to_path_buf();
        blocking(move || super::read_disk(&path, max_read)).await?
    }
}

/// Async reader from [`Entry::reader_async`]. `max_read` does not apply.
#[derive(Debug)]
pub struct EntryAsyncReader<'a> {
    inner: Inner<'a>,
}

#[derive(Debug)]
enum Inner<'a> {
    Memory(std::io::Cursor<Cow<'a, [u8]>>),
    #[cfg(feature = "tokio")]
    File(tokio::io::Take<tokio::fs::File>),
}

#[cfg(feature = "tokio")]
impl AsyncRead for EntryAsyncReader<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match &mut self.inner {
            Inner::Memory(cursor) => Pin::new(cursor).poll_read(cx, buf),
            Inner::File(file) => Pin::new(file).poll_read(cx, buf),
        }
    }
}

impl Entry {
    /// Async [`Entry::content`](Entry::content).
    ///
    /// Embedded bytes resolve without spawning. Disk reads and large compressed
    /// payloads use the runtime (`tokio`, or `smol` when `tokio` is off).
    /// Cancel-safe: dropping the future does not leave this entry half-updated.
    ///
    /// ```
    /// # #[cfg(feature = "tokio")]
    /// # fn main() {
    /// #     tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(run());
    /// # }
    /// # #[cfg(all(feature = "smol", not(feature = "tokio")))]
    /// # fn main() { smol::block_on(run()); }
    /// # async fn run() {
    /// let entry = ufs::Entry::embedded("a.txt", b"hi");
    /// assert_eq!(entry.content_async().await.unwrap().as_ref(), b"hi");
    /// # }
    /// ```
    pub async fn content_async(&self) -> Result<Cow<'_, [u8]>, Error> {
        match &self.source {
            Source::Bytes(bytes) => Ok(Cow::Borrowed(bytes)),
            Source::Owned(bytes) => Ok(Cow::Borrowed(bytes)),
            Source::Omitted => Err(Error::MissingContent),
            Source::Compressed(blob) => {
                let blob: &'static [u8] = blob;
                check_compressed(blob, self.size)?;
                let decoded = if blob.len() < INLINE_DECODE_MAX {
                    ufs_base::compress::decompress(blob)
                } else {
                    blocking(move || ufs_base::compress::decompress(blob)).await?
                };
                decoded.map(Cow::Owned).map_err(Error::Decompress)
            }
            Source::Disk => read_disk_runtime(&self.path, self.max_read)
                .await
                .map(Cow::Owned),
            Source::Linked(target) => read_disk_runtime(target, self.max_read)
                .await
                .map(Cow::Owned),
        }
    }

    /// Async [`Entry::reader`](Entry::reader). Does not apply `max_read`.
    ///
    /// Cancel-safe: dropping the reader drops the file handle.
    pub async fn reader_async(&self) -> Result<EntryAsyncReader<'_>, Error> {
        let inner = match &self.source {
            Source::Bytes(bytes) => Inner::Memory(std::io::Cursor::new(Cow::Borrowed(*bytes))),
            Source::Owned(bytes) => Inner::Memory(std::io::Cursor::new(Cow::Borrowed(bytes))),
            Source::Compressed(_) => {
                Inner::Memory(std::io::Cursor::new(self.content_async().await?))
            }
            Source::Omitted => return Err(Error::MissingContent),
            Source::Disk | Source::Linked(_) => {
                let path = self.disk_path().ok_or(Error::NotOnDisk)?.to_path_buf();
                #[cfg(feature = "tokio")]
                {
                    let (file, len) = open_checked_async(&path, None).await?;
                    Inner::File(file.take(len))
                }
                #[cfg(all(feature = "smol", not(feature = "tokio")))]
                {
                    let bytes = blocking(move || {
                        let (mut file, len) = super::open_checked(&path, None)?;
                        let mut buf = Vec::new();
                        std::io::Read::take(&mut file, len).read_to_end(&mut buf)?;
                        Ok::<_, Error>(buf)
                    })
                    .await??;
                    Inner::Memory(std::io::Cursor::new(Cow::Owned(bytes)))
                }
            }
        };
        Ok(EntryAsyncReader { inner })
    }
}

#[cfg(all(feature = "smol", not(feature = "tokio")))]
impl futures_io::AsyncRead for EntryAsyncReader<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<std::io::Result<usize>> {
        match &mut self.inner {
            Inner::Memory(cursor) => Poll::Ready(Read::read(cursor, buf)),
        }
    }
}

impl Entry {
    /// Like [`Entry::is_archive`], reading a disk header without blocking the runtime.
    pub async fn is_archive_async(&self) -> bool {
        match &self.source {
            Source::Disk | Source::Linked(_) => {
                if is_archive_name(&self.filename) {
                    return true;
                }
                let Some(path) = self.disk_path().map(Path::to_path_buf) else {
                    return false;
                };
                blocking(move || sniff_disk(&path)).await.unwrap_or(false)
            }
            _ => self.is_archive(),
        }
    }

    /// Async [`Entry::archive`].
    pub async fn archive_async(&self) -> Result<UFS, Error> {
        self.archive_async_with(&Limits::default()).await
    }

    /// Async [`Entry::archive_with`].
    pub async fn archive_async_with(&self, limits: &Limits) -> Result<UFS, Error> {
        if !self.is_archive_async().await {
            return Err(Error::Archive(format!(
                "{} is not an archive",
                self.filename
            )));
        }
        enum Data {
            Static(&'static [u8]),
            Owned(Vec<u8>),
        }
        let data = match &self.source {
            Source::Bytes(bytes) => Data::Static(bytes),
            _ => Data::Owned(self.content_async().await?.into_owned()),
        };
        let name = self.filename.clone();
        let limits = limits.clone();
        let nodes = blocking(move || {
            let bytes = match &data {
                Data::Static(bytes) => *bytes,
                Data::Owned(bytes) => bytes.as_slice(),
            };
            ufs_base::archive::expand_with(bytes, &name, false, &limits)
        })
        .await?
        .map_err(|error| Error::Archive(error.to_string()))?;
        Ok(self.members_to_set(nodes))
    }
}
