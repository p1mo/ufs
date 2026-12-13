//! Async directory walks.
//!
//! With `tokio`, [`Statics::walk_stream`] lists directories with `tokio::fs::read_dir`
//! and at most eight listings in flight. With `smol` and no `tokio`,
//! the same sync walker runs on `smol::unblock`, so the checks stay in one place.

#[cfg(feature = "tokio")]
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
#[cfg(feature = "tokio")]
use std::sync::atomic::Ordering;
use std::task::{Context, Poll};

use futures_channel::mpsc;
use futures_core::Stream;
use futures_util::sink::SinkExt;

#[cfg(feature = "tokio")]
use super::Classified;
use super::{DirFrame, Entry, Policy, Statics};
use crate::entry::async_io::blocking;
use crate::error::Error;
use crate::set::UFS;

const WALK_BUFFER: usize = 64;
/// How many directories a tokio walk lists at once.
#[cfg(feature = "tokio")]
const DIR_CONCURRENCY: usize = 8;

/// Entries from [`Statics::walk_stream`]. Dropping it stops the walk: sends fail
/// and the tasks return.
#[derive(Debug)]
pub struct WalkStream {
    receiver: mpsc::Receiver<Result<Entry, Error>>,
}

impl Stream for WalkStream {
    type Item = Result<Entry, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.receiver).poll_next(cx)
    }
}

impl Statics {
    /// Walk the directory and stream entries.
    ///
    /// Must be called on the runtime selected by the features (`tokio`, or `smol`
    /// when `tokio` is off). A bad glob or an unreadable root is returned here,
    /// before the task starts. Cancel-safe: drop the stream to stop.
    pub fn walk_stream(&self) -> Result<WalkStream, Error> {
        let root = self.ensure_root()?;
        let policy = self.policy()?;
        let limits = self.limits.clone();
        let expand = self.expand_archives;
        let keep_archive = self.archive_entry;
        let (mut sender, receiver) = mpsc::channel(WALK_BUFFER);
        spawn_walk(async move {
            let frame = super::root_frame(&root);
            let yielded = Arc::new(AtomicUsize::new(0));
            if let Err(err) = walk_root(
                root,
                frame,
                policy,
                limits,
                expand,
                keep_archive,
                yielded,
                sender.clone(),
            )
            .await
            {
                let _ = sender.send(Err(err)).await;
            }
        });
        Ok(WalkStream { receiver })
    }

    /// [`Statics::load`] on the blocking pool.
    pub async fn load_async(&self) -> Result<UFS, Error> {
        let this = self.clone();
        blocking(move || this.load()).await?
    }
}

fn spawn_walk(task: impl std::future::Future<Output = ()> + Send + 'static) {
    #[cfg(feature = "tokio")]
    {
        tokio::spawn(task);
    }
    #[cfg(all(feature = "smol", not(feature = "tokio")))]
    {
        smol::spawn(task).detach();
    }
}

#[allow(clippy::too_many_arguments)]
async fn walk_root(
    root: PathBuf,
    frame: DirFrame,
    policy: Policy,
    limits: ufs_base::archive::Limits,
    expand: bool,
    keep_archive: bool,
    yielded: Arc<AtomicUsize>,
    sender: mpsc::Sender<Result<Entry, Error>>,
) -> Result<(), Error> {
    #[cfg(feature = "tokio")]
    {
        walk_native(
            root,
            frame,
            policy,
            limits,
            expand,
            keep_archive,
            yielded,
            sender,
        )
        .await
    }
    #[cfg(all(feature = "smol", not(feature = "tokio")))]
    {
        let entries = blocking(move || {
            let walker = super::Walker {
                root,
                stack: vec![super::Level {
                    reader: std::fs::read_dir(&frame.physical)?,
                    frame,
                }],
                yielded: 0,
                pending: std::collections::VecDeque::new(),
                expand_archives: expand,
                archive_entry: keep_archive,
                policy,
                limits,
            };
            walker.collect::<Result<Vec<_>, _>>()
        })
        .await??;
        let mut sender = sender;
        for entry in entries {
            if sender.send(Ok(entry)).await.is_err() {
                break;
            }
        }
        let _ = yielded;
        Ok(())
    }
}

