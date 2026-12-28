use crate::png_io::read_rgb_png;
use crate::seam::{RgbFrame, SpliceError};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

/// Default maximum decoded frames retained in the bounded frame ring buffer.
pub const DEFAULT_RING_MAX_FRAMES: usize = 16;

/// Default hard byte ceiling for decoded RGB24 frames (32 MiB).
/// Even at 1344x768 RGB24 (~3.1 MiB/frame), the ring buffer stays <= 32 MiB
/// so total `vcue` process RSS remains well below the 100 MiB budget.
pub const DEFAULT_RING_MAX_BYTES: usize = 32 * 1024 * 1024;

/// Bounded FIFO ring buffer of decoded BT.709 RGB8 frames with both frame-count
/// and hard byte-budget eviction ceilings.
#[derive(Debug, Clone)]
pub struct FrameRingBuffer {
    max_frames: usize,
    max_bytes: usize,
    current_bytes: usize,
    peak_bytes: usize,
    entries: VecDeque<(u32, RgbFrame)>,
}

impl Default for FrameRingBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_RING_MAX_FRAMES, DEFAULT_RING_MAX_BYTES)
    }
}

impl FrameRingBuffer {
    pub fn new(max_frames: usize, max_bytes: usize) -> Self {
        Self {
            max_frames: max_frames.max(1),
            max_bytes,
            current_bytes: 0,
            peak_bytes: 0,
            entries: VecDeque::new(),
        }
    }

    pub fn max_frames(&self) -> usize {
        self.max_frames
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn estimated_bytes(&self) -> usize {
        self.current_bytes
    }

    pub fn peak_bytes(&self) -> usize {
        self.peak_bytes
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.current_bytes = 0;
    }

    pub fn frame_indices(&self) -> Vec<u32> {
        self.entries.iter().map(|(idx, _)| *idx).collect()
    }

    /// Push a decoded frame into the ring buffer, evicting oldest frames whenever
    /// `len > max_frames` or `estimated_bytes() > max_bytes`.
    /// If a single frame exceeds `max_bytes`, all existing frames are evicted and
    /// the oversized frame is dropped so the byte ceiling is never violated.
    pub fn push(&mut self, frame_index: u32, frame: RgbFrame) {
        if let Some(pos) = self.entries.iter().position(|(idx, _)| *idx == frame_index) {
            if let Some((_, old)) = self.entries.remove(pos) {
                self.current_bytes = self.current_bytes.saturating_sub(old.pixels.len());
            }
        }

        let frame_bytes = frame.pixels.len();
        if frame_bytes > self.max_bytes {
            self.clear();
            return;
        }

        while !self.entries.is_empty()
            && (self.entries.len() >= self.max_frames
                || self.current_bytes.saturating_add(frame_bytes) > self.max_bytes)
        {
            if let Some((_, evicted)) = self.entries.pop_front() {
                self.current_bytes = self.current_bytes.saturating_sub(evicted.pixels.len());
            }
        }

        self.current_bytes = self.current_bytes.saturating_add(frame_bytes);
        if self.current_bytes > self.peak_bytes {
            self.peak_bytes = self.current_bytes;
        }
        self.entries.push_back((frame_index, frame));
    }

    pub fn get(&self, frame_index: u32) -> Option<&RgbFrame> {
        self.entries
            .iter()
            .find(|(idx, _)| *idx == frame_index)
            .map(|(_, f)| f)
    }

    /// Find the nearest prior clean frame with index `<= target_frame - min_margin`.
    pub fn nearest_prior_clean(
        &self,
        target_frame: u32,
        min_margin: u32,
    ) -> Option<(u32, &RgbFrame)> {
        let cutoff = target_frame.checked_sub(min_margin)?;
        self.entries
            .iter()
            .filter(|(idx, _)| *idx <= cutoff)
            .max_by_key(|(idx, _)| *idx)
            .map(|(idx, f)| (*idx, f))
    }

    /// Load a bounded window `[center_frame - before ..= center_frame + after]` from
    /// a lossless BT.709 PNG ledger directory (`frame_%06d.png` or `frame_%05d.png`),
    /// enforcing `max_bytes` strictly.
    pub fn load_window_from_png_ledger(
        ledger_dir: &Path,
        center_frame: u32,
        before: u32,
        after: u32,
        max_bytes: usize,
    ) -> Result<Self, SpliceError> {
        let start = center_frame.saturating_sub(before);
        let end = center_frame.saturating_add(after);
        let window_count = (end.saturating_sub(start) as usize).saturating_add(1);
        let max_frames = window_count.clamp(1, DEFAULT_RING_MAX_FRAMES);

        if resolve_ledger_frame_path(ledger_dir, center_frame).is_none() {
            return Err(SpliceError::MissingLedgerFrame {
                dir: ledger_dir.display().to_string(),
                frame_index: center_frame,
            });
        }

        let mut ring = Self::new(max_frames, max_bytes);
        for frame_idx in start..=end {
            if let Some(path) = resolve_ledger_frame_path(ledger_dir, frame_idx) {
                let frame = read_rgb_png(&path)?;
                ring.push(frame_idx, frame);
            }
        }
        Ok(ring)
    }
}

/// Resolve the path of logical 0-based `frame_index` in a PNG ledger directory.
/// Supports both `frame_%06d.png` and `frame_%05d.png`, and automatically adapts
/// when an externally extracted ledger uses 1-based numbering (`frame_000001.png`
/// without `frame_000000.png`).
pub fn resolve_ledger_frame_path(ledger_dir: &Path, frame_index: u32) -> Option<PathBuf> {
    let has_zero = ledger_dir.join("frame_000000.png").is_file()
        || ledger_dir.join("frame_00000.png").is_file();
    let has_one = ledger_dir.join("frame_000001.png").is_file()
        || ledger_dir.join("frame_00001.png").is_file();

    let file_num = if !has_zero && has_one {
        frame_index.saturating_add(1)
    } else {
        frame_index
    };

    let p6 = ledger_dir.join(format!("frame_{:06}.png", file_num));
    if p6.is_file() {
        return Some(p6);
    }
    let p5 = ledger_dir.join(format!("frame_{:05}.png", file_num));
    if p5.is_file() {
        return Some(p5);
    }
    None
}
