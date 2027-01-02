//! Helper functions for strict CLI workspace validation, audio inspection, and splice coordinates.

use crate::commands::{CommandOutcome, DispatchOptions};
use crate::import_director::{import_director_episode, validate_episode_id};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use vcue_audio::{
    apply_silence_lip_gating, build_bgm_ducking_plan, intervals_from_audio_cue, read_wav_file,
    DuckingConfig, LipGateConfig, TimeInterval, WavAudio,
};
use vcue_model::{
    load_json, CanonicalAngle, ColorSpace, ComputeClusterConfig, LatentGrid, MicroSegment,
    SegmentStatus, Timeline, SCHEMA_CLUSTER, SCHEMA_TIMELINE,
};

pub const AUDIO_SILENCE_FLOOR_SCOPE: &str = "WAV amplitude only, not visual mouth ROI";
pub const AUDIO_SELF_TEST_LABEL: &str =
    "audio_silence_floor (synthetic self-test; WAV amplitude only, not visual mouth ROI)";

/// Return true if JSON argument `key` is explicitly `true`.
pub fn is_flag_true(args: &Value, key: &str) -> bool {
    args.get(key) == Some(&json!(true))
}

/// Strictly parses a boolean CLI flag (e.g. `--discard-active`, `--confirm-single-click`,
/// `--film-builder`). Absent -> `Ok(false)`; bare flag or JSON bool -> `Ok(b)`; explicit
/// `"true"`/`"false"` -> `Ok(true/false)`; any other value (such as `--discard-active gpu1`
/// or `--discard-active 1`) -> `Err(...)` so callers reject it with exit 2 instead of falling
/// through silently.
pub(crate) fn parse_bool_flag(args: &Value, key: &str, flag: &str) -> Result<bool, String> {
    let Some(val) = args.get(key) else {
        return Ok(false);
    };
    match val {
        Value::Bool(b) => Ok(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(format!(
                "flag {flag} expects no value or boolean true/false; got '{s}'"
            )),
        },
        other => Err(format!(
            "flag {flag} expects no value or boolean true/false; got '{other}'"
        )),
    }
}

/// Parse an optional non-negative frame integer argument from CLI JSON args.
pub fn parse_frame_arg(args: &Value, key: &str) -> Result<Option<u32>, String> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(n) = val.as_u64() else {
        return Err(format!(
            "invalid argument '--{}': expected non-negative integer frame",
            key.replace('_', "-")
        ));
    };
    let frame = u32::try_from(n).map_err(|_| {
        format!(
            "invalid argument '--{}': frame {n} exceeds u32 range",
            key.replace('_', "-")
        )
    })?;
    Ok(Some(frame))
}

/// Resolve a user-supplied file path: absolute or existing relative paths are used directly;
/// otherwise relative paths are resolved against `root`.
pub fn resolve_input_path(root: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() || p.is_file() {
        p.to_path_buf()
    } else {
        root.join(p)
    }
}

/// Resolved segment-local and timeline-absolute defect frame spans for `vcue splice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpliceSpanResolution {
    pub local_start: u32,
    pub local_end: u32,
    pub abs_start: u32,
    pub abs_end: u32,
}

