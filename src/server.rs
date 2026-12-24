use anyhow::{Context, Result, anyhow};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

const IO_TIMEOUT: Duration = Duration::from_secs(10);
const COI_HEADERS: &str = "Cross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Embedder-Policy: require-corp\r\nCross-Origin-Resource-Policy: cross-origin\r\n";
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_HEADER_COUNT: usize = 100;
const MAX_CONCURRENT_CONNECTIONS: usize = 64;

pub struct ServeOptions {
    pub dir: PathBuf,
    pub host: String,
    pub port: u16,
    pub coi_headers: bool,
    pub debug: bool,
}

/// Writes one request log line to stderr under `--debug`.
struct RequestLog {
    enabled: bool,
    request: String,
}

impl RequestLog {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            request: "-".to_owned(),
        }
    }

    fn write(&self, status: &str, detail: &str) {
        if self.enabled {
            let code = status.split(' ').next().unwrap_or(status);
            eprintln!("[http] {code} {}{detail}", self.request);
        }
    }
}

fn has_hidden_segment(path: &Path) -> bool {
    path.components()
        .any(|comp| crate::policy::model::is_hidden_segment(comp.as_os_str().to_string_lossy()))
}

/// A canonical path is served only inside `root` and outside dotfiles and dot directories.
fn is_servable(root: &Path, canonical: &Path) -> bool {
    canonical
        .strip_prefix(root)
        .is_ok_and(|rel| !has_hidden_segment(rel))
}

fn mime_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "md" => "text/markdown; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "ext4" | "img" | "erofs" | "bin" => "application/octet-stream",
        "tar" => "application/x-tar",
        _ => "application/octet-stream",
    }
}

fn percent_decode(input: &str) -> Result<String, ()> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0 {
            return Err(());
        }
        if b == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return Err(());
            }
            let hex_str = std::str::from_utf8(&bytes[i + 1..i + 3]).map_err(|_| ())?;
            let val = u8::from_str_radix(hex_str, 16).map_err(|_| ())?;
            if val == 0 {
                return Err(());
            }
            out.push(val);
            i += 3;
            continue;
        }
        out.push(b);
        i += 1;
    }
    String::from_utf8(out).map_err(|_| ())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RangeResult {
    Ignore,
    Unsatisfiable,
    Range(u64, u64),
}

fn parse_range_uint(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(s.parse::<u64>().unwrap_or(u64::MAX))
}

fn parse_range(header: &str, total: u64) -> RangeResult {
    let Some((unit, spec)) = header.trim().split_once('=') else {
        return RangeResult::Ignore;
    };
    // This server supports single byte ranges, not multipart responses.
    if !unit.eq_ignore_ascii_case("bytes") || spec.contains(',') {
        return RangeResult::Ignore;
    }
    let Some((start_s, end_s)) = spec.trim().split_once('-') else {
        return RangeResult::Ignore;
    };
    let (has_start, start_val) = if start_s.is_empty() {
        (false, 0)
    } else {
        match parse_range_uint(start_s) {
            Some(v) => (true, v),
            None => return RangeResult::Ignore,
        }
    };
    let (has_end, end_val) = if end_s.is_empty() {
        (false, 0)
    } else {
        match parse_range_uint(end_s) {
            Some(v) => (true, v),
            None => return RangeResult::Ignore,
        }
    };
    if !has_start && !has_end {
        return RangeResult::Ignore;
    }
    match crate::policy::resolve_byte_range(has_start, start_val, has_end, end_val, total) {
        Some((start, end)) => RangeResult::Range(start, end),
        None => RangeResult::Unsatisfiable,
    }
}

enum LineRead {
    Eof,
    Line(String),
    TooLarge,
}

fn read_line_limited<R: BufRead>(
    reader: &mut R,
    remaining: &mut usize,
) -> std::io::Result<LineRead> {
    if *remaining == 0 {
        return Ok(LineRead::TooLarge);
    }
    let cap = *remaining;
    let mut buf = Vec::new();
    let mut limited = reader.take((cap as u64) + 1);
    let n = limited.read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(LineRead::Eof);
    }
    if buf.len() > cap {
        return Ok(LineRead::TooLarge);
    }
    *remaining -= buf.len();
    Ok(LineRead::Line(String::from_utf8_lossy(&buf).into_owned()))
}

