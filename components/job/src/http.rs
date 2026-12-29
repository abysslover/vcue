//! Minimal pure-std HTTP/1.1 client over `TcpStream` for ComfyUI endpoints.

use crate::{JobError, JobResult};
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct ParsedUrl {
    pub host: String,
    pub port: u16,
    pub base_path: String,
}

pub fn parse_http_url(url: &str) -> JobResult<ParsedUrl> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| JobError::Http(format!("unsupported URL scheme: {url}")))?;
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    let path_part = rest[auth_end..].split(['?', '#']).next().unwrap_or("");
    let (host, port) = if authority.starts_with('[') {
        let close = authority
            .find(']')
            .ok_or_else(|| JobError::Http(format!("unclosed IPv6 bracket in URL: {url}")))?;
        let h = authority[..=close].to_string();
        let tail = &authority[close + 1..];
        let p = if tail.is_empty() {
            80u16
        } else if let Some(port_s) = tail.strip_prefix(':') {
            port_s
                .parse::<u16>()
                .map_err(|_| JobError::Http(format!("invalid port in URL: {url}")))?
        } else {
            return Err(JobError::Http(format!(
                "invalid IPv6 authority in URL: {url}"
            )));
        };
        (h, p)
    } else {
        match authority.rfind(':') {
            Some(idx) => {
                let p: u16 = authority[idx + 1..]
                    .parse()
                    .map_err(|_| JobError::Http(format!("invalid port in URL: {url}")))?;
                (authority[..idx].to_string(), p)
            }
            None => (authority.to_string(), 80u16),
        }
    };
    if host.is_empty() {
        return Err(JobError::Http(format!("empty host in URL: {url}")));
    }
    Ok(ParsedUrl {
        host,
        port,
        base_path: path_part.trim_end_matches('/').to_string(),
    })
}

pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[derive(Debug, Clone, Default)]
pub struct QueueSnapshot {
    pub running: BTreeSet<String>,
    pub pending: BTreeSet<String>,
}

