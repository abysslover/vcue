//! Tab 3 (`3. Audio & Voice`), Tab 4 (`4. Video & 4-Step Repair`), and Tab 5 (`5. Export`)
//! studio UI embedded in pure Rust.

pub const JS_AUDIO_VIDEO: &str = r#####"(function () {
  const V = window.VCUE;
  const { S, esc, t, tf, baseName, fmtTimecode, mediaUrl, orderedShots, shotPayload, linePayload, tierLabel, tierPillClass, toast, apiGet, apiPost, hydrateState, openPicker, render } = V;

  function findLineAssignment(shots, lineId) {
    for (let si = 0; si < shots.length; si++) {
      const ref = (shots[si].lines || []).find((r) => r.line_id === lineId);
      if (ref) return { shotIdx: si, shotId: shots[si].id, offset: ref.offset_frames || 0 };
    }
    return { shotIdx: -1, shotId: "", offset: 0 };
  }

  function renderAudioTab() {
    const d = S.data;
    const proj = d.project || {};
    const shots = orderedShots();
    const lines = proj.lines || [];
    const previews = d.line_audio_previews || {};
    const violations = d.line_timing_violations || [];
    const bgmRegions = (proj.chapter && proj.chapter.bgm_regions) || [];

    const header =
      '<div class="card row-between" style="margin-bottom:12px">' +
        '<div><h2 class="section-title">' + esc(tf("audio.count_title", { count: lines.length })) + "</h2>" +
        '<div class="section-sub">' + esc(t("audio.title", "Dialogue, Voice & BGM")) + "</div></div>" +
        '<div class="row">' +
          '<button class="btn btn-sm btn-primary" data-act="audio-add-line">' + esc(t("audio.add_line", "+ Add Line")) + "</button>" +
          '<button class="btn btn-sm btn-primary" data-act="tab" data-tab="video">' + esc(t("stepper.next_video", "Next: Video ->")) + "</button>" +
        "</div>" +
      "</div>";

    const warnHtml = violations.length > 0
      ? '<div class="seam-fail-box" style="margin-bottom:12px"><strong>' +
          esc(tf("audio.timing_warn", { count: violations.length, detail: violations.map((v) => v.message || v.line_id || JSON.stringify(v)).slice(0, 2).join(" | ") })) +
        "</strong></div>"
      : "";

    const listHtml = lines.length === 0
      ? '<div class="card" style="margin-bottom:14px"><div class="section-sub">' + esc(t("audio.empty", "No dialogue lines yet.")) + "</div></div>"
      : '<div class="audio-list" style="margin-bottom:14px">' +
          lines.map((ln, idx) => {
            const asgn = findLineAssignment(shots, ln.id);
            const meta = previews[ln.id] || {};
            const isSubOnly = Boolean(ln.subtitle_only);
            let pfPill = isSubOnly
              ? '<span class="pill pill-standard">' + esc(t("audio.subtitle_only_badge", "Subtitle Only")) + "</span>"
              : '<span class="pill">' + esc(t("audio.prefilter_missing", "No Audio")) + "</span>";
            if (!isSubOnly && meta.has_wav) {
              pfPill = meta.prefilter_passed === true
                ? '<span class="pill pill-ok">' + esc(tf("audio.prefilter_score_pass", { score: meta.prefilter_score != null ? meta.prefilter_score : 100 })) + "</span>"
                : meta.prefilter_passed === false
                  ? '<span class="pill pill-warn">' + esc(tf("audio.prefilter_score_review", { score: meta.prefilter_score != null ? meta.prefilter_score : 0 })) + "</span>"
                  : '<span class="pill pill-standard">' + esc(t("audio.prefilter_pending", "Ready")) + "</span>";
            }
            const audioEl = isSubOnly
              ? '<span class="section-sub">' + esc(t("audio.subtitle_only_hint", "Subtitle only (no voice audio)")) + "</span>"
              : ln.audio && ln.audio.path && !d.is_demo
                ? '<audio controls preload="metadata" src="' + esc(mediaUrl(ln.audio.path, ln.audio.sha256)) + '"></audio>' + (meta.duration_sec ? '<span class="mono section-sub">' + esc(meta.duration_sec) + "s</span>" : "")
                : '<span class="section-sub">' + esc(t("audio.no_wav_hint", "No voice WAV yet")) + "</span>";
            const audioBtns = isSubOnly ? "" :
              '<button class="btn btn-sm" data-act="line-import-wav" data-line-id="' + esc(ln.id) + '" data-line-idx="' + idx + '">' + esc(t("audio.import_wav_short", "Import WAV")) + "</button>" +
              '<button class="btn btn-sm" data-act="line-mock-voice" data-line-id="' + esc(ln.id) + '" data-line-idx="' + idx + '">' + esc(t("audio.voice_mock_short", "Mock Voice")) + "</button>";

            return '<article class="dialogue-card" data-line-id="' + esc(ln.id) + '">' +
              '<div class="dialogue-top">' +
                '<span class="pill mono">#' + (idx + 1) + "</span>" +
                '<input type="text" value="' + esc(ln.speaker || "") + '" data-orig="' + esc(ln.speaker || "") + '" data-blur="line-speaker" data-line-id="' + esc(ln.id) + '" data-line-idx="' + idx + '" placeholder="' + esc(t("audio.speaker_placeholder", "Speaker")) + '" />' +
                '<select data-change="line-assign-shot" data-line-id="' + esc(ln.id) + '" data-line-idx="' + idx + '" data-old-shot-id="' + esc(asgn.shotId) + '">' +
                  '<option value=""' + (!asgn.shotId ? " selected" : "") + '>' + esc(t("plan.badge.unassigned", "Unassigned")) + "</option>" +
                  shots.map((sh, si) =>
                    '<option value="' + esc(sh.id) + '"' + (asgn.shotId === sh.id ? " selected" : "") + ">Shot #" + (si + 1) + ": " + esc((sh.title || sh.id).slice(0, 36)) + "</option>"
                  ).join("") +
                "</select>" +
                '<div class="row">' +
                  (asgn.shotId
                    ? '<button class="btn btn-xs" data-act="line-offset-delta" data-shot-id="' + esc(asgn.shotId) + '" data-line-id="' + esc(ln.id) + '" data-shot-idx="' + asgn.shotIdx + '" data-line-idx="' + idx + '" data-offset="' + Math.max(0, asgn.offset - 6) + '">-6f</button>' +
                      '<input type="number" min="0" style="width:68px;text-align:center" value="' + asgn.offset + '" data-change="line-offset-input" data-shot-id="' + esc(asgn.shotId) + '" data-line-id="' + esc(ln.id) + '" data-shot-idx="' + asgn.shotIdx + '" data-line-idx="' + idx + '" />' +
                      '<span class="section-sub">f</span>' +
                      '<button class="btn btn-xs" data-act="line-offset-delta" data-shot-id="' + esc(asgn.shotId) + '" data-line-id="' + esc(ln.id) + '" data-shot-idx="' + asgn.shotIdx + '" data-line-idx="' + idx + '" data-offset="' + (asgn.offset + 6) + '">+6f</button>'
                    : '<span class="section-sub">-</span>') +
                "</div>" +
                '<div class="row" style="justify-content:flex-end">' +
                  pfPill +
                  '<button class="btn btn-xs btn-danger" data-act="line-delete" data-line-id="' + esc(ln.id) + '" data-line-idx="' + idx + '">' + esc(t("plan.delete_shot", "Delete")) + "</button>" +
                "</div>" +
              "</div>" +
              '<textarea rows="2" data-orig="' + esc(ln.text || "") + '" data-blur="line-text" data-line-id="' + esc(ln.id) + '" data-line-idx="' + idx + '" placeholder="' + esc(t("audio.dialogue_placeholder", "Dialogue text...")) + '">' + esc(ln.text || "") + "</textarea>" +
              '<div class="row-between">' +
                '<div class="row" style="flex:1;min-width:200px">' + audioEl + "</div>" +
                '<div class="row">' + audioBtns + "</div>" +
              "</div>" +
            "</article>";
          }).join("") +
        "</div>";

    const bgmHtml =
      '<section class="card">' +
        '<div class="section-head">' +
          '<div><h3 class="section-title">' + esc(t("audio.bgm_section", "Chapter BGM")) + "</h3>" +
          '<div class="section-sub">' + esc(t("audio.bgm_timeline", "BGM Regions & Ducking")) + "</div></div>" +
          '<button class="btn btn-sm btn-primary" data-act="bgm-mock">' + esc(t("audio.generate_bgm_mock", "Generate BGM (Mock)")) + "</button>" +
        "</div>" +
        (bgmRegions.length === 0
          ? '<div class="section-sub">No chapter BGM generated yet. Click Generate BGM (Mock) to synthesize a stereo bed.</div>'
          : '<div style="display:flex;flex-direction:column;gap:8px">' +
              bgmRegions.map((reg) =>
                '<div class="card-subtle row-between">' +
                  '<div>' +
                    '<div class="row"><span class="pill pill-standard">' + esc(reg.id) + '</span><span class="mono">' + esc(baseName(reg.audio && reg.audio.path)) + "</span></div>" +
                    '<div class="section-sub">Gain ' + esc(reg.gain_db) + " dB | Duck " + esc(reg.duck_db) + " dB | Fade " + esc(reg.fade_in_ms) + "/" + esc(reg.fade_out_ms) + " ms</div>" +
                  "</div>" +
                  (reg.audio && reg.audio.path && !d.is_demo
                    ? '<audio controls preload="metadata" src="' + esc(mediaUrl(reg.audio.path, reg.audio.sha256)) + '"></audio>'
                    : '<span class="pill">Mock Ref</span>') +
                "</div>"
              ).join("") +
            "</div>") +
      "</section>";

    const bgmCandHtml = V.renderBgmCandidatesSection ? V.renderBgmCandidatesSection() : "";
    return header + warnHtml + listHtml + bgmCandHtml + bgmHtml;
  }

  function chapterOffsets(shots, selIdx) {
    let globalStart = 0, chapterTotal = 0;
    shots.forEach((sh, i) => {
      const dur = Math.max(1, sh.duration_frames || 1);
      if (i < selIdx) globalStart += dur;
      chapterTotal += dur;
    });
    return { globalStart, chapterTotal };
  }

  function syncRepairDefaults(shot, totalFrames) {
    const r = S.repair;
    if (!shot) return;
    if (r.shotId !== shot.id) {
      r.shotId = shot.id;
      const maxF = Math.max(24, totalFrames || shot.duration_frames || 48);
      r.defectStart = Math.max(4, Math.floor(maxF * 0.25));
      r.defectEnd = Math.min(maxF - 2, Math.max(r.defectStart + 8, Math.floor(maxF * 0.55)));
      r.beforeAnchor = null;
      r.afterAnchor = null;
      r.selectedRepairId = null;
      r.selectedCandidateId = null;
      r.loopMode = null;
    }
  }

  function seamProgressFor(repairId, take) {
    const reviews = (S.data && S.data.seam_reviews) || {};
    if (!repairId || !take) return {};
    const hashKey = repairId + ":" + take.id + ":" + ((take.video && take.video.sha256) || "");
    const legacyKey = repairId + ":" + take.id;
    return reviews[hashKey] || reviews[legacyKey] || {};
  }

  function renderVideoTab() {
    const d = S.data;
    const proj = d.project || {};
    const fps = (proj.chapter && proj.chapter.fps) || 24;
    const shots = orderedShots();
    const takes = proj.takes || [];
    const repairs = proj.repairs || [];
    const selIdx = Math.min(S.selectedShotIdx, Math.max(0, shots.length - 1));
    const shot = shots[selIdx] || null;

    if (!shot) {
      return '<div class="card"><div class="section-sub">' + esc(t("video.no_shot", "No shot selected")) + "</div></div>";
    }

    const shotTakes = takes.filter((tk) => tk.shot_id === shot.id);
    const selectedTake = shotTakes.find((tk) => tk.id === shot.selected_take_id) || shotTakes[0] || null;
    const totalFrames = Math.max(24, (selectedTake && selectedTake.frame_count) || shot.duration_frames || 24);
    syncRepairDefaults(shot, totalFrames);

    const r = S.repair;
    const shotRepairs = repairs.filter((rp) => shotTakes.some((tk) => tk.id === rp.base_take_id));
    let activeRepair = shotRepairs.find((rp) => rp.id === r.selectedRepairId)
      || shotRepairs.find((rp) => rp.id === d.active_repair_id)
      || shotRepairs[shotRepairs.length - 1]
      || null;
    if (activeRepair) r.selectedRepairId = activeRepair.id;

    const candIds = activeRepair ? (activeRepair.candidate_take_ids || []) : [];
    const candTakes = candIds.map((cid) => takes.find((tk) => tk.id === cid)).filter(Boolean);
    let activeCand = candTakes.find((tk) => tk.id === r.selectedCandidateId)
      || candTakes[candTakes.length - 1]
      || null;
    if (activeCand) r.selectedCandidateId = activeCand.id;

    const activePlayerTake = (r.loopMode && activeCand) ? activeCand : (activeCand && r.previewCandidate ? activeCand : selectedTake);
    const hasRealVideo = activePlayerTake && activePlayerTake.video && activePlayerTake.video.path && !d.is_demo;

    const anchors = d.last_anchors && d.last_anchors.shot_id === shot.id && selectedTake && d.last_anchors.base_take_id === selectedTake.id
      ? d.last_anchors
      : null;

    const stripHtml =
      '<div class="video-shot-strip" aria-label="All Shots">' +
        shots.map((sh, i) => {
          const appr = sh.approved_take_id && sh.selected_take_id === sh.approved_take_id;
          const durSec = Math.max(1, Math.round((sh.duration_frames || fps) / fps));
          return '<div class="strip-card' + (i === selIdx ? " selected" : "") + '" data-act="shot-select" data-shot-id="' + esc(sh.id) + '" data-shot-idx="' + i + '">' +
            '<div class="row-between" style="margin-bottom:4px">' +
              '<span class="mono section-sub">#' + (i + 1) + " | " + durSec + "s</span>" +
              '<span class="pill ' + tierPillClass(sh.quality_tier) + '">' + esc(tierLabel(sh.quality_tier)) + "</span>" +
            "</div>" +
            '<div class="shot-item-title" style="font-size:12.5px">' + esc(sh.title || sh.id) + "</div>" +
            '<div class="row">' +
              (appr
                ? '<span class="pill pill-ok">' + esc(t("plan.badge.approved", "Approved")) + "</span>"
                : (sh.selected_take_id ? '<span class="pill pill-standard">Take</span>' : '<span class="pill">No Take</span>')) +
            "</div>" +
          "</div>";
        }).join("") +
      "</div>";

    const approved = shot.approved_take_id && shot.selected_take_id === shot.approved_take_id;
    const { globalStart, chapterTotal } = chapterOffsets(shots, selIdx);
    const dStartPct = ((r.defectStart / totalFrames) * 100).toFixed(2);
    const dWidthPct = (Math.max(1, r.defectEnd - r.defectStart) / totalFrames * 100).toFixed(2);

    const leftCol =
      '<section class="card" style="display:flex;flex-direction:column;gap:11px">' +
        '<div class="row-between">' +
          '<div>' +
            '<h3 class="section-title">#' + (selIdx + 1) + " " + esc(shot.title || shot.id) + "</h3>" +
            '<div class="section-sub">' + totalFrames + "f (" + fmtTimecode(totalFrames, fps) + ") | Target: " + esc(tierLabel(shot.quality_tier)) + "</div>" +
          "</div>" +
          '<span class="pill ' + (approved ? "pill-ok" : "pill-warn") + '">' + esc(approved ? t("plan.badge.approved", "Approved") : t("plan.badge.unapproved", "Unapproved")) + "</span>" +
        "</div>" +
        '<div class="video-player-box">' +
          (hasRealVideo
            ? '<video id="studio-video" controls preload="metadata" src="' + esc(mediaUrl(activePlayerTake.video.path, activePlayerTake.video.sha256)) + '"></video>'
            : '<div class="section-sub" style="padding:20px;text-align:center">' +
                esc(selectedTake ? ("Take ready: " + selectedTake.video.path + (d.is_demo ? " (Demo Mode)" : "")) : t("video.no_take", "No video take yet. Import MP4 or Render Tier (Mock).")) +
              "</div>") +
        "</div>" +
        '<div class="row-between">' +
          '<div class="row">' +
            '<span id="video-frame-readout" class="pill mono">' + esc(shot.id) + " 0f/" + totalFrames + " | Global " + globalStart + "/" + chapterTotal + " @ " + fps + "fps</span>" +
            '<button class="btn btn-xs" data-act="video-step" data-delta="-1">' + esc(t("video.step_back", "-1f")) + "</button>" +
            '<button class="btn btn-xs" data-act="video-step" data-delta="1">' + esc(t("video.step_fwd", "+1f")) + "</button>" +
            '<button class="btn btn-xs" data-act="video-mark-defect" data-edge="start">Mark In</button>' +
            '<button class="btn btn-xs" data-act="video-mark-defect" data-edge="end">Mark Out</button>' +
          "</div>" +
          (r.loopMode ? '<span class="pill pill-warn">Looping ' + esc(r.loopMode) + ' seam +-1s</span>' : "") +
        "</div>" +
        '<div class="row-between">' +
          '<select style="max-width:260px" data-change="video-select-take" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" ' + (shotTakes.length === 0 ? "disabled" : "") + ">" +
            (shotTakes.length === 0
              ? "<option>No takes</option>"
              : shotTakes.map((tk) =>
                  '<option value="' + esc(tk.id) + '"' + (selectedTake && tk.id === selectedTake.id ? " selected" : "") + ">" +
                    esc(tk.id + " [" + (tk.quality_tier || tk.origin) + "]") +
                  "</option>"
                ).join("")) +
          "</select>" +
          '<div class="row">' +
            '<button class="btn btn-sm" data-act="video-import" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '">' + esc(t("video.import_video", "Import Video")) + "</button>" +
            '<button class="btn btn-sm" data-act="video-mock-shot" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '">' + esc(t("video.shot_mock_short", "Render Tier (Mock)")) + "</button>" +
            (V.renderLiveGpuControls ? V.renderLiveGpuControls(d, shot, selIdx) : "") +
            '<button class="btn btn-sm btn-ok" data-act="video-approve" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" data-expected-take-id="' + esc(activePlayerTake ? activePlayerTake.id : "") + '" ' + (!selectedTake ? "disabled" : "") + ">" + esc(t("video.repair.approve", "Approve")) + "</button>" +
          "</div>" +
        "</div>" +
        (V.renderFirstFrameSection ? V.renderFirstFrameSection(shot) : "") +
        '<div class="card-subtle">' +
          '<div class="row-between"><strong>Defect Range (0-based)</strong><span id="defect-range-label" class="mono">In ' + r.defectStart + "f .. Out " + r.defectEnd + "f</span></div>" +
          '<div class="defect-bar"><div id="defect-bar-fill" class="defect-bar-fill" style="left:' + dStartPct + "%;width:" + dWidthPct + '%"></div></div>' +
          '<div class="row">' +
            '<label style="flex:1;font-size:12px">Start ' + r.defectStart + 'f<input type="range" min="0" max="' + Math.max(1, totalFrames - 2) + '" value="' + r.defectStart + '" data-input="defect-start" data-max="' + totalFrames + '" /></label>' +
            '<label style="flex:1;font-size:12px">End ' + r.defectEnd + 'f<input type="range" min="1" max="' + Math.max(1, totalFrames - 1) + '" value="' + r.defectEnd + '" data-input="defect-end" data-max="' + totalFrames + '" /></label>' +
          "</div>" +
        "</div>" +
      "</section>";

    const seamProg = activeRepair && activeCand ? seamProgressFor(activeRepair.id, activeCand) : {};
    const isKeepAfterRepair = !activeRepair || (activeRepair.after && activeRepair.after.mode === "keep_after");
    const needAfter = isKeepAfterRepair;
    const beforeOk = Boolean(seamProg.before_checked);
    const afterOk = !needAfter || Boolean(seamProg.after_checked);
    const seamFailed = Boolean(seamProg.seam_failed);
    const warnAcked = Boolean(seamProg.warning_acknowledged);
    const canAdopt = Boolean(activeRepair && activeCand && beforeOk && afterOk && (!seamFailed || warnAcked));

    const step1Html =
      '<div class="repair-step">' +
        '<div class="row-between">' +
          '<span class="repair-step-title">' + esc(t("video.repair.step1", "Step 1. Pick Clean Anchors")) + "</span>" +
          '<button class="btn btn-xs btn-primary" data-act="repair-extract-anchors" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" ' + (!selectedTake || d.is_demo ? "disabled" : "") + ">" + esc(t("video.repair.pick_anchors", "Extract Anchors")) + "</button>" +
        "</div>" +
        '<div class="row"><span class="pill">Before: ' + (r.beforeAnchor != null ? ("#" + r.beforeAnchor) : "Unpicked") + "</span>" +
        (r.keepAfter ? '<span class="pill">After: ' + (r.afterAnchor != null ? ("#" + r.afterAnchor) : "Unpicked") + "</span>" : '<span class="pill">Regen to Cut</span>') + "</div>" +
        (anchors
          ? '<div><div class="section-sub">Before Candidates</div><div class="anchor-strip">' +
              (anchors.before || []).map((c) =>
                '<div class="anchor-thumb' + (r.beforeAnchor === c.frame ? " picked" : "") + '" data-act="repair-pick-before" data-frame="' + c.frame + '">' +
                  '<img src="' + esc(c.url) + '" alt="Before #' + c.frame + '" />' +
                  '<div class="anchor-thumb-cap">#' + c.frame + (c.recommended ? " [Rec]" : "") + "</div>" +
                "</div>"
              ).join("") +
            "</div>" +
            (r.keepAfter
              ? '<div class="section-sub" style="margin-top:6px">After Candidates</div><div class="anchor-strip">' +
                  (anchors.after || []).map((c) =>
                    '<div class="anchor-thumb' + (r.afterAnchor === c.frame ? " picked" : "") + '" data-act="repair-pick-after" data-frame="' + c.frame + '">' +
                      '<img src="' + esc(c.url) + '" alt="After #' + c.frame + '" />' +
                      '<div class="anchor-thumb-cap">#' + c.frame + (c.recommended ? " [Rec]" : "") + "</div>" +
                    "</div>"
                  ).join("") +
                "</div>"
              : "") +
            "</div>"
          : '<div class="section-sub">Extract clean anchor thumbnails around the defect range, then click to pick Before / After frames.</div>') +
      "</div>";

    const step2Html =
      '<div class="repair-step">' +
        '<span class="repair-step-title">' + esc(t("video.repair.step2", "Step 2. Repair Branch")) + "</span>" +
        '<div class="segmented">' +
          '<button class="seg-btn' + (r.keepAfter ? " active" : "") + '" data-act="repair-branch" data-keep="1">' + esc(t("video.repair.keep_after", "Keep After")) + "</button>" +
          '<button class="seg-btn' + (!r.keepAfter ? " active" : "") + '" data-act="repair-branch" data-keep="0">' + esc(t("video.repair.regen_to_cut", "Regenerate to Cut")) + "</button>" +
        "</div>" +
        (!r.keepAfter
          ? '<div class="row">' +
              '<button class="btn btn-xs" data-act="repair-pick-keyframe">' + esc(t("video.repair.pick_keyframe", "Pick Keyframe")) + "</button>" +
              '<span class="mono section-sub">' + esc(r.keyframePath ? baseName(r.keyframePath) : "No keyframe PNG selected") + "</span>" +
            "</div>"
          : "") +
        '<textarea rows="2" data-input="repair-instruction" placeholder="' + esc(t("video.repair.instruction_placeholder", "Describe what to fix in this range...")) + '">' + esc(r.instruction) + "</textarea>" +
      "</div>";

    const step3Html =
      '<div class="repair-step">' +
        '<span class="repair-step-title">' + esc(t("video.repair.step3", "Step 3. Candidates & Seam Check")) + "</span>" +
        '<div class="row">' +
          '<button class="btn btn-xs btn-primary" data-act="repair-splice-mock" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" ' + (!selectedTake || d.is_demo ? "disabled" : "") + ">" + esc(t("video.repair.generate_candidate_mock", "Generate Repair (Mock)")) + "</button>" +
          '<button class="btn btn-xs" data-act="repair-splice-import" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" ' + (!selectedTake || d.is_demo ? "disabled" : "") + ">" + esc(t("video.import_candidate", "Import Candidate")) + "</button>" +
        "</div>" +
        (candTakes.length === 0
          ? '<div class="section-sub">No repair candidates spliced yet.</div>'
          : '<div class="row">' +
              candTakes.map((ct, ci) => {
                const sp = seamProgressFor(activeRepair.id, ct);
                const isSel = activeCand && ct.id === activeCand.id;
                return '<button class="btn btn-xs ' + (isSel ? "btn-primary" : "") + '" data-act="repair-select-cand" data-cand-id="' + esc(ct.id) + '">' +
                  "Cand " + (ci + 1) + (sp.seam_failed ? " [FAIL]" : " [OK]") +
                "</button>";
              }).join("") +
            "</div>" +
            '<div class="row">' +
              '<button class="btn btn-xs ' + (beforeOk ? "btn-ok" : "") + '" data-act="repair-loop" data-which="before">' +
                esc(beforeOk ? t("video.loop_before_ok", "Before +-1s [Verified]") : t("video.repair.loop_before", "Loop Before +-1s")) +
              "</button>" +
              (needAfter
                ? '<button class="btn btn-xs ' + (afterOk ? "btn-ok" : "") + '" data-act="repair-loop" data-which="after">' +
                    esc(afterOk ? t("video.loop_after_ok", "After +-1s [Verified]") : t("video.repair.loop_after", "Loop After +-1s")) +
                  "</button>"
                : '<span class="section-sub">After seam N/A</span>') +
              (r.loopMode ? '<button class="btn btn-xs btn-warn" data-act="repair-stop-loop">' + esc(t("video.repair.stop_loop", "Stop Loop")) + "</button>" : "") +
            "</div>") +
      "</div>";

    const step4Html =
      '<div class="repair-step">' +
        '<span class="repair-step-title">' + esc(t("video.repair.step4", "Step 4. Adopt & Approve")) + "</span>" +
        (activeCand
          ? '<div class="row">' +
              '<span class="pill ' + (beforeOk ? "pill-ok" : "pill-warn") + '">Before Seam: ' + (beforeOk ? "Verified" : "Unchecked") + "</span>" +
              (needAfter ? '<span class="pill ' + (afterOk ? "pill-ok" : "pill-warn") + '">After Seam: ' + (afterOk ? "Verified" : "Unchecked") + "</span>" : "") +
              '<span class="pill ' + (seamFailed ? "pill-danger" : "pill-ok") + '">' + esc(seamFailed ? t("video.repair.seam_fail", "Seam: FAIL") : t("video.repair.seam_pass", "Seam: PASS")) + "</span>" +
            "</div>" +
            (seamFailed
              ? '<div class="seam-fail-box">' +
                  "<strong>" + esc(t("video.repair.seam_warn_title", "WARNING: Seam Check Failed")) + "</strong>" +
                  '<div class="section-sub">' + esc(seamProg.seam_detail || t("video.repair.seam_warn_default", "")) + "</div>" +
                  '<button class="btn btn-xs ' + (warnAcked ? "btn-ok" : "btn-danger") + '" data-act="repair-ack-warn" ' + (warnAcked ? "disabled" : "") + ">" +
                    esc(warnAcked ? t("video.repair.seam_acked", "Seam Warning Acknowledged") : t("video.repair.seam_ack", "Acknowledge Seam Warning")) +
                  "</button>" +
                "</div>"
              : "")
          : '<div class="section-sub">Splice and review a candidate before adopting.</div>') +
        '<div class="row">' +
          '<button class="btn btn-sm btn-primary" data-act="repair-adopt" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" ' + (!canAdopt ? "disabled" : "") + ">" +
            esc(canAdopt ? t("video.repair.adopt_ready", "Adopt Candidate") : (seamFailed && !warnAcked ? t("video.repair.adopt_blocked_warn", "Acknowledge Seam Warning First") : t("video.repair.adopt_blocked_loop", "Adopt (Review Seams First)"))) +
          "</button>" +
          '<button class="btn btn-sm btn-ok" data-act="video-approve" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" data-expected-take-id="' + esc(activePlayerTake ? activePlayerTake.id : "") + '" ' + (!selectedTake ? "disabled" : "") + ">" + esc(t("video.repair.approve", "Approve")) + "</button>" +
          '<button class="btn btn-sm" data-act="tab" data-tab="export">' + esc(t("stepper.next_export", "Next: Export ->")) + "</button>" +
        "</div>" +
      "</div>";

    const rightCol =
      '<section class="card" style="display:flex;flex-direction:column;gap:10px">' +
        '<h3 class="section-title">' + esc(t("video.repair.title", "4-Step Frame-Anchored Repair")) + "</h3>" +
        step1Html + step2Html + step3Html + step4Html +
      "</section>";

    return stripHtml + '<div class="video-workspace">' + leftCol + rightCol + "</div>";
  }

  function afterRenderVideoTab() {
    const vid = document.getElementById("studio-video");
    if (!vid || !S.data) return;
    const fps = (S.data.project && S.data.project.chapter && S.data.project.chapter.fps) || 24;
    const shots = orderedShots();
    const selIdx = Math.min(S.selectedShotIdx, Math.max(0, shots.length - 1));
    const shot = shots[selIdx];
    const totalFrames = Math.max(1, (shot && shot.duration_frames) || 24);
    const { globalStart, chapterTotal } = chapterOffsets(shots, selIdx);

    vid.addEventListener("timeupdate", () => {
      const readout = document.getElementById("video-frame-readout");
      const frame = Math.max(0, Math.min(totalFrames - 1, Math.floor((vid.currentTime || 0) * fps + 1e-6)));
      if (readout && shot) readout.textContent = shot.id + " " + frame + "f/" + totalFrames + " | Global " + (globalStart + frame) + "/" + chapterTotal + " @ " + fps + "fps";

      const r = S.repair;
      if (r.loopMode && r.loopEndSec > r.loopStartSec) {
        if (vid.currentTime >= r.loopEndSec - 0.04) {
          vid.currentTime = r.loopStartSec;
          if (r.loopArmed && r.selectedRepairId && r.selectedCandidateId) {
            r.loopArmed = false;
            const which = r.loopMode;
            r.loopMode = null;
            vid.pause();
            apiPost("/api/repair/seam-check", {
              repair_id: r.selectedRepairId,
              take_id: r.selectedCandidateId,
              which: which
            });
          }
        }
      }
    });

    if (S.repair.loopMode && S.repair.loopArmed) {
      const startLoop = () => {
        const dur = isFinite(vid.duration) && vid.duration > 0 ? vid.duration : (totalFrames / fps);
        S.repair.loopEndSec = Math.min(dur, Math.max(S.repair.loopStartSec + 0.35, S.repair.loopEndSec));
        vid.currentTime = Math.min(S.repair.loopStartSec, Math.max(0, dur - 0.35));
        const p = vid.play();
        if (p && p.catch) p.catch(() => {});
      };
      if (vid.readyState >= 1) startLoop();
      else vid.addEventListener("loadedmetadata", startLoop, { once: true });
    }
  }

  function renderExportTab() {
    const d = S.data;
    const proj = d.project || {};
    const ch = proj.chapter || {};
    const fps = ch.fps || 24;
    const shots = orderedShots();
    const ts = d.tier_summary || {};
    const imp = d.change_impact || {};
    const unassigned = d.unassigned_line_ids || [];
    const violations = d.line_timing_violations || [];
    const exp = d.export_summary || null;

    const missingTakes = shots.filter((sh) => !sh.selected_take_id).length;
    const unapproved = shots.filter((sh) => !(sh.approved_take_id && sh.selected_take_id === sh.approved_take_id)).length;
    const perShot = ts.per_shot || [];
    const mockOnly = perShot.filter((ps) => ps.status && ps.status.status === "mock_only").length;
    const seamFailed = perShot.filter((ps) => ps.status && ps.status.status === "seam_failed").length;
    const staleCount = imp.stale_shot_count || 0;

    const checks = [
      { ok: missingTakes === 0 && shots.length > 0, label: missingTakes === 0 ? "All shots have video takes" : tf("export.blocker_missing_video", { count: missingTakes }) },
      { ok: unapproved === 0 && shots.length > 0, label: unapproved === 0 ? "All shots approved" : tf("export.blocker_unapproved", { count: unapproved }) },
      { ok: staleCount === 0, label: staleCount === 0 ? "Change impact is fresh" : tf("export.blocker_stale", { count: staleCount }) },
      { ok: mockOnly === 0, label: mockOnly === 0 ? "No mock-only video takes" : tf("export.blocker_mock_only", { count: mockOnly }) },
      { ok: seamFailed === 0, label: seamFailed === 0 ? "No unacknowledged seam warnings" : tf("export.blocker_seam_failed", { count: seamFailed }) },
      { ok: unassigned.length === 0 && violations.length === 0, label: (unassigned.length === 0 && violations.length === 0) ? "Dialogue assignments & timings valid" : ("Unassigned lines: " + unassigned.length + " | Timing warnings: " + violations.length) }
    ];

    const parts = d.chapter_part_labels || [];
    const curPart = parts.includes(S.exportPart) ? S.exportPart : "";
    const partSelectHtml = parts.length > 0
      ? '<select class="btn" data-change="export-part-select" aria-label="Export Part">' +
          '<option value=""' + (curPart === "" ? " selected" : "") + ">" + esc(t("export.part_all", "All Chapter")) + "</option>" +
          parts.map((p) => '<option value="' + esc(p) + '"' + (curPart === p ? " selected" : "") + ">" + esc(p) + "</option>").join("") +
        "</select>"
      : "";
    return '<div class="card row-between" style="margin-bottom:14px">' +
      '<div><h2 class="section-title">' + esc(tf("export.title", { shots: shots.length, frames: d.total_frames || 0, tc: fmtTimecode(d.total_frames || 0, fps) })) + "</h2>" +
      '<div class="section-sub">' + esc(tf("export.resolution", { w: ch.width || 1280, h: ch.height || 720, fps: fps })) + "</div></div>" +
      '<div class="row">' + partSelectHtml +
        '<button class="btn" data-act="export-draft" ' + (shots.length === 0 ? "disabled" : "") + ">" + esc(t("export.draft_preview", "Export Draft Preview")) + "</button>" +
        '<button class="btn btn-primary" data-act="export-final" ' + (shots.length === 0 ? "disabled" : "") + ">" + esc(t("export.final_master", "Export Final Master")) + "</button>" +
      "</div>" +
    "</div>" +
    '<div class="export-grid">' +
      '<section class="card" style="display:flex;flex-direction:column;gap:8px">' +
        '<h3 class="section-title">' + esc(t("export.checklist_title", "Readiness Checklist")) + "</h3>" +
        checks.map((ck) =>
          '<div class="check-row"><span class="check-dot ' + (ck.ok ? "ok" : "warn") + '"></span><div>' + esc(ck.label) + "</div></div>"
        ).join("") +
        '<div class="section-sub" style="margin-top:6px">' + esc(t("export.advisory", "")) + "</div>" +
      "</section>" +
      '<section class="card" style="display:flex;flex-direction:column;gap:10px">' +
        '<h3 class="section-title">' + esc(t("export.verify_title", "Verification Status")) + "</h3>" +
        (exp
          ? '<div class="row">' +
              '<span class="pill ' + (exp.verified_ok ? "pill-ok" : "pill-danger") + '">' + esc(exp.verified_ok ? t("export.verify_pass", "Verified") : "Failed") + "</span>" +
              '<span class="pill">' + esc(exp.mode) + "</span>" +
            "</div>" +
            '<div class="mono section-sub">' + esc(exp.output_mp4) + "</div>" +
            '<div class="section-sub">Frames: ' + exp.probed_frames + " / " + exp.total_frames + " | Voices: " + exp.voice_count + " | BGM: " + exp.bgm_count + "</div>" +
            '<div class="video-player-box"><video controls preload="metadata" src="' + esc(exp.media_url) + '?t=' + Date.now() + '"></video></div>'
          : '<div class="section-sub">' + esc(t("export.verify_pending", "Not exported yet.")) + "</div>") +
      "</section>" +
    "</div>";
  }

  async function handleAudioVideoAction(act, el) {
    if (act === "audio-add-line") {
      await apiPost("/api/line/add", { speaker: "Narrator", text: "New dialogue line..." });
      return true;
    }
    if (act === "line-delete") { await apiPost("/api/line/delete", linePayload(el)); return true; }
    if (act === "line-mock-voice") { await apiPost("/api/line/mock-voice", linePayload(el)); return true; }
    if (act === "line-import-wav") {
      const lineId = el.dataset.lineId || "";
      await openPicker({
        kind: "wav",
        mode: "file",
        title: t("picker.title.voice", "Import Voice WAV"),
        onSelect: async (p) => { await apiPost("/api/line/import-wav", linePayload(lineId, { src_path: p })); }
      });
      return true;
    }
    if (act === "bgm-mock") {
      await apiPost("/api/bgm/mock", {});
      return true;
    }
    if (act === "video-step") {
      const vid = document.getElementById("studio-video");
      const fps = (S.data && S.data.project && S.data.project.chapter && S.data.project.chapter.fps) || 24;
      const shots = orderedShots();
      const shot = shots[Math.min(S.selectedShotIdx, Math.max(0, shots.length - 1))];
      const totalFrames = Math.max(1, (shot && shot.duration_frames) || 24);
      if (vid) {
        vid.pause();
        const delta = parseInt(el.dataset.delta || "0", 10);
        const curF = Math.max(0, Math.min(totalFrames - 1, Math.floor((vid.currentTime || 0) * fps + 1e-6)));
        const nextF = Math.max(0, Math.min(totalFrames - 1, curF + delta));
        vid.currentTime = nextF / fps;
      }
      return true;
    }
    if (act === "video-mark-defect") {
      const vid = document.getElementById("studio-video");
      const fps = (S.data && S.data.project && S.data.project.chapter && S.data.project.chapter.fps) || 24;
      const shots = orderedShots();
      const shot = shots[Math.min(S.selectedShotIdx, Math.max(0, shots.length - 1))];
      const totalFrames = Math.max(1, (shot && shot.duration_frames) || 24);
      const frame = vid ? Math.max(0, Math.min(totalFrames - 1, Math.floor((vid.currentTime || 0) * fps + 1e-6))) : S.repair.defectStart;
      if (el.dataset.edge === "start") {
        S.repair.defectStart = Math.min(frame, Math.max(0, totalFrames - 2));
        if (S.repair.defectEnd <= S.repair.defectStart) S.repair.defectEnd = Math.min(totalFrames - 1, S.repair.defectStart + 6);
      } else {
        S.repair.defectEnd = Math.min(totalFrames - 1, Math.max(S.repair.defectStart + 1, frame));
      }
      render();
      return true;
    }
    if (act === "video-import") {
      const shotId = el.dataset.shotId || "";
      await openPicker({
        kind: "mp4",
        mode: "file",
        title: t("picker.title.video", "Import Shot Video (.mp4)"),
        onSelect: async (p) => { await apiPost("/api/video/import", shotPayload(shotId, { src_path: p })); }
      });
      return true;
    }
    if (act === "video-mock-shot") { await apiPost("/api/video/mock-shot", shotPayload(el)); return true; }
    if (V.handleLiveGpuAction && (await V.handleLiveGpuAction(act, el))) return true;
    if (act === "video-approve") {
      const expectedTakeId = el.dataset.expectedTakeId || "";
      const payload = shotPayload(el, expectedTakeId ? { expected_take_id: expectedTakeId } : {});
      const ok = await apiPost("/api/video/approve", payload);
      if (!ok) {
        try { hydrateState(await apiGet("/api/state")); } catch (_) {}
        render();
      }
      return true;
    }
    if (act === "repair-extract-anchors") {
      await apiPost("/api/repair/anchors", shotPayload(el, {
        defect_start: S.repair.defectStart,
        defect_end: S.repair.defectEnd
      }));
      return true;
    }
    if (act === "repair-pick-before") {
      S.repair.beforeAnchor = parseInt(el.dataset.frame || "0", 10);
      render();
      return true;
    }
    if (act === "repair-pick-after") {
      S.repair.afterAnchor = parseInt(el.dataset.frame || "0", 10);
      render();
      return true;
    }
    if (act === "repair-branch") {
      S.repair.keepAfter = el.dataset.keep === "1";
      render();
      return true;
    }
    if (act === "repair-pick-keyframe") {
      await openPicker({
        kind: "png",
        mode: "file",
        title: t("picker.title.keyframe", "Select Keyframe Image (.png)"),
        onSelect: async (p) => { S.repair.keyframePath = p; render(); }
      });
      return true;
    }
    if (act === "repair-splice-mock" || act === "repair-splice-import") {
      const shotId = el.dataset.shotId || "";
      const anc = S.data && S.data.last_anchors;
      const beforeA = S.repair.beforeAnchor != null ? S.repair.beforeAnchor : (anc && anc.recommended_before != null ? anc.recommended_before : Math.max(0, S.repair.defectStart - 4));
      const afterA = S.repair.afterAnchor != null ? S.repair.afterAnchor : (anc && anc.recommended_after != null ? anc.recommended_after : (S.repair.defectEnd + 4));
      const runSplice = async (candPath) => {
        const body = shotPayload(shotId, {
          defect_start: S.repair.defectStart,
          defect_end: S.repair.defectEnd,
          before_anchor: beforeA,
          keep_after: S.repair.keepAfter,
          after_anchor: S.repair.keepAfter ? afterA : undefined,
          keyframe_path: S.repair.keepAfter ? undefined : S.repair.keyframePath,
          instruction: S.repair.instruction || "Frame-anchored repair splice",
          mock_bridge: !candPath,
          candidate_path: candPath || undefined
        });
        const res = await apiPost("/api/repair/splice", body);
        if (res && res.report) {
          S.repair.selectedRepairId = res.report.repair_id;
          S.repair.selectedCandidateId = res.report.candidate_take_id;
          S.repair.previewCandidate = true;
          render();
        }
      };
      if (act === "repair-splice-mock") {
        await runSplice(null);
      } else {
        await openPicker({
          kind: "mp4",
          mode: "file",
          title: t("picker.title.candidate", "Import Repair Candidate (.mp4)"),
          onSelect: runSplice
        });
      }
      return true;
    }
    if (act === "repair-select-cand") {
      S.repair.selectedCandidateId = el.dataset.candId || null;
      S.repair.previewCandidate = true;
      S.repair.loopMode = null;
      render();
      return true;
    }
    if (act === "repair-loop") {
      const which = el.dataset.which || "before";
      const proj = (S.data && S.data.project) || {};
      const fps = (proj.chapter && proj.chapter.fps) || 24;
      const rep = (proj.repairs || []).find((rp) => rp.id === S.repair.selectedRepairId);
      if (!rep || !S.repair.selectedCandidateId) return true;
      const seamFrame = which === "after"
        ? ((rep.after && rep.after.frame) || S.repair.defectEnd)
        : (rep.before_frame != null ? rep.before_frame : S.repair.defectStart);
      S.repair.previewCandidate = true;
      S.repair.loopMode = which;
      S.repair.loopStartSec = Math.max(0, (seamFrame - fps) / fps);
      S.repair.loopEndSec = (seamFrame + fps) / fps;
      S.repair.loopArmed = true;
      toast("Playing " + which + " seam +-1s loop (1 full revolution marks verified)...", "info");
      render();
      return true;
    }
    if (act === "repair-stop-loop") {
      S.repair.loopMode = null;
      S.repair.loopArmed = false;
      const vid = document.getElementById("studio-video");
      if (vid) vid.pause();
      render();
      return true;
    }
    if (act === "repair-ack-warn") {
      if (!S.repair.selectedRepairId || !S.repair.selectedCandidateId) return true;
      await apiPost("/api/repair/ack-warning", { repair_id: S.repair.selectedRepairId, take_id: S.repair.selectedCandidateId });
      return true;
    }
    if (act === "repair-adopt") {
      if (!S.repair.selectedRepairId || !S.repair.selectedCandidateId) return true;
      const res = await apiPost("/api/repair/adopt", shotPayload(el, { repair_id: S.repair.selectedRepairId, take_id: S.repair.selectedCandidateId }));
      if (res) { S.repair.previewCandidate = false; render(); }
      return true;
    }
    if (act === "export-final" || act === "export-draft") {
      const payload = S.exportPart ? { part: S.exportPart } : {};
      await apiPost(act === "export-final" ? "/api/export/final" : "/api/export/draft", payload);
      return true;
    }
    return false;
  }

  async function handleAudioVideoChange(act, el) {
    if (act === "export-part-select") { S.exportPart = el.value || ""; return true; }
    if (act === "line-assign-shot") {
      const lineId = el.dataset.lineId || "";
      const oldShotId = el.dataset.oldShotId || "";
      const newShotId = el.value || "";
      if (!lineId || oldShotId === newShotId) return true;
      if (oldShotId) {
        const un = await apiPost("/api/line/assign", { shot_id: oldShotId, line_id: lineId, assign: false }, { silent: Boolean(newShotId) });
        if (!un) return true;
      }
      if (newShotId) {
        await apiPost("/api/line/assign", { shot_id: newShotId, line_id: lineId, assign: true });
      }
      return true;
    }
    if (act === "line-offset-input") {
      const off = Math.max(0, parseInt(el.value || "0", 10) || 0);
      await apiPost("/api/line/offset", shotPayload(el, linePayload(el, { offset_frames: off })), { silent: true });
      return true;
    }
    if (act === "video-select-take") {
      S.repair.previewCandidate = false;
      S.repair.loopMode = null;
      await apiPost("/api/video/select-take", shotPayload(el, { take_id: el.value }));
      return true;
    }
    return false;
  }

  async function handleAudioVideoBlur(act, el) {
    if (el.value === (el.dataset.orig || "")) return true;
    if (act === "line-speaker") { await apiPost("/api/line/update", linePayload(el, { speaker: el.value }), { silent: true }); return true; }
    if (act === "line-text") { await apiPost("/api/line/update", linePayload(el, { text: el.value }), { silent: true }); return true; }
    return false;
  }

  function handleAudioVideoInput(act, el) {
    if (act === "repair-instruction") {
      S.repair.instruction = el.value;
      return;
    }
    if (act === "defect-start" || act === "defect-end") {
      const maxF = parseInt(el.dataset.max || "48", 10) || 48;
      const val = Math.max(0, parseInt(el.value || "0", 10) || 0);
      if (act === "defect-start") {
        S.repair.defectStart = Math.min(val, Math.max(0, S.repair.defectEnd - 1));
      } else {
        S.repair.defectEnd = Math.max(val, Math.min(maxF - 1, S.repair.defectStart + 1));
      }
      const lbl = document.getElementById("defect-range-label");
      if (lbl) lbl.textContent = "In " + S.repair.defectStart + "f .. Out " + S.repair.defectEnd + "f";
      const fill = document.getElementById("defect-bar-fill");
      if (fill) {
        fill.style.left = ((S.repair.defectStart / maxF) * 100).toFixed(2) + "%";
        fill.style.width = ((Math.max(1, S.repair.defectEnd - S.repair.defectStart) / maxF) * 100).toFixed(2) + "%";
      }
    }
  }

  Object.assign(V, {
    renderAudioTab, renderVideoTab, afterRenderVideoTab, renderExportTab,
    handleAudioVideoAction, handleAudioVideoChange, handleAudioVideoBlur, handleAudioVideoInput
  });
})();
"#####;
