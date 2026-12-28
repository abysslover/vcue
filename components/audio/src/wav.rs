//! Pure-Rust RIFF/WAVE reader and writer supporting PCM 16/24/32-bit and IEEE float32.

use crate::{AudioError, AudioResult};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WavFormat {
    Pcm16,
    Float32,
}

/// Parsed RIFF/WAVE header metadata allowing bounded-memory streaming reads from disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WavHeader {
    pub sample_rate: u32,
    pub channels: u16,
    pub format_tag: u16,
    pub bits_per_sample: u16,
    pub data_offset: u64,
    pub data_bytes: u64,
    pub total_frames: u64,
}

impl WavHeader {
    pub fn bytes_per_sample(&self) -> usize {
        (self.bits_per_sample / 8) as usize
    }

    pub fn bytes_per_frame(&self) -> usize {
        self.bytes_per_sample() * (self.channels as usize)
    }

    pub fn duration_sec(&self) -> f64 {
        if self.sample_rate == 0 {
            return 0.0;
        }
        (self.total_frames as f64) / (self.sample_rate as f64)
    }
}

/// Parse only the RIFF/WAVE metadata chunks from `path` without loading sample data into RAM.
pub fn read_wav_header(path: impl AsRef<Path>) -> AudioResult<WavHeader> {
    let path = path.as_ref();
    let mut file = File::open(path).map_err(|source| AudioError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let file_len = file
        .metadata()
        .map_err(|source| AudioError::Io {
            path: path.display().to_string(),
            source,
        })?
        .len();
    if file_len < 12 {
        return Err(AudioError::Wav("not a RIFF/WAVE stream".to_string()));
    }

    let mut riff = [0u8; 12];
    file.read_exact(&mut riff).map_err(|source| AudioError::Io {
        path: path.display().to_string(),
        source,
    })?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(AudioError::Wav("not a RIFF/WAVE stream".to_string()));
    }

    let mut offset = 12u64;
    let mut audio_format: Option<u16> = None;
    let mut channels: u16 = 0;
    let mut sample_rate: u32 = 0;
    let mut bits_per_sample: u16 = 0;
    let mut data_chunk: Option<(u64, u64)> = None;

    while offset + 8 <= file_len {
        file.seek(SeekFrom::Start(offset))
            .map_err(|source| AudioError::Io {
                path: path.display().to_string(),
                source,
            })?;
        let mut hdr = [0u8; 8];
        file.read_exact(&mut hdr).map_err(|source| AudioError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let chunk_id = &hdr[0..4];
        let chunk_size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
        let payload_offset = offset + 8;
        if payload_offset + chunk_size > file_len {
            return Err(AudioError::Wav("truncated WAV chunk".to_string()));
        }

        if chunk_id == b"fmt " {
            if chunk_size < 16 {
                return Err(AudioError::Wav("WAV fmt chunk too short".to_string()));
            }
            let read_len = chunk_size.min(64) as usize;
            let mut fmt_buf = vec![0u8; read_len];
            file.read_exact(&mut fmt_buf)
                .map_err(|source| AudioError::Io {
                    path: path.display().to_string(),
                    source,
                })?;
            let fmt_tag = u16::from_le_bytes([fmt_buf[0], fmt_buf[1]]);
            channels = u16::from_le_bytes([fmt_buf[2], fmt_buf[3]]);
            sample_rate = u32::from_le_bytes([fmt_buf[4], fmt_buf[5], fmt_buf[6], fmt_buf[7]]);
            bits_per_sample = u16::from_le_bytes([fmt_buf[14], fmt_buf[15]]);
            let resolved_tag = if fmt_tag == 0xFFFE {
                if chunk_size < 40 || fmt_buf.len() < 26 {
                    return Err(AudioError::Wav(
                        "WAV extensible fmt chunk too short".to_string(),
                    ));
                }
                u16::from_le_bytes([fmt_buf[24], fmt_buf[25]])
            } else {
                fmt_tag
            };
            audio_format = Some(resolved_tag);
        } else if chunk_id == b"data" {
            data_chunk = Some((payload_offset, chunk_size));
        }

        offset = payload_offset + chunk_size + (chunk_size & 1);
    }

    let format_tag =
        audio_format.ok_or_else(|| AudioError::Wav("missing fmt chunk".to_string()))?;
    let (data_offset, data_bytes) =
        data_chunk.ok_or_else(|| AudioError::Wav("missing data chunk".to_string()))?;
    if channels == 0 || sample_rate == 0 {
        return Err(AudioError::Wav(
            "invalid WAV header: channels or sample_rate is 0".to_string(),
        ));
    }
    if !matches!((format_tag, bits_per_sample), (1, 16) | (1, 24) | (1, 32) | (3, 32)) {
        return Err(AudioError::Wav(format!(
            "unsupported WAV format tag={format_tag}, bits={bits_per_sample}"
        )));
    }
    let bytes_per_sample = (bits_per_sample / 8) as u64;
    let bytes_per_frame = bytes_per_sample * (channels as u64);
    if bytes_per_frame == 0 || data_bytes % bytes_per_frame != 0 {
        return Err(AudioError::Wav(
            "WAV data byte length is misaligned with channel/sample width".to_string(),
        ));
    }
    let total_frames = data_bytes / bytes_per_frame;

    Ok(WavHeader {
        sample_rate,
        channels,
        format_tag,
        bits_per_sample,
        data_offset,
        data_bytes,
        total_frames,
    })
}

/// Stream a bounded slice of interleaved frames `[start_frame .. start_frame + read_frames]`
/// directly from an open WAV file into `out_f32` (normalized to `[-1.0, 1.0]`).
pub fn read_wav_frames_f32(
    file: &mut File,
    path_label: &str,
    header: &WavHeader,
    start_frame: u64,
    max_frames: usize,
    raw_buf: &mut Vec<u8>,
    out_f32: &mut Vec<f32>,
) -> AudioResult<usize> {
    out_f32.clear();
    if start_frame >= header.total_frames || max_frames == 0 {
        return Ok(0);
    }
    let frames_to_read = (header.total_frames - start_frame).min(max_frames as u64) as usize;
    let bpf = header.bytes_per_frame();
    let byte_len = frames_to_read * bpf;
    raw_buf.resize(byte_len, 0);

    let byte_offset = header.data_offset + start_frame * (bpf as u64);
    file.seek(SeekFrom::Start(byte_offset))
        .map_err(|source| AudioError::Io {
            path: path_label.to_string(),
            source,
        })?;
    file.read_exact(raw_buf).map_err(|source| AudioError::Io {
        path: path_label.to_string(),
        source,
    })?;

    out_f32.reserve(frames_to_read * (header.channels as usize));
    match (header.format_tag, header.bits_per_sample) {
        (1, 16) => {
            for pair in raw_buf.chunks_exact(2) {
                let s = i16::from_le_bytes([pair[0], pair[1]]);
                out_f32.push((s as f32) / 32768.0);
            }
        }
        (1, 24) => {
            for tri in raw_buf.chunks_exact(3) {
                let raw = ((tri[0] as i32) << 8)
                    | ((tri[1] as i32) << 16)
                    | ((tri[2] as i32) << 24);
                let signed = raw >> 8;
                out_f32.push((signed as f32) / 8_388_608.0);
            }
        }
        (1, 32) => {
            for quad in raw_buf.chunks_exact(4) {
                let s = i32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]);
                out_f32.push((s as f32) / 2_147_483_648.0);
            }
        }
        (3, 32) => {
            for quad in raw_buf.chunks_exact(4) {
                out_f32.push(f32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]));
            }
        }
        _ => {
            return Err(AudioError::Wav(format!(
                "unsupported WAV format tag={}, bits={}",
                header.format_tag, header.bits_per_sample
            )));
        }
    }

    Ok(frames_to_read)
}

