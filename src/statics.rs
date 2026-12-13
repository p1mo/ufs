use std::collections::VecDeque;
use std::fs::ReadDir;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::{Entry, Error};
use ufs_base::archive::Limits;
use ufs_base::glob::Filter;

/// Default for [`Statics::max_depth`]: stops a walk nested far deeper than real asset trees.
pub const DEFAULT_MAX_DEPTH: usize = 64;
/// Default for [`Statics::max_files`]: stops a walk that would otherwise index an entire disk.
pub const DEFAULT_MAX_FILES: usize = 100_000;

/// Directory-walk limits, copied into the walkers.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    max_files: usize,
    max_depth: usize,
}

/// Filters and symlink policy for one walk. Compiled once so every walker agrees.
#[derive(Debug, Clone)]
struct Policy {
    bounds: Bounds,
    filter: Filter,
    hidden: bool,
    follow_symlinks: bool,
    max_read: u64,
}

/// A directory still to list. `logical` stays under the walk root even when
/// `physical` was reached by following a symlink.
#[derive(Debug, Clone)]
struct DirFrame {
    physical: PathBuf,
    logical: PathBuf,
    depth: usize,
    chain: Vec<PathBuf>,
}

enum Classified {
    Skip,
    Dir(DirFrame),
    File(Entry),
}

/// A directory that is walked when the program runs, not at compile time.
#[derive(Debug, Clone)]
pub struct Statics {
    path: PathBuf,
    expand_archives: bool,
    archive_entry: bool,
    bounds: Bounds,
    limits: Limits,
    include: Vec<String>,
    exclude: Vec<String>,
    /// `true` keeps dot-files. Default, matching `bind_dir!`.
    hidden: bool,
    follow_symlinks: bool,
    max_read: u64,
}

