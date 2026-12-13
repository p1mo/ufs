use std::borrow::Cow;
use std::path::Path;

use crate::{Entry, Error, Statics};
use ufs_base::archive::Limits;

/// Files from `bind_dir!`, a disk walk, one embedded buffer, or an archive.
///
/// Every constructor returns this type. Disk walks and archives are [`Result`]s
/// because they can fail; the others are infallible.
#[derive(Debug, Clone, Default)]
pub struct UFS {
    entries: Vec<Entry>,
    /// `true` when `entries` is strictly increasing by path, so [`UFS::get`]
    /// can binary-search. Recomputed after every change.
    sorted: bool,
}

impl UFS {
    /// An empty collection.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            sorted: true,
        }
    }

    /// Build a collection. Order is preserved; `bind_dir!` and the disk walks
    /// sort by path. Lookups with [`UFS::get`] are faster when the entries are
    /// sorted by path with no duplicates, and still correct when they are not.
    pub fn from_entries(entries: Vec<Entry>) -> Self {
        let sorted = is_sorted_by_path(&entries);
        Self { entries, sorted }
    }

    fn resort_check(&mut self) {
        self.sorted = is_sorted_by_path(&self.entries);
    }

    /// One `'static` file. It is not expanded, even if the bytes are an archive.
    pub fn embedded(path: &str, bytes: &'static [u8]) -> Self {
        Self::from_entries(vec![Entry::embedded(path, bytes)])
    }

    /// Same as [`UFS::embedded`].
    #[deprecated(since = "0.1.9", note = "use `UFS::embedded`")]
    pub fn entry(path: &str, bytes: &'static [u8]) -> Self {
        Self::embedded(path, bytes)
    }

    /// One owned buffer. Same entry interface as [`UFS::embedded`].
    pub fn bytes(path: &str, bytes: Vec<u8>) -> Self {
        Self::from_entries(vec![Entry::bytes(path, bytes)])
    }

    /// The archive file plus the files inside it.
    ///
    /// Members use `{path}/{path inside}`. Nested archives are expanded.
    /// `content()` on every entry, including members, needs no extra step.
    pub fn archive(path: &str, bytes: &'static [u8]) -> Result<Self, Error> {
        let entry = Entry::embedded(path, bytes);
        if !entry.is_archive() {
            return Err(Error::Archive(format!("{path} is not an archive")));
        }
        let mut files = Self::from_entries(vec![entry]);
        files.expand_archives(true)?;
        Ok(files)
    }

    /// Walk `path` in parallel and return the files, sorted by absolute path.
    ///
    /// Symlinks are skipped. The root must be a real directory. Archive files
    /// stay as single entries; call [`UFS::expand_archives`] to open them.
    ///
    /// `static` is a keyword, so this is `statics`. The raw-identifier alias
    /// `UFS::r#static` is deprecated.
    pub fn statics(path: impl AsRef<Path>) -> Result<Self, Error> {
        Statics::new(path).load()
    }

    /// [`UFS::statics`], spelled with a raw identifier.
    #[deprecated(since = "0.1.9", note = "use `UFS::statics`")]
    pub fn r#static(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::statics(path)
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when there are no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Iterate the entries in stored order.
    pub fn iter(&self) -> std::slice::Iter<'_, Entry> {
        self.entries.iter()
    }

    /// Parallel iterator over the same entries as [`UFS::iter`].
    ///
    /// Collected results keep index order. `Entry` is `Sync`, so `content()`
    /// and other shared methods are safe to call from the pool.
    ///
    /// Needs the `parallel` feature (on by default).
    #[cfg(feature = "parallel")]
    #[cfg_attr(docsrs, doc(cfg(feature = "parallel")))]
    pub fn par_iter(&self) -> rayon::slice::Iter<'_, Entry> {
        use rayon::prelude::*;
        self.entries.par_iter()
    }

    /// Find an entry by its stored path.
    ///
    /// Embedded paths use `/` and compare equal. Archive members use the full
    /// `{archive}/{inside}` path. When several entries share a path, the first
    /// one is returned. Sorted collections (everything `bind_dir!` and the disk
    /// walks return) are searched in `O(log n)`, others in `O(n)`.
    pub fn get(&self, path: impl AsRef<Path>) -> Option<&Entry> {
        let path = path.as_ref();
        if self.sorted {
            let index = self
                .entries
                .partition_point(|entry| entry.path.as_path() < path);
            self.entries
                .get(index)
                .filter(|entry| entry.path.as_path() == path)
        } else {
            self.entries
                .iter()
                .find(|entry| entry.path.as_path() == path)
        }
    }

    /// Move `other`'s files onto the end of this collection.
    pub fn append(&mut self, mut other: UFS) {
        let joined = (self.sorted || self.entries.is_empty())
            && (other.sorted || other.entries.is_empty())
            && match (self.entries.last(), other.entries.first()) {
                (Some(last), Some(first)) => last.path < first.path,
                _ => true,
            };
        self.entries.append(&mut other.entries);
        self.sorted = joined;
    }

    /// Read every file, in order.
    ///
    /// Embedded and owned bytes are borrowed. Disk reads and decompression run
    /// on the rayon pool when the `parallel` feature is on, one after another
    /// otherwise. Only those results allocate.
    pub fn read_all(&self) -> Result<Vec<Cow<'_, [u8]>>, Error> {
        map_entries(&self.entries, Entry::content)
    }

    /// Open every archive entry (in parallel with the `parallel` feature).
    ///
    /// When `keep` is set, the archive file stays in front of its members.
    /// Other files are left where they are.
    pub fn expand_archives(&mut self, keep: bool) -> Result<(), Error> {
        self.expand_archives_with(keep, &Limits::default())
    }

    /// Like [`UFS::expand_archives`], with explicit [`Limits`] applied to each archive.
    pub fn expand_archives_with(&mut self, keep: bool, limits: &Limits) -> Result<(), Error> {
        let opened = map_entries(&self.entries, |entry| {
            if entry.is_archive() {
                Ok(Some(entry.archive_with(limits)?))
            } else {
                Ok(None)
            }
        })?;
        self.splice_archives(keep, opened);
        Ok(())
    }

    #[cfg(any(feature = "tokio", feature = "smol"))]
    pub(crate) fn entries_slice(&self) -> &[Entry] {
        &self.entries
    }

    /// Insert opened archives. `None` means the entry was not an archive.
    /// Called only after every archive opened, so a failed call leaves the set unchanged.
    pub(crate) fn splice_archives(&mut self, keep: bool, opened: Vec<Option<UFS>>) {
        let mut entries = Vec::with_capacity(self.entries.len());
        for (entry, files) in self.entries.drain(..).zip(opened) {
            match files {
                Some(files) => {
                    if keep {
                        entries.push(entry);
                    }
                    entries.extend(files);
                }
                None => entries.push(entry),
            }
        }
        self.entries = entries;
        self.resort_check();
    }
}

