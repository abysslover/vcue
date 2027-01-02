//! Diagnostics overlay drawer (`D` key / `Diagnostics [d]` button):
//! Keeps developer telemetry (live VmRSS / 100 MiB memguard bar, FrameRingBuffer bytes,
//! schema/UUIDs, `H3 22f = 17+5`, Model Plugin Registry 7 stages x 3 tiers, external pre-filter
//! plugin stubs, audio playback backend, cluster topology with `reserved-llm:gpu7` excluded, and
//! `jobs/*.json` cancel/retry controls) cleanly localized via `i18n`.

use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    meters::{draw_gpu_slot, draw_mem_meter, GpuSlotSpec, MemLevel, MemMeterSpec},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, BORDER, STATUS_FAIL, STATUS_LOOK, STATUS_PASS, SURFACE, SURFACE_ALT,
    TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_job::{ModelBackendKind, ModelStage};
use vcue_memguard::Level;
use vcue_model::QualityTier;

fn backend_tag(kind: ModelBackendKind) -> &'static str {
    match kind {
        ModelBackendKind::MockSynthetic => "MockSynthetic",
        ModelBackendKind::LocalFileDrop => "LocalFileDrop",
        ModelBackendKind::ComfyUiWorkflow => "ComfyUiWorkflow",
        ModelBackendKind::ExternalCli => "ExternalCli",
    }
}

fn tier_badge_colors(tier: &str) -> (u32, u32) {
    match tier {
        "48gb+" | "24gb" => (STATUS_PASS, 0xFF0A_0D12),
        "16gb" | "12gb" => (ACCENT_BLUE, TEXT_PRIMARY),
        _ => (ACCENT_AMBER, 0xFF0A_0D12),
    }
}

