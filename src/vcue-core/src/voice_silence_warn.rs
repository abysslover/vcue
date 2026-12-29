//! Non-blocking lip-sync edge-silence warning for 20-step speaking shots (`voice` WAV).
//!
//! When a 20-step final film job supplies a non-silent `voice` WAV whose leading or trailing
//! silence below [`VOICE_EDGE_SILENCE_THRESHOLD_DB`] (-40 dB) exceeds
//! [`VOICE_EDGE_SILENCE_WARN_SECS`] (0.4 s), VCUE emits a warning in both human text and JSON
//! output without rejecting the job or changing the command exit code. Completely silent WAVs
//! (e.g. non-speaking shots that supply a silent voice track) are excluded.

use crate::v4_live_gpu::LiveGpuRenderMode;
use crate::v4_live_gpu_film::stored_rel_or_abs;
use crate::v4_pipeline_backends::resolve_workspace_path;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use vcue_audio::{
    measure_voice_edge_silence_file, VOICE_EDGE_SILENCE_THRESHOLD_DB, VOICE_EDGE_SILENCE_WARN_SECS,
};
use vcue_job::RenderBatchJob;

/// Structured warning emitted when a 20-step speaking shot's `voice` WAV has excessive leading or
/// trailing silence that can cause lip-sync drift.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoiceSilenceWarning {
    pub shot_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_out: Option<String>,
    pub voice_path: String,
    pub total_duration_sec: f64,
    pub leading_silence_sec: f64,
    pub trailing_silence_sec: f64,
    pub threshold_db: f64,
    pub max_edge_silence_sec: f64,
    pub message: String,
}

fn round_millis(sec: f64) -> f64 {
    (sec * 1000.0).round() / 1000.0
}

/// Inspect a 20-step job's `voice` WAV for excessive leading or trailing silence.
/// Returns `None` for non-20-step jobs, completely silent WAVs, WAVs within the edge-silence
/// threshold, or unreadable files (never fails or blocks job execution).
pub fn check_20step_voice_edge_silence(
    workspace_dir: &Path,
    shot_id: &str,
    job_out: Option<&str>,
    steps: u32,
    voice_abs: &Path,
) -> Option<VoiceSilenceWarning> {
    if steps != 20 {
        return None;
    }
    let measured = measure_voice_edge_silence_file(voice_abs, VOICE_EDGE_SILENCE_THRESHOLD_DB).ok()?;
    if measured.is_all_silent {
        return None;
    }
    if measured.leading_silence_sec <= VOICE_EDGE_SILENCE_WARN_SECS
        && measured.trailing_silence_sec <= VOICE_EDGE_SILENCE_WARN_SECS
    {
        return None;
    }

    let leading = round_millis(measured.leading_silence_sec);
    let trailing = round_millis(measured.trailing_silence_sec);
    let total = round_millis(measured.total_duration_sec);
    let voice_path = stored_rel_or_abs(workspace_dir, voice_abs);
    let message = format!(
        "warning: shot '{}' 20-step voice has long edge silence (leading={:.3}s, trailing={:.3}s, total={:.3}s, limit={:.2}s at {:.0} dB): {}",
        shot_id,
        leading,
        trailing,
        total,
        VOICE_EDGE_SILENCE_WARN_SECS,
        VOICE_EDGE_SILENCE_THRESHOLD_DB,
        voice_path
    );
    Some(VoiceSilenceWarning {
        shot_id: shot_id.to_string(),
        job_out: job_out.map(str::to_string),
        voice_path,
        total_duration_sec: total,
        leading_silence_sec: leading,
        trailing_silence_sec: trailing,
        threshold_db: VOICE_EDGE_SILENCE_THRESHOLD_DB,
        max_edge_silence_sec: VOICE_EDGE_SILENCE_WARN_SECS,
        message,
    })
}

/// Evaluate a single `live-gpu-shot` request for 20-step voice edge-silence warnings.
pub(crate) fn check_live_gpu_voice_silence_warnings(
    workspace_dir: &Path,
    shot_id: &str,
    steps: u32,
    mode: &LiveGpuRenderMode,
) -> Vec<VoiceSilenceWarning> {
    let LiveGpuRenderMode::FilmGraph(film) = mode else {
        return Vec::new();
    };
    let Some(ref voice_p) = film.voice_audio else {
        return Vec::new();
    };
    let abs = resolve_workspace_path(workspace_dir, &voice_p.to_string_lossy());
    check_20step_voice_edge_silence(workspace_dir, shot_id, None, steps, &abs)
        .into_iter()
        .collect()
}

fn batch_job_shot_label(job: &RenderBatchJob) -> String {
    if let Some(ref sid) = job.shot_id {
        let trimmed = sid.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    Path::new(&job.out)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&job.out)
        .to_string()
}