fn write_simple_response(
    stream: &mut TcpStream,
    status: &str,
    body: &str,
    coi_headers: bool,
    head_only: bool,
    log: &RequestLog,
) -> std::io::Result<()> {
    log.write(status, "");
    let extra = if coi_headers { COI_HEADERS } else { "" };
    let allow = if status == "405 Method Not Allowed" {
        "Allow: GET, HEAD\r\n"
    } else {
        ""
    };
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n{allow}{extra}\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    if !head_only {
        stream.write_all(body.as_bytes())?;
    }
    Ok(())
}

fn handle_client(mut stream: TcpStream, root: &Path, coi_headers: bool, debug: bool) -> Result<()> {
    let mut log = RequestLog::new(debug);
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut remaining = MAX_HEADER_BYTES;
    let req_line = match read_line_limited(&mut reader, &mut remaining)? {
        LineRead::Eof => return Ok(()),
        LineRead::TooLarge => {
            write_simple_response(
                &mut stream,
                "431 Request Header Fields Too Large",
                "Request Header Fields Too Large\n",
                coi_headers,
                false,
                &log,
            )?;
            return Ok(());
        }
        LineRead::Line(line) => line,
    };
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let head_only = method == "HEAD";
    let raw_target = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");
    log.request = format!("{method} {raw_target}").escape_debug().to_string();
    if !raw_target.starts_with('/')
        || !matches!(version, "HTTP/1.0" | "HTTP/1.1")
        || parts.next().is_some()
    {
        write_simple_response(
            &mut stream,
            "400 Bad Request",
            "Bad Request\n",
            coi_headers,
            head_only,
            &log,
        )?;
        return Ok(());
    }

    let mut header_count = 0usize;
    let mut range_header: Option<String> = None;
    let mut conditional_range = false;
    loop {
        match read_line_limited(&mut reader, &mut remaining)? {
            LineRead::Eof => return Ok(()),
            LineRead::TooLarge => {
                write_simple_response(
                    &mut stream,
                    "431 Request Header Fields Too Large",
                    "Request Header Fields Too Large\n",
                    coi_headers,
                    head_only,
                    &log,
                )?;
                return Ok(());
            }
            LineRead::Line(line) => {
                if line == "\r\n" || line == "\n" {
                    break;
                }
                header_count += 1;
                if header_count > MAX_HEADER_COUNT {
                    write_simple_response(
                        &mut stream,
                        "431 Request Header Fields Too Large",
                        "Request Header Fields Too Large\n",
                        coi_headers,
                        head_only,
                        &log,
                    )?;
                    return Ok(());
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("range") {
                        range_header = Some(if range_header.is_some() {
                            String::new() // Multiple Range fields are not supported.
                        } else {
                            v.trim().to_string()
                        });
                    } else if k.eq_ignore_ascii_case("if-range") {
                        conditional_range = true;
                    }
                }
            }
        }
    }

    if method != "GET" && method != "HEAD" {
        write_simple_response(
            &mut stream,
            "405 Method Not Allowed",
            "Method Not Allowed\n",
            coi_headers,
            false,
            &log,
        )?;
        return Ok(());
    }

    let (path_only, query_opt) = match raw_target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (raw_target, None),
    };
    let Ok(decoded) = percent_decode(path_only) else {
        write_simple_response(
            &mut stream,
            "400 Bad Request",
            "Bad Request\n",
            coi_headers,
            head_only,
            &log,
        )?;
        return Ok(());
    };
    let rel = decoded.trim_start_matches('/');
    if has_hidden_segment(Path::new(rel)) {
        write_simple_response(
            &mut stream,
            "404 Not Found",
            "Not Found\n",
            coi_headers,
            head_only,
            &log,
        )?;
        return Ok(());
    }
    let candidate = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };

    let Ok(canonical_candidate) = candidate.canonicalize() else {
        write_simple_response(
            &mut stream,
            "404 Not Found",
            "Not Found\n",
            coi_headers,
            head_only,
            &log,
        )?;
        return Ok(());
    };
    if !is_servable(root, &canonical_candidate) {
        write_simple_response(
            &mut stream,
            "404 Not Found",
            "Not Found\n",
            coi_headers,
            head_only,
            &log,
        )?;
        return Ok(());
    }

    let canonical = if canonical_candidate.is_dir() {
        if !path_only.ends_with('/') {
            let trimmed = path_only.trim_matches('/');
            let location = match query_opt {
                Some(q) if !q.is_empty() => format!("/{trimmed}/?{q}"),
                _ => format!("/{trimmed}/"),
            };
            let extra = if coi_headers { COI_HEADERS } else { "" };
            let body = "Permanent Redirect\n";
            let header = format!(
                "HTTP/1.1 308 Permanent Redirect\r\nLocation: {location}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n",
                body.len()
            );
            log.write("308", "");
            stream.write_all(header.as_bytes())?;
            if !head_only {
                stream.write_all(body.as_bytes())?;
            }
            return Ok(());
        }
        match canonical_candidate.join("index.html").canonicalize() {
            Ok(p) if is_servable(root, &p) && p.is_file() => p,
            _ => {
                write_simple_response(
                    &mut stream,
                    "404 Not Found",
                    "Not Found\n",
                    coi_headers,
                    head_only,
                    &log,
                )?;
                return Ok(());
            }
        }
    } else if canonical_candidate.is_file() {
        canonical_candidate
    } else {
        write_simple_response(
            &mut stream,
            "404 Not Found",
            "Not Found\n",
            coi_headers,
            head_only,
            &log,
        )?;
        return Ok(());
    };

    let mut file = match File::open(&canonical) {
        Ok(f) => f,
        Err(err) => {
            let (status, body) = match err.kind() {
                std::io::ErrorKind::PermissionDenied => ("403 Forbidden", "Forbidden\n"),
                std::io::ErrorKind::NotFound => ("404 Not Found", "Not Found\n"),
                _ => ("500 Internal Server Error", "Internal Server Error\n"),
            };
            write_simple_response(&mut stream, status, body, coi_headers, head_only, &log)?;
            return Ok(());
        }
    };
    let total = match file.metadata() {
        Ok(meta) => meta.len(),
        Err(_) => {
            write_simple_response(
                &mut stream,
                "500 Internal Server Error",
                "Internal Server Error\n",
                coi_headers,
                head_only,
                &log,
            )?;
            return Ok(());
        }
    };
    let mime = mime_type(&canonical);

    let extra_headers = if coi_headers { COI_HEADERS } else { "" };

    // No validators are emitted, so an If-Range condition never authorizes a partial response.
    if !head_only
        && !conditional_range
        && let Some(ref rh) = range_header
    {
        match parse_range(rh, total) {
            RangeResult::Range(start, end) => {
                let len = end - start + 1;
                log.write("206", &format!(" ({start}-{end}/{total})"));
                let header = format!(
                    "HTTP/1.1 206 Partial Content\r\n\
                     Content-Type: {mime}\r\n\
                     Accept-Ranges: bytes\r\n\
                     Content-Range: bytes {start}-{end}/{total}\r\n\
                     Content-Length: {len}\r\n\
                     Cache-Control: no-cache\r\n\
                     Connection: close\r\n\
                     {extra_headers}\r\n"
                );
                stream.write_all(header.as_bytes())?;
                file.seek(SeekFrom::Start(start))?;
                std::io::copy(&mut file.take(len), &mut stream)?;
                return Ok(());
            }
            RangeResult::Unsatisfiable => {
                log.write("416", "");
                let header = format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\n\
                     Content-Range: bytes */{total}\r\n\
                     Content-Length: 0\r\n\
                     Connection: close\r\n\
                     {extra_headers}\r\n"
                );
                stream.write_all(header.as_bytes())?;
                return Ok(());
            }
            RangeResult::Ignore => {}
        }
    }

    log.write("200", &format!(" ({total} B)"));
    let header = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: {mime}\r\n\
         Accept-Ranges: bytes\r\n\
         Content-Length: {total}\r\n\
         Cache-Control: no-cache\r\n\
         Connection: close\r\n\
         {extra_headers}\r\n"
    );
    stream.write_all(header.as_bytes())?;
    if !head_only {
        std::io::copy(&mut file, &mut stream)?;
    }
    Ok(())
}

