use crate::seam::SpliceError;
use crate::synth_media::SpliceResult;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(15);

/// Returns `true` when an optional cancellation flag has been signalled.
pub fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Acquire))
}

/// Returns `Err(SpliceError::Cancelled)` if the optional cancellation flag is set.
pub fn check_cancelled(cancel: Option<&AtomicBool>) -> SpliceResult<()> {
    if is_cancelled(cancel) {
        return Err(SpliceError::Cancelled);
    }
    Ok(())
}

fn spawn_pipe_drain_thread<R: Read + Send + 'static>(mut reader: R) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        buf
    })
}

/// Run an external command with real child-process cancellation support.
///
/// When `cancel` is `Some`, spawns the child with piped stdout/stderr drained on helper threads
/// (preventing pipe buffer deadlocks), polls `try_wait()` every 15ms, and immediately calls
/// `child.kill()` + `child.wait()` returning `Err(SpliceError::Cancelled)` with zero zombie
/// processes if the flag becomes `true`.
pub fn run_command_cancellable(
    cmd: &mut Command,
    cancel: Option<&AtomicBool>,
) -> SpliceResult<Output> {
    check_cancelled(cancel)?;

    let program = cmd.get_program().to_string_lossy().into_owned();
    if cancel.is_none() {
        return cmd
            .stdin(Stdio::null())
            .output()
            .map_err(|source| SpliceError::Io {
                path: program,
                source,
            });
    }

    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| SpliceError::Io {
            path: program.clone(),
            source,
        })?;

    let stdout_handle = child.stdout.take().map(spawn_pipe_drain_thread);
    let stderr_handle = child.stderr.take().map(spawn_pipe_drain_thread);

    loop {
        if is_cancelled(cancel) {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = stdout_handle {
                let _ = h.join();
            }
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            return Err(SpliceError::Cancelled);
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = stdout_handle
                    .and_then(|h| h.join().ok())
                    .unwrap_or_default();
                let stderr = stderr_handle
                    .and_then(|h| h.join().ok())
                    .unwrap_or_default();
                return Ok(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            Ok(None) => {
                thread::sleep(CANCEL_POLL_INTERVAL);
            }
            Err(source) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err(SpliceError::Io {
                    path: program,
                    source,
                });
            }
        }
    }
}

/// Deterministic external `ffmpeg` command plan (never runs codecs inside `vcue` core).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FfmpegPipeCommand {
    pub program: String,
    pub args: Vec<String>,
}

/// Build external `ffmpeg` argv to extract a video take into a lossless BT.709 PNG ledger directory.
pub fn build_extract_bt709_png_ledger_cmd(
    input_video: &str,
    output_png_pattern: &str,
    fps: u32,
) -> FfmpegPipeCommand {
    let args = vec![
        "-y".to_string(),
        "-v".to_string(),
        "error".to_string(),
        "-i".to_string(),
        input_video.to_string(),
        "-vf".to_string(),
        format!(
            "fps={},setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709",
            fps.max(1)
        ),
        "-pix_fmt".to_string(),
        "rgb24".to_string(),
        "-compression_level".to_string(),
        "0".to_string(),
        "-start_number".to_string(),
        "0".to_string(),
        output_png_pattern.to_string(),
    ];
    FfmpegPipeCommand {
        program: "ffmpeg".to_string(),
        args,
    }
}

/// Build external `ffmpeg` argv to assemble a lossless BT.709 PNG ledger + master audio into an MP4.
pub fn build_assemble_bt709_ledger_cmd(
    input_png_pattern: &str,
    master_audio_wav: Option<&str>,
    output_mp4: &str,
    fps: u32,
    crf: u8,
) -> FfmpegPipeCommand {
    let mut args = vec![
        "-y".to_string(),
        "-v".to_string(),
        "error".to_string(),
        "-framerate".to_string(),
        fps.max(1).to_string(),
        "-i".to_string(),
        input_png_pattern.to_string(),
    ];
    if let Some(audio) = master_audio_wav {
        args.push("-i".to_string());
        args.push(audio.to_string());
    }
    args.extend([
        "-c:v".to_string(),
        "libx264".to_string(),
        "-crf".to_string(),
        crf.to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        "-color_primaries".to_string(),
        "bt709".to_string(),
        "-color_trc".to_string(),
        "bt709".to_string(),
        "-colorspace".to_string(),
        "bt709".to_string(),
        "-movflags".to_string(),
        "+faststart".to_string(),
    ]);
    if master_audio_wav.is_some() {
        args.extend([
            "-c:a".to_string(),
            "aac".to_string(),
            "-b:a".to_string(),
            "192k".to_string(),
            "-shortest".to_string(),
        ]);
    }
    args.push(output_mp4.to_string());
    FfmpegPipeCommand {
        program: "ffmpeg".to_string(),
        args,
    }
}