impl QueueSnapshot {
    pub fn contains(&self, id: &str) -> bool {
        self.running.contains(id) || self.pending.contains(id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryStatus {
    Success,
    Error(String),
    Pending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComfyOutputFile {
    pub filename: String,
    pub subfolder: String,
    pub output_type: String,
}

#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub status: HistoryStatus,
    pub outputs: Vec<ComfyOutputFile>,
    pub elapsed_seconds: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct ComfyClient {
    base: ParsedUrl,
    timeout: Duration,
}

impl ComfyClient {
    pub fn new(base_url: &str, timeout: Duration) -> JobResult<Self> {
        Ok(Self {
            base: parse_http_url(base_url)?,
            timeout,
        })
    }

    pub fn get_queue(&self) -> JobResult<QueueSnapshot> {
        let (status, body) = self.request("GET", "/queue", None)?;
        if status != 200 {
            return Err(JobError::Http(format!("GET /queue HTTP {status}")));
        }
        let val: Value = serde_json::from_slice(&body)
            .map_err(|e| JobError::Http(format!("queue JSON error: {e}")))?;
        let mut snap = QueueSnapshot::default();
        for (key, target) in [
            ("queue_running", &mut snap.running),
            ("queue_pending", &mut snap.pending),
        ] {
            if let Some(arr) = val.get(key).and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(pid) = extract_queue_id(item) {
                        target.insert(pid);
                    }
                }
            }
        }
        Ok(snap)
    }

    pub fn get_history(&self, prompt_id: &str) -> JobResult<Option<HistoryEntry>> {
        let path = format!("/history/{}", percent_encode(prompt_id));
        let (status, body) = self.request("GET", &path, None)?;
        if status == 404 {
            return Ok(None);
        }
        if status != 200 {
            return Err(JobError::Http(format!("GET {path} HTTP {status}")));
        }
        let val: Value = serde_json::from_slice(&body)
            .map_err(|e| JobError::Http(format!("history JSON error: {e}")))?;
        let Some(entry) = val.get(prompt_id) else {
            return Ok(None);
        };
        if entry.is_null() {
            return Ok(None);
        }
        Ok(Some(HistoryEntry {
            status: parse_history_status(entry),
            outputs: parse_history_outputs(entry),
            elapsed_seconds: parse_history_elapsed_seconds(entry),
        }))
    }

    pub fn post_prompt(&self, prompt_id: &str, workflow: &Value) -> JobResult<String> {
        let payload = serde_json::json!({
            "prompt": workflow,
            "prompt_id": prompt_id,
            "client_id": "vcue_job"
        });
        let body = serde_json::to_vec(&payload)?;
        let (status, resp_body) = self.request("POST", "/prompt", Some(&body))?;
        if status != 200 && status != 201 {
            return Err(JobError::Http(format!("POST HTTP {status}")));
        }
        let val: Value = serde_json::from_slice(&resp_body)
            .map_err(|e| JobError::Http(format!("POST JSON error: {e}")))?;
        let returned_id = val
            .get("prompt_id")
            .and_then(|v| v.as_str())
            .unwrap_or(prompt_id)
            .to_string();
        if returned_id != prompt_id {
            return Err(JobError::Http(format!(
                "id mismatch: '{prompt_id}' vs '{returned_id}'"
            )));
        }
        Ok(returned_id)
    }

    pub fn download_output(&self, file: &ComfyOutputFile) -> JobResult<Vec<u8>> {
        let path = format!(
            "/view?filename={}&subfolder={}&type={}",
            percent_encode(&file.filename),
            percent_encode(&file.subfolder),
            percent_encode(&file.output_type)
        );
        let (status, body) = self.request("GET", &path, None)?;
        if status != 200 {
            return Err(JobError::Http(format!("GET {path} HTTP {status}")));
        }
        Ok(body)
    }

    fn request(
        &self,
        method: &str,
        rel_path: &str,
        body: Option<&[u8]>,
    ) -> JobResult<(u16, Vec<u8>)> {
        let addr_str = format!("{}:{}", self.base.host, self.base.port);
        let sock_addr = addr_str
            .to_socket_addrs()
            .map_err(|e| JobError::Http(format!("resolve {addr_str}: {e}")))?
            .next()
            .ok_or_else(|| JobError::Http(format!("no socket addr for {addr_str}")))?;

        let mut stream = TcpStream::connect_timeout(&sock_addr, self.timeout)
            .map_err(|e| JobError::Http(format!("connect {addr_str}: {e}")))?;
        stream
            .set_read_timeout(Some(self.timeout))
            .map_err(|e| JobError::Http(format!("read_timeout: {e}")))?;
        stream
            .set_write_timeout(Some(self.timeout))
            .map_err(|e| JobError::Http(format!("write_timeout: {e}")))?;

        let full_path = if self.base.base_path.is_empty() {
            rel_path.to_string()
        } else {
            format!("{}{}", self.base.base_path, rel_path)
        };

        let mut req = Vec::new();
        req.extend_from_slice(
            format!(
                "{method} {full_path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nAccept: */*\r\n",
                self.base.host, self.base.port
            )
            .as_bytes(),
        );
        if let Some(b) = body {
            req.extend_from_slice(
                format!(
                    "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                    b.len()
                )
                .as_bytes(),
            );
            req.extend_from_slice(b);
        } else {
            req.extend_from_slice(b"\r\n");
        }
        stream
            .write_all(&req)
            .map_err(|e| JobError::Http(format!("write failed: {e}")))?;
        stream
            .flush()
            .map_err(|e| JobError::Http(format!("flush failed: {e}")))?;

        let mut raw = Vec::new();
        stream
            .read_to_end(&mut raw)
            .map_err(|e| JobError::Http(format!("read failed: {e}")))?;
        parse_http_response(&raw)
    }
}

fn parse_http_response(raw: &[u8]) -> JobResult<(u16, Vec<u8>)> {
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| JobError::Http("missing HTTP header terminator".to_string()))?;
    let header_str = std::str::from_utf8(&raw[..header_end])
        .map_err(|_| JobError::Http("non-UTF8 HTTP headers".to_string()))?;
    let body_raw = &raw[header_end + 4..];

    let mut lines = header_str.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| JobError::Http("empty HTTP status line".to_string()))?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| JobError::Http(format!("bad HTTP status: {status_line}")))?;

    let mut is_chunked = false;
    let mut content_length: Option<usize> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            } else if key == "content-length" {
                content_length = val.parse().ok();
            }
        }
    }

    let body = if is_chunked {
        decode_chunked(body_raw)?
    } else if let Some(len) = content_length {
        if body_raw.len() < len {
            return Err(JobError::Http("truncated HTTP body".to_string()));
        }
        body_raw[..len].to_vec()
    } else {
        body_raw.to_vec()
    };
    Ok((status, body))
}

