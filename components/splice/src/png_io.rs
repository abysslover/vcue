use crate::seam::{RgbFrame, SpliceError};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};

/// Decode a lossless PNG file into a packed RGB8 [`RgbFrame`].
pub fn read_rgb_png(path: &Path) -> Result<RgbFrame, SpliceError> {
    let file = File::open(path).map_err(|source| SpliceError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let mut decoder = png::Decoder::new(BufReader::with_capacity(64 * 1024, file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|e| SpliceError::PngDecode {
        path: path.display().to_string(),
        detail: e.to_string(),
    })?;
    let buf_len = reader
        .output_buffer_size()
        .ok_or_else(|| SpliceError::PngDecode {
            path: path.display().to_string(),
            detail: "PNG output buffer size overflow".to_string(),
        })?;
    let mut buf = vec![0u8; buf_len];
    let info = reader.next_frame(&mut buf).map_err(|e| SpliceError::PngDecode {
        path: path.display().to_string(),
        detail: e.to_string(),
    })?;
    let bytes = &buf[..info.buffer_size()];
    let w = info.width;
    let h = info.height;
    let pixel_count = (w as usize) * (h as usize);

    let pixels = match info.color_type {
        png::ColorType::Rgb => {
            let expected = pixel_count * 3;
            if info.buffer_size() < expected {
                return Err(SpliceError::PngDecode {
                    path: path.display().to_string(),
                    detail: format!("short RGB buffer: {} < {}", info.buffer_size(), expected),
                });
            }
            buf.truncate(expected);
            buf
        }
        png::ColorType::Rgba => {
            let mut out = Vec::with_capacity(pixel_count * 3);
            for chunk in bytes.chunks_exact(4).take(pixel_count) {
                out.push(chunk[0]);
                out.push(chunk[1]);
                out.push(chunk[2]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(pixel_count * 3);
            for &g in bytes.iter().take(pixel_count) {
                out.push(g);
                out.push(g);
                out.push(g);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(pixel_count * 3);
            for chunk in bytes.chunks_exact(2).take(pixel_count) {
                out.push(chunk[0]);
                out.push(chunk[0]);
                out.push(chunk[0]);
            }
            out
        }
        other => {
            return Err(SpliceError::PngDecode {
                path: path.display().to_string(),
                detail: format!("unsupported PNG color type: {:?}", other),
            });
        }
    };
    RgbFrame::new(w, h, pixels)
}

/// Encode a packed RGB8 [`RgbFrame`] as a lossless RGB8 PNG file.
pub fn write_rgb_png(path: &Path, frame: &RgbFrame) -> Result<(), SpliceError> {
    let expected = (frame.width as usize) * (frame.height as usize) * 3;
    if frame.pixels.len() != expected {
        return Err(SpliceError::InvalidFrameBuffer {
            width: frame.width,
            height: frame.height,
            expected,
            actual: frame.pixels.len(),
        });
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| SpliceError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }
    let file = File::create(path).map_err(|source| SpliceError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let mut encoder = png::Encoder::new(
        BufWriter::with_capacity(64 * 1024, file),
        frame.width,
        frame.height,
    );
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::NoCompression);
    encoder.set_filter(png::Filter::NoFilter);
    let mut writer = encoder.write_header().map_err(|e| SpliceError::PngEncode {
        path: path.display().to_string(),
        detail: e.to_string(),
    })?;
    writer
        .write_image_data(&frame.pixels)
        .map_err(|e| SpliceError::PngEncode {
            path: path.display().to_string(),
            detail: e.to_string(),
        })
}

/// List sorted `frame_*.png` files inside a PNG ledger directory.
pub fn list_ledger_pngs(ledger_dir: &Path) -> Result<Vec<PathBuf>, SpliceError> {
    let rd = fs::read_dir(ledger_dir).map_err(|source| SpliceError::Io {
        path: ledger_dir.display().to_string(),
        source,
    })?;
    let mut paths: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("frame_") && n.ends_with(".png"))
        })
        .collect();
    paths.sort();
    Ok(paths)
}