/// Resolve defect frame coordinates into validated segment-local `[local_start..local_end]`
/// and corresponding timeline-absolute `[abs_start..abs_end]` spans.
///
/// - `--defect-start` / `--defect-end` are timeline-absolute frames and must lie within
///   `[seg.start_frame, seg.start_frame + seg.duration_frames]`.
/// - `--local-start` / `--local-end` are direct segment-local frames within `[0, seg.duration_frames]`.
/// - When neither pair is supplied, a safe default span strictly inside `[0, seg.duration_frames]` is chosen.
pub fn resolve_splice_span(
    seg: &MicroSegment,
    args: &Value,
) -> Result<SpliceSpanResolution, String> {
    if seg.duration_frames == 0 {
        return Err(format!("segment '{}' has duration_frames == 0", seg.id));
    }

    let defect_start = parse_frame_arg(args, "defect_start")?;
    let defect_end = parse_frame_arg(args, "defect_end")?;
    let local_start_arg = parse_frame_arg(args, "local_start")?;
    let local_end_arg = parse_frame_arg(args, "local_end")?;

    let has_abs = defect_start.is_some() || defect_end.is_some();
    let has_local = local_start_arg.is_some() || local_end_arg.is_some();
    if has_abs && has_local {
        return Err(
            "cannot mix timeline-absolute (--defect-start/--defect-end) and segment-local (--local-start/--local-end) coordinates"
                .to_string(),
        );
    }

    let seg_abs_start = seg.start_frame;
    let seg_abs_end = seg.start_frame.saturating_add(seg.duration_frames);

    let (local_start, local_end) = if has_abs {
        let (abs_s, abs_e) = match (defect_start, defect_end) {
            (Some(s), Some(e)) => {
                if s < seg_abs_start || s > seg_abs_end || e < seg_abs_start || e > seg_abs_end {
                    return Err(format!(
                        "timeline-absolute defect range [{s}..{e}] is outside segment '{}' bounds [{seg_abs_start}..{seg_abs_end}]",
                        seg.id
                    ));
                }
                if e <= s {
                    return Err(format!(
                        "defect_end ({e}) must be greater than defect_start ({s})"
                    ));
                }
                (s, e)
            }
            (Some(s), None) => {
                if s < seg_abs_start || s >= seg_abs_end {
                    return Err(format!(
                        "timeline-absolute defect_start ({s}) is outside segment '{}' bounds [{seg_abs_start}..{seg_abs_end}]",
                        seg.id
                    ));
                }
                (s, s.saturating_add(18).min(seg_abs_end))
            }
            (None, Some(e)) => {
                if e <= seg_abs_start || e > seg_abs_end {
                    return Err(format!(
                        "timeline-absolute defect_end ({e}) is outside segment '{}' bounds [{seg_abs_start}..{seg_abs_end}]",
                        seg.id
                    ));
                }
                (e.saturating_sub(18).max(seg_abs_start), e)
            }
            (None, None) => unreachable!(),
        };
        (abs_s - seg_abs_start, abs_e - seg_abs_start)
    } else if has_local {
        match (local_start_arg, local_end_arg) {
            (Some(s), Some(e)) => {
                if s > seg.duration_frames || e > seg.duration_frames {
                    return Err(format!(
                        "segment-local range [{s}..{e}] exceeds segment '{}' bounds [0..{}]",
                        seg.id, seg.duration_frames
                    ));
                }
                if e <= s {
                    return Err(format!(
                        "local_end ({e}) must be greater than local_start ({s})"
                    ));
                }
                (s, e)
            }
            (Some(s), None) => {
                if s >= seg.duration_frames {
                    return Err(format!(
                        "segment-local local_start ({s}) exceeds segment '{}' bounds [0..{}]",
                        seg.id, seg.duration_frames
                    ));
                }
                (s, s.saturating_add(18).min(seg.duration_frames))
            }
            (None, Some(e)) => {
                if e == 0 || e > seg.duration_frames {
                    return Err(format!(
                        "segment-local local_end ({e}) is outside segment '{}' bounds [1..{}]",
                        seg.id, seg.duration_frames
                    ));
                }
                (e.saturating_sub(18), e)
            }
            (None, None) => unreachable!(),
        }
    } else {
        let ls = (seg.duration_frames / 4).min(seg.duration_frames.saturating_sub(4));
        let le = (ls + 18).min(seg.duration_frames).max(ls + 1);
        (ls, le)
    };

    Ok(SpliceSpanResolution {
        local_start,
        local_end,
        abs_start: seg_abs_start.saturating_add(local_start),
        abs_end: seg_abs_start.saturating_add(local_end),
    })
}

