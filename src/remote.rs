//! Remote files through OpenDAL 0.60.0.
//!
//! `remote-*` features pick a service that builds on Linux, macOS, Windows and
//! aarch64 without a native library. `Remote::connect` uses whatever those
//! features registered. There is no SMB feature: OpenDAL 0.60.0 does not ship
//! one, and FoundationDB, RocksDB and HDFS are not enabled. Credentials stay
//! in the operator config and are not included in [`Debug`] or in the errors
//! this module returns.
//!
//! Each call is wrapped in the configured timeout. Dropping a future cancels
//! the wait; it does not roll back a write (this module does not write).

use std::fmt;
use std::ops::Range;
use std::time::Duration;

use ufs_base::archive::Limits;

use crate::error::Error;
use crate::set::UFS;
use crate::{Entry, MAX_DISK_READ};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// A remote tree. Paths are relative to [`Remote::prefix`].
pub struct Remote {
    op: opendal::Operator,
    prefix: String,
    max_read: u64,
    max_files: usize,
    max_total: u64,
    timeout: Duration,
}

impl fmt::Debug for Remote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Remote")
            .field("scheme", &self.op.info().scheme())
            .field("prefix", &self.prefix)
            .field("max_read", &self.max_read)
            .field("max_files", &self.max_files)
            .field("max_total", &self.max_total)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl Remote {
    /// Build an operator for `scheme` (`memory`, `s3`, `http`, ...) from string
    /// options. The service must be enabled by a `remote-*` feature.
    ///
    /// `init_default_registry` is called so the facade knows about those services.
    /// `install_default` also installs the reqwest transport when a `remote-*`
    /// feature that speaks HTTP is on. A transport installed earlier is left in place.
    pub fn connect<I, K, V>(scheme: &str, options: I) -> Result<Self, Error>
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        opendal::install_default();
        let pairs: Vec<(String, String)> = options
            .into_iter()
            .map(|(key, value)| (key.into(), value.into()))
            .collect();
        let op = opendal::Operator::via_iter(scheme, pairs).map_err(remote_err)?;
        Ok(Self::from_operator(op))
    }

    /// Wrap an operator the caller already built.
    pub fn from_operator(op: opendal::Operator) -> Self {
        Self {
            op,
            prefix: String::new(),
            max_read: MAX_DISK_READ,
            max_files: crate::DEFAULT_MAX_FILES,
            max_total: 256 * 1024 * 1024,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Directory prefix inside the bucket or server. A trailing slash is ignored.
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        let prefix = prefix.into();
        self.prefix = prefix.trim_matches('/').to_string();
        self
    }

    /// Largest object [`Remote::read`] will return.
    pub fn max_read(mut self, max_read: u64) -> Self {
        self.max_read = max_read;
        self
    }

    /// Most files [`Remote::load`] will materialise.
    pub fn max_files(mut self, max_files: usize) -> Self {
        self.max_files = max_files;
        self
    }

    /// Most bytes [`Remote::load`] will download in total.
    pub fn max_total(mut self, max_total: u64) -> Self {
        self.max_total = max_total;
        self
    }

    /// Per-call timeout. The default is 60 seconds.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The underlying operator. Its `Debug` may contain endpoint details; do not log it.
    pub fn operator(&self) -> &opendal::Operator {
        &self.op
    }

    /// Read one object, after checking its size against [`Remote::max_read`].
    pub async fn read(&self, path: &str) -> Result<Vec<u8>, Error> {
        let full = self.full(path);
        self.ensure_size(&full, self.max_read).await?;
        let buf = self
            .within(self.op.read(&full))
            .await?
            .map_err(remote_err)?;
        let bytes = buf.to_bytes().to_vec();
        if bytes.len() as u64 > self.max_read {
            return Err(Error::TooLarge {
                what: "remote object",
                limit: self.max_read,
            });
        }
        Ok(bytes)
    }

    /// Read a byte range. The range itself must fit in [`Remote::max_read`].
    pub async fn read_range(&self, path: &str, range: Range<u64>) -> Result<Vec<u8>, Error> {
        let span = range.end.saturating_sub(range.start);
        if span > self.max_read {
            return Err(Error::TooLarge {
                what: "remote range",
                limit: self.max_read,
            });
        }
        let full = self.full(path);
        let buf = self
            .within(self.op.read_with(&full).range(range))
            .await?
            .map_err(remote_err)?;
        Ok(buf.to_bytes().to_vec())
    }

    /// Streaming reader. The caller enforces how far to read; `max_read` is not applied
    /// because a stream has no single size check beyond [`Remote::stat`].
    pub async fn reader(&self, path: &str) -> Result<opendal::Reader, Error> {
        let full = self.full(path);
        self.ensure_size(&full, self.max_read).await?;
        self.within(self.op.reader(&full))
            .await?
            .map_err(remote_err)
    }

    /// Size and mode of one object.
    pub async fn stat(&self, path: &str) -> Result<opendal::Metadata, Error> {
        let full = self.full(path);
        self.within(self.op.stat(&full)).await?.map_err(remote_err)
    }

    /// List files under the prefix and download each one into a [`UFS`].
    ///
    /// Directories are not entries. The same [`Remote::max_files`], [`Remote::max_total`]
    /// and [`Remote::max_read`] limits apply. A failure leaves nothing half-returned.
    pub async fn load(&self) -> Result<UFS, Error> {
        let listed = self
            .within(self.op.list_with(&self.list_root()).recursive(true))
            .await?
            .map_err(remote_err)?;
        let mut entries = Vec::new();
        let mut total = 0u64;
        for item in listed {
            if !item.metadata().is_file() {
                continue;
            }
            if entries.len() >= self.max_files {
                return Err(Error::Limit("directory has more files than the file limit"));
            }
            let path = item.path().trim_start_matches('/');
            let relative = self.strip_prefix(path);
            let size = item.metadata().content_length();
            if size > self.max_read {
                return Err(Error::TooLarge {
                    what: "remote object",
                    limit: self.max_read,
                });
            }
            total = total.saturating_add(size);
            if total > self.max_total {
                return Err(Error::TooLarge {
                    what: "remote tree",
                    limit: self.max_total,
                });
            }
            let bytes = self.read(&relative).await?;
            entries.push(Entry::bytes(&relative, bytes));
        }
        Ok(UFS::from_entries(entries))
    }

    /// Download `path` and expand it with the archive readers that are compiled in.
    pub async fn open_archive(&self, path: &str, limits: &Limits) -> Result<UFS, Error> {
        let bytes = self.read(path).await?;
        let name = path.rsplit('/').next().unwrap_or(path);
        let nodes = ufs_base::archive::expand_with(&bytes, name, false, limits)
            .map_err(|err| Error::Archive(err.to_string()))?;
        let root = path.trim_matches('/');
        let entries = nodes
            .into_iter()
            .map(|node| {
                let stored = if root.is_empty() {
                    node.path
                } else {
                    format!("{root}/{}", node.path)
                };
                Entry::bytes(&stored, node.bytes)
            })
            .collect();
        Ok(UFS::from_entries(entries))
    }

    /// [`Remote::read`] for callers that are not already on a runtime.
    ///
    /// Returns an error when a runtime is running, instead of calling `block_on` there.
    pub fn blocking_read(&self, path: &str) -> Result<Vec<u8>, Error> {
        if tokio::runtime::Handle::try_current().is_ok() {
            return Err(Error::Io(std::io::Error::other(
                "blocking_read cannot run inside a tokio runtime; await Remote::read",
            )));
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        runtime.block_on(self.read(path))
    }

    fn full(&self, path: &str) -> String {
        let path = path.trim_matches('/');
        if self.prefix.is_empty() {
            path.to_string()
        } else if path.is_empty() {
            self.prefix.clone()
        } else {
            format!("{}/{}", self.prefix, path)
        }
    }

    fn list_root(&self) -> String {
        if self.prefix.is_empty() {
            String::new()
        } else {
            format!("{}/", self.prefix)
        }
    }

    fn strip_prefix(&self, path: &str) -> String {
        let path = path.trim_start_matches('/');
        if self.prefix.is_empty() {
            return path.to_string();
        }
        path.strip_prefix(&self.prefix)
            .unwrap_or(path)
            .trim_start_matches('/')
            .to_string()
    }

    async fn ensure_size(&self, full: &str, limit: u64) -> Result<(), Error> {
        let meta = self.within(self.op.stat(full)).await?.map_err(remote_err)?;
        if meta.is_file() && meta.content_length() > limit {
            return Err(Error::TooLarge {
                what: "remote object",
                limit,
            });
        }
        Ok(())
    }

    async fn within<T>(&self, fut: impl std::future::IntoFuture<Output = T>) -> Result<T, Error> {
        match tokio::time::timeout(self.timeout, std::future::IntoFuture::into_future(fut)).await {
            Ok(value) => Ok(value),
            Err(_) => Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "remote read timed out",
            ))),
        }
    }
}

