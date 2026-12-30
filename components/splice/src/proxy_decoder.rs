//! Frame-accurate, `in_frame`-aware, cancellable external `ffmpeg` proxy decoder.

use crate::ffmpeg_pipe::{check_cancelled, is_cancelled};
use crate::pipeline::find_ffmpeg_bin;
use crate::proxy::{
    cached_video_dimensions_only, extract_anchor_candidates_with_in_frame, AnchorCandidateFrame,
    PROXY_HEIGHT, PROXY_WIDTH,
};
use crate::seam::{RgbFrame, SpliceError};
use crate::synth_media::SpliceResult;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(unix)]
const SIGKILL_NUM: i32 = 9;

const STREAM_CANCEL_POLL: Duration = Duration::from_millis(15);
const STREAM_PIPE_BUFFER_FRAMES: usize = 2;

/// Maximum forward frame gap drained from an already-open streaming `ffmpeg`
/// pipe before closing and respawning `ffmpeg` at the requested frame.
pub const STREAM_MAX_FORWARD_DRAIN_FRAMES: u32 = 32;

fn read_raw_frame<R: Read>(reader: &mut R, frame_bytes: usize) -> Result<Option<Vec<u8>>, std::io::Error> {
    let mut buf = vec![0u8; frame_bytes];
    let mut filled = 0usize;
    while filled < frame_bytes {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => return Ok(None),
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(Some(buf))
}

fn spawn_raw_frame_reader<R: Read + Send + 'static>(
    mut stdout: R,
    frame_bytes: usize,
    limit: Option<u32>,
) -> (Receiver<Result<Vec<u8>, std::io::Error>>, JoinHandle<()>) {
    let (tx, rx) = mpsc::sync_channel::<Result<Vec<u8>, std::io::Error>>(STREAM_PIPE_BUFFER_FRAMES);
    let handle = thread::spawn(move || {
        let mut produced: u32 = 0;
        while limit.is_none_or(|max| produced < max) {
            match read_raw_frame(&mut stdout, frame_bytes) {
                Ok(Some(buf)) => {
                    if tx.send(Ok(buf)).is_err() {
                        return;
                    }
                    produced = produced.saturating_add(1);
                }
                Ok(None) => return,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            }
        }
    });
    (rx, handle)
}

fn proxy_decode_threads() -> u32 {
    let cpus = thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(2);
    (cpus / 4).clamp(2, 4)
}

