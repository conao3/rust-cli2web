use anyhow::{Context, Result};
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

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex_str, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RangeResult {
    Ignore,
    Unsatisfiable,
    Range(u64, u64),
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
        match start_s.parse::<u64>() {
            Ok(v) => (true, v),
            Err(_) => return RangeResult::Ignore,
        }
    };
    let (has_end, end_val) = if end_s.is_empty() {
        (false, 0)
    } else {
        match end_s.parse::<u64>() {
            Ok(v) => (true, v),
            Err(_) => return RangeResult::Ignore,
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
) -> std::io::Result<()> {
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

fn handle_client(mut stream: TcpStream, root: &Path, coi_headers: bool) -> Result<()> {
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
        )?;
        return Ok(());
    }

    let mut header_count = 0usize;
    let mut range_header: Option<String> = None;
    let mut conditional_range = false;
    loop {
        match read_line_limited(&mut reader, &mut remaining)? {
            LineRead::Eof => break,
            LineRead::TooLarge => {
                write_simple_response(
                    &mut stream,
                    "431 Request Header Fields Too Large",
                    "Request Header Fields Too Large\n",
                    coi_headers,
                    head_only,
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
        )?;
        return Ok(());
    }

    let path_only = raw_target.split('?').next().unwrap_or("/");
    let decoded = percent_decode(path_only);
    let rel = decoded.trim_start_matches('/');
    let mut candidate = if rel.is_empty() {
        root.join("index.html")
    } else {
        root.join(rel)
    };
    if candidate.is_dir() {
        candidate = candidate.join("index.html");
    }

    let canonical = match candidate.canonicalize() {
        Ok(p) if p.starts_with(root) && p.is_file() => p,
        _ => {
            write_simple_response(
                &mut stream,
                "404 Not Found",
                "Not Found\n",
                coi_headers,
                head_only,
            )?;
            return Ok(());
        }
    };

    let mut file = File::open(&canonical)?;
    let total = file.metadata()?.len();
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
                eprintln!("[http] 206 {method} {path_only} ({start}-{end}/{total})");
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

    eprintln!("[http] 200 {method} {path_only} ({total} B)");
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

pub fn serve_on(listener: TcpListener, root: PathBuf, coi_headers: bool) -> Result<()> {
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
                    let _ = write_simple_response(
                        &mut stream,
                        "503 Service Unavailable",
                        "Service Unavailable\n",
                        coi_headers,
                        false,
                    );
                    continue;
                }
                let guard = ConnectionGuard {
                    active: Arc::clone(&active),
                };
                let root = Arc::clone(&root);
                thread::spawn(move || {
                    let _guard = guard;
                    if let Err(err) = handle_client(stream, &root, coi_headers) {
                        let _ = err;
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
        .with_context(|| format!("bind {} on port {}", opts.host, opts.port))?;
    let local_addr = listener.local_addr()?;

    let startup = serde_json::json!({
        "Url": format!("http://{local_addr}"),
        "Directory": root.display().to_string(),
        "RangeEnabled": true,
        "ServerCoiHeaders": opts.coi_headers,
    });
    println!("{startup}");

    serve_on(listener, root, opts.coi_headers)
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
    fn parse_range_ignores_invalid() {
        assert_eq!(parse_range("items=0-1", 4096), RangeResult::Ignore);
        assert_eq!(parse_range("bytes=abc", 4096), RangeResult::Ignore);
        assert_eq!(parse_range("bytes=a-b", 4096), RangeResult::Ignore);
        assert_eq!(parse_range("bytes=-", 4096), RangeResult::Ignore);
    }

    #[test]
    fn percent_decode_basic() {
        assert_eq!(percent_decode("/demo%20file.txt"), "/demo file.txt");
        assert_eq!(percent_decode("/plain/path"), "/plain/path");
    }
}
