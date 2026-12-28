//! V12 smooth God-speech ducking, gap-merging, explicit BGM dip window resolution,
//! and BGM plan mix/dip parsing helpers.

use crate::v4_bgm_ops::{compute_god_bgm_mute_windows_with_root, is_god_speaker, BgmPlanFile};
use crate::v4_workflow::line_audio_duration_frames;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use vcue_audio::BgmMuteWindow;
use vcue_model::{BgmDip, BgmMixConfig, ComputedShotSpan, ProjectV4, ShotAnchor};

fn default_dip_fade_down_ms() -> u32 {
    1200
}

fn default_dip_fade_up_ms() -> u32 {
    2000
}

#[derive(Deserialize)]
struct FlexibleShotAnchor {
    #[serde(alias = "shot")]
    shot_id: String,
    #[serde(default, alias = "frame")]
    offset_frames: i64,
}

fn deserialize_flexible_shot_anchor<'de, D>(deserializer: D) -> Result<ShotAnchor, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = FlexibleShotAnchor::deserialize(deserializer)?;
    Ok(ShotAnchor {
        shot_id: raw.shot_id,
        offset_frames: raw.offset_frames.max(0) as u32,
    })
}

/// Input descriptor for an explicit BGM dip in a BGM plan JSON.
///
/// Accepts both VCUE canonical field names (`start`/`end`/`shot_id`/`offset_frames`/`reason`)
/// and director cue-plan aliases (`from`/`to`/`shot`/`frame`/`why_ko`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BgmDipInput {
    #[serde(default)]
    pub id: String,
    #[serde(alias = "from", deserialize_with = "deserialize_flexible_shot_anchor")]
    pub start: ShotAnchor,
    #[serde(alias = "to", deserialize_with = "deserialize_flexible_shot_anchor")]
    pub end: ShotAnchor,
    pub db: f32,
    #[serde(default = "default_dip_fade_down_ms")]
    pub fade_down_ms: u32,
    #[serde(default = "default_dip_fade_up_ms")]
    pub fade_up_ms: u32,
    #[serde(default, alias = "why_ko", skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Validates and extracts optional `BgmMixConfig` and `Vec<BgmDip>` from a `BgmPlanFile`.
pub(crate) fn resolve_bgm_plan_mix_and_dips(
    project: &ProjectV4,
    spans: &[ComputedShotSpan],
    plan: &BgmPlanFile,
) -> Result<(Option<BgmMixConfig>, Option<Vec<BgmDip>>), String> {
    let BgmPlanFile::PlanObject {
        under_god_db,
        under_talk_db,
        god_fade_down_ms,
        god_fade_up_ms,
        min_gap_to_raise_ms,
        quiet_lift_max_db,
        dips,
        ..
    } = plan
    else {
        return Ok((None, None));
    };

    let has_mix = under_god_db.is_some()
        || under_talk_db.is_some()
        || god_fade_down_ms.is_some()
        || god_fade_up_ms.is_some()
        || min_gap_to_raise_ms.is_some()
        || quiet_lift_max_db.is_some();

    let resolved_mix = if has_mix {
        let mut cfg = BgmMixConfig::default();
        if let Some(v) = *under_god_db {
            if !v.is_finite() {
                return Err("bgm plan under_god_db must be finite".to_string());
            }
            cfg.under_god_db = Some(v);
        }
        if let Some(v) = *under_talk_db {
            if !v.is_finite() {
                return Err("bgm plan under_talk_db must be finite".to_string());
            }
            cfg.under_talk_db = v;
        }
        if let Some(v) = *god_fade_down_ms {
            cfg.god_fade_down_ms = v;
        }
        if let Some(v) = *god_fade_up_ms {
            cfg.god_fade_up_ms = v;
        }
        if let Some(v) = *min_gap_to_raise_ms {
            cfg.min_gap_to_raise_ms = v;
        }
        if let Some(v) = *quiet_lift_max_db {
            if !v.is_finite() || v < 0.0 {
                return Err("bgm plan quiet_lift_max_db must be finite and >= 0".to_string());
            }
            cfg.quiet_lift_max_db = v;
        }
        Some(cfg)
    } else {
        None
    };

    let resolved_dips = if !dips.is_empty() {
        let mut seen = BTreeSet::new();
        let mut out = Vec::with_capacity(dips.len());
        for (idx, dip) in dips.iter().enumerate() {
            let clean_id = dip.id.replace('\u{00B7}', " ").trim().to_string();
            let id = if clean_id.is_empty() {
                format!("dip_{:02}", idx + 1)
            } else {
                clean_id
            };
            if !seen.insert(id.clone()) {
                return Err(format!("duplicate bgm dip id '{id}'"));
            }
            if !dip.db.is_finite() {
                return Err(format!("bgm dip '{id}' db must be finite"));
            }
            let s_span = spans
                .iter()
                .find(|s| s.shot_id == dip.start.shot_id)
                .ok_or_else(|| {
                    format!(
                        "bgm dip '{id}' start references unknown shot '{}'",
                        dip.start.shot_id
                    )
                })?;
            let e_span = spans
                .iter()
                .find(|s| s.shot_id == dip.end.shot_id)
                .ok_or_else(|| {
                    format!(
                        "bgm dip '{id}' end references unknown shot '{}'",
                        dip.end.shot_id
                    )
                })?;
            if project.shot(&dip.start.shot_id).is_none()
                || project.shot(&dip.end.shot_id).is_none()
            {
                return Err(format!("bgm dip '{id}' references missing shot"));
            }
            let sf = s_span.start_frame.saturating_add(dip.start.offset_frames);
            let ef = e_span.start_frame.saturating_add(dip.end.offset_frames);
            if ef <= sf {
                return Err(format!(
                    "bgm dip '{id}' end frame ({ef}) must be > start frame ({sf})"
                ));
            }
            let reason = dip
                .reason
                .as_deref()
                .map(|r| r.replace('\u{00B7}', " ").trim().to_string())
                .filter(|r| !r.is_empty());
            out.push(BgmDip {
                id,
                start: dip.start.clone(),
                end: dip.end.clone(),
                db: dip.db,
                fade_down_ms: dip.fade_down_ms,
                fade_up_ms: dip.fade_up_ms,
                reason,
            });
        }
        Some(out)
    } else {
        None
    };

    Ok((resolved_mix, resolved_dips))
}