fn kill_pid_and_group(pid: u32) {
    #[cfg(unix)]
    {
        if pid > 0 && pid <= i32::MAX as u32 {
            let pgid = -(pid as i32);
            let _ = unsafe { kill(pgid, SIGKILL_NUM) };
            let _ = unsafe { kill(pid as i32, SIGKILL_NUM) };
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
}

/// Immediately send `SIGKILL` to the process group of any currently tracked decode child.
///
/// Safe against PID-reuse races because `StreamingProxyDecoder` clears this mutex slot
/// strictly before calling `Child::wait()` to reap the process.
pub fn kill_tracked_process_group(slot: &Mutex<Option<u32>>) {
    if let Ok(guard) = slot.lock() {
        if let Some(pid) = *guard {
            kill_pid_and_group(pid);
        }
    }
}

struct ActiveProxyStream {
    video_path: PathBuf,
    in_frame: u32,
    width: u32,
    height: u32,
    next_local_frame: u32,
    pid: u32,
    child: Child,
    rx: Receiver<Result<Vec<u8>, std::io::Error>>,
    reader_handle: Option<JoinHandle<()>>,
}

/// Persistent streaming external `ffmpeg` proxy decoder.
///
/// Keeps ONE `ffmpeg` subprocess open per `(video_path, in_frame, width, height)` and reads
/// raw `rgb24` frames sequentially over its stdout pipe (`O(N)` total decode cost instead of
/// spawning a fresh `ffmpeg` from frame 0 on every 8-frame chunk = `O(N²)`).
pub struct StreamingProxyDecoder {
    ffmpeg_bin: PathBuf,
    active_pid_slot: Option<Arc<Mutex<Option<u32>>>>,
    active: Option<ActiveProxyStream>,
    spawn_count: u64,
}

impl StreamingProxyDecoder {
    /// Create a persistent streaming decoder using the discovered system `ffmpeg` binary.
    pub fn open_default() -> SpliceResult<Self> {
        Ok(Self::new(find_ffmpeg_bin()?))
    }

    /// Create a persistent streaming decoder bound to an explicit `ffmpeg` binary path.
    pub fn new(ffmpeg_bin: impl Into<PathBuf>) -> Self {
        Self {
            ffmpeg_bin: ffmpeg_bin.into(),
            active_pid_slot: None,
            active: None,
            spawn_count: 0,
        }
    }

    /// Attach a shared PID slot so an external thread (e.g., GUI cancellation) can kill the
    /// active `ffmpeg` process group immediately without waiting on poll timeouts.
    pub fn with_active_pid_slot(mut self, slot: Arc<Mutex<Option<u32>>>) -> Self {
        self.active_pid_slot = Some(slot);
        self
    }

    /// Total number of `ffmpeg` subprocesses spawned over this decoder's lifetime.
    pub fn spawn_count(&self) -> u64 { self.spawn_count }
    /// OS PID of the currently open `ffmpeg` child process, if any.
    pub fn active_pid(&self) -> Option<u32> { self.active.as_ref().map(|s| s.pid) }
    /// Next take-relative frame index expected on the open stdout pipe, if any.
    pub fn next_local_frame(&self) -> Option<u32> { self.active.as_ref().map(|s| s.next_local_frame) }

    fn set_tracked_pid(&self, pid: Option<u32>) {
        if let Some(ref slot) = self.active_pid_slot {
            if let Ok(mut guard) = slot.lock() {
                *guard = pid;
            }
        }
    }

    /// Immediately terminate the active `ffmpeg` process group, reap the child, and join the
    /// pipe reader thread so zero zombie/orphan processes or threads remain.
    pub fn kill_and_close(&mut self) {
        if let Some(mut st) = self.active.take() {
            drop(st.rx);
            kill_pid_and_group(st.pid);
            let _ = st.child.kill();
            // Clear tracked PID BEFORE wait() so external callers can never signal a recycled PID.
            self.set_tracked_pid(None);
            let _ = st.child.wait();
            if let Some(h) = st.reader_handle.take() {
                let _ = h.join();
            }
        }
    }

    fn finish_eof_stream(&mut self) -> Option<std::process::ExitStatus> {
        let mut st = self.active.take()?;
        drop(st.rx);
        self.set_tracked_pid(None);
        let status = st.child.wait().ok();
        if let Some(h) = st.reader_handle.take() {
            let _ = h.join();
        }
        status
    }

    fn spawn_stream(
        &mut self,
        video_path: &Path,
        in_frame: u32,
        start_frame: u32,
        w: u32,
        h: u32,
    ) -> SpliceResult<()> {
        self.kill_and_close();

        let src_start = in_frame.saturating_add(start_frame);
        let native_match = cached_video_dimensions_only(video_path) == Some((w, h));
        let scale_part = if native_match {
            String::new()
        } else if w <= PROXY_WIDTH && h <= PROXY_HEIGHT {
            format!("scale={w}:{h}:flags=fast_bilinear,")
        } else {
            format!("scale={w}:{h}:flags=bicubic,")
        };
        let vf = if src_start == 0 {
            format!(
                "{scale_part}setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
            )
        } else {
            format!(
                "trim=start_frame={src_start},setpts=PTS-STARTPTS,\
                 {scale_part}setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
            )
        };
        let threads = proxy_decode_threads().to_string();

        let mut cmd = Command::new(&self.ffmpeg_bin);
        cmd.args(["-v", "error", "-threads", &threads, "-i"])
            .arg(video_path)
            .args(["-fps_mode", "passthrough", "-vf", &vf, "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let mut child = cmd.spawn().map_err(|source| SpliceError::Io {
            path: self.ffmpeg_bin.display().to_string(),
            source,
        })?;
        let pid = child.id();
        let Some(stdout) = child.stdout.take() else {
            kill_pid_and_group(pid);
            let _ = child.kill();
            let _ = child.wait();
            return Err(SpliceError::FfmpegFailed {
                program: self.ffmpeg_bin.display().to_string(),
                status: None,
                stderr: "failed to capture streaming ffmpeg stdout pipe".to_string(),
            });
        };

        self.spawn_count = self.spawn_count.saturating_add(1);
        self.set_tracked_pid(Some(pid));

        let frame_bytes = (w as usize) * (h as usize) * 3;
        let (rx, reader_handle) = spawn_raw_frame_reader(stdout, frame_bytes, None);

        self.active = Some(ActiveProxyStream {
            video_path: video_path.to_path_buf(),
            in_frame,
            width: w,
            height: h,
            next_local_frame: start_frame,
            pid,
            child,
            rx,
            reader_handle: Some(reader_handle),
        });
        Ok(())
    }

    fn recv_next_raw_frame(
        &mut self,
        video_path: &Path,
        cancel: Option<&AtomicBool>,
    ) -> SpliceResult<Option<(u32, Vec<u8>)>> {
        loop {
            if is_cancelled(cancel) {
                self.kill_and_close();
                return Err(SpliceError::Cancelled);
            }
            let recv_res = {
                let Some(st) = self.active.as_ref() else {
                    return Ok(None);
                };
                if cancel.is_some() {
                    st.rx.recv_timeout(STREAM_CANCEL_POLL)
                } else {
                    st.rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
                }
            };
            match recv_res {
                Ok(Ok(buf)) => {
                    let st = self.active.as_mut().expect("active stream present");
                    let idx = st.next_local_frame;
                    st.next_local_frame = st.next_local_frame.saturating_add(1);
                    return Ok(Some((idx, buf)));
                }
                Ok(Err(source)) => {
                    if is_cancelled(cancel) {
                        self.kill_and_close();
                        return Err(SpliceError::Cancelled);
                    }
                    self.kill_and_close();
                    return Err(SpliceError::Io {
                        path: video_path.display().to_string(),
                        source,
                    });
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    if is_cancelled(cancel) {
                        self.kill_and_close();
                        return Err(SpliceError::Cancelled);
                    }
                    return Ok(None);
                }
            }
        }
    }

    /// Decode `[start_frame, start_frame + count)` reusing the open `ffmpeg` pipe on
    /// sequential reads or small forward gaps (`<= 32` frames).
    #[allow(clippy::too_many_arguments)]
    pub fn decode_window(
        &mut self, video_path: &Path, total_frames: u32, in_frame: u32,
        start_frame: u32, count: u32, proxy_w: u32, proxy_h: u32,
    ) -> SpliceResult<Vec<ProxyFrame>> {
        self.decode_window_cancellable(video_path, total_frames, in_frame, start_frame, count, proxy_w, proxy_h, None)
    }

    /// Cancellable persistent-stream decode of `[start_frame, start_frame + count)`.
    #[allow(clippy::too_many_arguments)]
    pub fn decode_window_cancellable(
        &mut self, video_path: &Path, total_frames: u32, in_frame: u32,
        start_frame: u32, count: u32, proxy_w: u32, proxy_h: u32, cancel: Option<&AtomicBool>,
    ) -> SpliceResult<Vec<ProxyFrame>> {
        check_cancelled(cancel)?;
        if !video_path.is_file() {
            self.kill_and_close();
            return Err(SpliceError::Io {
                path: video_path.display().to_string(),
                source: std::io::Error::new(std::io::ErrorKind::NotFound, "video file not found"),
            });
        }
        let effective_count = if total_frames > 0 {
            count.min(total_frames.saturating_sub(start_frame))
        } else {
            count
        };
        if effective_count == 0 {
            return Ok(Vec::new());
        }

        let w = proxy_w.max(2);
        let h = proxy_h.max(2);

        let drain_gap = self.active.as_ref().and_then(|st| {
            let same_stream = st.video_path == video_path
                && st.in_frame == in_frame
                && st.width == w
                && st.height == h;
            if same_stream && start_frame >= st.next_local_frame {
                let gap = start_frame - st.next_local_frame;
                if gap <= STREAM_MAX_FORWARD_DRAIN_FRAMES {
                    return Some(gap);
                }
            }
            None
        });

        let mut to_drain = match drain_gap {
            Some(gap) => gap,
            None => {
                self.spawn_stream(video_path, in_frame, start_frame, w, h)?;
                0
            }
        };

        while to_drain > 0 {
            match self.recv_next_raw_frame(video_path, cancel)? {
                Some(_) => to_drain -= 1,
                None => {
                    let status = self.finish_eof_stream();
                    if let Some(st) = status {
                        if !st.success() {
                            return Err(SpliceError::FfmpegFailed {
                                program: self.ffmpeg_bin.display().to_string(),
                                status: st.code(),
                                stderr: "streaming ffmpeg exited with error during forward drain"
                                    .to_string(),
                            });
                        }
                    }
                    return Ok(Vec::new());
                }
            }
        }

        let mut out = Vec::with_capacity(effective_count as usize);
        while (out.len() as u32) < effective_count {
            match self.recv_next_raw_frame(video_path, cancel)? {
                Some((frame_index, pixels)) => {
                    out.push(ProxyFrame {
                        frame_index,
                        width: w,
                        height: h,
                        pixels,
                    });
                }
                None => {
                    let status = self.finish_eof_stream();
                    if out.is_empty() {
                        if let Some(st) = status {
                            if !st.success() {
                                return Err(SpliceError::FfmpegFailed {
                                    program: self.ffmpeg_bin.display().to_string(),
                                    status: st.code(),
                                    stderr: "streaming ffmpeg exited with error".to_string(),
                                });
                            }
                        }
                    }
                    break;
                }
            }
        }

        if total_frames > 0
            && self
                .active
                .as_ref()
                .is_some_and(|st| st.next_local_frame >= total_frames)
        {
            self.kill_and_close();
        }

        Ok(out)
    }
}

impl Drop for StreamingProxyDecoder {
    fn drop(&mut self) {
        self.kill_and_close();
    }
}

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

    pub fn video_path(&self) -> &Path { &self.video_path }
    pub fn total_frames(&self) -> u32 { self.total_frames }
    pub fn in_frame(&self) -> u32 { self.in_frame }
    pub fn proxy_width(&self) -> u32 { self.proxy_width }
    pub fn proxy_height(&self) -> u32 { self.proxy_height }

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

    let native_match = cached_video_dimensions_only(video_path) == Some((w, h));
    let scale_part = if native_match {
        String::new()
    } else if w <= PROXY_WIDTH && h <= PROXY_HEIGHT {
        format!("scale={w}:{h}:flags=fast_bilinear,")
    } else {
        format!("scale={w}:{h}:flags=bicubic,")
    };
    let vf = format!(
        "trim=start_frame={src_start}:end_frame={src_end},setpts=PTS-STARTPTS,\
         {scale_part}setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
    );

    let count_str = count.to_string();
    let mut child = Command::new(ffmpeg_bin)
        .args(["-v", "error", "-threads", "1", "-i"])
        .arg(video_path)
        .args(["-fps_mode", "passthrough", "-frames:v", &count_str, "-vf", &vf, "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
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
            let buf = match read_raw_frame(&mut stdout, frame_bytes) {
                Ok(Some(b)) => b,
                Ok(None) => break,
                Err(source) => {
                    drop(stdout);
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(SpliceError::Io {
                        path: video_path.display().to_string(),
                        source,
                    });
                }
            };
            on_frame(start_frame.saturating_add(decoded), RgbFrame::new(w, h, buf)?);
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

    let stderr_handle = child.stderr.take().map(|mut r| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = r.read_to_end(&mut buf);
            buf
        })
    });
    let (rx, stdout_handle) = spawn_raw_frame_reader(stdout, frame_bytes, Some(count));
    let cleanup = |child: &mut Child, stdout_h: JoinHandle<()>, stderr_h: Option<JoinHandle<Vec<u8>>>| {
        let _ = child.kill();
        let _ = child.wait();
        let _ = stdout_h.join();
        if let Some(h) = stderr_h { let _ = h.join(); }
    };

    let mut decoded: u32 = 0;
    loop {
        if is_cancelled(cancel) {
            drop(rx);
            cleanup(&mut child, stdout_handle, stderr_handle);
            return Err(SpliceError::Cancelled);
        }
        match rx.recv_timeout(STREAM_CANCEL_POLL) {
            Ok(Ok(buf)) => {
                on_frame(start_frame.saturating_add(decoded), RgbFrame::new(w, h, buf)?);
                decoded += 1;
                if decoded >= count { break; }
            }
            Ok(Err(source)) => {
                drop(rx);
                cleanup(&mut child, stdout_handle, stderr_handle);
                return Err(SpliceError::Io { path: video_path.display().to_string(), source });
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    drop(rx);
    let status = loop {
        if is_cancelled(cancel) {
            cleanup(&mut child, stdout_handle, stderr_handle);
            return Err(SpliceError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => thread::sleep(STREAM_CANCEL_POLL),
            Err(source) => {
                cleanup(&mut child, stdout_handle, stderr_handle);
                return Err(SpliceError::Io { path: ffmpeg_bin.display().to_string(), source });
            }
        }
    };

    let _ = stdout_handle.join();
    let stderr_bytes = stderr_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    if !status.success() {
        return Err(SpliceError::FfmpegFailed {
            program: ffmpeg_bin.display().to_string(),
            status: status.code(),
            stderr: String::from_utf8_lossy(&stderr_bytes).trim().to_string(),
        });
    }
    Ok(decoded)
}