/// Analyze a real WAV file on disk and report honest `audio_silence_floor` metrics.
pub fn run_audio_wav(wav_path: &Path, opts: &DispatchOptions) -> CommandOutcome {
    let wav = match read_wav_file(wav_path) {
        Ok(w) => w,
        Err(e) => {
            return CommandOutcome::err(
                "audio",
                1,
                opts.dry_run,
                format!("failed to read WAV '{}': {e}", wav_path.display()),
            );
        }
    };
    let cfg = LipGateConfig::default();
    let gated = match apply_silence_lip_gating(&wav, &[], &cfg) {
        Ok(r) => r,
        Err(e) => return CommandOutcome::err("audio", 1, opts.dry_run, e.to_string()),
    };
    let wav_display = wav_path.display().to_string();
    let duck = match build_bgm_ducking_plan(
        "bgm.wav",
        &wav_display,
        "mix.wav",
        &DuckingConfig::default(),
        &[],
    ) {
        Ok(d) => d,
        Err(e) => return CommandOutcome::err("audio", 1, opts.dry_run, e.to_string()),
    };

    let data = json!({
        "status": "ok",
        "mode": "wav_file",
        "metric": "audio_silence_floor",
        "scope": AUDIO_SILENCE_FLOOR_SCOPE,
        "wav_path": wav_display,
        "sample_rate": wav.sample_rate,
        "channels": wav.channels,
        "frame_count": wav.frame_count(),
        "duration_sec": wav.duration_sec(),
        "audio_silence_floor": {
            "silence_peak_abs": gated.silence_peak_abs,
            "silence_nonzero_ratio": gated.silence_chatter_ratio,
            "clamped_frames": gated.clamped_frames,
            "active_intervals": gated.active_intervals.len(),
            "silence_intervals": gated.silence_intervals.len(),
            "fade_out_ms": cfg.fade_out_ms,
        },
        "bgm_ducking_filter": duck.filter_complex,
    });
    let human = format!(
        "audio ({}): audio_silence_floor peak={:.6}, nonzero_ratio={:.4}% (fade {}ms; {}) | sidechain ducking ready",
        wav_path.display(),
        gated.silence_peak_abs,
        gated.silence_chatter_ratio * 100.0,
        cfg.fade_out_ms,
        AUDIO_SILENCE_FLOOR_SCOPE,
    );
    CommandOutcome::ok("audio", opts.dry_run, data, human)
}

/// Run the explicitly requested synthetic self-test probe (`--self-test` or `--demo`).
pub fn run_audio_self_test(opts: &DispatchOptions) -> CommandOutcome {
    let sr = 16_000u32;
    let total = sr as usize * 2;
    let samples: Vec<f32> = (0..total)
        .map(|i| 0.25 * ((i as f32) * 0.08).sin())
        .collect();
    let wav = WavAudio {
        sample_rate: sr,
        channels: 1,
        samples,
    };
    let speech = vec![TimeInterval {
        start_sec: 0.4,
        end_sec: 1.4,
        label: Some("synthetic_probe".into()),
    }];
    let cfg = LipGateConfig::default();
    let gated = match apply_silence_lip_gating(&wav, &speech, &cfg) {
        Ok(r) => r,
        Err(e) => return CommandOutcome::err("audio", 1, opts.dry_run, e.to_string()),
    };
    let duck = match build_bgm_ducking_plan(
        "bgm.wav",
        "voice.wav",
        "mix.wav",
        &DuckingConfig::default(),
        &[],
    ) {
        Ok(d) => d,
        Err(e) => return CommandOutcome::err("audio", 1, opts.dry_run, e.to_string()),
    };

    let data = json!({
        "status": "ok",
        "mode": "synthetic_self_test",
        "synthetic": true,
        "metric": "audio_silence_floor",
        "label": AUDIO_SELF_TEST_LABEL,
        "scope": AUDIO_SILENCE_FLOOR_SCOPE,
        "audio_silence_floor": {
            "silence_peak_abs": gated.silence_peak_abs,
            "silence_nonzero_ratio": gated.silence_chatter_ratio,
            "clamped_frames": gated.clamped_frames,
            "fade_out_ms": cfg.fade_out_ms,
        },
        "bgm_ducking_filter": duck.filter_complex,
    });
    let human = format!(
        "audio: {} | peak={:.6}, nonzero_ratio={:.4}% (fade {}ms) | sidechain ducking ready",
        AUDIO_SELF_TEST_LABEL,
        gated.silence_peak_abs,
        gated.silence_chatter_ratio * 100.0,
        cfg.fade_out_ms,
    );
    CommandOutcome::ok("audio", opts.dry_run, data, human)
}

