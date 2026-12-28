//! Lightweight pure-Rust HTTP/1.1 parser, response writer, `206 Partial Content` Range
//! streaming, and strict localhost `Host`/`Origin` CSRF guard over `std::net::TcpStream`.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub raw_target: String,
    pub raw_path: String,
    pub path: String,
    pub query: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
    }

    pub fn query_param(&self, name: &str) -> Option<&str> {
        self.query.get(name).map(String::as_str)
    }

    pub fn json_body(&self) -> Result<Value, String> {
        if self.body.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_slice(&self.body).map_err(|e| format!("invalid JSON body: {e}"))
    }
}

pub enum ResponseBody {
    Bytes(Vec<u8>),
    FileRange {
        path: PathBuf,
        start: u64,
        len: u64,
    },
}

pub struct HttpResponse {
    pub status: u16,
    pub reason: &'static str,
    pub headers: Vec<(String, String)>,
    pub body: ResponseBody,
    pub head_only: bool,
}

impl HttpResponse {
    pub fn new(status: u16, reason: &'static str, content_type: &str, bytes: Vec<u8>) -> Self {
        Self {
            status,
            reason,
            headers: vec![
                ("Content-Type".to_string(), content_type.to_string()),
                ("Cache-Control".to_string(), "no-store".to_string()),
                ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
            ],
            body: ResponseBody::Bytes(bytes),
            head_only: false,
        }
    }

    pub fn ok_json(val: &Value) -> Self {
        let bytes = serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec());
        Self::new(200, "OK", "application/json; charset=utf-8", bytes)
    }

    pub fn err_json(status: u16, reason: &'static str, msg: impl Into<String>) -> Self {
        let val = json!({
            "ok": false,
            "error": msg.into(),
        });
        let bytes = serde_json::to_vec(&val).unwrap_or_else(|_| b"{\"ok\":false}".to_vec());
        Self::new(status, reason, "application/json; charset=utf-8", bytes)
    }

    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self::err_json(400, "Bad Request", msg)
    }

    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self::err_json(403, "Forbidden", msg)
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::err_json(404, "Not Found", msg)
    }

    pub fn method_not_allowed() -> Self {
        Self::err_json(405, "Method Not Allowed", "method not allowed")
    }

    pub fn ok_html(body: &str) -> Self {
        Self::new(200, "OK", "text/html; charset=utf-8", body.as_bytes().to_vec())
    }

    pub fn ok_css(body: &str) -> Self {
        Self::new(200, "OK", "text/css; charset=utf-8", body.as_bytes().to_vec())
    }

    pub fn ok_js(body: &str) -> Self {
        Self::new(
            200,
            "OK",
            "application/javascript; charset=utf-8",
            body.as_bytes().to_vec(),
        )
    }

    pub fn ok_text(body: &str) -> Self {
        Self::new(
            200,
            "OK",
            "text/plain; charset=utf-8",
            body.as_bytes().to_vec(),
        )
    }

    pub fn no_content() -> Self {
        Self {
            status: 204,
            reason: "No Content",
            headers: vec![("Cache-Control".to_string(), "no-store".to_string())],
            body: ResponseBody::Bytes(Vec::new()),
            head_only: false,
        }
    }

    pub fn with_head_only(mut self, head_only: bool) -> Self {
        self.head_only = head_only;
        self
    }

    pub fn write_to(&self, stream: &mut TcpStream) -> io::Result<()> {
        let content_len: u64 = match &self.body {
            ResponseBody::Bytes(b) => b.len() as u64,
            ResponseBody::FileRange { len, .. } => *len,
        };
        let mut head = format!("HTTP/1.1 {} {}\r\n", self.status, self.reason);
        for (k, v) in &self.headers {
            head.push_str(k);
            head.push_str(": ");
            head.push_str(v);
            head.push_str("\r\n");
        }
        head.push_str(&format!("Content-Length: {content_len}\r\n"));
        head.push_str("Connection: close\r\n\r\n");
        stream.write_all(head.as_bytes())?;

        if self.head_only {
            return stream.flush();
        }

        match &self.body {
            ResponseBody::Bytes(b) => {
                if !b.is_empty() {
                    stream.write_all(b)?;
                }
            }
            ResponseBody::FileRange { path, start, len } => {
                let mut file = File::open(path)?;
                if *start > 0 {
                    file.seek(SeekFrom::Start(*start))?;
                }
                let mut remaining = *len;
                let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
                while remaining > 0 {
                    let to_read = (remaining as usize).min(buf.len());
                    let n = file.read(&mut buf[..to_read])?;
                    if n == 0 {
                        break;
                    }
                    stream.write_all(&buf[..n])?;
                    remaining = remaining.saturating_sub(n as u64);
                }
            }
        }
        stream.flush()
    }
}

