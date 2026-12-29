//! Bounded-memory PCM16LE chunk decoder and RAII child audio sink process guard
//! for [`crate::playback::ChapterAudioPlayer`].

use crate::playback::{PLAYBACK_SAMPLE_RATE, STREAM_CHUNK_FRAMES};
use crate::playback_stream::{SharedControl, SleepOutcome, NO_PENDING_SEEK};
use crate::wav::{read_wav_frames_f32, WavHeader};
use crate::{AudioError, AudioResult};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdin, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

const DEFAULT_PIPE_CAPACITY_BYTES: u64 = 65_536;
#[cfg(target_os = "linux")]
const TARGET_AUDIO_PIPE_BYTES: i32 = 8_192;

/// Shrink the Linux stdin pipe buffer from the 64 KiB default (~341 ms of 48 kHz stereo PCM)
/// down to 8 KiB (~42.7 ms) so `AudioMasterClock` stays tightly synced to real speaker output
/// (< 50 ms on both PipeWire and PulseAudio), seeks take effect promptly, and EOF drain is
/// fast, then return the actual kernel pipe capacity (`F_GETPIPE_SZ`).
#[cfg(target_os = "linux")]
fn configure_stdin_pipe_capacity(stdin: Option<&ChildStdin>) -> u64 {
    use std::os::unix::io::AsRawFd;
    const F_SETPIPE_SZ: i32 = 1031;
    const F_GETPIPE_SZ: i32 = 1032;
    extern "C" {
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
    let Some(pipe) = stdin else {
        return DEFAULT_PIPE_CAPACITY_BYTES;
    };
    let fd = pipe.as_raw_fd();
    let cur = unsafe { fcntl(fd, F_GETPIPE_SZ) };
    if cur > TARGET_AUDIO_PIPE_BYTES {
        let _ = unsafe { fcntl(fd, F_SETPIPE_SZ, TARGET_AUDIO_PIPE_BYTES) };
    }
    let cap = unsafe { fcntl(fd, F_GETPIPE_SZ) };
    if cap > 0 {
        cap as u64
    } else {
        DEFAULT_PIPE_CAPACITY_BYTES
    }
}

#[cfg(not(target_os = "linux"))]
fn configure_stdin_pipe_capacity(_stdin: Option<&ChildStdin>) -> u64 {
    DEFAULT_PIPE_CAPACITY_BYTES
}

#[derive(Clone)]
pub(crate) enum PlaybackSource {
    WavFile {
        path: PathBuf,
        header: WavHeader,
        total_out_frames: u64,
    },
    Stereo48kPcm16 {
        samples: Arc<Vec<i16>>,
        total_out_frames: u64,
    },
}

impl PlaybackSource {
    pub(crate) fn total_out_frames(&self) -> u64 {
        match self {
            PlaybackSource::WavFile {
                total_out_frames, ..
            }
            | PlaybackSource::Stereo48kPcm16 {
                total_out_frames, ..
            } => *total_out_frames,
        }
    }
}

/// Outcome of draining a sink child's stdin EOF at natural end-of-clip.
pub(crate) enum EofWaitOutcome {
    Finished,
    Stopped,
    Seeked,
    Failed(String),
}

/// RAII guard guaranteeing spawned audio child processes are closed, killed, and reaped.
pub(crate) struct ChildProcessGuard {
    program: String,
    stdin: Option<ChildStdin>,
    stderr: Option<ChildStderr>,
    child: Option<Child>,
    pipe_capacity: u64,
}

impl ChildProcessGuard {
    pub(crate) fn spawn(program: &str, args: &[String]) -> Result<Self, String> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to spawn audio backend '{program}': {e}"))?;
        let stdin = child.stdin.take();
        let stderr = child.stderr.take();
        let pipe_capacity = configure_stdin_pipe_capacity(stdin.as_ref());
        Ok(Self {
            program: program.to_string(),
            stdin,
            stderr,
            child: Some(child),
            pipe_capacity,
        })
    }

    pub(crate) fn pipe_capacity_bytes(&self) -> u64 {
        self.pipe_capacity
    }

    pub(crate) fn write_all(&mut self, bytes: &[u8]) -> Result<(), std::io::Error> {
        if let Some(ref mut stdin) = self.stdin {
            stdin.write_all(bytes)
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "audio backend stdin closed",
            ))
        }
    }

    fn read_first_stderr_line(&mut self) -> String {
        if let Some(mut err_pipe) = self.stderr.take() {
            let mut buf = [0u8; 256];
            if let Ok(n) = err_pipe.read(&mut buf) {
                return String::from_utf8_lossy(&buf[..n])
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim()
                    .to_string();
            }
        }
        String::new()
    }

    fn format_error_detail(
        &self,
        exit_note: &str,
        stderr_line: &str,
        write_err: Option<&std::io::Error>,
    ) -> String {
        if !stderr_line.is_empty() {
            format!(
                "audio backend '{}' failed{exit_note}: {stderr_line}",
                self.program
            )
        } else if let Some(err) = write_err {
            format!("audio backend '{}' failed{exit_note}: {err}", self.program)
        } else {
            format!("audio backend '{}' failed{exit_note}", self.program)
        }
    }

    pub(crate) fn drain_error_detail(&mut self, write_err: Option<&std::io::Error>) -> String {
        let _ = self.stdin.take();
        let mut exit_note = String::new();
        let mut exited = false;
        if let Some(ref mut child) = self.child {
            for _ in 0..10 {
                if let Ok(Some(st)) = child.try_wait() {
                    exit_note = format!(" (exit {st})");
                    exited = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            if !exited {
                let _ = child.kill();
                if let Ok(st) = child.wait() {
                    exit_note = format!(" (exit {st})");
                }
            }
        }
        let stderr_line = self.read_first_stderr_line();
        self.format_error_detail(&exit_note, &stderr_line, write_err)
    }

    /// Close stdin at natural EOF and interruptibly wait for exit so fast/real sinks drain
    /// buffered tail PCM cleanly and short clips still detect startup connection failures.
    /// Wakes immediately on stop or seek without busy-spinning.
    pub(crate) fn wait_eof_drain(
        &mut self,
        shared: &SharedControl,
        max_wait: Duration,
    ) -> EofWaitOutcome {
        let _ = self.stdin.take();
        let deadline = Instant::now() + max_wait;
        loop {
            if shared.stop_flag.load(Ordering::SeqCst) {
                return EofWaitOutcome::Stopped;
            }
            if shared.seek_target_sample.load(Ordering::SeqCst) != NO_PENDING_SEEK {
                return EofWaitOutcome::Seeked;
            }
            if let Some(ref mut child) = self.child {
                match child.try_wait() {
                    Ok(Some(st)) => {
                        if st.success() {
                            return EofWaitOutcome::Finished;
                        }
                        let exit_note = format!(" (exit {st})");
                        let stderr_line = self.read_first_stderr_line();
                        return EofWaitOutcome::Failed(
                            self.format_error_detail(&exit_note, &stderr_line, None),
                        );
                    }
                    Ok(None) => {}
                    Err(_) => return EofWaitOutcome::Finished,
                }
            } else {
                return EofWaitOutcome::Finished;
            }
            let now = Instant::now();
            if now >= deadline {
                return EofWaitOutcome::Finished;
            }
            let step_end = (now + Duration::from_millis(5)).min(deadline);
            match shared.sleep_until_or_interrupt(step_end) {
                SleepOutcome::Stopped => return EofWaitOutcome::Stopped,
                SleepOutcome::Seeked => return EofWaitOutcome::Seeked,
                SleepOutcome::Elapsed => {}
            }
        }
    }

    pub(crate) fn shutdown(&mut self) {
        let _ = self.stdin.take();
        if let Some(mut child) = self.child.take() {
            match child.try_wait() {
                Ok(Some(_)) => {}
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    }
}

impl Drop for ChildProcessGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(crate) struct ChunkDecoder {
    source: PlaybackSource,
    file: Option<File>,
    path_label: String,
    raw_buf: Vec<u8>,
    f32_buf: Vec<f32>,
}

impl ChunkDecoder {
    pub(crate) fn open(source: PlaybackSource) -> AudioResult<Self> {
        let (file, path_label) = match &source {
            PlaybackSource::WavFile { path, .. } => {
                let f = File::open(path).map_err(|source_err| AudioError::Io {
                    path: path.display().to_string(),
                    source: source_err,
                })?;
                (Some(f), path.display().to_string())
            }
            PlaybackSource::Stereo48kPcm16 { .. } => (None, "<memory-pcm16>".to_string()),
        };
        Ok(Self {
            source,
            file,
            path_label,
            raw_buf: Vec::with_capacity(STREAM_CHUNK_FRAMES * 4),
            f32_buf: Vec::with_capacity(STREAM_CHUNK_FRAMES * 2),
        })
    }

    pub(crate) fn read_chunk(
        &mut self,
        out_start: u64,
        max_frames: usize,
        muted: bool,
        out_bytes: &mut Vec<u8>,
    ) -> AudioResult<usize> {
        out_bytes.clear();
        let total_out = self.source.total_out_frames();
        if out_start >= total_out || max_frames == 0 {
            return Ok(0);
        }
        let frames = (total_out - out_start).min(max_frames as u64) as usize;
        let byte_count = frames * 4;
        if muted {
            out_bytes.resize(byte_count, 0);
            return Ok(frames);
        }

        match &self.source {
            PlaybackSource::Stereo48kPcm16 { samples, .. } => {
                out_bytes.reserve(byte_count);
                let start_idx = (out_start as usize) * 2;
                let end_idx = (start_idx + frames * 2).min(samples.len());
                for &s in &samples[start_idx..end_idx] {
                    out_bytes.extend_from_slice(&s.to_le_bytes());
                }
                Ok((end_idx - start_idx) / 2)
            }
            PlaybackSource::WavFile { header, .. } => {
                let file = self.file.as_mut().ok_or_else(|| {
                    AudioError::Playback("WAV file handle unexpectedly closed".to_string())
                })?;
                if header.sample_rate == PLAYBACK_SAMPLE_RATE
                    && header.channels == 2
                    && header.format_tag == 1
                    && header.bits_per_sample == 16
                {
                    out_bytes.resize(byte_count, 0);
                    let pos = header.data_offset + out_start * 4;
                    file.seek(SeekFrom::Start(pos))
                        .map_err(|source| AudioError::Io {
                            path: self.path_label.clone(),
                            source,
                        })?;
                    file.read_exact(out_bytes).map_err(|source| AudioError::Io {
                        path: self.path_label.clone(),
                        source,
                    })?;
                    return Ok(frames);
                }

                let ratio = (header.sample_rate as f64) / (PLAYBACK_SAMPLE_RATE as f64);
                let src_start = ((out_start as f64) * ratio).floor().max(0.0) as u64;
                let src_end_est = (((out_start + frames as u64) as f64) * ratio).ceil() as u64 + 2;
                let src_count = src_end_est
                    .min(header.total_frames)
                    .saturating_sub(src_start)
                    .max(1) as usize;
                let read_src = read_wav_frames_f32(
                    file,
                    &self.path_label,
                    header,
                    src_start,
                    src_count,
                    &mut self.raw_buf,
                    &mut self.f32_buf,
                )?;
                if read_src == 0 {
                    return Ok(0);
                }
                let src_ch = header.channels as usize;
                out_bytes.reserve(byte_count);
                for f in 0..frames {
                    let src_pos = ((out_start + f as u64) as f64) * ratio - (src_start as f64);
                    let i0 = (src_pos.floor().max(0.0) as usize).min(read_src - 1);
                    let i1 = (i0 + 1).min(read_src - 1);
                    let frac = (src_pos - (i0 as f64)).clamp(0.0, 1.0) as f32;
                    let (l0, r0) = extract_stereo(&self.f32_buf, i0, src_ch);
                    let (l1, r1) = extract_stereo(&self.f32_buf, i1, src_ch);
                    let l = ((l0 + (l1 - l0) * frac).clamp(-1.0, 1.0) * 32767.0).round() as i16;
                    let r = ((r0 + (r1 - r0) * frac).clamp(-1.0, 1.0) * 32767.0).round() as i16;
                    out_bytes.extend_from_slice(&l.to_le_bytes());
                    out_bytes.extend_from_slice(&r.to_le_bytes());
                }
                Ok(frames)
            }
        }
    }
}

fn extract_stereo(buf: &[f32], frame_idx: usize, channels: usize) -> (f32, f32) {
    let base = frame_idx * channels;
    if channels == 1 {
        let s = buf[base];
        (s, s)
    } else {
        (buf[base], buf[base + 1])
    }
}
