//! Pluggable TTS provider (`Supertonic-3`, `Mock`, `Drop`) with deterministic voice profile
//! resolution, built-in FFmpeg FX chains (including `god_cathedral_v1`), HTTP synthesis client,
//! atomic WAV output, and SHA-256 provenance reporting.

use crate::crypto::{sha256_file, sha256_hex};
use crate::http::parse_http_url;
use crate::{JobError, JobResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::f32::consts::PI;
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use vcue_model::contains_middle_dot;

pub const DEFAULT_TTS_SAMPLE_RATE: u32 = 48_000;
pub const DEFAULT_TTS_TIMEOUT_SECS: u64 = 60;
const MAX_TTS_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TtsProviderKind {
    #[serde(rename = "supertonic-3")]
    Supertonic3,
    #[serde(rename = "mock")]
    Mock,
    #[serde(rename = "drop")]
    Drop,
}

impl TtsProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Supertonic3 => "supertonic-3",
            Self::Mock => "mock",
            Self::Drop => "drop",
        }
    }

    pub fn parse(raw: &str) -> JobResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "supertonic-3" | "supertonic3" | "supertonic" => Ok(Self::Supertonic3),
            "mock" | "mock_synthetic" => Ok(Self::Mock),
            "drop" | "local_file_drop" => Ok(Self::Drop),
            other => Err(JobError::Task(format!(
                "invalid TTS provider '{other}': expected supertonic-3|mock|drop"
            ))),
        }
    }
}

impl fmt::Display for TtsProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VoiceFxPreset {
    #[default]
    None,
    GodCathedralV1,
    Custom(String),
}

impl VoiceFxPreset {
    pub fn parse(raw: &str) -> JobResult<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            return Ok(Self::None);
        }
        if contains_middle_dot(trimmed)
            || trimmed.chars().any(|c| c.is_control())
        {
            return Err(JobError::Task(
                "fx preset contains forbidden middle dot or control characters".to_string(),
            ));
        }
        match trimmed.to_ascii_lowercase().as_str() {
            "god_cathedral_v1" | "god-cathedral-v1" | "cathedral" => Ok(Self::GodCathedralV1),
            _ => Ok(Self::Custom(trimmed.to_string())),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::None => "none",
            Self::GodCathedralV1 => "god_cathedral_v1",
            Self::Custom(s) => s.as_str(),
        }
    }

    /// Returns a deterministic FFmpeg `-af` filtergraph using built-in filters only
    /// (`equalizer`, `aecho`, `alimiter`, `loudnorm`, `aresample`).
    pub fn ffmpeg_filtergraph(&self, sample_rate: u32) -> Option<String> {
        let sr = sample_rate.max(8_000);
        match self {
            Self::None => None,
            Self::GodCathedralV1 => Some(format!(
                "equalizer=f=120:width_type=q:width=1.0:g=4.0,\
                 equalizer=f=3200:width_type=q:width=1.2:g=-1.5,\
                 aecho=0.82:0.78:48|115|210:0.42|0.28|0.18,\
                 alimiter=limit=0.89:attack=5:release=80,\
                 loudnorm=I=-16:TP=-1.5:LRA=11,\
                 aresample={sr}"
            )),
            Self::Custom(chain) => Some(chain.clone()),
        }
    }
}

fn default_speed() -> f32 {
    1.0
}

