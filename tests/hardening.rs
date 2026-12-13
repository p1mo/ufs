//! Regression tests for behavior found during the production-readiness audit.

use std::io::Write;
use std::path::PathBuf;

use ufs::Statics;

fn scratch(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ufs-hardening-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

#[cfg(feature = "archive-tar")]
fn tar_of(name: &str, data: &[u8]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_path(name).unwrap();
    header.set_size(data.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    builder.append(&header, data).unwrap();
    builder.into_inner().unwrap()
}

/// Before the fix, one ordinary `.gz` file made the whole walk fail.
#[test]
fn plain_gzip_file_is_kept_as_a_file_when_expanding_archives() {
    let dir = scratch("plain-gz");
    std::fs::write(dir.join("notes.txt.gz"), gzip(b"just text, not a tar")).unwrap();
    std::fs::write(dir.join("ok.txt"), b"ok").unwrap();

    let files = Statics::new(&dir).archives(true).files().unwrap();
    let names: Vec<_> = files.iter().map(|e| e.filename()).collect();
    assert_eq!(names, ["notes.txt.gz", "ok.txt"]);
    assert!(files.iter().all(|e| !e.is_archive()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "archive-tar")]
/// A tar or tar.gz without a telling extension is still expanded.
#[test]
fn archives_without_extension_are_expanded_by_content() {
    // Entry paths are canonical (macOS: /private/var, Windows: \\?\), so compare against a canonical root.
    let dir = scratch("sniff").canonicalize().unwrap();
    let tar = tar_of("inner.txt", b"inside");
    std::fs::write(dir.join("a.bin"), &tar).unwrap();
    std::fs::write(dir.join("b.bin"), gzip(&tar)).unwrap();

    let files = Statics::new(&dir)
        .archives(true)
        .archive_entry(false)
        .files()
        .unwrap();
    let names: Vec<_> = files
        .iter()
        .map(|e| {
            e.path()
                .strip_prefix(&dir)
                .unwrap()
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/")
        })
        .collect();
    assert_eq!(names, ["a.bin/inner.txt", "b.bin/inner.txt"]);
    for entry in &files {
        assert_eq!(entry.content().unwrap().as_ref(), b"inside");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn nest(root: &std::path::Path, levels: usize) -> PathBuf {
    let mut path = root.to_path_buf();
    for _ in 0..levels {
        path.push("d");
    }
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("leaf.txt"), b"leaf").unwrap();
    path
}

/// The lazy walker and the parallel walk used different depth limits.
#[test]
fn both_walks_allow_64_levels_and_reject_65() {
    let ok = scratch("depth-ok");
    nest(&ok, 64);
    assert_eq!(Statics::new(&ok).files().unwrap().len(), 1);
    assert_eq!(Statics::new(&ok).archives(true).files().unwrap().len(), 1);
    assert_eq!(Statics::new(&ok).walk().unwrap().count(), 1);

    let deep = scratch("depth-deep");
    nest(&deep, 65);
    assert!(Statics::new(&deep).files().is_err());
    assert!(Statics::new(&deep).archives(true).files().is_err());
    assert!(
        Statics::new(&deep)
            .walk()
            .unwrap()
            .any(|item| item.is_err())
    );
    let _ = std::fs::remove_dir_all(&ok);
    let _ = std::fs::remove_dir_all(&deep);
}

#[cfg(feature = "archive-zip")]
#[test]
fn archive_members_are_looked_up_in_sorted_collections() {
    let pack =
        ufs::UFS::archive("pack.zip", include_bytes!("../examples/archives/pack.zip")).unwrap();
    assert!(pack.get("pack.zip").is_some());
    assert!(pack.get("pack.zip/hello.txt").is_some());
    assert!(pack.get("pack.zip/missing.txt").is_none());
    let owned = ufs::Entry::bytes("x/y.txt", b"y".to_vec());
    assert_eq!(owned.depth(), 1);
}

fn files_in(dir: &std::path::Path, names: &[&str]) {
    for name in names {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }
}

/// The 100 000-file cap is now testable with a small value.
#[test]
fn max_files_passes_at_the_limit_and_fails_one_over_in_every_walk() {
    let dir = scratch("max-files");
    files_in(&dir, &["a", "b", "sub/c", "sub/d", "sub/deeper/e"]);

    assert_eq!(Statics::new(&dir).max_files(5).files().unwrap().len(), 5);
    assert_eq!(Statics::new(&dir).max_files(5).walk().unwrap().count(), 5);
    assert_eq!(
        Statics::new(&dir)
            .max_files(5)
            .archives(true)
            .files()
            .unwrap()
            .len(),
        5
    );

    let over = Statics::new(&dir).max_files(4);
    assert!(matches!(over.files(), Err(ufs::Error::Limit(_))));
    assert!(matches!(
        over.clone().archives(true).files(),
        Err(ufs::Error::Limit(_))
    ));
    assert!(over.walk().unwrap().any(|item| item.is_err()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn max_depth_passes_at_the_limit_and_fails_one_over() {
    let dir = scratch("max-depth");
    nest(&dir, 2);
    assert_eq!(Statics::new(&dir).max_depth(2).files().unwrap().len(), 1);
    assert_eq!(Statics::new(&dir).max_depth(2).walk().unwrap().count(), 1);
    assert!(matches!(
        Statics::new(&dir).max_depth(1).files(),
        Err(ufs::Error::Limit(_))
    ));
    assert!(
        Statics::new(&dir)
            .max_depth(1)
            .walk()
            .unwrap()
            .any(|item| item.is_err())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "archive-tar")]
fn three_member_tar() -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for name in ["a", "b", "c"] {
        let mut header = tar::Header::new_gnu();
        header.set_path(name).unwrap();
        header.set_size(4);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append(&header, &b"data"[..]).unwrap();
    }
    builder.into_inner().unwrap()
}

#[cfg(feature = "archive-tar")]
#[test]
fn archive_limits_reach_every_entry_point() {
    let tar = three_member_tar();
    let mut strict = ufs::Limits::default();
    strict.max_files = 2;

    // Statics
    let dir = scratch("archive-limits");
    std::fs::write(dir.join("pack.tar"), &tar).unwrap();
    assert_eq!(
        Statics::new(&dir).archives(true).files().unwrap().len(),
        4,
        "default limits: archive entry plus 3 members"
    );
    let err = Statics::new(&dir)
        .archives(true)
        .limits(strict.clone())
        .files()
        .unwrap_err();
    assert!(err.to_string().contains("more than 2 files"), "{err}");

    // Entry
    let entry = ufs::Entry::bytes("pack.tar", tar.clone());
    assert_eq!(entry.archive().unwrap().len(), 3);
    let err = entry.archive_with(&strict).unwrap_err();
    assert!(err.to_string().contains("more than 2 files"), "{err}");

    // UFS
    let mut set = ufs::UFS::bytes("pack.tar", tar.clone());
    let err = set.expand_archives_with(true, &strict).unwrap_err();
    assert!(err.to_string().contains("more than 2 files"), "{err}");
    set.expand_archives(true).unwrap();
    assert_eq!(set.len(), 4);

    // Structured error through the free function
    let err = ufs::expand_with(&tar, "pack.tar", false, &strict).unwrap_err();
    assert_eq!(err, ufs::ArchiveError::TooMany { limit: 2 });
    let _ = std::fs::remove_dir_all(&dir);
}
