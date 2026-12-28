//! Cancellable pure-std HTTP/1.1 transport, multipart builder, and ComfyUI JSON parsers
//! used by [`crate::comfyui_adapter::LiveComfyAdapter`].

use crate::comfyui_adapter::LiveQueueInfo;
use crate::comfyui_guards::{ExpectedMediaKind, LiveGpuTimeouts, MAX_LIVE_GPU_DOWNLOAD_BYTES};
use crate::http::{ComfyOutputFile, HistoryEntry, HistoryStatus, ParsedUrl};
use crate::{JobError, JobResult};
use serde_json::{json, Value};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) fn sanitize_upload_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "vcue_input.bin".to_string()
    } else {
        cleaned
    }
}

pub(crate) fn build_multipart_upload_body(
    boundary: &str,
    filename: &str,
    content_type: &str,
    file_bytes: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(file_bytes.len() + 512);
    out.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"overwrite\"\r\n\r\ntrue\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"type\"\r\n\r\ninput\r\n")
            .as_bytes(),
    );
    out.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(file_bytes);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

pub(crate) fn check_cancel(cancel: &AtomicBool) -> JobResult<()> {
    if cancel.load(Ordering::SeqCst) {
        Err(JobError::Http(
            "live GPU request cancelled by user".to_string(),
        ))
    } else {
        Ok(())
    }
}

pub(crate) fn sleep_cancellable(
    interval: Duration,
    deadline: Instant,
    cancel: &AtomicBool,
) -> JobResult<()> {
    let target = (Instant::now() + interval).min(deadline);
    while Instant::now() < target {
        check_cancel(cancel)?;
        let step = Duration::from_millis(10).min(target.saturating_duration_since(Instant::now()));
        if !step.is_zero() {
            std::thread::sleep(step);
        }
    }
    check_cancel(cancel)
}

pub(crate) fn select_output_file(
    outputs: &[ComfyOutputFile],
    expected: ExpectedMediaKind,
) -> Option<ComfyOutputFile> {
    let suffix = format!(".{}", expected.extension());
    outputs
        .iter()
        .find(|f| f.filename.to_ascii_lowercase().ends_with(&suffix))
        .cloned()
        .or_else(|| outputs.first().cloned())
}

pub(crate) enum HttpRequestError {
    /// Failed before any HTTP request bytes were written to the socket (TCP connect refused,
    /// connect timeout, pre-send cancel, or socket configuration error).
    ConnectFailed(JobError),
    /// Failed during or after writing HTTP request bytes to the socket (write/flush error,
    /// read timeout, disconnect, malformed response, or in-flight cancel).
    AfterSend(JobError),
}

pub(crate) fn http_request_cancellable_with_ct(
    sock_addr: SocketAddr,
    parsed: &ParsedUrl,
    method: &str,
    rel_path: &str,
    body: Option<(&str, &[u8])>,
    timeouts: LiveGpuTimeouts,
    cancel: &AtomicBool,
) -> JobResult<(u16, Vec<u8>)> {
    http_request_cancellable_classified(sock_addr, parsed, method, rel_path, body, timeouts, cancel)
        .map_err(|e| match e {
            HttpRequestError::ConnectFailed(err) | HttpRequestError::AfterSend(err) => err,
        })
}

