//! Frame-accurate, `in_frame`-aware, cancellable external `ffmpeg` proxy decoder.

use crate::ffmpeg_pipe::{check_cancelled, is_cancelled};
use crate::pipeline::find_ffmpeg_bin;
use crate::proxy::{
    extract_anchor_candidates_with_in_frame, AnchorCandidateFrame, PROXY_HEIGHT, PROXY_WIDTH,
};
use crate::seam::{RgbFrame, SpliceError};
use crate::synth_media::SpliceResult;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

const STREAM_CANCEL_POLL: Duration = Duration::from_millis(15);

/// Single decoded RGB24 proxy frame with a take-relative `frame_index`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyFrame {
    pub frame_index: u32,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl ProxyFrame {
    pub fn into_rgb_frame(self) -> RgbFrame {
        RgbFrame {
            width: self.width,
            height: self.height,
            pixels: self.pixels,
        }
    }
}

/// Stateful proxy decoder bound to a video file, take frame count, and source `in_frame` offset.
///
/// Callers always address frames in take-relative coordinates (`0..total_frames`), while
/// external `ffmpeg` selects exact source frames `[in_frame + start_frame, in_frame + start_frame + count)`
/// using frame-accurate `trim=start_frame=S:end_frame=E,setpts=PTS-STARTPTS`.
#[derive(Debug, Clone)]
pub struct ProxyDecoder {
    ffmpeg_bin: PathBuf,
    video_path: PathBuf,
    total_frames: u32,
    in_frame: u32,
    proxy_width: u32,
    proxy_height: u32,
}

impl ProxyDecoder {
    /// Open a proxy decoder starting at source frame `0`.
    pub fn open(video_path: impl Into<PathBuf>, total_frames: u32) -> SpliceResult<Self> {
        Self::open_with_in_frame(video_path, total_frames, 0)
    }

    /// Open a proxy decoder whose take-relative frame `0` maps to source video frame `in_frame`.
    pub fn open_with_in_frame(
        video_path: impl Into<PathBuf>,
        total_frames: u32,
        in_frame: u32,
    ) -> SpliceResult<Self> {
        let video_path = video_path.into();
        if !video_path.is_file() {
            return Err(SpliceError::Io {
                path: video_path.display().to_string(),
                source: std::io::Error::new(std::io::ErrorKind::NotFound, "video file not found"),
            });
        }
        let ffmpeg_bin = find_ffmpeg_bin()?;
        Ok(Self {
            ffmpeg_bin,
            video_path,
            total_frames,
            in_frame,
            proxy_width: PROXY_WIDTH,
            proxy_height: PROXY_HEIGHT,
        })
    }

    pub fn with_ffmpeg_bin(mut self, ffmpeg_bin: impl Into<PathBuf>) -> Self {
        self.ffmpeg_bin = ffmpeg_bin.into();
        self
    }

    pub fn with_dimensions(mut self, width: u32, height: u32) -> Self {
        self.proxy_width = width.max(2);
        self.proxy_height = height.max(2);
        self
    }

    pub fn video_path(&self) -> &Path {
        &self.video_path
    }

    pub fn total_frames(&self) -> u32 {
        self.total_frames
    }

    pub fn in_frame(&self) -> u32 {
        self.in_frame
    }

    pub fn proxy_width(&self) -> u32 {
        self.proxy_width
    }

    pub fn proxy_height(&self) -> u32 {
        self.proxy_height
    }

    /// Decode take-relative frame window `[start_frame, start_frame + count)`.
    pub fn decode_window(&self, start_frame: u32, count: u32) -> SpliceResult<Vec<ProxyFrame>> {
        self.decode_window_cancellable(start_frame, count, None)
    }

    /// Decode take-relative frame window `[start_frame, start_frame + count)` with real
    /// child-process cancellation support for GUI background prefetching.
    pub fn decode_window_cancellable(
        &self,
        start_frame: u32,
        count: u32,
        cancel: Option<&AtomicBool>,
    ) -> SpliceResult<Vec<ProxyFrame>> {
        check_cancelled(cancel)?;
        let effective_count = if self.total_frames > 0 {
            count.min(self.total_frames.saturating_sub(start_frame))
        } else {
            count
        };
        if effective_count == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(effective_count as usize);
        stream_proxy_frames_cancellable(
            &self.ffmpeg_bin,
            &self.video_path,
            self.in_frame,
            start_frame,
            effective_count,
            self.proxy_width,
            self.proxy_height,
            cancel,
            |take_frame_idx, frame| {
                out.push(ProxyFrame {
                    frame_index: take_frame_idx,
                    width: frame.width,
                    height: frame.height,
                    pixels: frame.pixels,
                });
            },
        )?;
        Ok(out)
    }

    /// Extract anchor thumbnail candidates before `defect_start` and after `defect_end`
    /// while respecting this decoder's `in_frame` offset.
    pub fn extract_anchor_candidates(
        &self,
        fps: u32,
        defect_start: u32,
        defect_end: u32,
        thumb_w: u32,
        thumb_h: u32,
    ) -> SpliceResult<(Vec<AnchorCandidateFrame>, Vec<AnchorCandidateFrame>)> {
        extract_anchor_candidates_with_in_frame(
            &self.ffmpeg_bin,
            &self.video_path,
            fps,
            self.in_frame,
            defect_start,
            defect_end,
            self.total_frames,
            thumb_w,
            thumb_h,
        )
    }
}