/// Collect deduplicated 20-step voice edge-silence warnings across a list of batch jobs.
pub(crate) fn collect_batch_voice_silence_warnings(
    workspace_dir: &Path,
    jobs: &[RenderBatchJob],
) -> Vec<VoiceSilenceWarning> {
    let mut warnings = Vec::new();
    let mut seen = BTreeSet::new();
    for job in jobs {
        if !job.make.eq_ignore_ascii_case("film") {
            continue;
        }
        let steps = job
            .args
            .get("steps")
            .and_then(|v| v.as_u64())
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        if steps != 20 {
            continue;
        }
        let Some(voice_str) = job
            .args
            .get("voice")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let voice_abs = resolve_workspace_path(workspace_dir, voice_str);
        let shot_label = batch_job_shot_label(job);
        let dedup_key = (job.out.clone(), shot_label.clone(), voice_abs.clone());
        if !seen.insert(dedup_key) {
            continue;
        }
        if let Some(w) = check_20step_voice_edge_silence(
            workspace_dir,
            &shot_label,
            Some(&job.out),
            steps,
            &voice_abs,
        ) {
            warnings.push(w);
        }
    }
    warnings
}

/// Collect deduplicated 20-step voice edge-silence warnings for jobs whose normalized output path
/// is present in `active_outs` (used by multi-machine batch scheduling).
pub(crate) fn collect_batch_voice_silence_warnings_for_outs(
    workspace_dir: &Path,
    jobs: &[RenderBatchJob],
    active_outs: &BTreeSet<std::path::PathBuf>,
) -> Vec<VoiceSilenceWarning> {
    let filtered: Vec<RenderBatchJob> = jobs
        .iter()
        .filter(|j| {
            let norm = crate::still_image_correction::normalize_lexical_path(
                &resolve_workspace_path(workspace_dir, &j.out),
            );
            active_outs.contains(&norm)
        })
        .cloned()
        .collect();
    collect_batch_voice_silence_warnings(workspace_dir, &filtered)
}

/// Append each voice edge-silence warning line onto CLI human output text.
pub(crate) fn append_voice_silence_warnings_human(
    human: &mut String,
    warnings: &[VoiceSilenceWarning],
) {
    for w in warnings {
        human.push('\n');
        human.push_str(&w.message);
    }
}

/// Emit each voice edge-silence warning line once to stderr before GPU job submission so the
/// operator can abort long 20-step renders early without polluting stdout JSON.
///
/// Best-effort: ignores write errors (such as `/dev/full` ENOSPC or broken pipe EPIPE) and
/// temporarily ignores `SIGPIPE` on Unix only for the duration of this stderr write (restoring
/// the previous disposition immediately via RAII), so an unwritable stderr never aborts a render.
pub(crate) fn emit_voice_silence_warnings_stderr(warnings: &[VoiceSilenceWarning]) {
    if warnings.is_empty() {
        return;
    }
    write_lines_stderr_best_effort(warnings.iter().map(|w| w.message.as_str()));
}

#[cfg(unix)]
fn write_lines_stderr_best_effort<'a>(lines: impl IntoIterator<Item = &'a str>) {
    use std::io::Write;
    use std::sync::Mutex;

    const SIGPIPE: i32 = 13;
    const SIG_IGN: usize = 1;
    const SIG_ERR: usize = usize::MAX;
    extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    struct RestoreSigpipe(usize);
    impl Drop for RestoreSigpipe {
        fn drop(&mut self) {
            if self.0 != SIG_ERR {
                unsafe {
                    signal(SIGPIPE, self.0);
                }
            }
        }
    }

    static SIGPIPE_LOCK: Mutex<()> = Mutex::new(());
    let _sig_guard = SIGPIPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prev = unsafe { signal(SIGPIPE, SIG_IGN) };
    let _restore = RestoreSigpipe(prev);

    let mut err = std::io::stderr().lock();
    for line in lines {
        if writeln!(err, "{line}").is_err() {
            break;
        }
    }
    let _ = err.flush();
}