impl Statics {
    /// Prepare a walk of `path`. Nothing is read until [`Statics::walk`],
    /// [`Statics::files`] or [`Statics::load`] is called.
    pub fn new(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            expand_archives: false,
            archive_entry: true,
            bounds: Bounds {
                max_files: DEFAULT_MAX_FILES,
                max_depth: DEFAULT_MAX_DEPTH,
            },
            limits: Limits::default(),
            include: Vec::new(),
            exclude: Vec::new(),
            hidden: true,
            follow_symlinks: false,
            max_read: crate::MAX_DISK_READ,
        }
    }

    /// Most files a walk returns, counting archive members. Defaults to
    /// [`DEFAULT_MAX_FILES`]. Exceeding it is an [`Error::Limit`].
    pub fn max_files(mut self, max_files: usize) -> Self {
        self.bounds.max_files = max_files;
        self
    }

    /// Most directory levels below the root. Defaults to
    /// [`DEFAULT_MAX_DEPTH`]. Exceeding it is an [`Error::Limit`].
    pub fn max_depth(mut self, max_depth: usize) -> Self {
        self.bounds.max_depth = max_depth;
        self
    }

    /// Limits for expanding archives found by the walk, see [`Limits`].
    /// Only applies when [`Statics::archives`] is enabled.
    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// When set, zip/tar/tar.gz/tar.xz/7z files are expanded into entries.
    ///
    /// Nested archives are expanded up to 8 levels. The archive file itself is
    /// kept when [`Statics::archive_entry`] is set (the default).
    pub fn archives(mut self, enabled: bool) -> Self {
        self.expand_archives = enabled;
        self
    }

    /// Keep an archive as its own entry in addition to the files inside it.
    ///
    /// Only applies when [`Statics::archives`] is enabled. Defaults to `true`.
    pub fn archive_entry(mut self, keep: bool) -> Self {
        self.archive_entry = keep;
        self
    }

    /// Keep only files whose relative path (`/`, no leading slash) matches a pattern.
    /// An empty list keeps every file that is not excluded. Invalid globs fail at walk time.
    pub fn include<I, S>(mut self, patterns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.include = patterns.into_iter().map(Into::into).collect();
        self
    }

    /// Drop files whose relative path matches a pattern. Exclude wins over include.
    pub fn exclude<I, S>(mut self, patterns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.exclude = patterns.into_iter().map(Into::into).collect();
        self
    }

    /// `false` skips names that start with `.`. The default (`true`) keeps them.
    pub fn hidden(mut self, keep: bool) -> Self {
        self.hidden = keep;
        self
    }

    /// Follow symlinks. The target is resolved while walking and later read with
    /// `O_NOFOLLOW`, so replacing the link after the walk cannot redirect the read.
    /// Cycles are an error. The default is to skip symlinks.
    pub fn follow_symlinks(mut self, follow: bool) -> Self {
        self.follow_symlinks = follow;
        self
    }

    /// Largest file [`Entry::content`](crate::Entry::content) will read for entries
    /// from this walk. The default is [`crate::MAX_DISK_READ`].
    pub fn max_read(mut self, max_read: u64) -> Self {
        self.max_read = max_read;
        self
    }

    fn policy(&self) -> Result<Policy, Error> {
        let filter = Filter::new(&self.include, &self.exclude)
            .map_err(|err| Error::Pattern(err.to_string()))?;
        Ok(Policy {
            bounds: self.bounds,
            filter,
            hidden: self.hidden,
            follow_symlinks: self.follow_symlinks,
            max_read: self.max_read,
        })
    }

    fn ensure_root(&self) -> Result<PathBuf, Error> {
        let meta = std::fs::symlink_metadata(&self.path)?;
        if meta.file_type().is_symlink() {
            return Err(Error::InvalidPath(format!(
                "refusing to follow symlink {}",
                self.path.display()
            )));
        }
        if !meta.is_dir() {
            return Err(Error::NotADirectory(self.path.clone()));
        }
        Ok(self.path.canonicalize()?)
    }

    /// Directory passed to [`Statics::new`], before canonicalization.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Lazy walk. Yields files only; directories are not entries.
    ///
    /// Symlinks are skipped so a link cannot pull the walk outside `path`.
    /// The root itself must already be a real directory, not a symlink.
    /// Each item is a [`Result`] so a single unreadable file does not panic
    /// and is not silently dropped.
    pub fn walk(&self) -> Result<Walker, Error> {
        let root = self.ensure_root()?;
        let policy = self.policy()?;
        let reader = std::fs::read_dir(&root)?;
        let frame = root_frame(&root);
        Ok(Walker {
            root,
            stack: vec![Level { reader, frame }],
            yielded: 0,
            pending: VecDeque::new(),
            expand_archives: self.expand_archives,
            archive_entry: self.archive_entry,
            policy,
            limits: self.limits.clone(),
        })
    }

    /// Collect the walk into a [`UFS`](crate::UFS), same as [`UFS::statics`](crate::UFS::statics).
    pub fn load(&self) -> Result<crate::set::UFS, Error> {
        Ok(crate::set::UFS::from_entries(self.files()?))
    }

    /// Collect the walk and sort by absolute path.
    ///
    /// Plain walks read directories in parallel. Archive expansion stays on the
    /// lazy walker so a bad archive is still one [`Result`] item.
    pub fn files(&self) -> Result<Vec<Entry>, Error> {
        let policy = self.policy()?;
        let mut files = if self.expand_archives {
            let root = self.ensure_root()?;
            let reader = std::fs::read_dir(&root)?;
            let frame = root_frame(&root);
            Walker {
                root,
                stack: vec![Level { reader, frame }],
                yielded: 0,
                pending: VecDeque::new(),
                expand_archives: true,
                archive_entry: self.archive_entry,
                policy,
                limits: self.limits.clone(),
            }
            .collect::<Result<Vec<_>, _>>()?
        } else {
            let root = self.ensure_root()?;
            collect_parallel(&root, &policy)?
        };
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }
}

fn root_frame(root: &Path) -> DirFrame {
    DirFrame {
        physical: root.to_path_buf(),
        logical: root.to_path_buf(),
        depth: 0,
        chain: vec![root.to_path_buf()],
    }
}