pub(crate) fn http_request_cancellable_classified(
    sock_addr: SocketAddr,
    parsed: &ParsedUrl,
    method: &str,
    rel_path: &str,
    body: Option<(&str, &[u8])>,
    timeouts: LiveGpuTimeouts,
    cancel: &AtomicBool,
) -> Result<(u16, Vec<u8>), HttpRequestError> {
    check_cancel(cancel).map_err(HttpRequestError::ConnectFailed)?;
    let connect_to = timeouts.connect_timeout.max(Duration::from_millis(1));
    let read_to = timeouts.read_timeout.max(Duration::from_millis(1));

    let mut stream = TcpStream::connect_timeout(&sock_addr, connect_to)
        .map_err(|e| HttpRequestError::ConnectFailed(JobError::Http(format!("connect {sock_addr}: {e}"))))?;
    check_cancel(cancel).map_err(HttpRequestError::ConnectFailed)?;
    stream
        .set_read_timeout(Some(Duration::from_millis(25).min(read_to)))
        .map_err(|e| HttpRequestError::ConnectFailed(JobError::Http(format!("set_read_timeout: {e}"))))?;
    stream
        .set_write_timeout(Some(connect_to))
        .map_err(|e| HttpRequestError::ConnectFailed(JobError::Http(format!("set_write_timeout: {e}"))))?;

    let mut req_buf = Vec::new();
    req_buf.extend_from_slice(
        format!(
            "{method} {rel_path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nAccept: */*\r\n",
            parsed.host, parsed.port
        )
        .as_bytes(),
    );
    if let Some((ct, b)) = body {
        req_buf.extend_from_slice(
            format!("Content-Type: {ct}\r\nContent-Length: {}\r\n\r\n", b.len()).as_bytes(),
        );
        req_buf.extend_from_slice(b);
    } else {
        req_buf.extend_from_slice(b"\r\n");
    }
    stream
        .write_all(&req_buf)
        .map_err(|e| HttpRequestError::AfterSend(JobError::Http(format!("HTTP write failed: {e}"))))?;
    stream
        .flush()
        .map_err(|e| HttpRequestError::AfterSend(JobError::Http(format!("HTTP flush failed: {e}"))))?;

    let read_deadline = Instant::now() + read_to;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 16_384];
    loop {
        check_cancel(cancel).map_err(HttpRequestError::AfterSend)?;
        if Instant::now() >= read_deadline {
            return Err(HttpRequestError::AfterSend(JobError::Http(format!(
                "HTTP read timeout after {read_to:?} on {method} {rel_path}"
            ))));
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if raw.len().saturating_add(n) > MAX_LIVE_GPU_DOWNLOAD_BYTES {
                    return Err(HttpRequestError::AfterSend(JobError::Http(format!(
                        "HTTP response exceeded safety cap ({MAX_LIVE_GPU_DOWNLOAD_BYTES} bytes)"
                    ))));
                }
                raw.extend_from_slice(&chunk[..n]);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            Err(e) => {
                return Err(HttpRequestError::AfterSend(JobError::Http(format!(
                    "HTTP read failed: {e}"
                ))))
            }
        }
    }
    parse_http_response_strict(&raw).map_err(HttpRequestError::AfterSend)
}

fn parse_http_response_strict(raw: &[u8]) -> JobResult<(u16, Vec<u8>)> {
    if raw.is_empty() {
        return Err(JobError::Http(
            "unexpected disconnect: empty HTTP response".to_string(),
        ));
    }
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| JobError::Http("truncated or malformed HTTP response".to_string()))?;
    let header_str = std::str::from_utf8(&raw[..header_end])
        .map_err(|_| JobError::Http("non-UTF8 HTTP response headers".to_string()))?;
    let body_raw = &raw[header_end + 4..];

    let mut lines = header_str.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| JobError::Http("empty HTTP status line".to_string()))?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| JobError::Http(format!("invalid HTTP status line: {status_line}")))?;

    let (mut is_chunked, mut content_length) = (false, None::<usize>);
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            } else if key == "content-length" {
                content_length = Some(val.parse().map_err(|_| {
                    JobError::Http(format!("invalid Content-Length '{val}'"))
                })?);
            }
        }
    }

    let body = if is_chunked {
        decode_chunked_strict(body_raw)?
    } else if let Some(len) = content_length {
        if body_raw.len() < len {
            return Err(JobError::Http(format!(
                "truncated HTTP body: expected {len} bytes, received {}",
                body_raw.len()
            )));
        }
        body_raw[..len].to_vec()
    } else {
        body_raw.to_vec()
    };
    Ok((status, body))
}

fn decode_chunked_strict(mut data: &[u8]) -> JobResult<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let crlf = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| JobError::Http("truncated chunked HTTP body".to_string()))?;
        let size_str = std::str::from_utf8(&data[..crlf])
            .map_err(|_| JobError::Http("invalid chunk size UTF-8".to_string()))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_len = usize::from_str_radix(size_str, 16)
            .map_err(|_| JobError::Http(format!("invalid chunk size '{size_str}'")))?;
        data = &data[crlf + 2..];
        if chunk_len == 0 {
            break;
        }
        if data.len() < chunk_len + 2 {
            return Err(JobError::Http("truncated chunk payload".to_string()));
        }
        out.extend_from_slice(&data[..chunk_len]);
        data = &data[chunk_len + 2..];
    }
    Ok(out)
}