fn default_sample_rate() -> u32 {
    DEFAULT_TTS_SAMPLE_RATE
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TtsSynthRequest {
    pub text: String,
    pub speaker: String,
    #[serde(default)]
    pub voice_profile: String,
    #[serde(default)]
    pub fx_preset: VoiceFxPreset,
    #[serde(default = "default_speed")]
    pub speed: f32,
    #[serde(default)]
    pub seed: u64,
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    pub output_wav: PathBuf,
}

impl TtsSynthRequest {
    pub fn validate(&self) -> JobResult<()> {
        if self.text.trim().is_empty() {
            return Err(JobError::Task("TTS text must not be empty".to_string()));
        }
        if contains_middle_dot(&self.text)
            || contains_middle_dot(&self.speaker)
            || contains_middle_dot(&self.voice_profile)
        {
            return Err(JobError::Task(
                "TTS request contains forbidden U+00B7 middle dot".to_string(),
            ));
        }
        if !self.speed.is_finite() || self.speed <= 0.25 || self.speed > 4.0 {
            return Err(JobError::Task(format!(
                "TTS speed must be in (0.25, 4.0], got {}",
                self.speed
            )));
        }
        if self.sample_rate < 8_000 || self.sample_rate > 192_000 {
            return Err(JobError::Task(format!(
                "TTS sample_rate must be in 8000..=192000, got {}",
                self.sample_rate
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TtsSynthPlan {
    pub provider: TtsProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    pub request_payload: Value,
    pub voice_profile: String,
    pub fx_preset: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_filtergraph: Option<String>,
    pub sample_rate: u32,
    pub output_wav: PathBuf,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TtsSynthResult {
    pub plan: TtsSynthPlan,
    pub output_wav: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_sha256: Option<String>,
    pub bytes_written: u64,
    pub fx_applied: bool,
}

pub fn resolve_synthesize_url(base_url: &str) -> JobResult<String> {
    let parsed = parse_http_url(base_url)?;
    let path = if parsed.base_path.ends_with("/synthesize") {
        parsed.base_path
    } else {
        format!("{}/synthesize", parsed.base_path)
    };
    Ok(format!("http://{}:{}{}", parsed.host, parsed.port, path))
}

pub fn build_tts_dry_run_plan(
    provider: TtsProviderKind,
    endpoint_base: Option<&str>,
    req: &TtsSynthRequest,
) -> JobResult<TtsSynthPlan> {
    req.validate()?;
    let resolved_endpoint = match (provider, endpoint_base) {
        (TtsProviderKind::Supertonic3, Some(ep)) if !ep.trim().is_empty() => {
            Some(resolve_synthesize_url(ep.trim())?)
        }
        (_, Some(ep)) if !ep.trim().is_empty() => Some(ep.trim().to_string()),
        _ => None,
    };
    let voice_profile = if req.voice_profile.trim().is_empty() {
        "default".to_string()
    } else {
        req.voice_profile.trim().to_string()
    };
    let payload = json!({
        "text": req.text,
        "speaker": req.speaker,
        "voice_profile": voice_profile,
        "fx_preset": req.fx_preset.as_str(),
        "speed": req.speed,
        "seed": req.seed,
        "sample_rate": req.sample_rate,
    });
    let fx_filtergraph = req.fx_preset.ffmpeg_filtergraph(req.sample_rate);
    Ok(TtsSynthPlan {
        provider,
        endpoint: resolved_endpoint,
        request_payload: payload,
        voice_profile,
        fx_preset: req.fx_preset.as_str().to_string(),
        fx_filtergraph,
        sample_rate: req.sample_rate,
        output_wav: req.output_wav.clone(),
        dry_run: true,
    })
}

/// Executes a TTS synthesis request for `Supertonic3` (via HTTP POST returning WAV bytes),
/// `Mock` (pure-Rust deterministic PCM16 WAV), or returns a zero-I/O plan when `dry_run=true`.
/// When an FX preset is active, applies the deterministic FFmpeg filtergraph atomically.
pub fn execute_tts_synth(
    provider: TtsProviderKind,
    endpoint_base: Option<&str>,
    req: &TtsSynthRequest,
    ffmpeg_bin: Option<&Path>,
    dry_run: bool,
    timeout: Duration,
) -> JobResult<TtsSynthResult> {
    let mut plan = build_tts_dry_run_plan(provider, endpoint_base, req)?;
    if dry_run {
        return Ok(TtsSynthResult {
            plan,
            output_wav: req.output_wav.clone(),
            raw_sha256: None,
            output_sha256: None,
            bytes_written: 0,
            fx_applied: false,
        });
    }
    plan.dry_run = false;

    if provider == TtsProviderKind::Drop {
        return Err(JobError::Task(
            "TTS provider 'drop' must be ingested via LocalFileDropResolver".to_string(),
        ));
    }

    let raw_bytes = match provider {
        TtsProviderKind::Supertonic3 => {
            let url = plan.endpoint.as_deref().ok_or_else(|| {
                JobError::Task(
                    "supertonic-3 requires --endpoint <url> or catalog tts_providers endpoint"
                        .to_string(),
                )
            })?;
            let body = serde_json::to_vec(&plan.request_payload)?;
            let wav = http_post_wav(url, &body, timeout)?;
            validate_wav_header(&wav)?;
            wav
        }
        TtsProviderKind::Mock => synthesize_mock_pcm16_wav(req),
        TtsProviderKind::Drop => unreachable!(),
    };

    let raw_sha256 = sha256_hex(&raw_bytes);
    let out_path = &req.output_wav;
    let parent = out_path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source| JobError::Io {
        path: parent.display().to_string(),
        source,
    })?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let raw_tmp = parent.join(format!(".tts_raw_{}_{seq}.wav", std::process::id()));
    let fx_tmp = parent.join(format!(".tts_fx_{}_{seq}.wav", std::process::id()));

    {
        let mut f = File::create(&raw_tmp).map_err(|source| JobError::Io {
            path: raw_tmp.display().to_string(),
            source,
        })?;
        f.write_all(&raw_bytes).map_err(|source| JobError::Io {
            path: raw_tmp.display().to_string(),
            source,
        })?;
        f.sync_all().map_err(|source| JobError::Io {
            path: raw_tmp.display().to_string(),
            source,
        })?;
    }

    let fx_applied = if let Some(ref fg) = plan.fx_filtergraph {
        let ffmpeg = ffmpeg_bin.ok_or_else(|| {
            let _ = fs::remove_file(&raw_tmp);
            JobError::Task("ffmpeg binary required to apply TTS FX chain".to_string())
        })?;
        let status = Command::new(ffmpeg)
            .args([
                "-v",
                "error",
                "-y",
                "-i",
                &raw_tmp.to_string_lossy(),
                "-af",
                fg,
                "-ar",
                &req.sample_rate.to_string(),
                "-c:a",
                "pcm_s16le",
                &fx_tmp.to_string_lossy(),
            ])
            .output();
        let _ = fs::remove_file(&raw_tmp);
        let out = status.map_err(|e| {
            let _ = fs::remove_file(&fx_tmp);
            JobError::Task(format!("spawn ffmpeg for TTS FX failed: {e}"))
        })?;
        if !out.status.success() || !fx_tmp.is_file() {
            let _ = fs::remove_file(&fx_tmp);
            return Err(JobError::Task(format!(
                "ffmpeg TTS FX '{}' failed: {}",
                plan.fx_preset,
                String::from_utf8_lossy(&out.stderr)
            )));
        }
        fs::rename(&fx_tmp, out_path).map_err(|source| {
            let _ = fs::remove_file(&fx_tmp);
            JobError::Io {
                path: out_path.display().to_string(),
                source,
            }
        })?;
        true
    } else {
        fs::rename(&raw_tmp, out_path).map_err(|source| {
            let _ = fs::remove_file(&raw_tmp);
            JobError::Io {
                path: out_path.display().to_string(),
                source,
            }
        })?;
        false
    };

    let output_sha256 = sha256_file(out_path)?;
    let bytes_written = fs::metadata(out_path)
        .map_err(|source| JobError::Io {
            path: out_path.display().to_string(),
            source,
        })?
        .len();

    Ok(TtsSynthResult {
        plan,
        output_wav: out_path.clone(),
        raw_sha256: Some(raw_sha256),
        output_sha256: Some(output_sha256),
        bytes_written,
        fx_applied,
    })
}

pub fn validate_wav_header(bytes: &[u8]) -> JobResult<()> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(JobError::OutputVerification(format!(
            "TTS endpoint did not return a valid RIFF/WAVE payload ({} bytes)",
            bytes.len()
        )));
    }
    Ok(())
}

/// Pure-Rust deterministic PCM16 mono WAV generator used by the `mock` TTS provider.
pub fn synthesize_mock_pcm16_wav(req: &TtsSynthRequest) -> Vec<u8> {
    let sr = req.sample_rate;
    let char_count = req.text.chars().count().clamp(6, 48);
    let dur_sec = ((1.2 + (char_count as f32) * 0.03) / req.speed).clamp(0.8, 4.0);
    let total_samples = ((sr as f32) * dur_sec).round() as usize;
    let f0 = if req.speaker.to_ascii_lowercase().contains("god")
        || req.voice_profile.to_ascii_lowercase().contains("god")
    {
        98.0_f32
    } else {
        128.0_f32 + ((req.seed % 9) as f32) * 2.0
    };
    let head_pad = (sr as f32 * 0.12) as usize;
    let tail_pad = (sr as f32 * 0.12) as usize;
    let fade = (sr as f32 * 0.04) as usize;

    let data_bytes = total_samples * 2;
    let mut buf = Vec::with_capacity(44 + data_bytes);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36u32 + data_bytes as u32).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&sr.to_le_bytes());
    buf.extend_from_slice(&(sr * 2).to_le_bytes()); // byte rate
    buf.extend_from_slice(&2u16.to_le_bytes()); // block align
    buf.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&(data_bytes as u32).to_le_bytes());

    let active_end = total_samples.saturating_sub(tail_pad);
    for i in 0..total_samples {
        let s = if i < head_pad || i >= active_end {
            0.0_f32
        } else {
            let t = i as f32 / sr as f32;
            let mut env = 1.0_f32;
            let rel_in = i - head_pad;
            let rel_out = active_end - i;
            if rel_in < fade {
                env = rel_in as f32 / fade.max(1) as f32;
            } else if rel_out < fade {
                env = rel_out as f32 / fade.max(1) as f32;
            }
            let raw = 0.28 * (2.0 * PI * f0 * t).sin()
                + 0.12 * (2.0 * PI * f0 * 2.0 * t).sin()
                + 0.05 * (2.0 * PI * f0 * 3.0 * t).sin();
            (raw * env).clamp(-0.65, 0.65)
        };
        let q = (s * 32767.0).round() as i16;
        buf.extend_from_slice(&q.to_le_bytes());
    }
    buf
}

fn http_post_wav(url: &str, body: &[u8], timeout: Duration) -> JobResult<Vec<u8>> {
    let parsed = parse_http_url(url)?;
    let addr_str = format!("{}:{}", parsed.host, parsed.port);
    let sock_addr = addr_str
        .to_socket_addrs()
        .map_err(|e| JobError::Http(format!("resolve {addr_str}: {e}")))?
        .next()
        .ok_or_else(|| JobError::Http(format!("no socket addr for {addr_str}")))?;
    let mut stream = TcpStream::connect_timeout(&sock_addr, timeout)
        .map_err(|e| JobError::Http(format!("connect {addr_str}: {e}")))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let path = if parsed.base_path.is_empty() {
        "/synthesize"
    } else {
        parsed.base_path.as_str()
    };
    let header = format!(
        "POST {path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nAccept: audio/wav, */*\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        parsed.host,
        parsed.port,
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .and_then(|_| stream.write_all(body))
        .and_then(|_| stream.flush())
        .map_err(|e| JobError::Http(format!("POST {url} write failed: {e}")))?;

    let mut raw = Vec::new();
    stream
        .take(MAX_TTS_RESPONSE_BYTES as u64)
        .read_to_end(&mut raw)
        .map_err(|e| JobError::Http(format!("POST {url} read failed: {e}")))?;
    let hdr_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| JobError::Http("missing HTTP header terminator".to_string()))?;
    let hdr_str = std::str::from_utf8(&raw[..hdr_end])
        .map_err(|_| JobError::Http("non-UTF8 HTTP headers".to_string()))?;
    let status: u16 = hdr_str
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| JobError::Http("bad HTTP status line".to_string()))?;
    if status != 200 && status != 201 {
        return Err(JobError::Http(format!(
            "Supertonic-3 POST {url} returned HTTP {status}"
        )));
    }
    let body_raw = &raw[hdr_end + 4..];
    let mut is_chunked = false;
    let mut content_len: Option<usize> = None;
    for line in hdr_str.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            } else if key == "content-length" {
                content_len = val.parse().ok();
            }
        }
    }
    if is_chunked {
        decode_chunked_simple(body_raw)
    } else if let Some(len) = content_len {
        if body_raw.len() < len {
            return Err(JobError::Http("truncated WAV HTTP body".to_string()));
        }
        Ok(body_raw[..len].to_vec())
    } else {
        Ok(body_raw.to_vec())
    }
}

fn decode_chunked_simple(mut data: &[u8]) -> JobResult<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let crlf = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| JobError::Http("malformed chunked response".to_string()))?;
        let size_str = std::str::from_utf8(&data[..crlf])
            .map_err(|_| JobError::Http("invalid chunk size UTF-8".to_string()))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let len = usize::from_str_radix(size_str, 16)
            .map_err(|_| JobError::Http(format!("invalid chunk len '{size_str}'")))?;
        data = &data[crlf + 2..];
        if len == 0 {
            break;
        }
        if data.len() < len + 2 {
            return Err(JobError::Http("truncated chunked WAV".to_string()));
        }
        out.extend_from_slice(&data[..len]);
        data = &data[len + 2..];
    }
    Ok(out)
}