fn collect_parallel(root: &Path, policy: &Policy) -> Result<Vec<Entry>, Error> {
    let count = AtomicUsize::new(0);
    let frame = root_frame(root);
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(&frame.physical)? {
        match classify(root, &frame, entry?, policy, Some(&count))? {
            Classified::Skip => {}
            Classified::File(entry) => files.push(entry),
            Classified::Dir(child) => dirs.push(child),
        }
    }
    if dirs.len() == 1 {
        files.extend(collect_frame(root, &dirs[0], &count, policy)?);
    } else if dirs.len() > 1 {
        let nested = map_dirs(&dirs, |dir| collect_frame(root, dir, &count, policy))?;
        for group in nested {
            files.extend(group);
        }
    }
    Ok(files)
}

/// Walk several directories: on the rayon pool with the `parallel` feature,
/// one after another without it. Results keep the directory order.
fn map_dirs<T, F>(dirs: &[T], work: F) -> Result<Vec<Vec<Entry>>, Error>
where
    T: Sync,
    F: Fn(&T) -> Result<Vec<Entry>, Error> + Sync + Send,
{
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        dirs.par_iter().map(work).collect()
    }
    #[cfg(not(feature = "parallel"))]
    {
        dirs.iter().map(work).collect()
    }
}

fn collect_frame(
    root: &Path,
    frame: &DirFrame,
    count: &AtomicUsize,
    policy: &Policy,
) -> Result<Vec<Entry>, Error> {
    if frame.depth > policy.bounds.max_depth {
        return Err(Error::Limit("directory nests deeper than the depth limit"));
    }
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(&frame.physical)? {
        match classify(root, frame, entry?, policy, Some(count))? {
            Classified::Skip => {}
            Classified::File(entry) => files.push(entry),
            Classified::Dir(child) => dirs.push(child),
        }
    }
    for dir in dirs {
        files.extend(collect_frame(root, &dir, count, policy)?);
    }
    Ok(files)
}

fn classify(
    root: &Path,
    frame: &DirFrame,
    entry: std::fs::DirEntry,
    policy: &Policy,
    count: Option<&AtomicUsize>,
) -> Result<Classified, Error> {
    let file_type = entry.file_type()?;
    let file_len = if file_type.is_file() {
        Some(entry.metadata()?.len())
    } else {
        None
    };
    classify_listed(
        root,
        frame,
        entry.file_name(),
        entry.path(),
        file_type,
        file_len,
        policy,
        count,
    )
}

/// Shared by the sync walkers and the native async walk. `file_len` is the
/// length of a regular file; directories and symlinks pass `None`.
#[allow(clippy::too_many_arguments)]
fn classify_listed(
    root: &Path,
    frame: &DirFrame,
    name: std::ffi::OsString,
    physical: PathBuf,
    file_type: std::fs::FileType,
    file_len: Option<u64>,
    policy: &Policy,
    count: Option<&AtomicUsize>,
) -> Result<Classified, Error> {
    let name_str = name.to_string_lossy();
    if name_str.is_empty() || name_str == "." || name_str == ".." {
        return Err(Error::InvalidPath(format!(
            "refusing path component `{name_str}`"
        )));
    }
    if !policy.hidden && name_str.starts_with('.') {
        return Ok(Classified::Skip);
    }
    let logical = frame.logical.join(&name);
    if !logical.starts_with(root) {
        return Err(Error::InvalidPath(format!(
            "{} is outside {}",
            logical.display(),
            root.display()
        )));
    }
    if file_type.is_symlink() {
        if !policy.follow_symlinks {
            return Ok(Classified::Skip);
        }
        let resolved = physical.canonicalize()?;
        if frame.chain.iter().any(|seen| seen == &resolved) {
            return Err(Error::InvalidPath(format!(
                "refusing symlink cycle {}",
                physical.display()
            )));
        }
        let meta = std::fs::symlink_metadata(&resolved)?;
        if meta.is_dir() {
            let mut chain = frame.chain.clone();
            chain.push(resolved.clone());
            return Ok(Classified::Dir(DirFrame {
                physical: resolved,
                logical,
                depth: frame.depth + 1,
                chain,
            }));
        }
        if !meta.is_file() {
            return Ok(Classified::Skip);
        }
        return emit(root, logical, resolved, meta.len(), policy, count);
    }
    if file_type.is_dir() {
        let canon = physical.canonicalize().unwrap_or_else(|_| physical.clone());
        let mut chain = frame.chain.clone();
        if !chain.iter().any(|seen| seen == &canon) {
            chain.push(canon);
        }
        return Ok(Classified::Dir(DirFrame {
            physical,
            logical,
            depth: frame.depth + 1,
            chain,
        }));
    }
    if !file_type.is_file() {
        return Ok(Classified::Skip);
    }
    let len = file_len.ok_or_else(|| {
        Error::Io(std::io::Error::other(format!(
            "missing length for {}",
            physical.display()
        )))
    })?;
    let readable = if frame.logical == frame.physical {
        logical.clone()
    } else {
        physical
    };
    emit(root, logical, readable, len, policy, count)
}