#[derive(Debug, Clone, PartialEq)]
pub struct WavAudio {
    pub sample_rate: u32,
    pub channels: u16,
    /// Interleaved samples normalized to [-1.0, 1.0].
    pub samples: Vec<f32>,
}

impl WavAudio {
    pub fn frame_count(&self) -> usize {
        if self.channels == 0 {
            return 0;
        }
        self.samples.len() / (self.channels as usize)
    }

    pub fn duration_sec(&self) -> f64 {
        if self.sample_rate == 0 {
            return 0.0;
        }
        (self.frame_count() as f64) / (self.sample_rate as f64)
    }

    /// Downmix interleaved channels to mono f64.
    pub fn to_mono_f64(&self) -> Vec<f64> {
        let ch = self.channels as usize;
        if ch == 0 {
            return Vec::new();
        }
        if ch == 1 {
            return self.samples.iter().map(|&s| s as f64).collect();
        }
        let frames = self.frame_count();
        let inv = 1.0 / (ch as f64);
        let mut mono = Vec::with_capacity(frames);
        for f in 0..frames {
            let mut sum = 0.0;
            let base = f * ch;
            for c in 0..ch {
                sum += self.samples[base + c] as f64;
            }
            mono.push(sum * inv);
        }
        mono
    }
}

pub fn read_wav_file(path: impl AsRef<Path>) -> AudioResult<WavAudio> {
    let path = path.as_ref();
    let bytes = fs::read(path).map_err(|source| AudioError::Io {
        path: path.display().to_string(),
        source,
    })?;
    read_wav_bytes(&bytes)
}

