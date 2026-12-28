//! Audio header validation helper shared by BGM candidate & multi-piece plan operations.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use vcue_audio::read_wav_header;

pub(crate) fn validate_bgm_audio_file(path: &Path) -> Result<(&'static str, Option<u32>), String> {
    if !path.is_file() {
        return Err(format!("BGM audio file not found: {}", path.display()));
    }
    let meta = fs::metadata(path)
        .map_err(|e| format!("failed to stat BGM audio '{}': {e}", path.display()))?;
    if meta.len() == 0 {
        return Err(format!("BGM audio file is empty: {}", path.display()));
    }

    let ext_lower = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let mut hdr = [0u8; 16];
    let n = {
        let mut f = File::open(path)
            .map_err(|e| format!("failed to open BGM audio '{}': {e}", path.display()))?;
        f.read(&mut hdr)
            .map_err(|e| format!("failed to read BGM audio header '{}': {e}", path.display()))?
    };

    let is_wav_magic = n >= 12 && &hdr[..4] == b"RIFF" && &hdr[8..12] == b"WAVE";
    if ext_lower == "wav" || is_wav_magic {
        let wav_hdr = read_wav_header(path)
            .map_err(|e| format!("invalid WAV BGM file '{}': {e}", path.display()))?;
        if wav_hdr.sample_rate == 0 || wav_hdr.channels == 0 || wav_hdr.total_frames == 0 {
            return Err(format!(
                "WAV BGM file '{}' has zero audio frames",
                path.display()
            ));
        }
        let dur_sec = wav_hdr.duration_sec().round().max(1.0) as u32;
        return Ok(("wav", Some(dur_sec)));
    }

    if n >= 4 && &hdr[..4] == b"fLaC" {
        return Ok(("flac", None));
    }
    if n >= 4 && &hdr[..4] == b"OggS" {
        return Ok(("ogg", None));
    }
    if (n >= 3 && &hdr[..3] == b"ID3")
        || (n >= 2 && hdr[0] == 0xFF && (hdr[1] & 0xE0) == 0xE0)
    {
        return Ok(("mp3", None));
    }
    if n >= 8 && &hdr[4..8] == b"ftyp" && matches!(ext_lower.as_str(), "m4a" | "aac" | "mp4") {
        return Ok(("m4a", None));
    }

    Err(format!(
        "unsupported or invalid BGM audio file '{}': expected valid WAV (or FLAC/OGG/MP3/M4A)",
        path.display()
    ))
}