/// Verify real WAV files referenced by `<root>/vcue_timeline.json` `audio_cues`.
pub fn run_audio_from_timeline(root: &Path, opts: &DispatchOptions) -> CommandOutcome {
    let tl_path = root.join("vcue_timeline.json");
    let tl = match load_json::<Timeline>(&tl_path) {
        Ok(t) => t,
        Err(e) => {
            return CommandOutcome::err(
                "audio",
                1,
                opts.dry_run,
                format!(
                    "failed to load {}: {e} (pass --wav <path> or --self-test)",
                    tl_path.display()
                ),
            );
        }
    };

    let wav_cues: Vec<(&vcue_model::AudioCue, &str)> = tl
        .audio_cues
        .iter()
        .filter_map(|cue| {
            cue.wav_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|p| (cue, p))
        })
        .collect();

    if wav_cues.is_empty() {
        return CommandOutcome::err(
            "audio",
            1,
            opts.dry_run,
            format!(
                "timeline '{}' has no audio_cues with wav_path (pass --wav <path> or --self-test)",
                tl.id
            ),
        );
    }

    let cfg = LipGateConfig::default();
    let mut cue_reports = Vec::with_capacity(wav_cues.len());
    let mut max_peak = 0.0_f32;
    let mut max_ratio = 0.0_f64;

    for (cue, raw_wav) in &wav_cues {
        let wav_path = resolve_input_path(root, raw_wav);
        let wav = match read_wav_file(&wav_path) {
            Ok(w) => w,
            Err(e) => {
                return CommandOutcome::err(
                    "audio",
                    1,
                    opts.dry_run,
                    format!(
                        "audio cue '{}' missing or invalid WAV '{}': {e}",
                        cue.id,
                        wav_path.display()
                    ),
                );
            }
        };
        let spans = intervals_from_audio_cue(cue);
        let gated = match apply_silence_lip_gating(&wav, &spans, &cfg) {
            Ok(r) => r,
            Err(e) => {
                return CommandOutcome::err(
                    "audio",
                    1,
                    opts.dry_run,
                    format!("audio cue '{}' gating error: {e}", cue.id),
                );
            }
        };
        if gated.silence_peak_abs > max_peak {
            max_peak = gated.silence_peak_abs;
        }
        if gated.silence_chatter_ratio > max_ratio {
            max_ratio = gated.silence_chatter_ratio;
        }
        cue_reports.push(json!({
            "cue_id": cue.id,
            "wav_path": wav_path.display().to_string(),
            "sample_rate": wav.sample_rate,
            "channels": wav.channels,
            "duration_sec": wav.duration_sec(),
            "silence_peak_abs": gated.silence_peak_abs,
            "silence_nonzero_ratio": gated.silence_chatter_ratio,
            "clamped_frames": gated.clamped_frames,
        }));
    }

    let data = json!({
        "status": "ok",
        "mode": "timeline_cues",
        "metric": "audio_silence_floor",
        "scope": AUDIO_SILENCE_FLOOR_SCOPE,
        "timeline_id": tl.id,
        "cues_verified": cue_reports.len(),
        "audio_silence_floor": {
            "max_silence_peak_abs": max_peak,
            "max_silence_nonzero_ratio": max_ratio,
            "fade_out_ms": cfg.fade_out_ms,
        },
        "cues": cue_reports,
    });
    let human = format!(
        "audio ({} cue(s) in {}): audio_silence_floor max_peak={:.6}, max_nonzero_ratio={:.4}% (fade {}ms; {})",
        wav_cues.len(),
        tl.id,
        max_peak,
        max_ratio * 100.0,
        cfg.fade_out_ms,
        AUDIO_SILENCE_FLOOR_SCOPE,
    );
    CommandOutcome::ok("audio", opts.dry_run, data, human)
}

