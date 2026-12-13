//! Async batch reads. Futures are built with `Iterator::map` so they stay `Send`.

use std::borrow::Cow;

use futures_util::stream::{StreamExt, TryStreamExt};
use ufs_base::archive::Limits;

use super::{Entry, UFS};
use crate::error::Error;

/// How many reads [`UFS::read_all_async`] keeps in flight when the caller passes `0`.
pub const DEFAULT_CONCURRENCY: usize = 8;

async fn open_archive(entry: &Entry, limits: &Limits) -> Result<Option<UFS>, Error> {
    if entry.is_archive_async().await {
        Ok(Some(entry.archive_async_with(limits).await?))
    } else {
        Ok(None)
    }
}

impl UFS {
    /// Read every file in order, with at most `concurrency` reads in flight (at least 1).
    ///
    /// Cancel-safe for the collection: dropping the future does not change `self`.
    /// Work already on the blocking pool finishes and is discarded.
    pub async fn read_all_async(&self, concurrency: usize) -> Result<Vec<Cow<'_, [u8]>>, Error> {
        futures_util::stream::iter(self.entries_slice().iter().map(Entry::content_async))
            .buffered(concurrency.max(1))
            .try_collect()
            .await
    }

    /// Async [`UFS::expand_archives`]. The set changes only after every archive opened.
    pub async fn expand_archives_async(&mut self, keep: bool) -> Result<(), Error> {
        self.expand_archives_async_with(keep, &Limits::default(), DEFAULT_CONCURRENCY)
            .await
    }

    /// Like [`UFS::expand_archives_async`], with explicit limits and concurrency.
    ///
    /// A failure or a drop leaves the collection as it was.
    pub async fn expand_archives_async_with(
        &mut self,
        keep: bool,
        limits: &Limits,
        concurrency: usize,
    ) -> Result<(), Error> {
        let opened: Vec<Option<UFS>> = futures_util::stream::iter(
            self.entries_slice()
                .iter()
                .map(|entry| open_archive(entry, limits)),
        )
        .buffered(concurrency.max(1))
        .try_collect()
        .await?;
        self.splice_archives(keep, opened);
        Ok(())
    }
}