fn remote_err(err: opendal::Error) -> Error {
    Error::Io(std::io::Error::other(redact(&err.to_string())))
}

/// Drop values that sit next to a credential-shaped key so a backend error
/// cannot echo a token into logs.
pub(crate) fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_inclusive(char::is_whitespace) {
        let trimmed = word.trim_end_matches(char::is_whitespace);
        let trailing = &word[trimmed.len()..];
        if let Some((key, value)) = trimmed.split_once('=')
            && sensitive(key)
            && !value.is_empty()
        {
            out.push_str(key);
            out.push_str("=***");
            out.push_str(trailing);
        } else {
            out.push_str(word);
        }
    }
    out
}

fn sensitive(key: &str) -> bool {
    const KEYS: &[&str] = &[
        "secret",
        "token",
        "password",
        "passwd",
        "access_key",
        "secret_key",
        "credential",
        "authorization",
        "session_token",
    ];
    let key = key.rsplit(['.', '/', '?']).next().unwrap_or(key);
    KEYS.iter().any(|item| key.eq_ignore_ascii_case(item))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_credential_assignments() {
        let text = "failed access_key=AKIASECRET token=abc password=hunter2 ok";
        let cleaned = redact(text);
        assert!(!cleaned.contains("AKIASECRET"));
        assert!(!cleaned.contains("hunter2"));
        assert!(cleaned.contains("access_key=***"));
        assert!(cleaned.contains(" ok"));
    }
}