pub fn sample_timeline() -> Timeline {
    Timeline {
        schema: SCHEMA_TIMELINE.into(),
        id: "tl_sample".into(),
        fps: 24,
        width: 1344,
        height: 768,
        color_space: ColorSpace::Bt709,
        audio_cues: vec![],
        segments: vec![MicroSegment {
            id: "seg_01".into(),
            scene_id: "sc_01".into(),
            shot_id: "sh_01".into(),
            order: 0,
            start_frame: 0,
            duration_frames: 90,
            render_frames: 107,
            head_trim_frames: 9,
            grid: LatentGrid::H3,
            audio_cue_ids: vec![],
            character_ids: vec![],
            active_views: vec![CanonicalAngle::Front0],
            color_space: ColorSpace::Bt709,
            png_ledger_dir: Some("ledger/seg_01".into()),
            png_ledger: vec![],
            must_review: false,
            status: SegmentStatus::Planned,
            repairs: vec![],
        }],
        bgm_cue_id: None,
    }
}

pub fn default_cluster() -> ComputeClusterConfig {
    let raw = json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": "local_a6000",
        "nodes": [
            {
                "id": "local_a6000",
                "host": "127.0.0.1",
                "via": "direct",
                "allow": false,
                "why_not": "Default disabled until authorized",
                "gpus": [
                    {"index": 0, "name": "RTX A6000", "vram_gb": 48, "role": "general", "allow": false, "port": 18191}
                ]
            },
            {
                "id": "reserved-llm",
                "host": "reserved-llm.local",
                "via": "ssh_tunnel",
                "allow": true,
                "gpus": [
                    {"index": 0, "name": "RTX 3090", "vram_gb": 24, "role": "audio_lipsync", "allow": true, "port": 18200},
                    {"index": 1, "name": "RTX 3090", "vram_gb": 24, "role": "video_segment", "allow": true, "port": 18201},
                    {"index": 7, "name": "RTX 3090", "vram_gb": 24, "role": "reserved_llm", "allow": false, "port": null}
                ]
            }
        ],
        "never_gpus": ["reserved-llm:gpu7"]
    });
    serde_json::from_value(raw).expect("valid default ComputeClusterConfig")
}

/// Flags explicitly permitted to appear multiple times on the CLI (accumulated into a JSON array).
const REPEATABLE_CLI_FLAGS: &[&str] = &["ref", "set_ref", "image", "spec", "jobs"];