fn resolve_dip_window_for_exported_spans(
    project: &ProjectV4,
    dip: &BgmDip,
    exported_shot_spans: &[(String, u32, u32)],
) -> Option<(u32, u32)> {
    let start_entry = exported_shot_spans
        .iter()
        .find(|(sid, _, _)| sid == &dip.start.shot_id);
    let end_entry = exported_shot_spans
        .iter()
        .find(|(sid, _, _)| sid == &dip.end.shot_id);

    if let (Some((_, sb, se)), Some((_, eb, ee))) = (start_entry, end_entry) {
        let s_dur = se.saturating_sub(*sb);
        let e_dur = ee.saturating_sub(*eb);
        let sf = sb.saturating_add(dip.start.offset_frames.min(s_dur));
        let ef = eb.saturating_add(dip.end.offset_frames.min(e_dur));
        return (ef > sf).then_some((sf, ef));
    }

    // Fallback for per-Part export where one endpoint falls outside the exported subset.
    let (orig_s, orig_e) = project.resolve_bgm_dip_frames(dip)?;
    let all_orig = project.computed_shot_spans();
    let mut mapped_s: Option<u32> = None;
    let mut mapped_e: Option<u32> = None;
    for (sid, exp_s, exp_e) in exported_shot_spans {
        let Some(orig) = all_orig.iter().find(|o| &o.shot_id == sid) else {
            continue;
        };
        let ov_s = orig_s.max(orig.start_frame);
        let ov_e = orig_e.min(orig.end_frame);
        if ov_e <= ov_s {
            continue;
        }
        let exp_dur = exp_e.saturating_sub(*exp_s);
        let local_s = exp_s.saturating_add((ov_s - orig.start_frame).min(exp_dur));
        let local_e = exp_s.saturating_add((ov_e - orig.start_frame).min(exp_dur));
        mapped_s = Some(mapped_s.map_or(local_s, |cur| cur.min(local_s)));
        mapped_e = Some(mapped_e.map_or(local_e, |cur| cur.max(local_e)));
    }
    match (mapped_s, mapped_e) {
        (Some(sf), Some(ef)) if ef > sf => Some((sf, ef)),
        _ => None,
    }
}