/// Apply `work` to every entry and collect the results in order, on the rayon
/// pool with the `parallel` feature and one after another without it.
fn map_entries<'a, T, F>(entries: &'a [Entry], work: F) -> Result<Vec<T>, Error>
where
    T: Send,
    F: Fn(&'a Entry) -> Result<T, Error> + Sync + Send,
{
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        entries.par_iter().map(work).collect()
    }
    #[cfg(not(feature = "parallel"))]
    {
        entries.iter().map(work).collect()
    }
}

/// `true` when every path is strictly greater than the one before it. This is
/// the `Path` order, which compares component by component.
fn is_sorted_by_path(entries: &[Entry]) -> bool {
    entries.windows(2).all(|pair| pair[0].path < pair[1].path)
}

#[cfg(any(feature = "tokio", feature = "smol"))]
#[path = "set_async.rs"]
mod async_io;

#[cfg(feature = "parallel")]
#[cfg_attr(docsrs, doc(cfg(feature = "parallel")))]
impl<'a> rayon::iter::IntoParallelIterator for &'a UFS {
    type Item = &'a Entry;
    type Iter = rayon::slice::Iter<'a, Entry>;

    fn into_par_iter(self) -> Self::Iter {
        self.par_iter()
    }
}

#[cfg(feature = "parallel")]
#[cfg_attr(docsrs, doc(cfg(feature = "parallel")))]
impl rayon::iter::IntoParallelIterator for UFS {
    type Item = Entry;
    type Iter = rayon::vec::IntoIter<Entry>;

    fn into_par_iter(self) -> Self::Iter {
        rayon::iter::IntoParallelIterator::into_par_iter(self.entries)
    }
}

