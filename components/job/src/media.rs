//! Pure-Rust PNG, JPEG, and ISO-BMFF/MP4 output verification.

use crate::{JobError, JobResult};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaMetadata {
    pub format: &'static str,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
}

pub fn probe_media_bytes(bytes: &[u8]) -> JobResult<MediaMetadata> {
    if bytes.is_empty() {
        return Err(JobError::OutputVerification("empty output (0 bytes)".to_string()));
    }
    if bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        if &bytes[12..16] != b"IHDR" {
            return Err(JobError::OutputVerification("corrupt PNG: missing IHDR".to_string()));
        }
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if width == 0 || height == 0 {
            return Err(JobError::OutputVerification("corrupt PNG: zero dims".to_string()));
        }
        return Ok(MediaMetadata {
            format: "png",
            width,
            height,
            frames: 1,
        });
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return probe_mp4(bytes);
    }
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        return probe_jpeg(bytes);
    }
    Err(JobError::OutputVerification("unrecognized media container".to_string()))
}

pub fn verify_output_dims(
    bytes: &[u8],
    expected_w: u32,
    expected_h: u32,
    expected_frames: u32,
) -> JobResult<MediaMetadata> {
    let meta = probe_media_bytes(bytes)?;
    if meta.width != expected_w || meta.height != expected_h {
        return Err(JobError::OutputVerification(format!(
            "dimension mismatch: expected {}x{}, got {}x{}",
            expected_w, expected_h, meta.width, meta.height
        )));
    }
    if meta.frames != expected_frames.max(1) {
        return Err(JobError::OutputVerification(format!(
            "frame count mismatch: expected {}, got {}",
            expected_frames.max(1),
            meta.frames
        )));
    }
    Ok(meta)
}

fn probe_jpeg(bytes: &[u8]) -> JobResult<MediaMetadata> {
    let mut i = 2usize;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        if marker == 0xD9 || marker == 0xDA || i + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            break;
        }
        let is_sof = matches!(
            marker,
            0xC0 | 0xC1 | 0xC2 | 0xC3 | 0xC5 | 0xC6 | 0xC7 | 0xC9 | 0xCA | 0xCB | 0xCD | 0xCE | 0xCF
        );
        if is_sof && seg_len >= 7 {
            let height = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
            let width = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            if width > 0 && height > 0 {
                return Ok(MediaMetadata {
                    format: "jpeg",
                    width,
                    height,
                    frames: 1,
                });
            }
        }
        i += seg_len;
    }
    Err(JobError::OutputVerification("corrupt JPEG: missing SOF".to_string()))
}

fn probe_mp4(bytes: &[u8]) -> JobResult<MediaMetadata> {
    let (mut w, mut h, mut f) = (None, None, None);
    scan_boxes(bytes, &mut w, &mut h, &mut f);
    match (w, h, f) {
        (Some(width), Some(height), Some(frames)) if width > 0 && height > 0 && frames > 0 => {
            Ok(MediaMetadata {
                format: "mp4",
                width,
                height,
                frames,
            })
        }
        _ => Err(JobError::OutputVerification(
            "corrupt MP4: missing tkhd or stsz/stts metadata".to_string(),
        )),
    }
}

fn scan_boxes(
    slice: &[u8],
    width: &mut Option<u32>,
    height: &mut Option<u32>,
    frames: &mut Option<u32>,
) {
    let mut offset = 0usize;
    while offset + 8 <= slice.len() {
        let size_u32 = u32::from_be_bytes([
            slice[offset],
            slice[offset + 1],
            slice[offset + 2],
            slice[offset + 3],
        ]);
        let tag = &slice[offset + 4..offset + 8];
        let (box_size, hdr) = if size_u32 == 0 {
            (slice.len() - offset, 8usize)
        } else if size_u32 == 1 && offset + 16 <= slice.len() {
            let ext = u64::from_be_bytes([
                slice[offset + 8],
                slice[offset + 9],
                slice[offset + 10],
                slice[offset + 11],
                slice[offset + 12],
                slice[offset + 13],
                slice[offset + 14],
                slice[offset + 15],
            ]);
            (ext as usize, 16usize)
        } else {
            (size_u32 as usize, 8usize)
        };
        if box_size < hdr || offset + box_size > slice.len() {
            break;
        }
        let body = &slice[offset + hdr..offset + box_size];
        match tag {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => {
                scan_boxes(body, width, height, frames);
            }
            b"tkhd" if !body.is_empty() => {
                let w_off = if body[0] == 1 { 88 } else { 76 };
                if body.len() >= w_off + 8 {
                    let wf = u32::from_be_bytes([
                        body[w_off],
                        body[w_off + 1],
                        body[w_off + 2],
                        body[w_off + 3],
                    ]);
                    let hf = u32::from_be_bytes([
                        body[w_off + 4],
                        body[w_off + 5],
                        body[w_off + 6],
                        body[w_off + 7],
                    ]);
                    if (wf >> 16) > 0 && (hf >> 16) > 0 {
                        *width = Some(wf >> 16);
                        *height = Some(hf >> 16);
                    }
                }
            }
            b"stsz" if body.len() >= 12 => {
                let c = u32::from_be_bytes([body[8], body[9], body[10], body[11]]);
                if c > 0 {
                    *frames = Some(c);
                }
            }
            _ => {}
        }
        offset += box_size;
    }
}
