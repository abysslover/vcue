//! Right panel of Tab 4 (`4. Video`): Guided 4-Step Frame-Anchored Repair Drawer.
//! Preserves every R3/R4/R5/R6 safety invariant while translating all visible labels via `i18n`.

use crate::state::{SeamLoopMode, WorkbenchState};
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, FilePickerKind, Rect, TextFieldPaint, TextInputTarget},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_FAIL, STATUS_LOCKED, STATUS_LOOK,
    STATUS_PASS, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::RepairAfter;

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_repair_drawer(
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
    let rx = bounds[0] + 12.0;
    let rw = (bounds[2] - bounds[0] - 24.0).max(200.0);
    let mut y = bounds[1] + 10.0;

    controls.text_styled(
        fs, swash, buf, width, height, rx, y, (bounds[2] - 10.0) as i32,
        i18n.t("video.repair.title"), true, 102, color_from_argb(TEXT_PRIMARY),
    );
    y += 26.0;

    // Step 1: Visual Anchor Selection (2 lines so anchor summary never clips at panel edge)
    let bf_s = state.before_anchor_frame.to_string();
    let af_s = state.after_anchor_frame.to_string();
    let before_lbl = if state.before_anchor_picked {
        i18n.tf("video.repair.anchor_before_picked", &[("f", &bf_s)])
    } else {
        i18n.tf("video.repair.anchor_before_unpicked", &[("f", &bf_s)])
    };
    let after_lbl = if state.after_anchor_picked {
        i18n.tf("video.repair.anchor_after_picked", &[("f", &af_s)])
    } else {
        i18n.tf("video.repair.anchor_after_unpicked", &[("f", &af_s)])
    };
    controls.text_styled(
        fs, swash, buf, width, height, rx, y, (bounds[2] - 10.0) as i32,
        i18n.t("video.repair.step1"), true, 86, color_from_argb(ACCENT_AMBER),
    );
    y += 18.0;
    let anchor_sub = format!("{before_lbl} | {after_lbl}");
    controls.text_styled(
        fs, swash, buf, width, height, rx, y, (bounds[2] - 10.0) as i32,
        &anchor_sub, false, 78, color_from_argb(TEXT_MUTED),
    );
    y += 18.0;

    let has_anchors =
        !state.anchor_before_candidates.is_empty() || !state.anchor_after_candidates.is_empty();
    let half_w = (rw - 6.0) * 0.5;
    if has_anchors {
        controls.button(
            fs, swash, buf, width, height,
            [rx, y, rx + half_w, y + 26.0],
            i18n.t("video.repair.reload_anchors"),
            SURFACE_ALT, color_from_argb(TEXT_PRIMARY), Action::LoadAnchorCandidates,
        );
        controls.button(
            fs, swash, buf, width, height,
            [rx + half_w + 6.0, y, rx + rw, y + 26.0],
            i18n.t("video.repair.view_anchors"),
            ACCENT_BLUE, color_from_argb(TEXT_PRIMARY), Action::ToggleAnchorOverlay,
        );
    } else {
        controls.button(
            fs, swash, buf, width, height,
            [rx, y, rx + rw, y + 26.0],
            i18n.t("video.repair.open_anchors_first"),
            SURFACE_ALT, color_from_argb(TEXT_PRIMARY), Action::LoadAnchorCandidates,
        );
    }
    y += 32.0;

    // Step 2: 2-Branch Toggle + real Keyframe PNG picker
    controls.text_styled(
        fs, swash, buf, width, height, rx, y, (bounds[2] - 10.0) as i32,
        i18n.t("video.repair.step2"), true, 86, color_from_argb(TEXT_PRIMARY),
    );
    y += 20.0;
    controls.button(
        fs, swash, buf, width, height,
        [rx, y, rx + half_w, y + 28.0],
        i18n.t("video.repair.keep_after"),
        if state.keep_after { ACCENT_BLUE } else { SURFACE_ALT },
        color_from_argb(TEXT_PRIMARY), Action::SetRepairBranch(true),
    );
    controls.button(
        fs, swash, buf, width, height,
        [rx + half_w + 6.0, y, rx + rw, y + 28.0],
        i18n.t("video.repair.regen_to_cut"),
        if !state.keep_after { ACCENT_PURPLE } else { SURFACE_ALT },
        color_from_argb(TEXT_PRIMARY), Action::SetRepairBranch(false),
    );
    y += 32.0;

    if !state.keep_after {
        let kf_lbl = state
            .selected_keyframe_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(|n| i18n.tf("video.repair.keyframe_selected", &[("name", n)]))
            .unwrap_or_else(|| i18n.t("video.repair.pick_kf_prompt").to_string());
        controls.button(
            fs, swash, buf, width, height,
            [rx, y, rx + rw, y + 24.0],
            &kf_lbl, SURFACE_ALT, color_from_argb(TEXT_PRIMARY),
            Action::OpenFilePicker(FilePickerKind::KeyframePng),
        );
        y += 28.0;
    }

    // Editable Repair Instruction box
    let editing_instr = state.focused_text_input == Some(TextInputTarget::RepairInstruction);
    let instr_box: Rect = [rx, y, rx + rw, y + 24.0];
    rect(
        buf, width, height, instr_box[0] as i32, instr_box[1] as i32, rw as i32, 24,
        if editing_instr { 0xFF13_2034 } else { 0xFF11_161F },
    );
    rect_border(
        buf, width, height, instr_box[0] as i32, instr_box[1] as i32, rw as i32, 24, 1,
        if editing_instr { ACCENT_AMBER } else { BORDER },
    );
    let instr_prefix = i18n.tf("video.repair.instr_prefix", &[("text", "")]);
    let unfocused_instr = (!editing_instr && !state.repair_instruction.is_empty())
        .then(|| i18n.tf("video.repair.instr_prefix", &[("text", &state.repair_instruction)]));
    let (instr_cur, instr_sel) =
        state.text_cursor_for_paint(TextInputTarget::RepairInstruction, &state.repair_instruction);
    controls.paint_editable_text(
        fs,
        swash,
        buf,
        width,
        height,
        TextFieldPaint {
            target: TextInputTarget::RepairInstruction,
            box_rect: instr_box,
            pad_x: 6.0,
            pad_y: 3.0,
            raw_text: &state.repair_instruction,
            unfocused_override: unfocused_instr.as_deref(),
            placeholder: i18n.t("video.repair.instruction_placeholder"),
            focused_prefix: Some(&instr_prefix),
            focused: editing_instr,
            cursor_byte: instr_cur,
            affinity_before: state.text_cursor.affinity_before,
            selection: instr_sel,
            ime_preedit: state.ime_preedit.as_deref(),
            bold: false,
            size_pct: 78,
            multiline: false,
            text_ink: color_from_argb(if editing_instr { ACCENT_AMBER } else { TEXT_PRIMARY }),
            placeholder_ink: color_from_argb(TEXT_MUTED),
            caret_color: ACCENT_AMBER,
            selection_bg: 0xFF26_4F78,
            register_hit: true,
        },
    );
    y += 30.0;

    // Step 3: Candidates & Seam Check
    let cf_s = state.candidate_files.len().to_string();
    let step3_hdr = i18n.tf("video.repair.step3_fmt", &[("count", &cf_s)]);
    controls.text_styled(
        fs, swash, buf, width, height, rx, y, (bounds[2] - 10.0) as i32,
        &step3_hdr, true, 86, color_from_argb(TEXT_PRIMARY),
    );
    y += 20.0;

    controls.button(
        fs, swash, buf, width, height,
        [rx, y, rx + half_w, y + 26.0],
        i18n.t("video.repair.generate_candidate_mock"),
        ACCENT_AMBER, color_from_argb(0xFF0A_0D12), Action::GenerateRepairCandidateMock,
    );
    controls.button(
        fs, swash, buf, width, height,
        [rx + half_w + 6.0, y, rx + rw, y + 26.0],
        i18n.t("video.import_candidate"),
        SURFACE_ALT, color_from_argb(TEXT_PRIMARY),
        Action::OpenFilePicker(FilePickerKind::CandidateMp4),
    );
    y += 30.0;

    if !state.candidate_files.is_empty() {
        let page_size = 4usize;
        let total_c = state.candidate_files.len();
        let total_s = total_c.to_string();
        let start = state.candidate_scroll.min(total_c.saturating_sub(1));
        let end = (start + page_size).min(total_c);
        for (idx, path) in state.candidate_files[start..end].iter().enumerate() {
            let real_idx = start + idx;
            let fname = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("bridge.mp4");
            let idx_s = (real_idx + 1).to_string();
            let lbl = i18n.tf(
                "video.repair.splice_item",
                &[("i", &idx_s), ("n", &total_s), ("name", fname)],
            );
            controls.button(
                fs, swash, buf, width, height,
                [rx, y, rx + rw, y + 24.0],
                &lbl, SURFACE_ALT, color_from_argb(TEXT_PRIMARY),
                Action::ImportCandidateFromFile(real_idx),
            );
            y += 26.0;
        }
        if total_c > page_size {
            controls.button(
                fs, swash, buf, width, height,
                [rx, y, rx + half_w, y + 22.0],
                i18n.t("video.repair.prev_cands"),
                SURFACE_ALT, color_from_argb(TEXT_MUTED),
                Action::ScrollCandidates(-(page_size as i32)),
            );
            controls.button(
                fs, swash, buf, width, height,
                [rx + half_w + 6.0, y, rx + rw, y + 22.0],
                i18n.t("video.repair.next_cands"),
                SURFACE_ALT, color_from_argb(TEXT_MUTED),
                Action::ScrollCandidates(page_size as i32),
            );
            y += 26.0;
        }
    }

    let take_ids = state.compare_take_ids();
    let cur_tid = state.compare_take_id.as_deref().unwrap_or("");
    let mut cx = rx;
    for (idx, tid) in take_ids.iter().enumerate() {
        let lbl = if idx == 0 {
            i18n.t("video.take_base_short").to_string()
        } else {
            let ns = idx.to_string();
            i18n.tf("video.take_cand_short", &[("n", &ns)])
        };
        let bw = (controls.width(fs, &lbl) + 14.0).ceil().max(74.0);
        if cx > rx && cx + bw > rx + rw {
            cx = rx;
            y += 28.0;
        }
        let active = tid == cur_tid;
        controls.button(
            fs, swash, buf, width, height,
            [cx, y, cx + bw, y + 24.0],
            &lbl,
            if active { ACCENT_BLUE } else { SURFACE_ALT },
            color_from_argb(TEXT_PRIMARY),
            Action::SelectCompareTake(idx),
        );
        cx += bw + 5.0;
    }
    if !take_ids.is_empty() {
        y += 30.0;
    }

    // Hash-bound seam verification progress
    let rep = state.active_repair_for_shot();
    let progress = rep
        .and_then(|r| {
            let cid = state
                .compare_take_id
                .as_deref()
                .filter(|c| r.candidate_take_ids.iter().any(|x| x == c))
                .or_else(|| r.candidate_take_ids.first().map(String::as_str))?;
            let take = state.project.take(cid)?;
            Some(
                state
                    .history
                    .seam_progress_for_hash(&r.id, &take.id, &take.video.sha256),
            )
        })
        .unwrap_or_default();

    let looping_before = matches!(state.seam_loop, SeamLoopMode::Before { .. });
    let looping_after = matches!(state.seam_loop, SeamLoopMode::After { .. });

    let before_lbl = if progress.before_checked {
        i18n.t("video.loop_before_ok")
    } else if looping_before {
        i18n.t("video.loop_before_ing")
    } else {
        i18n.t("video.loop_before_idle")
    };
    controls.button(
        fs, swash, buf, width, height,
        [rx, y, rx + rw, y + 28.0],
        before_lbl,
        if progress.before_checked {
            STATUS_PASS
        } else if looping_before {
            ACCENT_BLUE
        } else {
            SURFACE_ALT
        },
        color_from_argb(if progress.before_checked { 0xFF0A_0D12 } else { TEXT_PRIMARY }),
        Action::LoopSeamBefore,
    );
    y += 32.0;

    let is_keep_after = rep
        .map(|r| matches!(r.after, RepairAfter::KeepAfter { .. }))
        .unwrap_or(state.keep_after);
    if is_keep_after {
        let after_lbl = if progress.after_checked {
            i18n.t("video.loop_after_ok")
        } else if looping_after {
            i18n.t("video.loop_after_ing")
        } else {
            i18n.t("video.loop_after_idle")
        };
        controls.button(
            fs, swash, buf, width, height,
            [rx, y, rx + rw, y + 28.0],
            after_lbl,
            if progress.after_checked {
                STATUS_PASS
            } else if looping_after {
                ACCENT_AMBER
            } else {
                SURFACE_ALT
            },
            color_from_argb(if progress.after_checked || looping_after {
                0xFF0A_0D12
            } else {
                TEXT_PRIMARY
            }),
            Action::LoopSeamAfter,
        );
    } else {
        controls.text_styled(
            fs, swash, buf, width, height, rx, y + 5.0, (bounds[2] - 10.0) as i32,
            i18n.t("video.after_not_needed"), false, 80, color_from_argb(TEXT_MUTED),
        );
    }
    y += 32.0;

    if state.seam_loop != SeamLoopMode::None {
        controls.button(
            fs, swash, buf, width, height,
            [rx, y, rx + 116.0, y + 24.0],
            i18n.t("video.repair.stop_loop"),
            STATUS_LOOK, color_from_argb(0xFF0A_0D12), Action::StopLoop,
        );
        y += 28.0;
    }

    // Prominent red failed-seam warning banner + explicit AcknowledgeSeamWarning button
    if progress.seam_failed {
        let warn_h = if progress.warning_acknowledged { 62.0 } else { 94.0 };
        rect(buf, width, height, rx as i32, y as i32, rw as i32, warn_h as i32, 0xFF3A_1218);
        rect_border(buf, width, height, rx as i32, y as i32, rw as i32, warn_h as i32, 2, STATUS_FAIL);
        controls.text_styled(
            fs, swash, buf, width, height, rx + 8.0, y + 5.0, (rx + rw - 8.0) as i32,
            i18n.t("video.repair.seam_warn_title"), true, 82, color_from_argb(STATUS_FAIL),
        );
        let detail = progress
            .seam_detail
            .as_deref()
            .unwrap_or_else(|| i18n.t("video.repair.seam_warn_default"));
        controls.text_wrapped(
            fs, swash, buf, width, height, rx + 8.0, y + 24.0, rw - 16.0, y + warn_h - 32.0,
            detail, false, 74, color_from_argb(TEXT_PRIMARY),
        );
        if !progress.warning_acknowledged {
            controls.button(
                fs, swash, buf, width, height,
                [rx + 8.0, y + warn_h - 30.0, rx + rw - 8.0, y + warn_h - 4.0],
                i18n.t("video.repair.seam_ack"),
                STATUS_FAIL, color_from_argb(TEXT_PRIMARY), Action::AcknowledgeSeamWarning,
            );
        } else {
            controls.text_styled(
                fs, swash, buf, width, height, rx + 8.0, y + warn_h - 20.0, (rx + rw - 8.0) as i32,
                i18n.t("video.repair.seam_acked"), true, 76, color_from_argb(ACCENT_AMBER),
            );
        }
        y += warn_h + 8.0;
    }

    // Step 4: Non-Destructive Adoption & Approval
    if y + 74.0 <= bounds[3] - 4.0 {
        controls.text_styled(
            fs, swash, buf, width, height, rx, y, (bounds[2] - 10.0) as i32,
            i18n.t("video.repair.step4"), true, 86, color_from_argb(TEXT_PRIMARY),
        );
        y += 20.0;

        let adopt_ready = rep
            .and_then(|r| {
                let cid = state.compare_take_id.as_deref()?;
                if !r.candidate_take_ids.iter().any(|x| x == cid) {
                    return None;
                }
                let take = state.project.take(cid)?;
                Some(state.history.can_adopt_take(r, take).is_ok())
            })
            .unwrap_or(false);

        let adopt_lbl = if adopt_ready {
            i18n.t("video.repair.adopt_ready")
        } else if progress.seam_failed && !progress.warning_acknowledged {
            i18n.t("video.repair.adopt_blocked_warn")
        } else {
            i18n.t("video.repair.adopt_blocked_loop")
        };
        controls.button(
            fs, swash, buf, width, height,
            [rx, y, rx + rw, y + 28.0],
            adopt_lbl,
            if adopt_ready { STATUS_PASS } else { STATUS_LOCKED },
            color_from_argb(if adopt_ready { 0xFF0A_0D12 } else { TEXT_PRIMARY }),
            Action::AdoptCandidate,
        );
        y += 32.0;

        let is_approved = state
            .current_shot()
            .is_some_and(|s| s.is_selected_approved());
        controls.button(
            fs, swash, buf, width, height,
            [rx, y, rx + rw, y + 28.0],
            if is_approved {
                i18n.t("video.repair.approved")
            } else {
                i18n.t("video.repair.approve")
            },
            if is_approved { STATUS_PASS } else { ACCENT_BLUE },
            color_from_argb(if is_approved { 0xFF0A_0D12 } else { TEXT_PRIMARY }),
            Action::ApproveSelectedTake,
        );
    }
}