fn decode_chunked(mut data: &[u8]) -> JobResult<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let crlf = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| JobError::Http("malformed chunked body".to_string()))?;
        let size_str = std::str::from_utf8(&data[..crlf])
            .map_err(|_| JobError::Http("invalid chunk size UTF-8".to_string()))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_len = usize::from_str_radix(size_str, 16)
            .map_err(|_| JobError::Http(format!("invalid chunk len '{size_str}'")))?;
        data = &data[crlf + 2..];
        if chunk_len == 0 {
            break;
        }
        if data.len() < chunk_len + 2 {
            return Err(JobError::Http("truncated chunk".to_string()));
        }
        out.extend_from_slice(&data[..chunk_len]);
        data = &data[chunk_len + 2..];
    }
    Ok(out)
}

fn extract_queue_id(item: &Value) -> Option<String> {
    if let Some(arr) = item.as_array() {
        return arr.get(1).and_then(|v| v.as_str()).map(|s| s.to_string());
    }
    item.as_str()
        .map(|s| s.to_string())
        .or_else(|| item.get("prompt_id").and_then(|v| v.as_str()).map(|s| s.to_string()))
}

/// Computes server execution duration in seconds from ComfyUI `/history` `status.messages`
/// (`execution_success.timestamp - execution_start.timestamp`, both in milliseconds).
/// Returns `None` if either event or timestamp is missing or invalid.
pub fn parse_history_elapsed_seconds(entry: &Value) -> Option<f64> {
    let messages = entry.get("status")?.get("messages")?.as_array()?;
    let mut start_ms: Option<f64> = None;
    let mut success_ms: Option<f64> = None;
    for msg in messages {
        let Some(arr) = msg.as_array() else {
            continue;
        };
        let Some(kind) = arr.first().and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(ts) = arr
            .get(1)
            .and_then(|v| v.get("timestamp"))
            .and_then(|v| v.as_f64())
        else {
            continue;
        };
        if !ts.is_finite() {
            continue;
        }
        if kind == "execution_start" && start_ms.is_none() {
            start_ms = Some(ts);
        } else if kind == "execution_success" {
            success_ms = Some(ts);
        }
    }
    let (start, end) = (start_ms?, success_ms?);
    let secs = (end - start) / 1000.0;
    (secs.is_finite() && secs >= 0.0).then_some(secs)
}

fn parse_history_status(entry: &Value) -> HistoryStatus {
    if let Some(status) = entry.get("status") {
        let s = status.get("status_str").and_then(|v| v.as_str()).unwrap_or("");
        let completed = status.get("completed").and_then(|v| v.as_bool()).unwrap_or(false);
        if s.eq_ignore_ascii_case("error") {
            let msg = status
                .get("messages")
                .and_then(|v| v.as_array())
                .and_then(|arr| {
                    arr.iter().rev().find_map(|m| {
                        let a = m.as_array()?;
                        if a.first()?.as_str()? == "execution_error" {
                            a.get(1)?.get("exception_message")?.as_str().map(|x| x.to_string())
                        } else {
                            None
                        }
                    })
                })
                .unwrap_or_else(|| "server reported execution error".to_string());
            return HistoryStatus::Error(msg);
        }
        if s.eq_ignore_ascii_case("success") || completed {
            return HistoryStatus::Success;
        }
    }
    HistoryStatus::Pending
}

fn parse_history_outputs(entry: &Value) -> Vec<ComfyOutputFile> {
    let mut out = Vec::new();
    let Some(nodes) = entry.get("outputs").and_then(|v| v.as_object()) else {
        return out;
    };
    let mut keys: Vec<&String> = nodes.keys().collect();
    keys.sort();
    for k in keys {
        let Some(node) = nodes.get(k).and_then(|v| v.as_object()) else {
            continue;
        };
        for bucket in ["videos", "gifs", "images"] {
            if let Some(items) = node.get(bucket).and_then(|v| v.as_array()) {
                for item in items {
                    if let Some(filename) = item.get("filename").and_then(|v| v.as_str()) {
                        out.push(ComfyOutputFile {
                            filename: filename.to_string(),
                            subfolder: item
                                .get("subfolder")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            output_type: item
                                .get("type")
                                .and_then(|v| v.as_str())
                                .unwrap_or("output")
                                .to_string(),
                        });
                    }
                }
            }
        }
    }
    out
}