fn format_proposal_ids(ids: &[String]) -> String {
    match ids {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a}, {b}"),
        [a, b, rest @ ..] => format!("{a}, {b} +{}", rest.len()),
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_hardware_advisor_panel(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    x: f32,
    mut y: f32,
    w: f32,
    drawer_bottom: f32,
) -> f32 {
    let box_h = 72.0;
    if y + 20.0 + box_h > drawer_bottom {
        return y;
    }
    let i18n = &state.i18n;
    let adv = state.diag_advisor_summary();

    let title_w = controls.text_styled(
        fs, swash, buf, width, height, x, y, (x + w - 90.0) as i32,
        i18n.t("diag.advisor_title"), true, 84, color_from_argb(TEXT_PRIMARY),
    );
    if state.diag_advisor.is_busy() {
        controls.pill(
            fs, swash, buf, width, height, x + title_w + 8.0, y - 2.0,
            i18n.t("diag.advisor_probing"), ACCENT_BLUE, color_from_argb(TEXT_PRIMARY),
        );
    }
    y += 20.0;

    rect(buf, width, height, x as i32, y as i32, w as i32, box_h as i32, SURFACE_ALT);
    rect_border(buf, width, height, x as i32, y as i32, w as i32, box_h as i32, 1, BORDER);

    let clip_right = (x + w - 6.0) as i32;

    // Line 1: Hardware Tier badge + Allocatable VRAM + Probe Source + Excluded Reserved GPU count
    let by1 = y + 4.0;
    let (tier_fill, tier_ink) = tier_badge_colors(&adv.hardware_tier);
    let tier_pw = controls.pill(
        fs, swash, buf, width, height, x + 6.0, by1,
        &adv.hardware_tier, tier_fill, color_from_argb(tier_ink),
    );
    let vram_s = adv.max_allocatable_vram_gib.to_string();
    let slots_s = adv.allocatable_slot_count.to_string();
    let excl_s = adv.excluded_reserved_count.to_string();
    let hw_line = i18n.tf(
        "diag.advisor_hw_line",
        &[
            ("vram", &vram_s),
            ("source", &adv.probe_source),
            ("slots", &slots_s),
            ("excluded", &excl_s),
        ],
    );
    controls.text_styled(
        fs, swash, buf, width, height, x + 6.0 + tier_pw + 6.0, by1 + 2.0, clip_right,
        &hw_line, false, 74, color_from_argb(TEXT_PRIMARY),
    );

    // Line 2: Load-Balanced Lead Slot + Recommended Bound Still & TTS Providers
    let by2 = y + 27.0;
    let none_lbl = i18n.t("diag.advisor_none");
    let lead = adv.load_balanced_lead_slot.as_deref().unwrap_or(none_lbl);
    let still = adv.recommended_still.as_deref().unwrap_or(none_lbl);
    let tts = adv.recommended_tts.as_deref().unwrap_or(none_lbl);
    let bind_line = i18n.tf(
        "diag.advisor_bind_line",
        &[("slot", lead), ("still", still), ("tts", tts)],
    );
    controls.text_styled(
        fs, swash, buf, width, height, x + 6.0, by2, clip_right,
        &bind_line, false, 72, color_from_argb(TEXT_MUTED),
    );

    // Line 3: Catalog Version + Pending vcue-worker Proposals badge (amber highlight if > 0)
    let by3 = y + 47.0;
    let cat_lbl = i18n.tf("diag.advisor_catalog_ver", &[("ver", &adv.catalog_version)]);
    let cat_w = controls.text_styled(
        fs, swash, buf, width, height, x + 6.0, by3 + 2.0, (x + 140.0) as i32,
        &cat_lbl, true, 74, color_from_argb(TEXT_PRIMARY),
    );
    let px = x + 6.0 + cat_w + 8.0;
    if adv.pending_proposals.is_empty() {
        controls.pill(
            fs, swash, buf, width, height, px, by3,
            i18n.t("diag.advisor_proposals_none"), SURFACE, color_from_argb(TEXT_MUTED),
        );
    } else {
        let cnt_s = adv.pending_proposals.len().to_string();
        let badge = i18n.tf("diag.advisor_proposals_pending", &[("count", &cnt_s)]);
        let ppw = controls.pill(
            fs, swash, buf, width, height, px, by3,
            &badge, ACCENT_AMBER, color_from_argb(0xFF0A_0D12),
        );
        let hint_x = px + ppw + 6.0;
        if hint_x + 24.0 < x + w {
            let ids_s = format_proposal_ids(&adv.pending_proposals);
            let hint = i18n.tf(
                "diag.advisor_proposals_hint",
                &[("ids", &ids_s), ("id", &adv.pending_proposals[0])],
            );
            controls.text_styled(
                fs, swash, buf, width, height, hint_x, by3 + 2.0, clip_right,
                &hint, false, 72, color_from_argb(ACCENT_AMBER),
            );
        }
    }

    y + box_h + 6.0
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_diagnostics_overlay(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
) {
    let i18n = &state.i18n;
    rect(buf, width, height, 0, 52, width as i32, (height.saturating_sub(82)) as i32, 0x9908_0B10);

    let drawer_w = (width as f32 * 0.50).clamp(520.0, 660.0);
    let drawer: Rect = [
        (width as f32 - drawer_w - 14.0).max(14.0),
        60.0,
        width as f32 - 14.0,
        height.saturating_sub(38) as f32,
    ];
    rect(buf, width, height, drawer[0] as i32, drawer[1] as i32, (drawer[2] - drawer[0]) as i32, (drawer[3] - drawer[1]) as i32, SURFACE);
    rect_border(buf, width, height, drawer[0] as i32, drawer[1] as i32, (drawer[2] - drawer[0]) as i32, (drawer[3] - drawer[1]) as i32, 2, ACCENT_BLUE);

    let x = drawer[0] + 14.0;
    let w = (drawer[2] - drawer[0] - 28.0).max(240.0);
    let mut y = drawer[1] + 10.0;

    controls.text_styled(
        fs, swash, buf, width, height, x, y, (drawer[2] - 110.0) as i32,
        i18n.t("diag.title"), true, 102, color_from_argb(TEXT_PRIMARY),
    );
    controls.button(
        fs, swash, buf, width, height,
        [drawer[2] - 104.0, y - 2.0, drawer[2] - 14.0, y + 24.0],
        i18n.t("diag.close"), SURFACE_ALT, color_from_argb(TEXT_PRIMARY), Action::ToggleDiagnostics,
    );
    y += 30.0;

    let rss_mib = (state.rss_kib as f64) / 1024.0;
    let level = match state.limits.level(state.rss_kib) {
        Level::Ok => MemLevel::Ok,
        Level::Orange => MemLevel::Orange,
        Level::Red => MemLevel::Red,
    };
    draw_mem_meter(
        controls, fs, swash, buf, width, height, [x, y, x + w, y + 34.0],
        MemMeterSpec {
            rss_mib,
            warn_mib: state.limits.warn_mib as f64,
            limit_mib: state.limits.limit_mib as f64,
            level,
        },
    );
    y += 40.0;

    let ring_mib = (state.proxy_ring_bytes() as f64) / (1024.0 * 1024.0);
    let cur_shot_id = state.current_shot().map(|s| s.id.as_str()).unwrap_or("-");
    let cur_take_id = state.active_preview_take().map(|t| t.id.as_str()).unwrap_or("-");
    let audio_st = state.audio_player.state();
    let diag_lines = [
        format!(
            "FrameRingBuffer: {:.2} MiB ({}f / 24 MiB) | Audio: {} (muted={}, play={})",
            ring_mib,
            state.proxy_ring_frames(),
            state.audio_output_status(),
            audio_st.muted,
            audio_st.is_playing
        ),
        format!(
            "Schema: {} | Chapter: {} | Shot: {} | Take: {}",
            state.project.schema,
            if state.project.chapter.id.is_empty() { "-" } else { &state.project.chapter.id },
            cur_shot_id,
            cur_take_id
        ),
        format!(
            "Overlap: H3 22f = 17+5 (17k+5) | Undo {} / Redo {} | Seam Reviews {}",
            state.undo_depth(),
            state.redo_depth(),
            state.history.seam_reviews.len()
        ),
    ];
    for line in &diag_lines {
        controls.text_styled(
            fs, swash, buf, width, height, x, y, (x + w) as i32,
            line, false, 78, color_from_argb(TEXT_MUTED),
        );
        y += 18.0;
    }
    y += 4.0;

    y = paint_hardware_advisor_panel(state, controls, fs, swash, buf, width, height, x, y, w, drawer[3]);

    // Model Plugin Registry status table (7 stages x 3 tiers)
    let mut hx = x;
    controls.text_styled(
        fs, swash, buf, width, height, hx, y, (x + 210.0) as i32,
        i18n.t("diag.model_registry"), true, 86, color_from_argb(TEXT_PRIMARY),
    );
    hx += 212.0;
    hx += controls.pill(
        fs, swash, buf, width, height, hx, y - 2.0,
        backend_tag(state.model_catalog.active_backend), ACCENT_BLUE, color_from_argb(TEXT_PRIMARY),
    ) + 6.0;
    let (gpu_lbl, gpu_col) = if state.model_catalog.allow_live_gpu {
        (i18n.t("diag.gpu_live"), STATUS_PASS)
    } else {
        (i18n.t("diag.gpu_locked"), ACCENT_AMBER)
    };
    controls.pill(
        fs, swash, buf, width, height, hx, y - 2.0, gpu_lbl, gpu_col, color_from_argb(0xFF0A_0D12),
    );
    y += 22.0;

    let table_h = 148.0;
    rect(buf, width, height, x as i32, y as i32, w as i32, table_h as i32, SURFACE_ALT);
    rect_border(buf, width, height, x as i32, y as i32, w as i32, table_h as i32, 1, BORDER);

    let col0 = x + 6.0;
    let col1 = x + 132.0;
    let col2 = col1 + (w - 138.0) / 3.0;
    let col3 = col2 + (w - 138.0) / 3.0;
    let mut ty = y + 4.0;
    controls.text_styled(fs, swash, buf, width, height, col0, ty, col1 as i32, i18n.t("diag.col_stage"), true, 76, color_from_argb(TEXT_MUTED));
    controls.text_styled(fs, swash, buf, width, height, col1, ty, col2 as i32, state.tier_label(QualityTier::Draft), true, 76, color_from_argb(TEXT_MUTED));
    controls.text_styled(fs, swash, buf, width, height, col2, ty, col3 as i32, state.tier_label(QualityTier::Standard), true, 76, color_from_argb(TEXT_MUTED));
    controls.text_styled(fs, swash, buf, width, height, col3, ty, (x + w - 4.0) as i32, state.tier_label(QualityTier::Highlight), true, 76, color_from_argb(TEXT_MUTED));
    ty += 17.0;

    for stage in ModelStage::ALL {
        let d = state.model_catalog.profile(stage, QualityTier::Draft).map(|p| p.model_id.as_str()).unwrap_or("-");
        let s = state.model_catalog.profile(stage, QualityTier::Standard).map(|p| p.model_id.as_str()).unwrap_or("-");
        let h = state.model_catalog.profile(stage, QualityTier::Highlight).map(|p| p.model_id.as_str()).unwrap_or("-");
        controls.text_styled(fs, swash, buf, width, height, col0, ty, (col1 - 4.0) as i32, stage.as_str(), false, 74, color_from_argb(TEXT_PRIMARY));
        controls.text_styled(fs, swash, buf, width, height, col1, ty, (col2 - 4.0) as i32, d, false, 72, color_from_argb(TEXT_MUTED));
        controls.text_styled(fs, swash, buf, width, height, col2, ty, (col3 - 4.0) as i32, s, false, 72, color_from_argb(TEXT_MUTED));
        controls.text_styled(fs, swash, buf, width, height, col3, ty, (x + w - 4.0) as i32, h, false, 72, color_from_argb(TEXT_MUTED));
        ty += 16.0;
    }
    controls.text_styled(
        fs, swash, buf, width, height, col0, ty + 1.0, (x + w - 6.0) as i32,
        i18n.t("diag.prefilter_stubs"), false, 74, color_from_argb(ACCENT_AMBER),
    );
    y += table_h + 8.0;

    // Cluster topology slots
    let nodes_s = state.cluster.nodes.len().to_string();
    let cl_hdr = i18n.tf("diag.cluster_hdr", &[("nodes", &nodes_s)]);
    controls.text_styled(
        fs, swash, buf, width, height, x, y, (x + w) as i32,
        &cl_hdr, true, 86, color_from_argb(TEXT_PRIMARY),
    );
    y += 20.0;

    let mut shown_gpus = 0usize;
    for node in &state.cluster.nodes {
        for gpu in &node.gpus {
            if shown_gpus >= 3 || y + 40.0 > drawer[3] - 110.0 {
                break;
            }
            let active_jobs = state
                .jobs
                .iter()
                .filter(|j| {
                    j.node_id == node.id
                        && j.gpu_index == gpu.index
                        && matches!(j.state.as_str(), "planned" | "submitted")
                })
                .count();
            let forbidden = state.cluster.is_forbidden_gpu(&node.id, gpu.index);
            let locked_reason = if forbidden {
                Some("Reserved for Local LLM (excluded)".to_string())
            } else if !gpu.allow {
                node.why_not.clone().or_else(|| Some("Disabled".to_string()))
            } else {
                None
            };
            let role_label = match gpu.role {
                vcue_model::GpuRole::General => "General",
                vcue_model::GpuRole::AudioLipsync => "Audio / LipSync",
                vcue_model::GpuRole::VideoSegment => "H3 / Wan2.2 Video",
                vcue_model::GpuRole::ReservedLlm => "Reserved Local LLM",
            };
            draw_gpu_slot(
                controls, fs, swash, buf, width, height, [x, y, x + w, y + 36.0],
                &GpuSlotSpec {
                    node_id: node.id.clone(),
                    gpu_label: format!("GPU {} ({})", gpu.index, gpu.name),
                    role: role_label.to_string(),
                    allowed: gpu.allow && !forbidden,
                    locked_reason,
                    active_jobs,
                },
            );
            y += 40.0;
            shown_gpus += 1;
        }
    }
    if shown_gpus == 0 {
        controls.text_styled(
            fs, swash, buf, width, height, x, y, (x + w) as i32,
            i18n.t("diag.no_cluster"), false, 78, color_from_argb(TEXT_MUTED),
        );
        y += 20.0;
    }

    // Real jobs/*.json queue
    y += 4.0;
    if y + 48.0 <= drawer[3] {
        let jc_s = state.jobs.len().to_string();
        let jobs_hdr = i18n.tf("diag.jobs", &[("count", &jc_s)]);
        controls.text_styled(
            fs, swash, buf, width, height, x, y, (x + w - 120.0) as i32,
            &jobs_hdr, true, 86, color_from_argb(TEXT_PRIMARY),
        );
        controls.button(
            fs, swash, buf, width, height,
            [x + w - 114.0, y - 2.0, x + w, y + 20.0],
            i18n.t("diag.refresh"), SURFACE_ALT, color_from_argb(TEXT_PRIMARY), Action::RefreshCluster,
        );
        y += 24.0;

        if state.jobs.is_empty() {
            controls.text_styled(
                fs, swash, buf, width, height, x, y, (x + w) as i32,
                i18n.t("diag.jobs_empty"), false, 78, color_from_argb(TEXT_MUTED),
            );
        } else {
            for (idx, job) in state.jobs.iter().enumerate() {
                if y + 36.0 > drawer[3] - 6.0 {
                    break;
                }
                let row: Rect = [x, y, x + w, y + 34.0];
                rect(buf, width, height, row[0] as i32, row[1] as i32, w as i32, 34, SURFACE_ALT);
                rect_border(buf, width, height, row[0] as i32, row[1] as i32, w as i32, 34, 1, BORDER);
                let st_color = match job.state.as_str() {
                    "done" => STATUS_PASS,
                    "failed" | "lost" => STATUS_FAIL,
                    _ => STATUS_LOOK,
                };
                controls.text_styled(
                    fs, swash, buf, width, height, row[0] + 8.0, row[1] + 2.0, (row[2] - 122.0) as i32,
                    &format!("{} ({}) -> {}:gpu{}", job.id, job.kind, job.node_id, job.gpu_index),
                    true, 76, color_from_argb(TEXT_PRIMARY),
                );
                let st_line = i18n.tf(
                    "diag.status_target",
                    &[("state", &job.state), ("target", &job.segment_id)],
                );
                controls.text_styled(
                    fs, swash, buf, width, height, row[0] + 8.0, row[1] + 17.0, (row[2] - 122.0) as i32,
                    &st_line, false, 74, color_from_argb(st_color),
                );
                controls.button(
                    fs, swash, buf, width, height,
                    [row[2] - 116.0, row[1] + 5.0, row[2] - 62.0, row[3] - 5.0],
                    i18n.t("diag.cancel_job"), SURFACE, color_from_argb(STATUS_LOOK), Action::CancelJob(idx),
                );
                controls.button(
                    fs, swash, buf, width, height,
                    [row[2] - 58.0, row[1] + 5.0, row[2] - 6.0, row[3] - 5.0],
                    i18n.t("diag.retry_job"), SURFACE, color_from_argb(ACCENT_BLUE), Action::RetryJob(idx),
                );
                y += 38.0;
            }
        }
    }
}