#[cfg(not(unix))]
fn write_lines_stderr_best_effort<'a>(lines: impl IntoIterator<Item = &'a str>) {
    use std::io::Write;
    let mut err = std::io::stderr().lock();
    for line in lines {
        if writeln!(err, "{line}").is_err() {
            break;
        }
    }
    let _ = err.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use vcue_audio::{write_wav_pcm16, WavAudio};

    fn write_test_wav(tag: &str, lead_s: f64, speech_s: f64, trail_s: f64, amp: f32) -> std::path::PathBuf {
        static N: AtomicUsize = AtomicUsize::new(1);
        let sr = 16_000u32;
        let n_lead = (lead_s * sr as f64).round() as usize;
        let n_speech = (speech_s * sr as f64).round() as usize;
        let n_trail = (trail_s * sr as f64).round() as usize;
        let mut samples = vec![0.0_f32; n_lead + n_speech + n_trail];
        for i in 0..n_speech {
            let t = i as f32 / sr as f32;
            samples[n_lead + i] = (2.0 * PI * 220.0 * t).sin() * amp;
        }
        let path = std::env::temp_dir().join(format!(
            "vcue_voice_warn_{tag}_{}_{}.wav",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        write_wav_pcm16(
            &path,
            &WavAudio {
                sample_rate: sr,
                channels: 1,
                samples,
            },
        )
        .expect("write test wav");
        path
    }

    #[test]
    fn detects_a402a_like_long_silence_and_skips_short_or_all_silent_or_non_20step() {
        let tmp = std::env::temp_dir();

        // Mismatched a4.02a-like: 1.22s lead + 1.458s speech + 1.78s trail = 4.458s
        let long_wav = write_test_wav("long", 1.22, 1.458, 1.78, 0.35);
        let warn = check_20step_voice_edge_silence(&tmp, "a4.02a", None, 20, &long_wav)
            .expect("must warn on long leading+trailing silence");
        assert_eq!(warn.shot_id, "a4.02a");
        assert!((warn.leading_silence_sec - 1.22).abs() <= 0.02);
        assert!((warn.trailing_silence_sec - 1.78).abs() <= 0.02);
        assert!(warn.message.contains("a4.02a"));
        assert!(warn.message.contains(&format!("leading={:.3}s", warn.leading_silence_sec)));
        assert!(warn.message.contains(&format!("trailing={:.3}s", warn.trailing_silence_sec)));

        // Non-20-step must NOT warn even on the same long-silence WAV
        assert!(check_20step_voice_edge_silence(&tmp, "a4.02a", None, 8, &long_wav).is_none());
        assert!(check_20step_voice_edge_silence(&tmp, "a4.02a", None, 4, &long_wav).is_none());

        // Matched a-part-like: 0.09s lead + 1.46s speech + 0.03s trail = 1.58s
        let short_wav = write_test_wav("short", 0.09, 1.46, 0.03, 0.35);
        assert!(check_20step_voice_edge_silence(&tmp, "a4.02a", None, 20, &short_wav).is_none());

        // All-silent a5.07b-like (pure silence & -60 dB floor) must NOT warn
        let silent_wav = write_test_wav("silent", 3.0, 0.0, 0.0, 0.0);
        assert!(check_20step_voice_edge_silence(&tmp, "a5.07b", None, 20, &silent_wav).is_none());
        let quiet_wav = write_test_wav("quiet", 1.0, 1.0, 1.0, 0.001); // -60 dBFS
        assert!(check_20step_voice_edge_silence(&tmp, "a5.07b", None, 20, &quiet_wav).is_none());

        // Leading-only long silence (> 0.4s) warns
        let lead_wav = write_test_wav("lead", 0.65, 1.0, 0.05, 0.35);
        let lw = check_20step_voice_edge_silence(&tmp, "sh_lead", None, 20, &lead_wav)
            .expect("leading-only >0.4s must warn");
        assert!(lw.leading_silence_sec > VOICE_EDGE_SILENCE_WARN_SECS);
        assert!(lw.trailing_silence_sec <= 0.1);

        // Trailing-only long silence (> 0.4s) warns
        let trail_wav = write_test_wav("trail", 0.05, 1.0, 0.55, 0.35);
        let tw = check_20step_voice_edge_silence(&tmp, "sh_trail", None, 20, &trail_wav)
            .expect("trailing-only >0.4s must warn");
        assert!(tw.leading_silence_sec <= 0.1);
        assert!(tw.trailing_silence_sec > VOICE_EDGE_SILENCE_WARN_SECS);

        // Missing or corrupt WAV returns None without error/panic
        let bad_wav = tmp.join(format!("vcue_voice_warn_bad_{}.wav", std::process::id()));
        std::fs::write(&bad_wav, b"not a wav file").unwrap();
        assert!(check_20step_voice_edge_silence(&tmp, "sh_bad", None, 20, &bad_wav).is_none());
        assert!(check_20step_voice_edge_silence(&tmp, "sh_missing", None, 20, &tmp.join("does_not_exist_999.wav")).is_none());

        for p in [long_wav, short_wav, silent_wav, quiet_wav, lead_wav, trail_wav, bad_wav] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[cfg(unix)]
    #[test]
    fn emit_stderr_restores_sigpipe_disposition() {
        const SIGPIPE: i32 = 13;
        const SIG_DFL: usize = 0;
        extern "C" {
            fn signal(sig: i32, handler: usize) -> usize;
        }
        // Snapshot current disposition, set to SIG_DFL temporarily if needed, verify restoration
        let orig = unsafe { signal(SIGPIPE, SIG_DFL) };
        let w = VoiceSilenceWarning {
            shot_id: "sh_sig".to_string(),
            job_out: None,
            voice_path: "voice.wav".to_string(),
            total_duration_sec: 2.0,
            leading_silence_sec: 0.8,
            trailing_silence_sec: 0.1,
            threshold_db: VOICE_EDGE_SILENCE_THRESHOLD_DB,
            max_edge_silence_sec: VOICE_EDGE_SILENCE_WARN_SECS,
            message: "warning: shot 'sh_sig' sigpipe restore unit check".to_string(),
        };
        emit_voice_silence_warnings_stderr(&[w]);
        let after = unsafe { signal(SIGPIPE, orig) };
        assert_eq!(
            after, SIG_DFL,
            "emit_voice_silence_warnings_stderr must restore prior SIGPIPE handler"
        );
    }
}