pub fn read_wav_bytes(bytes: &[u8]) -> AudioResult<WavAudio> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(AudioError::Wav("not a RIFF/WAVE stream".to_string()));
    }

    let mut offset = 12usize;
    let mut audio_format: Option<u16> = None;
    let mut channels: u16 = 0;
    let mut sample_rate: u32 = 0;
    let mut bits_per_sample: u16 = 0;
    let mut data_slice: Option<&[u8]> = None;

    while offset + 8 <= bytes.len() {
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        offset += 8;
        if offset + chunk_size > bytes.len() {
            return Err(AudioError::Wav("truncated WAV chunk".to_string()));
        }
        let chunk = &bytes[offset..offset + chunk_size];

        if chunk_id == b"fmt " {
            if chunk.len() < 16 {
                return Err(AudioError::Wav("WAV fmt chunk too short".to_string()));
            }
            let fmt_tag = u16::from_le_bytes([chunk[0], chunk[1]]);
            channels = u16::from_le_bytes([chunk[2], chunk[3]]);
            sample_rate = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            bits_per_sample = u16::from_le_bytes([chunk[14], chunk[15]]);
            let resolved_tag = if fmt_tag == 0xFFFE {
                if chunk.len() < 40 {
                    return Err(AudioError::Wav(
                        "WAV extensible fmt chunk too short".to_string(),
                    ));
                }
                u16::from_le_bytes([chunk[24], chunk[25]])
            } else {
                fmt_tag
            };
            audio_format = Some(resolved_tag);
        } else if chunk_id == b"data" {
            data_slice = Some(chunk);
        }

        offset += chunk_size + (chunk_size & 1);
    }

    let fmt_tag = audio_format.ok_or_else(|| AudioError::Wav("missing fmt chunk".to_string()))?;
    let data = data_slice.ok_or_else(|| AudioError::Wav("missing data chunk".to_string()))?;
    if channels == 0 || sample_rate == 0 {
        return Err(AudioError::Wav(
            "invalid WAV header: channels or sample_rate is 0".to_string(),
        ));
    }

    let samples = match (fmt_tag, bits_per_sample) {
        (1, 16) => {
            if data.len() % 2 != 0 {
                return Err(AudioError::Wav("misaligned 16-bit PCM data".to_string()));
            }
            let mut out = Vec::with_capacity(data.len() / 2);
            for pair in data.chunks_exact(2) {
                let s = i16::from_le_bytes([pair[0], pair[1]]);
                out.push((s as f32) / 32768.0);
            }
            out
        }
        (1, 24) => {
            if data.len() % 3 != 0 {
                return Err(AudioError::Wav("misaligned 24-bit PCM data".to_string()));
            }
            let mut out = Vec::with_capacity(data.len() / 3);
            for tri in data.chunks_exact(3) {
                let raw = ((tri[0] as i32) << 8) | ((tri[1] as i32) << 16) | ((tri[2] as i32) << 24);
                let signed = raw >> 8;
                out.push((signed as f32) / 8_388_608.0);
            }
            out
        }
        (1, 32) => {
            if data.len() % 4 != 0 {
                return Err(AudioError::Wav("misaligned 32-bit PCM data".to_string()));
            }
            let mut out = Vec::with_capacity(data.len() / 4);
            for quad in data.chunks_exact(4) {
                let s = i32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]);
                out.push((s as f32) / 2_147_483_648.0);
            }
            out
        }
        (3, 32) => {
            if data.len() % 4 != 0 {
                return Err(AudioError::Wav("misaligned float32 WAV data".to_string()));
            }
            let mut out = Vec::with_capacity(data.len() / 4);
            for quad in data.chunks_exact(4) {
                out.push(f32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]));
            }
            out
        }
        _ => {
            return Err(AudioError::Wav(format!(
                "unsupported WAV format tag={fmt_tag}, bits={bits_per_sample}"
            )));
        }
    };

    if samples.len() % (channels as usize) != 0 {
        return Err(AudioError::Wav(
            "WAV sample count is not divisible by channel count".to_string(),
        ));
    }

    Ok(WavAudio {
        sample_rate,
        channels,
        samples,
    })
}

