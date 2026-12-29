//! Tab 5 (`5. Export`): chapter-order shot approval/stale checklist, audio/BGM summary,
//! DraftPreview & FinalMaster export controls, and ComfyUI dry-run queue (`allow_live_gpu=false`).

use crate::paint::paint_panel;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{color_from_argb, rect, rect_border},
    timeline_paint::format_frame_tc,
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_FAIL, STATUS_LOCKED, STATUS_LOOK,
    STATUS_PASS, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::{ShotTierStatus, StaleStatus};

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_export_tab(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) {
    let i18n = &state.i18n;
    let gap = 12.0;
    let total_w = bounds[2] - bounds[0];
    let left_w = (total_w * 0.58).clamp(420.0, 760.0);
    let left: Rect = [bounds[0], bounds[1], bounds[0] + left_w, bounds[3]];
    let right: Rect = [left[2] + gap, bounds[1], bounds[2], bounds[3]];

    paint_panel(buf, width, height, left);
    paint_panel(buf, width, height, right);

    let impact = &state.change_impact;
    let spans = state.project.computed_shot_spans();
    let fps = state.project.chapter.fps.max(1);

    let sh_s = spans.len().to_string();
    let tf_s = state.project.total_frames().to_string();
    let tc_s = format_frame_tc(state.project.total_frames(), fps);
    let hdr_title = i18n.tf(
        "export.title",
        &[("shots", &sh_s), ("frames", &tf_s), ("tc", &tc_s)],
    );
    controls.text_styled(
        fs, swash, buf, width, height, left[0] + 14.0, left[1] + 10.0,
        (left[2] - 12.0) as i32, &hdr_title, true, 100, color_from_argb(TEXT_PRIMARY),
    );

    let mut y = left[1] + 42.0;
    if spans.is_empty() {
        controls.text_styled(
            fs, swash, buf, width, height, left[0] + 14.0, y,
            (left[2] - 14.0) as i32, i18n.t("export.empty"),
            false, 90, color_from_argb(TEXT_MUTED),
        );
    } else {
        let row_h = 60.0;
        for (idx, span) in spans.iter().enumerate() {
            if y + row_h > left[3] - 8.0 {
                break;
            }
            let Some(shot) = state.project.shot(&span.shot_id) else {
                continue;
            };
            let row: Rect = [left[0] + 12.0, y, left[2] - 12.0, y + row_h];
            rect(buf, width, height, row[0] as i32, row[1] as i32, (row[2] - row[0]) as i32, row_h as i32, SURFACE_ALT);
            let border_col = if !shot.is_selected_approved() { ACCENT_AMBER } else { BORDER };
            rect_border(buf, width, height, row[0] as i32, row[1] as i32, (row[2] - row[0]) as i32, row_h as i32, 1, border_col);

            let lc_s = shot.lines.len().to_string();
            let lc_lbl = i18n.tf("plan.lines_count", &[("count", &lc_s)]);
            let header = format!("#{}. {} | {}f | {}", idx + 1, shot.title, shot.duration_frames, lc_lbl);
            controls.text_styled(
                fs, swash, buf, width, height, row[0] + 10.0, row[1] + 7.0,
                (row[2] - 12.0) as i32, &header, true, 90, color_from_argb(TEXT_PRIMARY),
            );

            let mut bx = row[0] + 10.0;
            let by = row[1] + 33.0;
            let status = state
                .tier_summary
                .per_shot
                .iter()
                .find(|a| a.shot_id == shot.id)
                .map(|a| a.status)
                .unwrap_or(ShotTierStatus::MissingTake);
            let (tier_col, tier_ink) = match status {
                ShotTierStatus::MeetsTarget { .. } | ShotTierStatus::ExceedsTarget { .. } => {
                    (STATUS_PASS, 0xFF0A_0D12)
                }
                ShotTierStatus::BelowTarget { .. } => (STATUS_LOOK, 0xFF0A_0D12),
                ShotTierStatus::MockOnly { .. } => (ACCENT_AMBER, 0xFF0A_0D12),
                ShotTierStatus::SeamFailed { .. } | ShotTierStatus::MissingTake => {
                    (STATUS_FAIL, TEXT_PRIMARY)
                }
            };
            let tier_lbl = format!(
                "{} {}",
                state.tier_label(shot.quality_tier),
                state.shot_tier_badge(status)
            );
            bx += controls.pill(
                fs, swash, buf, width, height, bx, by, &tier_lbl, tier_col, color_from_argb(tier_ink),
            ) + 6.0;

            let take_txt = shot
                .selected_take_id
                .as_deref()
                .map(|t| i18n.tf("export.take_adopted", &[("id", t)]))
                .unwrap_or_else(|| i18n.t("export.take_none").to_string());
            bx += controls.pill(
                fs, swash, buf, width, height, bx, by, &take_txt, 0xFF26_3142, color_from_argb(TEXT_PRIMARY),
            ) + 6.0;

            let (appr_lbl, appr_col, appr_ink) = if shot.is_selected_approved() {
                (i18n.t("plan.badge.approved"), STATUS_PASS, 0xFF0A_0D12)
            } else {
                (i18n.t("plan.badge.unapproved"), STATUS_LOOK, 0xFF0A_0D12)
            };
            bx += controls.pill(
                fs, swash, buf, width, height, bx, by, appr_lbl, appr_col, color_from_argb(appr_ink),
            ) + 6.0;

            let (stale_lbl, stale_col, stale_ink) = match impact.shot_statuses.get(&shot.id) {
                Some(StaleStatus::Fresh) => (i18n.t("plan.badge.fresh"), STATUS_PASS, 0xFF0A_0D12),
                Some(StaleStatus::NeedsRefresh { .. }) => {
                    (i18n.t("plan.badge.stale"), STATUS_FAIL, TEXT_PRIMARY)
                }
                _ => (i18n.t("plan.badge.unknown"), STATUS_LOCKED, TEXT_PRIMARY),
            };
            controls.pill(
                fs, swash, buf, width, height, bx, by, stale_lbl, stale_col, color_from_argb(stale_ink),
            );

            controls.target(row, Action::SelectShot(idx));
            y += row_h + 8.0;
        }
    }

    // Right panel: Summary + Export Buttons + Verification Card
    let rx = right[0] + 14.0;
    let rw = (right[2] - right[0] - 28.0).max(180.0);
    let mut ry = right[1] + 12.0;

    controls.text_styled(
        fs, swash, buf, width, height, rx, ry, (right[2] - 12.0) as i32,
        i18n.t("export.summary_title"), true, 100, color_from_argb(TEXT_PRIMARY),
    );
    ry += 28.0;

    let (audio_summary_line, audio_summary_col) = export_audio_summary_display(state);
    let non_ready = spans.len().saturating_sub(state.tier_summary.ready_shots);
    let has_mock_only = state
        .tier_summary
        .per_shot
        .iter()
        .any(|a| matches!(a.status, ShotTierStatus::MockOnly { .. }));

    let ready_s = state.tier_summary.ready_shots.to_string();
    let nr_s = non_ready.to_string();
    let tier_check_line = if has_mock_only {
        i18n.tf("export.tier_mock", &[("ready", &ready_s), ("total", &sh_s)])
    } else if non_ready > 0 {
        i18n.tf("export.tier_below", &[("count", &nr_s), ("ready", &ready_s), ("total", &sh_s)])
    } else {
        i18n.tf("export.tier_all_ok", &[("ready", &ready_s), ("total", &sh_s)])
    };

    let w_s = state.project.chapter.width.to_string();
    let h_s = state.project.chapter.height.to_string();
    let fps_s = fps.to_string();
    let unap_s = impact.unapproved_shot_ids.len().to_string();
    let st_s = impact.stale_shot_count.to_string();
    let mis_s = impact.missing_files.len().to_string();

    let summary_lines = [
        (
            i18n.tf("export.resolution", &[("w", &w_s), ("h", &h_s), ("fps", &fps_s)]),
            TEXT_PRIMARY,
        ),
        (
            i18n.tf("export.total_len", &[("frames", &tf_s), ("tc", &tc_s)]),
            TEXT_PRIMARY,
        ),
        (
            tier_check_line,
            if non_ready > 0 || has_mock_only { ACCENT_AMBER } else { STATUS_PASS },
        ),
        (
            i18n.tf(
                "export.issues_line",
                &[("unapproved", &unap_s), ("stale", &st_s), ("missing", &mis_s)],
            ),
            if !impact.unapproved_shot_ids.is_empty()
                || impact.stale_shot_count > 0
                || !impact.missing_files.is_empty()
            {
                ACCENT_AMBER
            } else {
                STATUS_PASS
            },
        ),
        (audio_summary_line, audio_summary_col),
    ];

    for (line, col) in &summary_lines {
        controls.text_styled(
            fs, swash, buf, width, height, rx, ry, (right[2] - 12.0) as i32,
            line, false, 84, color_from_argb(*col),
        );
        ry += 22.0;
    }

    let unassigned_count = state.project.unassigned_line_ids().len();
    if unassigned_count > 0 {
        let uc_s = unassigned_count.to_string();
        let u_msg = i18n.tf("export.unassigned_warn", &[("count", &uc_s)]);
        controls.text_styled(
            fs, swash, buf, width, height, rx, ry, (right[2] - 12.0) as i32,
            &u_msg, true, 84, color_from_argb(ACCENT_AMBER),
        );
        ry += 22.0;
    }

    let timing_violation_count = state.line_timing_violations.len();
    if timing_violation_count > 0 {
        let vc_s = timing_violation_count.to_string();
        let first_msg = &state.line_timing_violations[0].message_ko;
        let banner_txt = i18n.tf("export.timing_warn", &[("count", &vc_s), ("detail", first_msg)]);
        let (_, meas_h) = controls.measure_wrapped(fs, &banner_txt, true, 82, rw - 16.0);
        let box_h = (meas_h + 10.0).clamp(26.0, 64.0);
        rect(buf, width, height, rx as i32, ry as i32, rw as i32, box_h as i32, 0xFF2B_2110);
        rect_border(buf, width, height, rx as i32, ry as i32, rw as i32, box_h as i32, 1, ACCENT_AMBER);
        controls.text_wrapped(
            fs, swash, buf, width, height, rx + 8.0, ry + 5.0, rw - 16.0, ry + box_h - 2.0,
            &banner_txt, true, 82, color_from_argb(ACCENT_AMBER),
        );
        ry += box_h + 8.0;
    }

    if !impact.unapproved_shot_ids.is_empty()
        || non_ready > 0
        || unassigned_count > 0
        || timing_violation_count > 0
    {
        ry += 4.0;
        let warn_h = controls.text_wrapped(
            fs, swash, buf, width, height, rx, ry, rw, right[3] - 250.0,
            i18n.t("export.advisory"), false, 82, color_from_argb(ACCENT_AMBER),
        );
        ry += warn_h + 10.0;
    } else {
        ry += 10.0;
    }

    let half_w = (rw - 8.0) * 0.5;
    controls.button(
        fs, swash, buf, width, height,
        [rx, ry, rx + half_w, ry + 36.0],
        i18n.t("export.draft_preview"),
        SURFACE_ALT, color_from_argb(TEXT_PRIMARY), Action::ExportDraftPreview,
    );
    controls.button(
        fs, swash, buf, width, height,
        [rx + half_w + 8.0, ry, rx + rw, ry + 36.0],
        i18n.t("export.final_master"),
        ACCENT_BLUE, color_from_argb(TEXT_PRIMARY), Action::ExportChapter,
    );
    ry += 44.0;

    controls.button(
        fs, swash, buf, width, height,
        [rx, ry, rx + rw, ry + 32.0],
        i18n.t("export.comfy_dry_run"),
        ACCENT_PURPLE, color_from_argb(TEXT_PRIMARY), Action::QueueComfyUiDryRun,
    );
    ry += 40.0;

    if state.last_dry_run_tickets > 0 {
        let dr_s = state.last_dry_run_tickets.to_string();
        let dr_msg = i18n.tf("export.dry_run_queued", &[("count", &dr_s)]);
        controls.text_styled(
            fs, swash, buf, width, height, rx, ry, (right[2] - 12.0) as i32,
            &dr_msg, true, 82, color_from_argb(STATUS_PASS),
        );
        ry += 22.0;
    }

    if let Some(ref exp) = state.export_summary {
        let card_h = 144.0;
        rect(buf, width, height, rx as i32, ry as i32, rw as i32, card_h as i32, SURFACE_ALT);
        rect_border(
            buf, width, height, rx as i32, ry as i32, rw as i32, card_h as i32, 1,
            if exp.verified_ok { STATUS_PASS } else { STATUS_FAIL },
        );
        let status_hdr = if exp.verified_ok {
            i18n.t("export.verify_pass")
        } else {
            i18n.t("export.verify_title")
        };
        controls.text_styled(
            fs, swash, buf, width, height, rx + 10.0, ry + 8.0, (rx + rw - 10.0) as i32,
            status_hdr, true, 88,
            color_from_argb(if exp.verified_ok { STATUS_PASS } else { STATUS_FAIL }),
        );
        let p_s = exp.output_mp4.display().to_string();
        let pr_s = exp.probed_frames.to_string();
        let ex_s = exp.expected_frames.to_string();
        let vc_s = exp.voice_count.to_string();
        let bc_s = exp.bgm_count.to_string();
        let detail = i18n.tf(
            "export.verify_detail",
            &[("path", &p_s), ("probed", &pr_s), ("expected", &ex_s), ("voices", &vc_s), ("bgm", &bc_s)],
        );
        controls.text_wrapped(
            fs, swash, buf, width, height, rx + 10.0, ry + 34.0, rw - 20.0, ry + card_h - 6.0,
            &detail, false, 84, color_from_argb(TEXT_PRIMARY),
        );
    } else {
        controls.text_wrapped(
            fs, swash, buf, width, height, rx, ry, rw, right[3] - 12.0,
            i18n.t("export.output_hint"), false, 84, color_from_argb(TEXT_MUTED),
        );
    }
}