#[cfg(feature = "tokio")]
#[allow(clippy::too_many_arguments)]
fn walk_native(
    root: PathBuf,
    frame: DirFrame,
    policy: Policy,
    limits: ufs_base::archive::Limits,
    expand: bool,
    keep_archive: bool,
    yielded: Arc<AtomicUsize>,
    sender: mpsc::Sender<Result<Entry, Error>>,
) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send>> {
    Box::pin(async move {
        let mut sender = sender;
        let mut listing = tokio::fs::read_dir(&frame.physical).await?;
        let mut children = Vec::new();
        while let Some(ent) = listing.next_entry().await? {
            let file_type = ent.file_type().await?;
            let file_len = if file_type.is_file() {
                Some(ent.metadata().await?.len())
            } else {
                None
            };
            match super::classify_listed(
                &root,
                &frame,
                ent.file_name(),
                ent.path(),
                file_type,
                file_len,
                &policy,
                None,
            )? {
                Classified::Skip => {}
                Classified::Dir(child) => {
                    if child.depth > policy.bounds.max_depth {
                        let _ = sender
                            .send(Err(Error::Limit(
                                "directory nests deeper than the depth limit",
                            )))
                            .await;
                        return Ok(());
                    }
                    children.push(child);
                }
                Classified::File(entry) => {
                    if !send_file(
                        &mut sender,
                        &yielded,
                        &policy,
                        &limits,
                        expand,
                        keep_archive,
                        entry,
                    )
                    .await?
                    {
                        return Ok(());
                    }
                }
            }
        }
        drop(listing);
        while !children.is_empty() {
            let n = DIR_CONCURRENCY.min(children.len());
            let batch: Vec<_> = children.drain(..n).collect();
            let mut jobs = Vec::with_capacity(batch.len());
            for child in batch {
                jobs.push(walk_native(
                    root.clone(),
                    child,
                    policy.clone(),
                    limits.clone(),
                    expand,
                    keep_archive,
                    Arc::clone(&yielded),
                    sender.clone(),
                ));
            }
            futures_util::future::try_join_all(jobs).await?;
        }
        Ok(())
    })
}

#[cfg(feature = "tokio")]
async fn send_file(
    sender: &mut mpsc::Sender<Result<Entry, Error>>,
    yielded: &AtomicUsize,
    policy: &Policy,
    limits: &ufs_base::archive::Limits,
    expand: bool,
    keep_archive: bool,
    entry: Entry,
) -> Result<bool, Error> {
    if expand && entry.is_archive() {
        let for_expand = entry.clone();
        let limits = limits.clone();
        let members =
            blocking(move || super::expand_archive(&for_expand, keep_archive, &limits)).await??;
        if keep_archive && !push(sender, yielded, policy.bounds.max_files, Ok(entry)).await? {
            return Ok(false);
        }
        for member in members {
            if !push(sender, yielded, policy.bounds.max_files, Ok(member)).await? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    push(sender, yielded, policy.bounds.max_files, Ok(entry)).await
}

#[cfg(feature = "tokio")]
async fn push(
    sender: &mut mpsc::Sender<Result<Entry, Error>>,
    yielded: &AtomicUsize,
    max_files: usize,
    item: Result<Entry, Error>,
) -> Result<bool, Error> {
    if item.is_ok() && yielded.fetch_add(1, Ordering::Relaxed) >= max_files {
        let _ = sender
            .send(Err(Error::Limit(
                "directory has more files than the file limit",
            )))
            .await;
        return Ok(false);
    }
    Ok(sender.send(item).await.is_ok())
}