pub(crate) fn parse_queue_info(body: &[u8]) -> JobResult<LiveQueueInfo> {
    let val: Value = serde_json::from_slice(body)
        .map_err(|e| JobError::Http(format!("queue JSON error: {e}")))?;
    let mut info = LiveQueueInfo {
        has_queue_fields: val.get("queue_running").is_some() || val.get("queue_pending").is_some(),
        ..Default::default()
    };
    for (key, target) in [
        ("queue_running", &mut info.running),
        ("queue_pending", &mut info.pending),
    ] {
        if let Some(arr) = val.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(pid) = extract_queue_prompt_id(item) {
                    target.insert(pid);
                }
            }
        }
    }
    Ok(info)
}

fn extract_queue_prompt_id(item: &Value) -> Option<String> {
    if let Some(arr) = item.as_array() {
        return arr.get(1).and_then(|v| v.as_str()).map(str::to_string);
    }
    item.as_str()
        .map(str::to_string)
        .or_else(|| item.get("prompt_id").and_then(|v| v.as_str()).map(str::to_string))
}

pub(crate) fn parse_single_history_entry(
    prompt_id: &str,
    body: &[u8],
) -> JobResult<Option<HistoryEntry>> {
    let val: Value = serde_json::from_slice(body)
        .map_err(|e| JobError::Http(format!("history JSON error: {e}")))?;
    let Some(entry) = val.get(prompt_id).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    Ok(Some(HistoryEntry {
        status: parse_history_status(entry),
        outputs: parse_history_outputs(entry),
        elapsed_seconds: entry
            .get("meta")
            .and_then(|m| m.get("seconds"))
            .and_then(|s| s.as_f64()),
    }))
}

fn parse_history_status(entry: &Value) -> HistoryStatus {
    let Some(status) = entry.get("status") else {
        return HistoryStatus::Pending;
    };
    let s = status
        .get("status_str")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let completed = status
        .get("completed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if s.eq_ignore_ascii_case("error") {
        let msg = status
            .get("messages")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter().rev().find_map(|m| {
                    let a = m.as_array()?;
                    (a.first()?.as_str()? == "execution_error")
                        .then(|| {
                            a.get(1)?
                                .get("exception_message")?
                                .as_str()
                                .map(str::to_string)
                        })
                        .flatten()
                })
            })
            .unwrap_or_else(|| "server reported execution error".to_string());
        return HistoryStatus::Error(msg);
    }
    if s.eq_ignore_ascii_case("success") || completed {
        HistoryStatus::Success
    } else {
        HistoryStatus::Pending
    }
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
        for bucket in ["videos", "gifs", "images", "audio"] {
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

pub(crate) fn fetch_queue_raw(
    sock_addr: SocketAddr,
    parsed: &ParsedUrl,
    timeouts: LiveGpuTimeouts,
    cancel: &AtomicBool,
) -> JobResult<LiveQueueInfo> {
    let (q_status, q_body) = http_request_cancellable_with_ct(
        sock_addr, parsed, "GET", "/queue", None, timeouts, cancel,
    )?;
    if q_status != 200 {
        return Err(JobError::Http(format!(
            "GET /queue during cancel failed with HTTP {q_status}"
        )));
    }
    parse_queue_info(&q_body)
}

pub(crate) fn post_queue_delete(
    sock_addr: SocketAddr,
    parsed: &ParsedUrl,
    prompt_id: &str,
    timeouts: LiveGpuTimeouts,
    cancel: &AtomicBool,
) -> JobResult<()> {
    let del_body = serde_json::to_vec(&json!({ "delete": [prompt_id] }))?;
    let (d_status, _) = http_request_cancellable_with_ct(
        sock_addr,
        parsed,
        "POST",
        "/queue",
        Some(("application/json", &del_body)),
        timeouts,
        cancel,
    )?;
    if d_status != 200 && d_status != 201 && d_status != 204 {
        return Err(JobError::Http(format!(
            "POST /queue delete failed with HTTP {d_status}"
        )));
    }
    Ok(())
}

pub(crate) fn post_targeted_interrupt(
    sock_addr: SocketAddr,
    parsed: &ParsedUrl,
    prompt_id: &str,
    timeouts: LiveGpuTimeouts,
    cancel: &AtomicBool,
) -> JobResult<()> {
    let interrupt_body = serde_json::to_vec(&json!({ "prompt_id": prompt_id }))?;
    let (i_status, _) = http_request_cancellable_with_ct(
        sock_addr,
        parsed,
        "POST",
        "/interrupt",
        Some(("application/json", &interrupt_body)),
        timeouts,
        cancel,
    )?;
    if i_status != 200 && i_status != 201 && i_status != 204 {
        return Err(JobError::Http(format!(
            "POST /interrupt failed with HTTP {i_status}"
        )));
    }
    Ok(())
}