/// Stream exact source frames `[in_frame + start_frame, in_frame + start_frame + count)` via
/// external `ffmpeg` `trim=start_frame=S:end_frame=E,setpts=PTS-STARTPTS` and invoke `on_frame`
/// with take-relative frame indices (`start_frame + i`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn stream_proxy_frames_cancellable<F>(
    ffmpeg_bin: &Path,
    video_path: &Path,
    in_frame: u32,
    start_frame: u32,
    count: u32,
    proxy_w: u32,
    proxy_h: u32,
    cancel: Option<&AtomicBool>,
    mut on_frame: F,
) -> SpliceResult<u32>
where
    F: FnMut(u32, RgbFrame),
{
    check_cancelled(cancel)?;
    if !video_path.is_file() {
        return Err(SpliceError::Io {
            path: video_path.display().to_string(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "video file not found"),
        });
    }
    if count == 0 {
        return Ok(0);
    }

    let w = proxy_w.max(2);
    let h = proxy_h.max(2);
    let src_start = in_frame.saturating_add(start_frame);
    let src_end = src_start.saturating_add(count);

    let vf = format!(
        "trim=start_frame={src_start}:end_frame={src_end},setpts=PTS-STARTPTS,\
         scale={w}:{h}:flags=fast_bilinear,\
         setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
    );

    let args = vec![
        "-v".to_string(),
        "error".to_string(),
        "-threads".to_string(),
        "1".to_string(),
        "-i".to_string(),
        video_path.to_string_lossy().into_owned(),
        "-fps_mode".to_string(),
        "passthrough".to_string(),
        "-frames:v".to_string(),
        count.to_string(),
        "-vf".to_string(),
        vf,
        "-f".to_string(),
        "rawvideo".to_string(),
        "-pix_fmt".to_string(),
        "rgb24".to_string(),
        "pipe:1".to_string(),
    ];

    let mut child = Command::new(ffmpeg_bin)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| SpliceError::Io {
            path: ffmpeg_bin.display().to_string(),
            source,
        })?;

    let mut stdout = child.stdout.take().ok_or_else(|| SpliceError::FfmpegFailed {
        program: ffmpeg_bin.display().to_string(),
        status: None,
        stderr: "failed to capture ffmpeg stdout pipe".to_string(),
    })?;

    let frame_bytes = (w as usize) * (h as usize) * 3;

    if cancel.is_none() {
        let mut decoded: u32 = 0;
        while decoded < count {
            let mut buf = vec![0u8; frame_bytes];
            let mut filled = 0usize;
            while filled < frame_bytes {
                match stdout.read(&mut buf[filled..]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(source) => {
                        drop(stdout);
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(SpliceError::Io {
                            path: video_path.display().to_string(),
                            source,
                        });
                    }
                }
            }
            if filled < frame_bytes {
                break;
            }
            let frame = RgbFrame::new(w, h, buf)?;
            on_frame(start_frame.saturating_add(decoded), frame);
            decoded += 1;
        }
        drop(stdout);
        let output = child.wait_with_output().map_err(|source| SpliceError::Io {
            path: ffmpeg_bin.display().to_string(),
            source,
        })?;
        if !output.status.success() {
            return Err(SpliceError::FfmpegFailed {
                program: ffmpeg_bin.display().to_string(),
                status: output.status.code(),
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
            });
        }
        return Ok(decoded);
    }

    // Cancellable streaming path: drain stderr and stream stdout on bounded helper threads so
    // cancellation aborts the child within ~15ms even while ffmpeg is still seeking/trimming.
    let stderr_handle = child.stderr.take().map(|mut r| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = r.read_to_end(&mut buf);
            buf
        })
    });

    let (tx, rx) = mpsc::sync_channel::<Result<Vec<u8>, std::io::Error>>(2);
    let stdout_handle = thread::spawn(move || {
        let mut produced: u32 = 0;
        while produced < count {
            let mut buf = vec![0u8; frame_bytes];
            let mut filled = 0usize;
            while filled < frame_bytes {
                match stdout.read(&mut buf[filled..]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        return;
                    }
                }
            }
            if filled < frame_bytes {
                break;
            }
            if tx.send(Ok(buf)).is_err() {
                return;
            }
            produced += 1;
        }
    });

    let abort_child = |child: &mut std::process::Child,
                       rx: mpsc::Receiver<Result<Vec<u8>, std::io::Error>>,
                       stdout_h: thread::JoinHandle<()>,
                       stderr_h: Option<thread::JoinHandle<Vec<u8>>>| {
        let _ = child.kill();
        let _ = child.wait();
        drop(rx);
        let _ = stdout_h.join();
        if let Some(h) = stderr_h {
            let _ = h.join();
        }
    };

    let mut decoded: u32 = 0;
    loop {
        if is_cancelled(cancel) {
            abort_child(&mut child, rx, stdout_handle, stderr_handle);
            return Err(SpliceError::Cancelled);
        }
        match rx.recv_timeout(STREAM_CANCEL_POLL) {
            Ok(Ok(buf)) => {
                let frame = RgbFrame::new(w, h, buf)?;
                on_frame(start_frame.saturating_add(decoded), frame);
                decoded += 1;
                if decoded >= count {
                    break;
                }
            }
            Ok(Err(source)) => {
                abort_child(&mut child, rx, stdout_handle, stderr_handle);
                return Err(SpliceError::Io {
                    path: video_path.display().to_string(),
                    source,
                });
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    drop(rx);
    let status = loop {
        if is_cancelled(cancel) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_handle.join();
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            return Err(SpliceError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => thread::sleep(STREAM_CANCEL_POLL),
            Err(source) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err(SpliceError::Io {
                    path: ffmpeg_bin.display().to_string(),
                    source,
                });
            }
        }
    };

    let _ = stdout_handle.join();
    let stderr_bytes = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if !status.success() {
        return Err(SpliceError::FfmpegFailed {
            program: ffmpeg_bin.display().to_string(),
            status: status.code(),
            stderr: String::from_utf8_lossy(&stderr_bytes).trim().to_string(),
        });
    }

    Ok(decoded)
}
