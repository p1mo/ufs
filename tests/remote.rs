#[cfg(feature = "remote")]
mod tests {
    use ufs::Remote;

    #[tokio::test]
    async fn memory_service_reads_lists_and_ranges() {
        let remote = Remote::connect("memory", Vec::<(String, String)>::new()).unwrap();
        remote
            .operator()
            .write("dir/hello.txt", "hello-remote".as_bytes().to_vec())
            .await
            .unwrap();
        remote
            .operator()
            .write("dir/tiny.bin", vec![1, 2, 3, 4, 5])
            .await
            .unwrap();
        let bytes = remote.read("dir/hello.txt").await.unwrap();
        assert_eq!(bytes, b"hello-remote");
        let range = remote.read_range("dir/tiny.bin", 1..4).await.unwrap();
        assert_eq!(range, [2, 3, 4]);
        let loaded = remote.load().await.unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(
            loaded
                .get("dir/hello.txt")
                .unwrap()
                .content()
                .unwrap()
                .as_ref(),
            b"hello-remote"
        );
        let limited = Remote::from_operator(remote.operator().clone()).max_read(4);
        assert!(limited.read("dir/hello.txt").await.is_err());
        let debug = format!("{:?}", remote);
        assert!(debug.contains("memory"));
        assert!(!debug.contains("hello-remote"));
    }

    #[tokio::test]
    async fn blocking_read_refuses_a_running_runtime() {
        let remote = Remote::connect("memory", Vec::<(String, String)>::new()).unwrap();
        remote
            .operator()
            .write("a.txt", b"x".to_vec())
            .await
            .unwrap();
        let err = remote.blocking_read("a.txt").unwrap_err();
        assert!(err.to_string().contains("tokio runtime"), "{err}");
    }

    #[cfg(feature = "remote-http")]
    #[tokio::test]
    async fn http_service_reads_from_a_local_server() {
        use std::io::{Read, Write};
        let body = b"hello-http";
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..8 {
                let Ok((mut sock, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(header.as_bytes());
                if !buf.starts_with(b"HEAD") {
                    let _ = sock.write_all(body);
                }
            }
        });
        let remote =
            Remote::connect("http", [("endpoint", format!("http://127.0.0.1:{port}"))]).unwrap();
        let bytes = remote.read("hello.txt").await.unwrap();
        assert_eq!(bytes, body);
    }
}

#[cfg(not(feature = "remote"))]
#[test]
fn remote_tests_need_the_remote_feature() {}
