use cli2web::server::serve_on;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

fn start_test_server(root: std::path::PathBuf, coi_headers: bool) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let _ = serve_on(listener, root, coi_headers, false);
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
    fs::write(dir.path().join("empty.bin"), b"").unwrap();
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

    // 0-byte file Range -> 416.
    let (h_zero, b_zero) = send_raw(
        addr,
        b"GET /empty.bin HTTP/1.1\r\nHost: localhost\r\nRange: bytes=0-0\r\n\r\n",
    );
    assert!(
        h_zero.starts_with("HTTP/1.1 416 Range Not Satisfiable"),
        "{h_zero}"
    );
    assert!(h_zero.contains("Content-Range: bytes */0"), "{h_zero}");
    assert!(b_zero.is_empty());

    // Signed +0-1 Range -> ignored (200 OK).
    let (h_plus, b_plus) = send_raw(
        addr,
        b"GET /index.html HTTP/1.1\r\nHost: localhost\r\nRange: bytes=+0-1\r\n\r\n",
    );
    assert!(h_plus.starts_with("HTTP/1.1 200 OK"), "{h_plus}");
    assert_eq!(b_plus, b"0123456789");

    // Overflowing digit Range -> saturated to u64::MAX -> 416.
    let (h_ovf, b_ovf) = send_raw(
        addr,
        b"GET /index.html HTTP/1.1\r\nHost: localhost\r\nRange: bytes=99999999999999999999999999-\r\n\r\n",
    );
    assert!(
        h_ovf.starts_with("HTTP/1.1 416 Range Not Satisfiable"),
        "{h_ovf}"
    );
    assert!(b_ovf.is_empty());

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
fn server_handles_incomplete_eof_bad_percent_redirect_method_forbidden_and_503() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("index.html"), "root-index").unwrap();
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("index.html"), "sub-index").unwrap();
    let locked = dir.path().join("locked.txt");
    fs::write(&locked, "hidden").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

    let addr = start_test_server(dir.path().to_path_buf(), false);

    // 1. Incomplete headers before EOF must not emit 200 OK.
    {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(b"GET /index.html HTTP/1.1\r\nHost: localhost\r\n")
            .unwrap();
        s.shutdown(Shutdown::Write).unwrap();
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).unwrap();
        assert!(
            resp.is_empty(),
            "expected silent close on incomplete EOF, got {resp:?}"
        );
    }

    // 2. Malformed percent escapes, %00, and invalid UTF-8 -> 400 Bad Request.
    for bad_path in ["/%zz", "/trail%2", "/bad%00.txt", "/%ff"] {
        let req = format!("GET {bad_path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
        let (headers, _) = send_raw(addr, req.as_bytes());
        assert!(
            headers.starts_with("HTTP/1.1 400 Bad Request"),
            "path={bad_path}: {headers}"
        );
    }

    // 3. Directory without trailing slash -> 308 Permanent Redirect; with slash -> 200 OK.
    let (h_308, _) = send_raw(addr, b"GET /sub?demo=1 HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(
        h_308.starts_with("HTTP/1.1 308 Permanent Redirect"),
        "{h_308}"
    );
    assert!(
        h_308.contains("Location: /sub/?demo=1\r\n") || h_308.ends_with("Location: /sub/?demo=1"),
        "{h_308}"
    );

    let (h_sub, b_sub) = send_raw(addr, b"GET /sub/ HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert!(h_sub.starts_with("HTTP/1.1 200 OK"), "{h_sub}");
    assert_eq!(b_sub, b"sub-index");

    // 4. Unsupported method -> 405 with Allow: GET, HEAD.
    let (h_405, _) = send_raw(
        addr,
        b"POST /index.html HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert!(
        h_405.starts_with("HTTP/1.1 405 Method Not Allowed"),
        "{h_405}"
    );
    assert!(h_405.contains("Allow: GET, HEAD"), "{h_405}");

    // 5. Permission denied on File::open -> 403 Forbidden (when running as non-root).
    if fs::File::open(&locked).is_err() {
        let (h_403, _) = send_raw(addr, b"GET /locked.txt HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(h_403.starts_with("HTTP/1.1 403 Forbidden"), "{h_403}");
    }
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o644)).unwrap();

    // 6. 503 Service Unavailable when 64 concurrent connections hold worker slots.
    let mut held = Vec::with_capacity(64);
    for _ in 0..64 {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(b"GET /index.html HTTP/1.1\r\n").unwrap();
        held.push(s);
    }
    thread::sleep(Duration::from_millis(80));
    let (h_503, _) = send_raw(addr, b"GET /index.html HTTP/1.1\r\nHost: localhost\r\n\r\n");
    drop(held);
    assert!(
        h_503.starts_with("HTTP/1.1 503 Service Unavailable"),
        "{h_503}"
    );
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

#[test]
fn server_hides_dotfiles_and_symlinks_to_them() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("index.html"), "hi").unwrap();
    fs::write(dir.path().join(".env"), "secret").unwrap();
    fs::create_dir(dir.path().join(".git")).unwrap();
    fs::write(dir.path().join(".git/config"), "secret").unwrap();
    symlink(dir.path().join(".env"), dir.path().join("env.txt")).unwrap();
    let addr = start_test_server(dir.path().to_path_buf(), false);

    for path in [
        "/.env",
        "/%2eenv",
        "/.git",
        "/.git/config",
        "/.missing",
        "/env.txt",
    ] {
        let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
        let (headers, _) = send_raw(addr, request.as_bytes());
        assert!(
            headers.starts_with("HTTP/1.1 404 Not Found"),
            "{path}: {headers}"
        );
    }
    let (headers, _) = send_raw(
        addr,
        b"GET /./index.html HTTP/1.1\r\nHost: localhost\r\n\r\n",
    );
    assert!(headers.starts_with("HTTP/1.1 200 OK"), "{headers}");
}

fn run_server_requests(extra: &[&str]) -> (String, String) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("index.html"), "hi").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_cli2web"))
        .args(extra)
        .args(["server", "start-server", "--port", "0", "--dir"])
        .arg(dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout_reader = BufReader::new(child.stdout.take().unwrap());
    let mut stdout = String::new();
    stdout_reader.read_line(&mut stdout).unwrap();
    let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let addr = json["Url"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap()
        .parse()
        .unwrap();
    for request in [
        "GET / HTTP/1.1\r\n\r\n",
        "GET / HTTP/1.1\r\nRange: bytes=9-\r\n\r\n",
        "GET /missing HTTP/1.1\r\n\r\n",
    ] {
        send_raw(addr, request.as_bytes());
    }
    child.kill().unwrap();
    stdout_reader.read_to_string(&mut stdout).unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    child.wait().unwrap();
    (stdout, stderr)
}

#[test]
fn server_logs_every_status_only_with_debug_and_prints_one_json_line() {
    let (stdout, quiet) = run_server_requests(&["--output", "table"]);
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    assert_eq!(quiet, "");

    let (stdout, verbose) = run_server_requests(&["--debug"]);
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    for line in [
        "[http] 200 GET / (2 B)",
        "[http] 416 GET /",
        "[http] 404 GET /missing",
    ] {
        assert!(verbose.contains(line), "missing {line:?} in {verbose}");
    }
}
