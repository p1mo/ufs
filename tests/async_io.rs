#[cfg(feature = "tokio")]
mod tests {
    use std::io::Write;

    use ufs::{Entry, Statics, UFS};

    fn scratch(tag: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("ufs-async-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn assert_send<T: Send>() {}

    #[test]
    fn futures_are_send() {
        assert_send::<ufs::WalkStream>();
        assert_send::<ufs::EntryAsyncReader<'static>>();
        let entry = Entry::embedded("a.txt", b"hi");
        let set = UFS::embedded("note.txt", b"hello");
        let walk = Statics::new(".");
        fn assert_send_fut<T: Send>(_: T) {}
        assert_send_fut(entry.content_async());
        assert_send_fut(set.read_all_async(1));
        assert_send_fut(walk.load_async());
    }

    #[tokio::test]
    async fn content_matches_the_sync_api() {
        let root = scratch("parity");
        std::fs::write(root.join("a.txt"), b"alpha").unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        let mut big = std::fs::File::create(root.join("sub/b.txt")).unwrap();
        big.write_all(b"beta").unwrap();
        let sync = Statics::new(&root).files().unwrap();
        let loaded = Statics::new(&root).load_async().await.unwrap();
        assert_eq!(sync.len(), loaded.len());
        for entry in &sync {
            let other = loaded.get(entry.path()).unwrap();
            assert_eq!(
                entry.content().unwrap(),
                other.content_async().await.unwrap()
            );
        }
        let embedded = UFS::embedded("note.txt", b"hello");
        assert_eq!(
            embedded
                .iter()
                .next()
                .unwrap()
                .content_async()
                .await
                .unwrap()
                .as_ref(),
            b"hello"
        );
        let mut stream_names = Vec::new();
        let mut stream = Statics::new(&root).walk_stream().unwrap();
        use futures_core::Stream;
        use std::future::poll_fn;
        use std::pin::Pin;
        let collected = async {
            let mut out = Vec::new();
            loop {
                let next = poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)).await;
                match next {
                    Some(Ok(entry)) => out.push(entry),
                    Some(Err(err)) => panic!("{err}"),
                    None => break,
                }
            }
            out
        }
        .await;
        for entry in collected {
            stream_names.push(entry.filename().to_string());
        }
        stream_names.sort();
        assert_eq!(stream_names, ["a.txt", "b.txt"]);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(not(feature = "tokio"))]
#[test]
fn async_tests_need_the_tokio_feature() {}