impl<'a> IntoIterator for &'a UFS {
    type Item = &'a Entry;
    type IntoIter = std::slice::Iter<'a, Entry>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}

impl IntoIterator for UFS {
    type Item = Entry;
    type IntoIter = std::vec::IntoIter<Entry>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}

impl Extend<Entry> for UFS {
    fn extend<I: IntoIterator<Item = Entry>>(&mut self, iter: I) {
        if self.entries.is_empty() {
            self.sorted = true;
        }
        for entry in iter {
            if self.sorted
                && self
                    .entries
                    .last()
                    .is_some_and(|last| last.path >= entry.path)
            {
                self.sorted = false;
            }
            self.entries.push(entry);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructors_share_one_type() {
        let note = UFS::embedded("note.txt", b"hello");
        let owned = UFS::bytes("scratch.txt", b"owned".to_vec());
        assert_eq!(
            note.get("note.txt").unwrap().content().unwrap().as_ref(),
            b"hello"
        );
        assert_eq!(
            owned
                .get("scratch.txt")
                .unwrap()
                .content()
                .unwrap()
                .as_ref(),
            b"owned"
        );

        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/archives");
        let disk = UFS::statics(root).unwrap();
        assert!(disk.iter().any(|entry| entry.filename == "pack.zip"));
        #[allow(deprecated)]
        let again = UFS::r#static(root).unwrap();
        assert_eq!(again.len(), disk.len());

        let mut all = note;
        all.append(owned);
        let names: Vec<_> = all.iter().map(|entry| entry.filename.as_str()).collect();
        assert_eq!(names, ["note.txt", "scratch.txt"]);
        let bytes = all.read_all().unwrap();
        assert_eq!(bytes[0].as_ref(), b"hello");
        assert_eq!(bytes[1].as_ref(), b"owned");
    }

    #[cfg(feature = "archive-zip")]
    #[test]
    fn archive_constructor_opens_a_zip() {
        let pack =
            UFS::archive("pack.zip", include_bytes!("../examples/archives/pack.zip")).unwrap();
        assert!(pack.get("pack.zip").unwrap().is_archive());
        assert_eq!(
            pack.get("pack.zip/hello.txt")
                .unwrap()
                .content()
                .unwrap()
                .as_ref(),
            b"hello-zip"
        );
    }

    fn named(paths: &[&'static str]) -> UFS {
        UFS::from_entries(paths.iter().map(|p| Entry::embedded(p, b"x")).collect())
    }

    #[test]
    fn get_finds_every_entry_sorted_or_not() {
        // "a-b/x" sorts before "a/x" as text but after it as a path.
        let sorted = named(&["a/x", "a-b/x", "b", "c/d/e"]);
        assert!(sorted.sorted);
        for path in ["a/x", "a-b/x", "b", "c/d/e"] {
            assert!(sorted.get(path).is_some(), "{path}");
        }
        assert!(sorted.get("a").is_none());
        assert!(sorted.get("zzz").is_none());
        assert!(sorted.get("").is_none());

        let shuffled = named(&["c/d/e", "a/x", "b", "a-b/x"]);
        assert!(!shuffled.sorted);
        for path in ["a/x", "a-b/x", "b", "c/d/e"] {
            assert!(shuffled.get(path).is_some(), "{path}");
        }
        assert!(UFS::new().get("a").is_none());
        assert!(UFS::default().get("a").is_none());
    }

    #[test]
    fn duplicate_paths_return_the_first_entry() {
        let set = UFS::from_entries(vec![
            Entry::embedded("same.txt", b"first"),
            Entry::embedded("same.txt", b"second"),
        ]);
        assert!(!set.sorted);
        assert_eq!(
            set.get("same.txt").unwrap().content().unwrap().as_ref(),
            b"first"
        );
    }

    #[test]
    fn append_and_extend_keep_lookups_correct() {
        let mut set = UFS::new();
        set.append(named(&["a", "c"]));
        assert!(set.sorted);
        set.append(named(&["d", "e"]));
        assert!(set.sorted);
        set.append(named(&["b"]));
        assert!(!set.sorted);
        assert!(set.get("b").is_some() && set.get("e").is_some());

        let mut ext = UFS::default();
        ext.extend([Entry::embedded("m", b"1"), Entry::embedded("n", b"2")]);
        assert!(ext.sorted);
        ext.extend([Entry::embedded("a", b"3")]);
        assert!(!ext.sorted);
        assert_eq!(ext.len(), 3);
        assert!(ext.get("a").is_some());
    }

    #[cfg(feature = "archive-zip")]
    #[test]
    fn expand_archives_orders_members_after_their_archive() {
        let mut set =
            UFS::archive("pack.zip", include_bytes!("../examples/archives/pack.zip")).unwrap();
        assert!(set.sorted, "archive and members come out in path order");
        set.expand_archives(false).unwrap();
        assert!(set.get("pack.zip/hello.txt").is_some());
    }

    #[cfg(feature = "parallel")]
    #[test]
    fn parallel_iteration_matches_sequential_order() {
        use rayon::iter::{IntoParallelIterator, ParallelIterator};
        let set = named(&["a", "b", "c", "d"]);
        let by_ref: Vec<_> = (&set).into_par_iter().map(|e| e.filename.clone()).collect();
        let sequential: Vec<_> = set.iter().map(|e| e.filename.clone()).collect();
        assert_eq!(by_ref, sequential);
        let owned: Vec<_> = set.clone().into_par_iter().map(|e| e.filename).collect();
        assert_eq!(owned, sequential);
        use rayon::iter::IndexedParallelIterator;
        assert_eq!(set.par_iter().len(), 4);
    }
}