struct ConnectionGuard {
    active: Arc<AtomicUsize>,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::Relaxed);
    }
}

pub fn serve_on(
    listener: TcpListener,
    root: PathBuf,
    coi_headers: bool,
    debug: bool,
) -> Result<()> {
    let root = Arc::new(
        root.canonicalize()
            .with_context(|| format!("directory not found: {}", root.display()))?,
    );
    let active = Arc::new(AtomicUsize::new(0));

    for stream in listener.incoming() {
        match stream {
            Ok(mut stream) => {
                let prev = active.fetch_add(1, Ordering::Relaxed);
                if prev >= MAX_CONCURRENT_CONNECTIONS {
                    active.fetch_sub(1, Ordering::Relaxed);
                    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
                    let _ = write_simple_response(
                        &mut stream,
                        "503 Service Unavailable",
                        "Service Unavailable\n",
                        coi_headers,
                        false,
                        &RequestLog::new(debug),
                    );
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                    let _ = std::io::copy(
                        &mut (&mut stream).take(MAX_HEADER_BYTES as u64),
                        &mut std::io::sink(),
                    );
                    continue;
                }
                let guard = ConnectionGuard {
                    active: Arc::clone(&active),
                };
                let root = Arc::clone(&root);
                thread::spawn(move || {
                    let _guard = guard;
                    if let Err(err) = handle_client(stream, &root, coi_headers, debug)
                        && debug
                    {
                        eprintln!("[http] connection error: {err:#}");
                    }
                });
            }
            Err(err) => {
                eprintln!("[cli2web] accept error: {err}");
            }
        }
    }
    Ok(())
}