pub fn write_wav_bytes(audio: &WavAudio, format: WavFormat) -> AudioResult<Vec<u8>> {
    if audio.channels == 0 || audio.sample_rate == 0 {
        return Err(AudioError::Wav(
            "cannot write WAV with 0 channels or 0 sample_rate".to_string(),
        ));
    }
    if audio.samples.len() % (audio.channels as usize) != 0 {
        return Err(AudioError::Wav(
            "sample count not divisible by channels".to_string(),
        ));
    }

    let (fmt_tag, bits_per_sample, bytes_per_sample): (u16, u16, usize) = match format {
        WavFormat::Pcm16 => (1, 16, 2),
        WavFormat::Float32 => (3, 32, 4),
    };
    let data_bytes = audio.samples.len() * bytes_per_sample;
    let data_size_u32 = u32::try_from(data_bytes)
        .map_err(|_| AudioError::Wav("WAV data exceeds 4 GiB limit".to_string()))?;
    let riff_size = 36u32
        .checked_add(data_size_u32)
        .ok_or_else(|| AudioError::Wav("WAV RIFF size overflow".to_string()))?;
    let block_align = audio.channels * (bytes_per_sample as u16);
    let byte_rate = audio.sample_rate * (block_align as u32);

    let mut out = Vec::with_capacity(44 + data_bytes);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");

    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&fmt_tag.to_le_bytes());
    out.extend_from_slice(&audio.channels.to_le_bytes());
    out.extend_from_slice(&audio.sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());

    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size_u32.to_le_bytes());

    match format {
        WavFormat::Pcm16 => {
            for &s in &audio.samples {
                let scaled = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                out.extend_from_slice(&scaled.to_le_bytes());
            }
        }
        WavFormat::Float32 => {
            for &s in &audio.samples {
                out.extend_from_slice(&s.to_le_bytes());
            }
        }
    }

    Ok(out)
}

pub fn write_wav_file(
    path: impl AsRef<Path>,
    audio: &WavAudio,
    format: WavFormat,
) -> AudioResult<()> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|source| AudioError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }
    }
    let bytes = write_wav_bytes(audio, format)?;
    fs::write(path, bytes).map_err(|source| AudioError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Write a `WavAudio` buffer as a 16-bit PCM RIFF/WAVE file.
pub fn write_wav_pcm16(path: impl AsRef<Path>, audio: &WavAudio) -> AudioResult<()> {
    write_wav_file(path, audio, WavFormat::Pcm16)
}