/// Command-aware CLI flag parser that allows a leading positional `<workspace>` directory for
/// `add-set-ref` (in addition to `--root <dir>`) while preserving strict flag checks everywhere.
pub(crate) fn parse_cli_flags_for_command(
    cmd_id: &str,
    raw_flags: &[String],
) -> Result<(DispatchOptions, Value), String> {
    let mut opts = DispatchOptions::default();
    let mut kv: std::collections::BTreeMap<String, Value> = std::collections::BTreeMap::new();
    let mut i = 0usize;
    let mut positional_root = false;
    if cmd_id == "add-set-ref" {
        if let Some(first) = raw_flags.first() {
            if !first.starts_with('-') {
                opts.root = Some(PathBuf::from(first));
                positional_root = true;
                i = 1;
            }
        }
    }
    while i < raw_flags.len() {
        let tok = raw_flags[i].as_str();
        match tok {
            "--json" => opts.json = true,
            "--dry-run" => opts.dry_run = true,
            "--root" => {
                if positional_root {
                    return Err(
                        "cannot specify both positional <workspace> and '--root <dir>'".to_string(),
                    );
                }
                if opts.root.is_some() {
                    return Err("duplicate flag '--root' is not allowed".to_string());
                }
                if i + 1 >= raw_flags.len() || raw_flags[i + 1].starts_with("--") {
                    return Err("flag '--root' requires a directory path".to_string());
                }
                opts.root = Some(PathBuf::from(&raw_flags[i + 1]));
                i += 1;
            }
            flag if flag.starts_with("--") => {
                let key = flag.trim_start_matches("--").replace('-', "_");
                let repeatable = REPEATABLE_CLI_FLAGS.contains(&key.as_str());
                if kv.contains_key(&key) && !repeatable {
                    return Err(format!("duplicate flag '{flag}' is not allowed"));
                }
                let parsed = if i + 1 < raw_flags.len() && !raw_flags[i + 1].starts_with("--") {
                    let v = &raw_flags[i + 1];
                    i += 1;
                    if let Ok(n) = v.parse::<u64>() {
                        json!(n)
                    } else if let Ok(f) = v.parse::<f64>() {
                        json!(f)
                    } else {
                        json!(v)
                    }
                } else {
                    json!(true)
                };
                if repeatable {
                    match kv.get_mut(&key) {
                        Some(Value::Array(arr)) => arr.push(parsed),
                        Some(prev) => {
                            let old = prev.take();
                            *prev = Value::Array(vec![old, parsed]);
                        }
                        None => {
                            kv.insert(key, parsed);
                        }
                    }
                } else {
                    kv.insert(key, parsed);
                }
            }
            other => {
                return Err(format!(
                    "unexpected argument '{other}' (flags must start with '--'; repeat repeatable flags such as --jobs/--ref/--image/--spec for multiple values)"
                ));
            }
        }
        i += 1;
    }
    Ok((opts, Value::Object(kv.into_iter().collect())))
}

pub(crate) fn cmd_import_director(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let source = args.get("source").and_then(|v| v.as_str());
    let episode = args.get("episode").and_then(|v| v.as_str());
    let out_dir = args
        .get("out")
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
        .unwrap_or_else(|| root.to_path_buf());

    if opts.dry_run {
        if let Some(ep) = episode {
            if let Err(e) = validate_episode_id(ep) {
                return CommandOutcome::err("import-director", 1, true, e);
            }
        }
        let data = json!({
            "status": "dry_run",
            "source": source,
            "episode": episode,
            "out_dir": out_dir.display().to_string(),
        });
        let human = format!(
            "import-director (dry-run): source={} episode={} out={}",
            source.unwrap_or("<unset>"),
            episode.unwrap_or("<unset>"),
            out_dir.display()
        );
        return CommandOutcome::ok("import-director", true, data, human);
    }

    let Some(source_str) = source else {
        return CommandOutcome::err(
            "import-director",
            2,
            false,
            "missing required flag --source <03_director_dir>",
        );
    };
    let Some(episode_id) = episode else {
        return CommandOutcome::err(
            "import-director",
            2,
            false,
            "missing required flag --episode <episode_id>",
        );
    };

    match import_director_episode(Path::new(source_str), episode_id, &out_dir) {
        Ok(report) => {
            let human = format!(
                "import-director ({}): {} chars, {} places, {} props, {} voices, {} bgm | {} segs ({}f, {} must_review), {} cues | gpu7_forbidden={}",
                report.episode_id,
                report.characters_count,
                report.places_count,
                report.props_count,
                report.voices_count,
                report.bgm_cues_count,
                report.segments_count,
                report.total_frames,
                report.must_review_count,
                report.audio_cues_count,
                report.reserved_gpu_forbidden
            );
            CommandOutcome::ok(
                "import-director",
                false,
                json!({"status": "ok", "report": report}),
                human,
            )
        }
        Err(e) => CommandOutcome::err("import-director", 1, false, e),
    }
}