fn emit(
    root: &Path,
    logical: PathBuf,
    readable: PathBuf,
    len: u64,
    policy: &Policy,
    count: Option<&AtomicUsize>,
) -> Result<Classified, Error> {
    let relative = relative_slash(root, &logical)?;
    if !policy.filter.allows(&relative) {
        return Ok(Classified::Skip);
    }
    if let Some(count) = count {
        count_file(count, policy.bounds)?;
    }
    let depth = relative.matches('/').count();
    let entry = if logical == readable {
        Entry::local(logical, depth, len)
    } else {
        Entry::linked(logical, readable, depth, len)
    };
    Ok(Classified::File(entry.with_max_read(policy.max_read)))
}

fn relative_slash(root: &Path, logical: &Path) -> Result<String, Error> {
    let rel = logical.strip_prefix(root).map_err(|_| {
        Error::InvalidPath(format!(
            "{} is outside {}",
            logical.display(),
            root.display()
        ))
    })?;
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => {
                let part = part
                    .to_str()
                    .ok_or_else(|| Error::InvalidPath("file path is not utf-8".into()))?;
                parts.push(part);
            }
            _ => {
                return Err(Error::InvalidPath(
                    "refusing a non-normal path component".into(),
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(Error::InvalidPath("empty relative path".into()));
    }
    Ok(parts.join("/"))
}

fn count_file(count: &AtomicUsize, bounds: Bounds) -> Result<(), Error> {
    if count.fetch_add(1, Ordering::Relaxed) >= bounds.max_files {
        return Err(Error::Limit("directory has more files than the file limit"));
    }
    Ok(())
}

struct Level {
    reader: ReadDir,
    frame: DirFrame,
}

/// Depth-first iterator produced by [`Statics::walk`].
pub struct Walker {
    root: PathBuf,
    stack: Vec<Level>,
    yielded: usize,
    pending: VecDeque<Result<Entry, Error>>,
    expand_archives: bool,
    archive_entry: bool,
    policy: Policy,
    limits: Limits,
}

impl Iterator for Walker {
    type Item = Result<Entry, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(item) = self.pending.pop_front() {
            if item.is_ok() {
                self.yielded += 1;
            }
            return Some(item);
        }
        loop {
            let level = self.stack.last_mut()?;
            match level.reader.next() {
                None => {
                    self.stack.pop();
                }
                Some(Err(err)) => return Some(Err(err.into())),
                Some(Ok(dir_entry)) => {
                    let frame = self.stack.last().expect("level just matched").frame.clone();
                    let classified =
                        match classify(&self.root, &frame, dir_entry, &self.policy, None) {
                            Ok(classified) => classified,
                            Err(err) => return Some(Err(err)),
                        };
                    match classified {
                        Classified::Skip => continue,
                        Classified::Dir(child) => {
                            if child.depth > self.policy.bounds.max_depth {
                                return Some(Err(Error::Limit(
                                    "directory nests deeper than the depth limit",
                                )));
                            }
                            match std::fs::read_dir(&child.physical) {
                                Ok(reader) => self.stack.push(Level {
                                    reader,
                                    frame: child,
                                }),
                                Err(err) => return Some(Err(err.into())),
                            }
                        }
                        Classified::File(entry) => {
                            if self.yielded >= self.policy.bounds.max_files {
                                return Some(Err(Error::Limit(
                                    "directory has more files than the file limit",
                                )));
                            }
                            if self.expand_archives && entry.is_archive() {
                                match expand_archive(&entry, self.archive_entry, &self.limits) {
                                    Ok(members) => {
                                        if self.archive_entry {
                                            self.pending.push_back(Ok(entry));
                                        }
                                        for member in members {
                                            if self.yielded + self.pending.len()
                                                >= self.policy.bounds.max_files
                                            {
                                                self.pending.push_back(Err(Error::Limit(
                                                    "directory has more files than the file limit",
                                                )));
                                                break;
                                            }
                                            self.pending.push_back(Ok(member));
                                        }
                                        if let Some(item) = self.pending.pop_front() {
                                            if item.is_ok() {
                                                self.yielded += 1;
                                            }
                                            return Some(item);
                                        }
                                        continue;
                                    }
                                    Err(err) => return Some(Err(err)),
                                }
                            }
                            self.yielded += 1;
                            return Some(Ok(entry));
                        }
                    }
                }
            }
        }
    }
}

fn expand_archive(
    entry: &Entry,
    archive_entry: bool,
    limits: &Limits,
) -> Result<Vec<Entry>, Error> {
    let bytes = entry.content()?;
    let nodes =
        ufs_base::archive::expand_with(bytes.as_ref(), &entry.filename, archive_entry, limits)
            .map_err(|err| Error::Archive(err.to_string()))?;
    Ok(nodes
        .into_iter()
        .map(|node| {
            let path = PathBuf::from(format!("{}/{}", entry.path.display(), node.path));
            let depth = entry.depth + 1 + node.path.matches('/').count();
            Entry::owned(path, depth, node.bytes)
        })
        .collect())
}

#[cfg(any(feature = "tokio", feature = "smol"))]
#[path = "statics_async.rs"]
mod async_io;

#[cfg(any(feature = "tokio", feature = "smol"))]
pub use async_io::WalkStream;

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ufs-walk-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn walks_nested_files_and_skips_symlinks() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), b"alpha").unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("sub").join("b.txt"), b"beta").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("a.txt", root.join("link.txt")).unwrap();

        let files = Statics::new(&root).files().unwrap();
        let names: Vec<_> = files.iter().map(|entry| entry.filename.as_str()).collect();
        assert_eq!(names, ["a.txt", "b.txt"]);
        assert_eq!(files[0].depth, 0);
        assert_eq!(files[1].depth, 1);
        assert_eq!(files[0].content().unwrap().as_ref(), b"alpha");
        assert_eq!(files[1].content().unwrap().as_ref(), b"beta");
        assert!(files[0].metadata().is_ok());
        assert!(files[0].is_absolute());

        assert!(Statics::new(root.join("a.txt")).files().is_err());
        assert!(Statics::new(root.join("missing")).walk().is_err());

        #[cfg(unix)]
        {
            let link = root.join("dirlink");
            std::os::unix::fs::symlink(&root, &link).unwrap();
            assert!(Statics::new(&link).walk().is_err());
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(all(feature = "smol", not(feature = "tokio")))]
    #[test]
    fn smol_walk_stream_matches_the_files() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), b"alpha").unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("sub").join("b.txt"), b"beta").unwrap();
        smol::block_on(async {
            let mut found = Vec::new();
            let mut stream = Statics::new(&root).walk_stream().unwrap();
            loop {
                let next = std::future::poll_fn(|cx| {
                    futures_core::Stream::poll_next(std::pin::Pin::new(&mut stream), cx)
                })
                .await;
                match next {
                    Some(Ok(entry)) => {
                        let bytes = entry.content_async().await.unwrap().into_owned();
                        found.push((entry.filename.clone(), bytes));
                    }
                    Some(Err(err)) => panic!("{err}"),
                    None => break,
                }
            }
            found.sort();
            assert_eq!(
                found,
                vec![
                    ("a.txt".to_string(), b"alpha".to_vec()),
                    ("b.txt".to_string(), b"beta".to_vec()),
                ]
            );
        });
        let _ = std::fs::remove_dir_all(&root);
    }
}