/// Computes all BGM God-speech (smooth duck or legacy hard-mute) and explicit dip windows for
/// `exported_shot_spans`:
/// - When `project.chapter.bgm_mix` specifies `under_god_db: Some(db)`: collects God speech
///   word spans (using WAV duration when available, else shot/piece boundary), merges spans
///   closer than `min_gap_to_raise_ms`, and emits smoothstep ducking windows with quiet-lift.
/// - When `project.chapter.bgm_mix` is `None` or `under_god_db` is `None`: delegates to
///   `compute_god_bgm_mute_windows_with_root` (preserving 100% legacy hard-mute behavior).
/// - Always appends resolved `project.chapter.bgm_dips` windows.
pub fn compute_bgm_duck_and_dip_windows(
    root: Option<&Path>,
    project: &ProjectV4,
    exported_shot_spans: &[(String, u32, u32)],
    fps: u32,
) -> Vec<BgmMuteWindow> {
    let fps_f = fps.max(1) as f64;
    let frames_to_ms = |f: u32| -> u64 { ((f as f64) * 1000.0 / fps_f).round() as u64 };

    let mut windows = if let Some(cfg) = project
        .chapter
        .bgm_mix
        .as_ref()
        .filter(|c| c.under_god_db.is_some())
    {
        let under_god_db = cfg.under_god_db.unwrap();
        let piece_starts: Vec<u32> = project
            .chapter
            .bgm_regions
            .iter()
            .filter_map(|r| {
                let (_, s_base, s_end) = exported_shot_spans
                    .iter()
                    .find(|(sid, _, _)| sid == &r.start.shot_id)?;
                let dur = s_end.saturating_sub(*s_base);
                Some(s_base.saturating_add(r.start.offset_frames.min(dur)))
            })
            .collect();

        let mut raw_god_spans: Vec<(u64, u64)> = Vec::new();
        for (shot_id, raw_start, raw_end) in exported_shot_spans {
            let start_f = *raw_start;
            let end_f = (*raw_end).max(start_f);
            let shot_dur = end_f.saturating_sub(start_f);
            let Some(shot) = project.shot(shot_id) else {
                continue;
            };
            for lr in &shot.lines {
                let Some(line) = project.line(&lr.line_id) else {
                    continue;
                };
                if line.subtitle_only || !is_god_speaker(&line.speaker) {
                    continue;
                }
                let line_start_f = start_f
                    .saturating_add(lr.offset_frames.min(shot_dur))
                    .min(end_f);
                let line_end_f = root
                    .and_then(|r| line_audio_duration_frames(r, line, fps))
                    .map(|dur_f| line_start_f.saturating_add(dur_f).min(end_f))
                    .unwrap_or_else(|| {
                        piece_starts
                            .iter()
                            .copied()
                            .filter(|&ps| ps > line_start_f && ps < end_f)
                            .min()
                            .unwrap_or(end_f)
                    });
                let s_ms = frames_to_ms(line_start_f);
                let e_ms = frames_to_ms(line_end_f);
                if e_ms > s_ms {
                    raw_god_spans.push((s_ms, e_ms));
                }
            }
        }

        raw_god_spans.sort_unstable();
        let min_gap_ms = cfg.min_gap_to_raise_ms as u64;
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (a, b) in raw_god_spans {
            if let Some(last) = merged.last_mut() {
                if a.saturating_sub(last.1) < min_gap_ms {
                    last.1 = last.1.max(b);
                    continue;
                }
            }
            merged.push((a, b));
        }

        merged
            .into_iter()
            .map(|(start_ms, end_ms)| {
                BgmMuteWindow::duck(
                    start_ms,
                    end_ms,
                    cfg.god_fade_down_ms,
                    cfg.god_fade_up_ms,
                    under_god_db,
                    cfg.quiet_lift_max_db.max(0.0),
                )
            })
            .collect()
    } else {
        compute_god_bgm_mute_windows_with_root(root, project, exported_shot_spans, fps)
    };

    for dip in &project.chapter.bgm_dips {
        if let Some((sf, ef)) =
            resolve_dip_window_for_exported_spans(project, dip, exported_shot_spans)
        {
            let s_ms = frames_to_ms(sf);
            let e_ms = frames_to_ms(ef);
            if e_ms > s_ms {
                windows.push(BgmMuteWindow::duck(
                    s_ms,
                    e_ms,
                    dip.fade_down_ms,
                    dip.fade_up_ms,
                    dip.db,
                    0.0,
                ));
            }
        }
    }

    windows
}