/// Format the Export-tab dialogue audio summary line, showing explicit "Pending (N unchecked)"
/// instead of "0/N WAV | Pass 0" when lines have linked WAVs whose prefilter cache was cleared
/// or deferred on a large workspace.
pub fn export_audio_summary_display(state: &WorkbenchState) -> (String, u32) {
    let i18n = &state.i18n;
    let voiced_total = state.project.lines.iter().filter(|l| !l.subtitle_only).count();
    let wav_linked = state
        .project
        .lines
        .iter()
        .filter(|l| !l.subtitle_only && l.audio.is_some())
        .count();
    let pf_passed = state.prefilter_cache.values().filter(|r| r.passed).count();
    let pf_failed = state.prefilter_cache.values().filter(|r| !r.passed).count();
    let lt_s = voiced_total.to_string();

    if wav_linked > 0 && state.prefilter_cache.is_empty() {
        let wl_s = wav_linked.to_string();
        return (
            i18n.tf(
                "export.audio_line_pending",
                &[("wav", &wl_s), ("total", &lt_s), ("pending", &wl_s)],
            ),
            ACCENT_AMBER,
        );
    }

    let wav_ready = if state.line_audio_cache.is_empty() {
        wav_linked
    } else {
        state
            .line_audio_cache
            .values()
            .filter(|p| p.has_real_wav)
            .count()
    };
    let unchecked = wav_linked.saturating_sub(pf_passed + pf_failed);
    if unchecked > 0 {
        let wr_s = wav_ready.to_string();
        let un_s = unchecked.to_string();
        return (
            i18n.tf(
                "export.audio_line_pending",
                &[("wav", &wr_s), ("total", &lt_s), ("pending", &un_s)],
            ),
            ACCENT_AMBER,
        );
    }

    let wr_s = wav_ready.to_string();
    let pp_s = pf_passed.to_string();
    let pf_s = pf_failed.to_string();
    (
        i18n.tf(
            "export.audio_line",
            &[("wav", &wr_s), ("total", &lt_s), ("pass", &pp_s), ("fail", &pf_s)],
        ),
        TEXT_PRIMARY,
    )
}