/// Read and parse one HTTP/1.1 request from `stream`.
pub fn read_http_request(stream: &mut TcpStream) -> Result<Option<HttpRequest>, String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_header_end(&raw) {
            break pos;
        }
        if raw.len() >= MAX_HEADER_BYTES {
            return Err("HTTP headers too large".to_string());
        }
        let n = match stream.read(&mut chunk) {
            Ok(0) => {
                if raw.is_empty() {
                    return Ok(None);
                }
                return Err("unexpected EOF while reading HTTP headers".to_string());
            }
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => {
                if raw.is_empty() {
                    return Ok(None);
                }
                return Err(format!("read timeout: {e}"));
            }
            Err(e) => return Err(format!("read error: {e}")),
        };
        raw.extend_from_slice(&chunk[..n]);
    };

    let header_bytes = &raw[..header_end];
    let header_str = std::str::from_utf8(header_bytes)
        .map_err(|_| "HTTP headers contain invalid UTF-8".to_string())?;
    let mut lines = header_str.split("\r\n");
    let req_line = lines
        .next()
        .ok_or_else(|| "missing HTTP request line".to_string())?;
    let mut parts = req_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "missing HTTP method".to_string())?
        .to_ascii_uppercase();
    let raw_target = parts
        .next()
        .ok_or_else(|| "missing HTTP request target".to_string())?
        .to_string();
    let _version = parts
        .next()
        .ok_or_else(|| "missing HTTP version".to_string())?;

    let mut headers = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_length = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_length > MAX_BODY_BYTES {
        return Err("HTTP request body exceeds limit".to_string());
    }

    let body_start = header_end + 4;
    let mut body = Vec::with_capacity(content_length);
    if body_start < raw.len() {
        let take = (raw.len() - body_start).min(content_length);
        body.extend_from_slice(&raw[body_start..body_start + take]);
    }
    while body.len() < content_length {
        let need = (content_length - body.len()).min(chunk.len());
        let n = stream
            .read(&mut chunk[..need])
            .map_err(|e| format!("failed to read HTTP body: {e}"))?;
        if n == 0 {
            return Err("unexpected EOF while reading HTTP body".to_string());
        }
        body.extend_from_slice(&chunk[..n]);
    }

    let (raw_path, query_str) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q)),
        None => (raw_target.clone(), None),
    };
    let path = percent_decode(&raw_path).unwrap_or_else(|_| raw_path.clone());
    let query = parse_query_string(query_str.unwrap_or(""));

    Ok(Some(HttpRequest {
        method,
        raw_target,
        raw_path,
        path,
        query,
        headers,
        body,
    }))
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Strictly verify localhost `Host` and `Origin` headers to prevent DNS rebinding and CSRF.
pub fn verify_localhost_security(req: &HttpRequest) -> Result<(), String> {
    if let Some(host) = req.header("host") {
        if !is_allowed_localhost_host(host) {
            return Err(format!("forbidden Host header: {host}"));
        }
    }
    if let Some(origin) = req.header("origin") {
        if !is_allowed_localhost_origin(origin) {
            return Err(format!("forbidden cross-origin request: {origin}"));
        }
    }
    Ok(())
}

fn is_allowed_localhost_host(raw: &str) -> bool {
    let host = raw.trim().to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    if let Some(rest) = host.strip_prefix("[::1]") {
        return rest.is_empty() || rest.strip_prefix(':').is_some_and(is_digits);
    }
    let (name, port) = match host.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host.as_str(), None),
    };
    let host_ok = matches!(name, "127.0.0.1" | "localhost");
    let port_ok = port.map(is_digits).unwrap_or(true);
    host_ok && port_ok
}

fn is_allowed_localhost_origin(raw: &str) -> bool {
    let trimmed = raw.trim().to_ascii_lowercase();
    if let Some(rest) = trimmed.strip_prefix("http://") {
        if rest.contains('/') {
            return false;
        }
        return is_allowed_localhost_host(rest);
    }
    false
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Percent-decode a URL path or query component.
pub fn percent_decode(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("truncated percent-encoding".to_string());
            }
            let hi = from_hex(bytes[i + 1])?;
            let lo = from_hex(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "invalid UTF-8 in percent-decoded URL".to_string())
}

