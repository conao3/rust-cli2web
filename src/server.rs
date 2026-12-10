use anyhow::{Context, Result};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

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

fn parse_range(header: &str, total: u64) -> Option<(u64, u64)> {
    let spec = header.trim().strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (start_s, end_s) = first.split_once('-')?;
    if total == 0 {
        return None;
    }
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if end_s.is_empty() {
        total - 1
    } else {
        end_s.parse::<u64>().ok()?.min(total - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

fn write_simple_response(
    stream: &mut TcpStream,
    status: &str,
    body: &str,
    coi_headers: bool,
) -> std::io::Result<()> {
    let extra = if coi_headers {
        "Cross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Embedder-Policy: require-corp\r\n"
    } else {
        ""
    };
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{body}",
        body.len()
    );
    stream.write_all(resp.as_bytes())
}

fn handle_client(mut stream: TcpStream, root: &Path, coi_headers: bool) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line)? == 0 {
        return Ok(());
    }
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");

    let mut range_header: Option<String> = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("range")
        {
            range_header = Some(v.trim().to_string());
        }
    }

    if method != "GET" && method != "HEAD" {
        write_simple_response(&mut stream, "405 Method Not Allowed", "Method Not Allowed\n", coi_headers)?;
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
            write_simple_response(&mut stream, "404 Not Found", "Not Found\n", coi_headers)?;
            return Ok(());
        }
    };

    let mut file = File::open(&canonical)?;
    let total = file.metadata()?.len();
    let mime = mime_type(&canonical);

    let extra_headers = if coi_headers {
        "Cross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Embedder-Policy: require-corp\r\nCross-Origin-Resource-Policy: cross-origin\r\n"
    } else {
        ""
    };

    if let Some(ref rh) = range_header {
        match parse_range(rh, total) {
            Some((start, end)) => {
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
                if method == "GET" {
                    file.seek(SeekFrom::Start(start))?;
                    let mut limited = file.take(len);
                    std::io::copy(&mut limited, &mut stream)?;
                }
                return Ok(());
            }
            None => {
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
    if method == "GET" {
        std::io::copy(&mut file, &mut stream)?;
    }
    Ok(())
}

pub fn serve(opts: ServeOptions) -> Result<()> {
    let root = Arc::new(
        opts.dir
            .canonicalize()
            .with_context(|| format!("directory not found: {}", opts.dir.display()))?,
    );
    let addr = format!("{}:{}", opts.host, opts.port);
    let listener = TcpListener::bind(&addr).with_context(|| format!("bind {addr}"))?;
    let local_addr = listener.local_addr()?;

    eprintln!(
        "[cli2web] Serving {} at http://{} (HTTP Range: enabled, server COOP/COEP headers: {})",
        root.display(),
        local_addr,
        if opts.coi_headers { "on" } else { "off (testing coi-serviceworker / GitHub Pages mode)" }
    );

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let root = Arc::clone(&root);
                let coi = opts.coi_headers;
                thread::spawn(move || {
                    if let Err(err) = handle_client(stream, &root, coi) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_range_variants() {
        assert_eq!(parse_range("bytes=0-1023", 4096), Some((0, 1023)));
        assert_eq!(parse_range("bytes=1024-", 4096), Some((1024, 4095)));
        assert_eq!(parse_range("bytes=-512", 4096), Some((3584, 4095)));
        assert_eq!(parse_range("bytes=0-99999", 4096), Some((0, 4095)));
        assert_eq!(parse_range("bytes=4096-5000", 4096), None);
        assert_eq!(parse_range("bytes=100-50", 4096), None);
    }

    #[test]
    fn percent_decode_basic() {
        assert_eq!(percent_decode("/demo%20file.txt"), "/demo file.txt");
        assert_eq!(percent_decode("/plain/path"), "/plain/path");
    }
}