pub fn serve(opts: ServeOptions) -> Result<()> {
    let root = opts
        .dir
        .canonicalize()
        .with_context(|| format!("directory not found: {}", opts.dir.display()))?;
    let listener = TcpListener::bind((opts.host.as_str(), opts.port))
        .map_err(|err| anyhow!("bind {} on port {}: {err}", opts.host, opts.port))?;
    let local_addr = listener.local_addr()?;
    if !local_addr.ip().is_loopback() {
        eprintln!(
            "[cli2web] WARNING: server is listening on non-loopback address {local_addr}; bundle files are exposed to the network without authentication."
        );
    }

    let startup = serde_json::json!({
        "Url": format!("http://{local_addr}"),
        "Directory": root.display().to_string(),
        "RangeEnabled": true,
        "ServerCoiHeaders": opts.coi_headers,
    });
    println!("{startup}");

    serve_on(listener, root, opts.coi_headers, opts.debug)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_range_variants() {
        assert_eq!(
            parse_range("bytes=0-1023", 4096),
            RangeResult::Range(0, 1023)
        );
        assert_eq!(
            parse_range("bytes=1024-", 4096),
            RangeResult::Range(1024, 4095)
        );
        assert_eq!(
            parse_range("bytes=-512", 4096),
            RangeResult::Range(3584, 4095)
        );
        assert_eq!(
            parse_range("bytes=0-99999", 4096),
            RangeResult::Range(0, 4095)
        );
        assert_eq!(
            parse_range("bytes=4096-5000", 4096),
            RangeResult::Unsatisfiable
        );
        assert_eq!(
            parse_range("bytes=100-50", 4096),
            RangeResult::Unsatisfiable
        );
    }

    #[test]
    fn parse_range_ignores_invalid_and_saturates_overflow() {
        assert_eq!(parse_range("items=0-1", 4096), RangeResult::Ignore);
        assert_eq!(parse_range("bytes=abc", 4096), RangeResult::Ignore);
        assert_eq!(parse_range("bytes=a-b", 4096), RangeResult::Ignore);
        assert_eq!(parse_range("bytes=-", 4096), RangeResult::Ignore);
        assert_eq!(parse_range("bytes=+0-1", 4096), RangeResult::Ignore);
        assert_eq!(parse_range("bytes=0-+5", 4096), RangeResult::Ignore);
        assert_eq!(
            parse_range("bytes=99999999999999999999999999-", 4096),
            RangeResult::Unsatisfiable
        );
        assert_eq!(
            parse_range("bytes=0-99999999999999999999999999", 4096),
            RangeResult::Range(0, 4095)
        );
        assert_eq!(
            parse_range("bytes=-99999999999999999999999999", 4096),
            RangeResult::Range(0, 4095)
        );
        assert_eq!(parse_range("bytes=0-0", 0), RangeResult::Unsatisfiable);
    }

    #[test]
    fn percent_decode_validates_escapes_utf8_and_nul() {
        assert_eq!(percent_decode("/demo%20file%20").unwrap(), "/demo file ");
        assert_eq!(percent_decode("/plain/path").unwrap(), "/plain/path");
        assert_eq!(percent_decode("/%2e%2e%2F").unwrap(), "/../");
        for bad in ["/%zz", "/trail%", "/trail%2", "/%+1", "/nul%00.txt", "/%ff"] {
            assert!(
                percent_decode(bad).is_err(),
                "expected decode error for {bad:?}"
            );
        }
    }
}
