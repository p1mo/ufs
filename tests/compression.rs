#[cfg(any(
    feature = "compression-ulz1",
    feature = "compression-lz4",
    feature = "compression-zstd",
    feature = "compression-brotli",
    feature = "compression-deflate"
))]
use ufs::bind_dir;

#[cfg(feature = "compression-ulz1")]
#[test]
fn ulz1_round_trip_and_skip_already_compressed() {
    let files = bind_dir!("examples/mixed", compress = fast);
    let text = files.get("text.txt").unwrap();
    assert!(text.is_compressed());
    assert_eq!(text.algorithm(), Some(ufs::Algorithm::Ulz1));
    assert!(text.content().unwrap().starts_with(b"hello "));
    assert!(!files.get("fake.png").unwrap().is_compressed());
    assert!(!files.get("clip.MP3").unwrap().is_compressed());
    assert!(
        files
            .get("fake.png")
            .unwrap()
            .content()
            .unwrap()
            .starts_with(b"\x89PNG")
    );
}

#[cfg(feature = "compression-lz4")]
#[test]
fn lz4_bind_dir_round_trips() {
    let files = bind_dir!("examples/files", algorithm = lz4);
    let demo = files.get("demo.txt").unwrap();
    assert_eq!(demo.algorithm(), Some(ufs::Algorithm::Lz4));
    assert!(demo.content().unwrap().starts_with(b"Lorem ipsum"));
}

#[cfg(feature = "compression-zstd")]
#[test]
fn zstd_bind_dir_round_trips() {
    let files = bind_dir!("examples/files", algorithm = zstd);
    let demo = files.get("demo.txt").unwrap();
    assert_eq!(demo.algorithm(), Some(ufs::Algorithm::Zstd));
    assert!(demo.content().unwrap().starts_with(b"Lorem ipsum"));
}

#[cfg(feature = "compression-brotli")]
#[test]
fn brotli_bind_dir_round_trips() {
    let files = bind_dir!("examples/files", algorithm = brotli);
    let demo = files.get("demo.txt").unwrap();
    assert_eq!(demo.algorithm(), Some(ufs::Algorithm::Brotli));
    assert!(demo.content().unwrap().starts_with(b"Lorem ipsum"));
}

#[cfg(feature = "compression-deflate")]
#[test]
fn deflate_bind_dir_round_trips() {
    let files = bind_dir!("examples/files", algorithm = deflate);
    let demo = files.get("demo.txt").unwrap();
    assert_eq!(demo.algorithm(), Some(ufs::Algorithm::Deflate));
    assert!(demo.content().unwrap().starts_with(b"Lorem ipsum"));
}

#[cfg(all(feature = "archive-tar", feature = "compression-ulz1"))]
#[test]
fn identical_archive_members_share_one_static() {
    let files = bind_dir!("examples/dupes", archives = true, archive_entry = false);
    let a = files.get("twice.tar/a.txt").unwrap();
    let b = files.get("twice.tar/b.txt").unwrap();
    let a_bytes = a.content().unwrap();
    let b_bytes = b.content().unwrap();
    assert_eq!(a_bytes.as_ref(), b"same-bytes");
    assert_eq!(a_bytes.as_ptr(), b_bytes.as_ptr());
}