fn parse_query_string(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if raw.is_empty() {
        return map;
    }
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        let dk = percent_decode(&k.replace('+', " ")).unwrap_or_else(|_| k.to_string());
        let dv = percent_decode(&v.replace('+', " ")).unwrap_or_else(|_| v.to_string());
        map.insert(dk, dv);
    }
    map
}

fn from_hex(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(format!("invalid hex digit '{}'", b as char)),
    }
}

pub fn mime_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("mp4") => "video/mp4",
        Some("wav") => "audio/wav",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("json") => "application/json; charset=utf-8",
        Some("txt") | Some("md") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Parse a single `Range: bytes=...` byte range against `total_len`.
/// Returns `Ok(Some((start, end_inclusive)))`, `Ok(None)` if no/non-bytes range,
/// or `Err(())` if unsatisfiable (`416 Range Not Satisfiable`).
pub fn parse_byte_range(range_header: &str, total_len: u64) -> Result<Option<(u64, u64)>, ()> {
    let trimmed = range_header.trim();
    let Some(spec) = trimmed.strip_prefix("bytes=") else {
        return Ok(None);
    };
    let first = spec.split(',').next().unwrap_or("").trim();
    let Some((start_s, end_s)) = first.split_once('-') else {
        return Err(());
    };
    if total_len == 0 {
        return Err(());
    }
    let start_s = start_s.trim();
    let end_s = end_s.trim();
    if start_s.is_empty() {
        // Suffix range: bytes=-N
        let suffix: u64 = end_s.parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        let len = suffix.min(total_len);
        let start = total_len - len;
        return Ok(Some((start, total_len - 1)));
    }
    let start: u64 = start_s.parse().map_err(|_| ())?;
    if start >= total_len {
        return Err(());
    }
    let end = if end_s.is_empty() {
        total_len - 1
    } else {
        let parsed: u64 = end_s.parse().map_err(|_| ())?;
        parsed.min(total_len - 1)
    };
    if end < start {
        return Err(());
    }
    Ok(Some((start, end)))
}

/// Build a streaming `200 OK` or `206 Partial Content` file response with `Accept-Ranges: bytes`.
pub fn serve_file_with_range(
    path: &Path,
    mime: &str,
    range_header: Option<&str>,
    head_only: bool,
) -> HttpResponse {
    let Ok(meta) = fs::metadata(path) else {
        return HttpResponse::not_found("media file not found");
    };
    if !meta.is_file() {
        return HttpResponse::not_found("media path is not a file");
    }
    let total = meta.len();

    if let Some(rh) = range_header {
        match parse_byte_range(rh, total) {
            Ok(Some((start, end))) => {
                let len = end - start + 1;
                return HttpResponse {
                    status: 206,
                    reason: "Partial Content",
                    headers: vec![
                        ("Content-Type".to_string(), mime.to_string()),
                        ("Accept-Ranges".to_string(), "bytes".to_string()),
                        (
                            "Content-Range".to_string(),
                            format!("bytes {start}-{end}/{total}"),
                        ),
                        ("Cache-Control".to_string(), "no-cache".to_string()),
                        ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
                    ],
                    body: ResponseBody::FileRange {
                        path: path.to_path_buf(),
                        start,
                        len,
                    },
                    head_only,
                };
            }
            Err(()) => {
                return HttpResponse {
                    status: 416,
                    reason: "Range Not Satisfiable",
                    headers: vec![
                        ("Content-Range".to_string(), format!("bytes */{total}")),
                        ("Accept-Ranges".to_string(), "bytes".to_string()),
                    ],
                    body: ResponseBody::Bytes(Vec::new()),
                    head_only,
                };
            }
            Ok(None) => {}
        }
    }

    HttpResponse {
        status: 200,
        reason: "OK",
        headers: vec![
            ("Content-Type".to_string(), mime.to_string()),
            ("Accept-Ranges".to_string(), "bytes".to_string()),
            ("Cache-Control".to_string(), "no-cache".to_string()),
            ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
        ],
        body: ResponseBody::FileRange {
            path: path.to_path_buf(),
            start: 0,
            len: total,
        },
        head_only,
    }
}
