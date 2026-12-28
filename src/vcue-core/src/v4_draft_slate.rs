//! Pure-Rust neutral-grey shot-ID slate PNG generator and ffmpeg input/filter builder
//! for `ExportMode::DraftPreview` when a shot has no selected video take yet.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_splice::{write_rgb_png, RgbFrame};

pub(crate) fn build_unique_temp_mp4_path(out_mp4: &Path) -> PathBuf {
    let stem = out_mp4
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("export");
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut seq = 0u32;
    loop {
        let name = if seq == 0 {
            format!(".{stem}.vcue_tmp.{pid}.{nanos}.mp4")
        } else {
            format!(".{stem}.vcue_tmp.{pid}.{nanos}.{seq}.mp4")
        };
        let candidate = out_mp4.with_file_name(name);
        if !candidate.exists() {
            return candidate;
        }
        seq = seq.saturating_add(1);
    }
}

/// Video source entry prepared for ffmpeg concatenation during chapter export.
pub(crate) enum ExportVideoEntry {
    RealTake {
        video_abs: PathBuf,
        in_frame: u32,
        src_trim_frames: u32,
        out_shot_frames: u32,
        same_fps: bool,
    },
    DraftSlatePng {
        png_abs: PathBuf,
        out_shot_frames: u32,
    },
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x11, 0x19, 0x15, 0x13, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        _ => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
    }
}

fn draw_centered_ascii(
    pixels: &mut [u8],
    w: usize,
    h: usize,
    text: &str,
    y_center: usize,
    scale: usize,
    rgb: [u8; 3],
) {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() || scale == 0 {
        return;
    }
    let char_w = 5 * scale;
    let gap = scale;
    let total_w = chars.len() * char_w + chars.len().saturating_sub(1) * gap;
    let total_h = 7 * scale;
    let x0 = w.saturating_sub(total_w) / 2;
    let y0 = y_center.saturating_sub(total_h / 2);

    for (ci, ch) in chars.into_iter().enumerate() {
        let rows = glyph_5x7(ch);
        let gx = x0 + ci * (char_w + gap);
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5usize {
                if (bits & (1 << (4 - rx))) != 0 {
                    for dy in 0..scale {
                        let py = y0 + ry * scale + dy;
                        if py >= h {
                            continue;
                        }
                        for dx in 0..scale {
                            let px = gx + rx * scale + dx;
                            if px >= w {
                                continue;
                            }
                            let idx = (py * w + px) * 3;
                            pixels[idx] = rgb[0];
                            pixels[idx + 1] = rgb[1];
                            pixels[idx + 2] = rgb[2];
                        }
                    }
                }
            }
        }
    }
}

fn slugify_slate_name(shot_id: &str) -> String {
    let s: String = shot_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() {
        "shot".to_string()
    } else {
        s
    }
}

/// Render a crisp neutral-grey placeholder card (`640x360` or proportional) stamped with
/// `shot_id` and planned frame count for `ExportMode::DraftPreview` shots without a take yet.
pub(crate) fn ensure_draft_slate_png(
    root: &Path,
    shot_id: &str,
    planned_frames: u32,
    chapter_w: u32,
    chapter_h: u32,
) -> Result<PathBuf, String> {
    let slate_dir = root.join("work").join("draft_slates");
    fs::create_dir_all(&slate_dir)
        .map_err(|e| format!("create draft slate dir {}: {e}", slate_dir.display()))?;
    let png_path = slate_dir.join(format!("{}_{}f.png", slugify_slate_name(shot_id), planned_frames));

    let w = chapter_w.clamp(320, 640) as usize;
    let h = ((w as u64) * (chapter_h.max(1) as u64) / (chapter_w.max(1) as u64))
        .clamp(180, 480) as usize;
    let mut pixels = vec![0u8; w * h * 3];

    // Neutral dark-grey background (#3A3F47) with subtle border (#58606E)
    for y in 0..h {
        for x in 0..w {
            let border = x < 4 || x + 4 >= w || y < 4 || y + 4 >= h;
            let rgb = if border { [88, 96, 110] } else { [58, 63, 71] };
            let idx = (y * w + x) * 3;
            pixels[idx] = rgb[0];
            pixels[idx + 1] = rgb[1];
            pixels[idx + 2] = rgb[2];
        }
    }

    let max_chars = shot_id.chars().count().max(1);
    let scale = ((w.saturating_sub(48)) / (max_chars * 6)).clamp(2, 5);
    draw_centered_ascii(&mut pixels, w, h, shot_id, h / 2 - 14, scale, [238, 242, 248]);
    let sub = format!("{planned_frames}F DRAFT SLATE");
    draw_centered_ascii(&mut pixels, w, h, &sub, h / 2 + 28, 2, [170, 180, 196]);

    let frame = RgbFrame::new(w as u32, h as u32, pixels)
        .map_err(|e| format!("build draft slate frame for '{shot_id}': {e}"))?;
    write_rgb_png(&png_path, &frame)
        .map_err(|e| format!("write draft slate png {}: {e}", png_path.display()))?;
    Ok(png_path)
}

/// Push ffmpeg `-i` arguments and `filter_complex` segment for a real take or draft slate PNG.
#[allow(clippy::too_many_arguments)]
pub(crate) fn push_ffmpeg_entry_input_and_filter(
    idx: usize,
    entry: &ExportVideoEntry,
    single_shot: bool,
    fps: u32,
    w: u32,
    h: u32,
    args: &mut Vec<String>,
    filter_parts: &mut Vec<String>,
    concat_inputs: &mut String,
) {
    let label = if single_shot {
        "vout".to_string()
    } else {
        format!("v{idx}")
    };
    match entry {
        ExportVideoEntry::RealTake {
            video_abs,
            in_frame,
            src_trim_frames,
            out_shot_frames,
            same_fps,
        } => {
            args.push("-i".to_string());
            args.push(video_abs.to_string_lossy().into_owned());
            let end_frame = in_frame.saturating_add(*src_trim_frames);
            let post_fps_trim = if *same_fps {
                String::new()
            } else {
                format!("trim=start_frame=0:end_frame={out_shot_frames},setpts=PTS-STARTPTS,")
            };
            filter_parts.push(format!(
                "[{idx}:v]trim=start_frame={in_frame}:end_frame={end_frame},setpts=PTS-STARTPTS,\
                 fps={fps},{post_fps_trim}scale={w}:{h}:force_original_aspect_ratio=decrease,\
                 pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,format=yuv420p,\
                 setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709[{label}]"
            ));
        }
        ExportVideoEntry::DraftSlatePng {
            png_abs,
            out_shot_frames,
        } => {
            args.extend([
                "-framerate".to_string(),
                fps.to_string(),
                "-i".to_string(),
                png_abs.to_string_lossy().into_owned(),
            ]);
            let extra_loops = out_shot_frames.saturating_sub(1);
            let loop_stage = if extra_loops > 0 {
                format!(",loop=loop={extra_loops}:size=1:start=0")
            } else {
                String::new()
            };
            filter_parts.push(format!(
                "[{idx}:v]scale={w}:{h}:force_original_aspect_ratio=decrease,\
                 pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,format=yuv420p,\
                 setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709\
                 {loop_stage},setpts=N/({fps}*TB),fps={fps}[{label}]"
            ));
        }
    }
    if !single_shot {
        concat_inputs.push_str(&format!("[v{idx}]"));
    }
}
