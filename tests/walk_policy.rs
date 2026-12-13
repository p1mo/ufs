use std::io::Write;

use ufs::{Error, Statics};

fn scratch(tag: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("ufs-policy-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn include_exclude_and_hidden() {
    let root = scratch("filter");
    std::fs::create_dir(root.join("keep")).unwrap();
    std::fs::write(root.join("keep/a.txt"), b"a").unwrap();
    std::fs::write(root.join("keep/b.tmp"), b"b").unwrap();
    std::fs::write(root.join(".secret"), b"no").unwrap();
    let files = Statics::new(&root)
        .include(["**/*.txt"])
        .exclude(["**/b.tmp"])
        .hidden(false)
        .files()
        .unwrap();
    let names: Vec<_> = files.iter().map(|entry| entry.filename()).collect();
    assert_eq!(names, ["a.txt"]);
    let bad = Statics::new(&root).include(["["]).files();
    assert!(matches!(bad, Err(Error::Pattern(_))));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn max_read_error_names_the_limit() {
    let root = scratch("max-read");
    let path = root.join("sparse.bin");
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(80).unwrap();
    let files = Statics::new(&root).max_read(40).files().unwrap();
    let err = files[0].content().unwrap_err();
    match err {
        Error::TooLarge { limit, .. } => assert_eq!(limit, 40),
        other => panic!("unexpected {other}"),
    }
    let text = files[0].content().unwrap_err().to_string();
    assert!(text.contains("40"), "{text}");
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn followed_symlink_is_read_from_the_resolved_path() {
    let root = scratch("follow");
    let real = root.join("real.txt");
    std::fs::write(&real, b"original").unwrap();
    let link = root.join("link.txt");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let files = Statics::new(&root).follow_symlinks(true).files().unwrap();
    let linked = files
        .iter()
        .find(|entry| entry.filename() == "link.txt")
        .unwrap();
    assert_eq!(linked.content().unwrap().as_ref(), b"original");
    std::fs::write(&real, b"changed-on-disk").unwrap();
    // The entry remembers the resolved path, not the link. Replacing the file
    // contents is visible; swapping the link for a different path is not.
    std::fs::remove_file(&link).unwrap();
    let other = root.join("other.txt");
    std::fs::write(&other, b"other").unwrap();
    std::os::unix::fs::symlink(&other, &link).unwrap();
    assert_eq!(linked.content().unwrap().as_ref(), b"changed-on-disk");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn reader_streams_a_disk_file_without_the_max_read_cap() {
    let root = scratch("reader");
    let path = root.join("note.txt");
    let mut file = std::fs::File::create(&path).unwrap();
    file.write_all(b"stream-me").unwrap();
    let files = Statics::new(&root).max_read(1).files().unwrap();
    let mut reader = files[0].reader().unwrap();
    let mut buf = String::new();
    std::io::Read::read_to_string(&mut reader, &mut buf).unwrap();
    assert_eq!(buf, "stream-me");
    assert!(files[0].content().is_err());
    let _ = std::fs::remove_dir_all(&root);
}
