use cli2web::server::serve_on;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::symlink;
use std::thread;
use std::time::Duration;

fn start_test_server(root: std::path::PathBuf, coi_headers: bool) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let _ = serve_on(listener, root, coi_headers);
    });
    addr
}

fn send_raw(addr: SocketAddr, request: &[u8]) -> (String, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream.write_all(request).unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).unwrap();
    let sep = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response should contain header/body separator");
    let headers = String::from_utf8_lossy(&buf[..sep]).into_owned();
    let body = buf[sep + 4..].to_vec();
    (headers, body)
}

#[test]
fn server_blocks_traversal_and_external_symlinks() {
    let outer = tempfile::tempdir().unwrap();
    let secret = outer.path().join("secret.txt");
    fs::write(&secret, "top-secret").unwrap();

    let root = outer.path().join("root");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("index.html"), "hello world").unwrap();
    symlink(&secret, root.join("leak.txt")).unwrap();

    let addr = start_test_server(root, false);

    let (h1, _) = send_raw(
        addr,
        b"GET /../secret.txt HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert!(h1.starts_with("HTTP/1.1 404 Not Found"), "{h1}");

    let (h2, _) = send_raw(
        addr,
        b"GET /%2e%2e/secret.txt HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert!(h2.starts_with("HTTP/1.1 404 Not Found"), "{h2}");

    let (h3, _) = send_raw(addr, b"GET /leak.txt HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(h3.starts_with("HTTP/1.1 404 Not Found"), "{h3}");
}

#[test]
fn server_handles_range_head_and_invalid_range() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("index.html"), "0123456789").unwrap();
    let addr = start_test_server(dir.path().to_path_buf(), false);

    let (h_206, b_206) = send_raw(
        addr,
        b"GET /index.html HTTP/1.1\r\nHost: localhost\r\nRange: bytes=0-3\r\n\r\n",
    );
    assert!(h_206.starts_with("HTTP/1.1 206 Partial Content"), "{h_206}");
    assert!(h_206.contains("Content-Range: bytes 0-3/10"), "{h_206}");
    assert_eq!(b_206, b"0123");

    let (h_416, b_416) = send_raw(
        addr,
        b"GET /index.html HTTP/1.1\r\nHost: localhost\r\nRange: bytes=4096-5000\r\n\r\n",
    );
    assert!(
        h_416.starts_with("HTTP/1.1 416 Range Not Satisfiable"),
        "{h_416}"
    );
    assert!(b_416.is_empty());

    let (h_items, b_items) = send_raw(
        addr,
        b"GET /index.html HTTP/1.1\r\nHost: localhost\r\nRange: items=0-1\r\n\r\n",
    );
    assert!(h_items.starts_with("HTTP/1.1 200 OK"), "{h_items}");
    assert_eq!(b_items, b"0123456789");

    let (h_bad, b_bad) = send_raw(
        addr,
        b"GET /index.html HTTP/1.1\r\nHost: localhost\r\nRange: bytes=abc\r\n\r\n",
    );
    assert!(h_bad.starts_with("HTTP/1.1 200 OK"), "{h_bad}");
    assert_eq!(b_bad, b"0123456789");

    let (h_head, b_head) = send_raw(
        addr,
        b"HEAD /index.html HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert!(h_head.starts_with("HTTP/1.1 200 OK"), "{h_head}");
    assert!(h_head.contains("Content-Length: 10"), "{h_head}");
    assert!(b_head.is_empty());

    let (h_range_head, b_range_head) = send_raw(
        addr,
        b"HEAD /index.html HTTP/1.1\r\nHost: localhost\r\nRange: bytes=0-3\r\n\r\n",
    );
    assert!(
        h_range_head.starts_with("HTTP/1.1 200 OK"),
        "{h_range_head}"
    );
    assert!(!h_range_head.contains("Content-Range:"), "{h_range_head}");
    assert!(b_range_head.is_empty());

    let (h_missing, b_missing) = send_raw(
        addr,
        b"HEAD /missing.html HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert!(
        h_missing.starts_with("HTTP/1.1 404 Not Found"),
        "{h_missing}"
    );
    assert!(b_missing.is_empty());

    for range in [
        "Range: bytes=0-1,4-5",
        "Range: bytes=0-1\r\nIf-Range: \"fixture\"",
    ] {
        let request = format!("GET /index.html HTTP/1.1\r\nHost: localhost\r\n{range}\r\n\r\n");
        let (headers, body) = send_raw(addr, request.as_bytes());
        assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
        assert_eq!(body, b"0123456789");
    }
}

#[test]
fn server_emits_coi_headers_when_enabled() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("index.html"), "hi").unwrap();
    let addr = start_test_server(dir.path().to_path_buf(), true);

    let (headers, body) = send_raw(addr, b"GET /index.html HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
    assert!(
        headers.contains("Cross-Origin-Opener-Policy: same-origin"),
        "{headers}"
    );
    assert!(
        headers.contains("Cross-Origin-Embedder-Policy: require-corp"),
        "{headers}"
    );
    assert_eq!(body, b"hi");
}

#[test]
fn server_rejects_oversized_headers_with_431() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("index.html"), "hi").unwrap();
    let addr = start_test_server(dir.path().to_path_buf(), false);

    let huge_val = "a".repeat(20 * 1024);
    let req = format!("GET /index.html HTTP/1.1\r\nHost: localhost\r\nX-Huge: {huge_val}\r\n\r\n");
    let (headers, _) = send_raw(addr, req.as_bytes());
    assert!(
        headers.starts_with("HTTP/1.1 431 Request Header Fields Too Large"),
        "{headers}"
    );
}
