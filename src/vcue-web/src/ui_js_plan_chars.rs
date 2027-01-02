//! Tab 1 (`1. Plan & Shots`) and Tab 2 (`2. Characters`) studio UI embedded in pure Rust.

pub const JS_PLAN_CHARS: &str = r#####"(function () {
  const V = window.VCUE;
  const { S, esc, t, tf, fmtTimecode, mediaUrl, orderedShots, shotById, selectShotByIdx, selectShotById, shotPayload, linePayload, sheetPayload, tierLabel, tierPillClass, toast, apiPost, openPicker, render } = V;

  function renderPlanTab() {
    const d = S.data;
    const proj = d.project || {};
    const fps = (proj.chapter && proj.chapter.fps) || 24;
    const shots = orderedShots();
    const lines = proj.lines || [];
    const sheets = proj.sheets || [];
    const lineById = new Map(lines.map((l, idx) => [l.id, { line: l, idx }]));
    const sheetById = new Map(sheets.map((sh, idx) => [sh.id, { sheet: sh, idx }]));
    const ts = d.tier_summary || { draft_shots: 0, standard_shots: 0, highlight_shots: 0, ready_shots: 0 };
    const imp = d.change_impact || {};
    const shotStatuses = imp.shot_statuses || {};

    const selIdx = Math.min(S.selectedShotIdx, Math.max(0, shots.length - 1));
    const shot = shots[selIdx] || null;

    const headerBar =
      '<div class="card row-between">' +
        '<div>' +
          '<div class="section-title">' +
            esc(shots.length === 0
              ? t("plan.header_empty", "Plan & Shots")
              : tf("plan.header_summary", {
                  title: (proj.chapter && proj.chapter.title) || "Untitled",
                  shots: shots.length,
                  tc: fmtTimecode(d.total_frames || 0, fps)
                })) +
          "</div>" +
          '<div class="section-sub">' +
            esc(tf("plan.tier_progress", {
              draft: ts.draft_shots || 0,
              standard: ts.standard_shots || 0,
              highlight: ts.highlight_shots || 0,
              ready: ts.ready_shots || 0,
              total: shots.length
            })) +
          "</div>" +
        "</div>" +
        '<div class="row">' +
          '<button class="btn btn-sm" data-act="browse-plan">' + esc(t("plan.import_md", "Import Plan (.md)")) + "</button>" +
          '<button class="btn btn-sm btn-primary" data-act="shot-add">' + esc(t("plan.add_shot", "+ Add Shot")) + "</button>" +
          '<button class="btn btn-sm btn-primary" data-act="tab" data-tab="characters">' + esc(t("stepper.next_characters", "Next: Characters ->")) + "</button>" +
        "</div>" +
      "</div>";

    const leftPane =
      '<section class="card shot-list-pane">' +
        '<div class="section-head">' +
          '<h3 class="section-title">Shots (' + shots.length + ")</h3>" +
          '<button class="btn btn-xs btn-primary" data-act="shot-add">' + esc(t("plan.add_shot", "+ Add Shot")) + "</button>" +
        "</div>" +
        (shots.length === 0
          ? '<div class="section-sub">' + esc(t("plan.empty_hint", "No shots yet.")) + "</div>"
          : '<div class="shot-list-scroll">' +
              shots.map((sh, i) => {
                const durSec = Math.max(1, Math.round((sh.duration_frames || fps) / fps));
                const approved = sh.approved_take_id && sh.selected_take_id === sh.approved_take_id;
                const stInfo = shotStatuses[sh.id] || { status: "fresh" };
                const takeBadge = approved
                  ? '<span class="pill pill-ok">' + esc(t("plan.badge.approved", "Approved")) + "</span>"
                  : (sh.selected_take_id
                      ? '<span class="pill pill-standard">Take</span>'
                      : '<span class="pill">' + esc(t("plan.badge.missing_take", "No Take")) + "</span>");
                const staleBadge = stInfo.status === "needs_refresh"
                  ? '<span class="pill pill-warn">' + esc(t("plan.badge.stale", "Needs Update")) + "</span>"
                  : "";
                return '<div class="shot-item' + (i === selIdx ? " selected" : "") + '" data-act="shot-select" data-shot-id="' + esc(sh.id) + '" data-shot-idx="' + i + '">' +
                  '<div class="row-between" style="margin-bottom:4px">' +
                    '<span class="mono section-sub">#' + (i + 1) + " | " + durSec + "s (" + sh.duration_frames + "f)</span>" +
                    '<div class="row" style="gap:3px">' +
                      '<button class="btn btn-xs" data-act="shot-move" data-shot-id="' + esc(sh.id) + '" data-delta="-1" data-from="' + i + '" data-to="' + (i - 1) + '" ' + (i === 0 ? "disabled" : "") + ' title="Move Up">↑</button>' +
                      '<button class="btn btn-xs" data-act="shot-move" data-shot-id="' + esc(sh.id) + '" data-delta="1" data-from="' + i + '" data-to="' + (i + 1) + '" ' + (i === shots.length - 1 ? "disabled" : "") + ' title="Move Down">↓</button>' +
                      '<button class="btn btn-xs btn-danger" data-act="shot-delete" data-shot-id="' + esc(sh.id) + '" data-shot-idx="' + i + '" title="Delete">×</button>' +
                    "</div>" +
                  "</div>" +
                  '<div class="shot-item-title">' + esc(sh.title || ("Shot " + (i + 1))) + "</div>" +
                  '<div class="row">' +
                    '<span class="pill ' + tierPillClass(sh.quality_tier) + '">' + esc(tierLabel(sh.quality_tier)) + "</span>" +
                    '<span class="pill">' + esc(tf("plan.lines_count", { count: (sh.lines || []).length })) + "</span>" +
                    takeBadge +
                    staleBadge +
                  "</div>" +
                "</div>";
              }).join("") +
            "</div>") +
      "</section>";

    let rightPane = '<section class="card shot-editor-pane"><div class="section-sub">' + esc(t("plan.no_shot_selected", "No shot selected.")) + "</div></section>";
    if (shot) {
      const durSec = Math.max(1, Math.round((shot.duration_frames || fps) / fps));
      const curTier = String(shot.quality_tier || "standard").toLowerCase();
      const shotSt = shotStatuses[shot.id] || { status: "fresh", reasons: [] };
      const reasons = shotSt.reasons || [];
      const assignedRefs = shot.lines || [];
      const castSheets = (shot.sheet_ids || []).map((sid) => sheetById.get(sid)).filter(Boolean);

      rightPane =
        '<section class="card shot-editor-pane">' +
          '<div class="row-between">' +
            '<div class="row">' +
              '<span class="pill pill-standard">Shot #' + (selIdx + 1) + "</span>" +
              '<span class="mono section-sub">' + esc(shot.id) + "</span>" +
            "</div>" +
            '<button class="btn btn-sm btn-primary" data-act="shot-save-fields" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '">' + esc(t("status.saved", "Save")) + "</button>" +
          "</div>" +
          '<div>' +
            '<label class="field-label">' + esc(t("plan.shot_title", "Shot Title")) + "</label>" +
            '<input id="plan-shot-title" type="text" value="' + esc(shot.title || "") + '" data-orig="' + esc(shot.title || "") + '" data-blur="shot-title" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" placeholder="' + esc(t("plan.shot_title_placeholder", "Shot title...")) + '" />' +
          "</div>" +
          '<div>' +
            '<label class="field-label">' + esc(t("plan.visual_prompt", "Visual Prompt")) + "</label>" +
            '<textarea id="plan-shot-direction" rows="5" data-orig="' + esc(shot.direction || "") + '" data-blur="shot-direction" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" placeholder="' + esc(t("plan.visual_prompt_placeholder", "Visual direction prompt...")) + '">' + esc(shot.direction || "") + "</textarea>" +
          "</div>" +
          '<div class="row-between" style="gap:14px">' +
            '<div>' +
              '<label class="field-label">' + esc(t("plan.duration", "Duration")) + " (" + shot.duration_frames + "f @ " + fps + "fps)</label>" +
              '<div class="row">' +
                '<button class="btn btn-sm" data-act="shot-dur-delta" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" data-delta="' + (-5 * fps) + '">' + esc(t("plan.dur_minus_5s", "-5s")) + "</button>" +
                '<button class="btn btn-sm" data-act="shot-dur-delta" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" data-delta="' + (-fps) + '">' + esc(t("plan.dur_minus_1s", "-1s")) + "</button>" +
                '<input type="number" min="1" max="600" style="width:78px;text-align:center" value="' + durSec + '" data-change="shot-dur-sec" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" />' +
                '<span class="section-sub">s</span>' +
                '<button class="btn btn-sm" data-act="shot-dur-delta" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" data-delta="' + fps + '">' + esc(t("plan.dur_plus_1s", "+1s")) + "</button>" +
                '<button class="btn btn-sm" data-act="shot-dur-delta" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" data-delta="' + (5 * fps) + '">' + esc(t("plan.dur_plus_5s", "+5s")) + "</button>" +
              "</div>" +
            "</div>" +
            '<div>' +
              '<label class="field-label">' + esc(t("plan.target_tier", "Target Tier")) + "</label>" +
              '<div class="segmented">' +
                ["draft", "standard", "highlight"].map((tr) =>
                  '<button class="seg-btn tier-' + tr + (curTier === tr ? " active" : "") + '" data-act="shot-tier" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" data-tier="' + tr + '">' + esc(tierLabel(tr)) + "</button>"
                ).join("") +
              "</div>" +
            "</div>" +
          "</div>" +
          '<div class="card-subtle">' +
            '<div class="row-between" style="margin-bottom:8px">' +
              '<strong>' + esc(tf("plan.shot_lines", { count: assignedRefs.length })) + "</strong>" +
              '<button class="btn btn-xs btn-primary" data-act="plan-add-line" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '">+ ' + esc(t("plan.add_line", "Add Line")) + "</button>" +
            "</div>" +
            (assignedRefs.length === 0
              ? '<div class="section-sub">' + esc(t("plan.no_lines_in_shot", "Silent shot (no dialogue assigned)")) + "</div>"
              : '<div style="display:flex;flex-direction:column;gap:8px">' +
                  assignedRefs.map((ref) => {
                    const entry = lineById.get(ref.line_id);
                    if (!entry) return "";
                    const ln = entry.line;
                    const lIdx = entry.idx;
                    return '<div class="assigned-line-row">' +
                      '<div class="row-between">' +
                        '<div class="row">' +
                          '<span class="pill pill-standard">' + esc(ln.speaker || "Narrator") + "</span>" +
                          '<span class="mono section-sub">+' + ref.offset_frames + "f</span>" +
                        "</div>" +
                        '<div class="row">' +
                          '<button class="btn btn-xs" data-act="line-offset-delta" data-shot-id="' + esc(shot.id) + '" data-line-id="' + esc(ln.id) + '" data-shot-idx="' + selIdx + '" data-line-idx="' + lIdx + '" data-offset="' + Math.max(0, ref.offset_frames - 6) + '">-6f</button>' +
                          '<button class="btn btn-xs" data-act="line-offset-delta" data-shot-id="' + esc(shot.id) + '" data-line-id="' + esc(ln.id) + '" data-shot-idx="' + selIdx + '" data-line-idx="' + lIdx + '" data-offset="' + (ref.offset_frames + 6) + '">+6f</button>' +
                          '<button class="btn btn-xs btn-ghost" data-act="tab" data-tab="audio">' + esc(t("plan.edit_line", "Edit Line")) + "</button>" +
                        "</div>" +
                      "</div>" +
                      '<div class="assigned-line-text">' + esc(ln.text || "") + "</div>" +
                    "</div>";
                  }).join("") +
                "</div>") +
          "</div>" +
          '<div class="card-subtle">' +
            '<div style="margin-bottom:7px"><strong>' + esc(t("plan.sheets_in_shot", "Cast & Reference Sheets")) + "</strong></div>" +
            (castSheets.length === 0
              ? '<div class="section-sub">' + esc(t("characters.used_by_none", "No linked characters yet.")) + "</div>"
              : '<div class="cast-chips">' +
                  castSheets.map((item) => {
                    const sl = ((S.data && S.data.sheet_labels) || {})[item.sheet.id] || {};
                    const dn = sl.display_name || item.sheet.display_name || item.sheet.character_id || "";
                    const da = sl.age_label || item.sheet.age_label || item.sheet.age || "";
                    return '<button class="cast-chip" data-act="tab" data-tab="characters" title="' + esc(item.sheet.outfit || "") + '">' +
                      '<span>' + esc(dn) + "</span>" +
                      (da ? '<span class="section-sub">(' + esc(da) + ")</span>" : "") +
                    "</button>";
                  }).join("") +
                "</div>") +
          "</div>" +
          '<div class="card-subtle">' +
            '<div class="row-between">' +
              '<strong>' + esc(t("plan.impact_title", "Change Impact")) + "</strong>" +
              '<span class="pill ' + (shotSt.status === "fresh" ? "pill-ok" : "pill-warn") + '">' +
                esc(shotSt.status === "fresh" ? t("plan.badge.fresh", "Fresh") : (shotSt.status === "needs_refresh" ? t("plan.badge.stale", "Needs Update") : t("plan.badge.unknown", "Unknown"))) +
              "</span>" +
            "</div>" +
            '<div class="section-sub" style="margin-top:4px">' + esc(imp.summary || t("plan.impact_fresh", "All shots up to date")) + "</div>" +
            (reasons.length > 0
              ? '<ul style="margin:6px 0 0 18px;padding:0;font-size:12.5px;color:var(--warn)">' +
                  reasons.map((r) => "<li>" + esc(r) + "</li>").join("") +
                "</ul>"
              : "") +
          "</div>" +
          '<div class="card-subtle">' +
            '<div style="margin-bottom:6px"><strong>' + esc(t("plan.batch_title", "3-Tier Production (Draft -> Standard -> Highlight)")) + "</strong></div>" +
            '<div class="section-sub" style="margin-bottom:9px">' + esc(t("plan.batch_hint", "")) + "</div>" +
            '<div class="row">' +
              '<button class="btn btn-sm" data-act="batch-tier" data-tier="draft">' + esc(t("plan.batch.draft_pass", "1. Draft Pass (Mock)")) + "</button>" +
              '<button class="btn btn-sm" data-act="batch-tier" data-tier="standard">' + esc(t("plan.batch.standard_pass", "2. Standard Pass (Mock)")) + "</button>" +
              '<button class="btn btn-sm" data-act="batch-tier" data-tier="highlight">' + esc(t("plan.batch.highlight_pass", "3. Highlight Pass (Mock)")) + "</button>" +
            "</div>" +
          "</div>" +
          '<div class="row-between">' +
            '<span class="section-sub">' + esc(t("stepper.label", "Workflow")) + "</span>" +
            '<button class="btn btn-primary" data-act="tab" data-tab="characters">' + esc(t("stepper.next_characters", "Next: Characters ->")) + "</button>" +
          "</div>" +
        "</section>";
    }

    return '<div class="plan-shell">' + headerBar + '<div class="plan-split">' + leftPane + rightPane + "</div></div>";
  }

  function renderCharactersTab() {
    const d = S.data;
    const proj = d.project || {};
    const sheets = proj.sheets || [];
    const shots = orderedShots();
    const angles = [
      { key: "face", label: t("characters.view.face", "Face") },
      { key: "front", label: t("characters.view.front", "Front") },
      { key: "left", label: t("characters.view.left", "Left") },
      { key: "right", label: t("characters.view.right", "Right") },
      { key: "back", label: t("characters.view.back", "Back") }
    ];

    const header =
      '<div class="card row-between" style="margin-bottom:14px">' +
        '<div><h2 class="section-title">' + esc(tf("characters.count", { count: sheets.length })) + "</h2>" +
        '<div class="section-sub">' + esc(t("characters.title", "Characters & Reference Sheets")) + "</div></div>" +
        '<div class="row">' +
          '<button class="btn btn-sm btn-primary" data-act="char-add">' + esc(t("characters.add", "+ Add Character")) + "</button>" +
          '<button class="btn btn-sm btn-primary" data-act="tab" data-tab="objects">' + esc(t("characters.next_objects", "Next: 3. Objects ->")) + "</button>" +
        "</div>" +
      "</div>";

    if (sheets.length === 0) {
      return header + '<div class="card"><div class="section-sub">' + esc(t("characters.empty", "No characters yet.")) + "</div></div>";
    }

    const sheetLabels = (d && d.sheet_labels) || {};
    const cards = sheets.map((sh, idx) => {
      const linkedCount = shots.filter((s) => (s.sheet_ids || []).includes(sh.id)).length;
      const views = sh.views || {};
      const lblInfo = sheetLabels[sh.id] || {};
      const dispName = lblInfo.display_name || sh.display_name || sh.character_id || "";
      const dispAge = lblInfo.age_label || sh.age_label || sh.age || "";
      const dispTitle = lblInfo.title || (dispAge ? (dispName + " (" + dispAge + ")") : dispName);
      return '<article class="card" style="display:flex;flex-direction:column;gap:10px">' +
        '<div class="row-between">' +
          '<div style="display:flex;flex-direction:column;gap:4px;flex:1;min-width:0">' +
            '<div class="row" style="gap:6px">' +
              '<strong style="font-size:15px">' + esc(dispTitle) + "</strong>" +
            "</div>" +
            '<div class="row" style="flex:1;min-width:0">' +
              '<input type="text" style="flex:1;min-width:120px;font-weight:600" value="' + esc(dispName) + '" data-orig="' + esc(dispName) + '" data-blur="char-name" data-sheet-id="' + esc(sh.id) + '" data-sheet-idx="' + idx + '" placeholder="' + esc(t("characters.name_placeholder", "Character Name")) + '" />' +
              '<input type="text" style="width:110px" value="' + esc(dispAge) + '" data-orig="' + esc(dispAge) + '" data-blur="char-age" data-sheet-id="' + esc(sh.id) + '" data-sheet-idx="' + idx + '" placeholder="Age / Era" />' +
            "</div>" +
          "</div>" +
          '<div class="row">' +
            '<button class="btn btn-xs ' + (sh.locked ? "btn-warn" : "") + '" data-act="char-toggle-lock" data-sheet-id="' + esc(sh.id) + '" data-sheet-idx="' + idx + '" data-locked="' + (sh.locked ? "1" : "0") + '">' +
              esc(sh.locked ? t("characters.locked", "Locked") : t("characters.unlocked", "Editable")) +
            "</button>" +
          "</div>" +
        "</div>" +
        '<div>' +
          '<label class="field-label">' + esc(t("characters.notes", "Appearance & Wardrobe Notes")) + "</label>" +
          '<textarea rows="3" data-orig="' + esc(sh.outfit || "") + '" data-blur="char-notes" data-sheet-id="' + esc(sh.id) + '" data-sheet-idx="' + idx + '" placeholder="Era 1 wardrobe, aging arc, visual cues...">' + esc(sh.outfit || "") + "</textarea>" +
        "</div>" +
        '<div class="char-views-grid">' +
          angles.map((ang) => {
            const fref = views[ang.key];
            const srcUrl = fref && fref.path && !d.is_demo ? mediaUrl(fref.path, fref.sha256) : "";
            const imgHtml = srcUrl
              ? '<img class="is-zoomable" src="' + esc(srcUrl) + '" alt="' + esc(dispTitle + " " + ang.label) + '" title="' + esc(t("characters.enlarge", "Enlarge")) + '" loading="lazy" data-act="open-lightbox" data-src="' + esc(srcUrl) + '" data-title="' + esc(dispTitle + " | " + ang.label) + '" data-sub="' + esc(sh.outfit || "") + '" />'
              : '<div class="view-empty">' + esc(fref ? fref.path : t("characters.empty_view", "No image")) + "</div>";
            return '<div class="view-slot">' +
              '<div class="view-img-wrap">' + imgHtml + "</div>" +
              '<div class="view-foot">' +
                '<span>' + esc(ang.label) + "</span>" +
                '<button class="btn btn-xs" data-act="char-import-view" data-sheet-id="' + esc(sh.id) + '" data-sheet-idx="' + idx + '" data-angle="' + ang.key + '">Import</button>' +
              "</div>" +
            "</div>";
          }).join("") +
        "</div>" +
        '<div class="row-between">' +
          '<div class="row">' +
            '<span class="pill">' + esc(tf("characters.used_by", { count: linkedCount })) + "</span>" +
            '<span class="mono section-sub">' + esc(sh.id) + "</span>" +
          "</div>" +
          '<button class="btn btn-sm" data-act="char-mock-sheet" data-sheet-id="' + esc(sh.id) + '" data-sheet-idx="' + idx + '">' + esc(t("characters.generate_mock", "Generate Sheet (Mock)")) + "</button>" +
        "</div>" +
      "</article>";
    }).join("");

    return header + '<div class="char-grid">' + cards + "</div>";
  }

  async function handlePlanCharsAction(act, el) {
    if (act === "shot-select") {
      if (el.dataset.shotId) selectShotById(el.dataset.shotId);
      else selectShotByIdx(parseInt(el.dataset.shotIdx || "0", 10) || 0);
      render();
      return true;
    }
    if (act === "shot-add") {
      const prevIds = new Set(orderedShots().map((s) => s.id));
      const res = await apiPost("/api/shot/add", { title: "" });
      if (res) {
        const shots = orderedShots();
        const addedIdx = shots.findIndex((s) => !prevIds.has(s.id));
        selectShotByIdx(addedIdx >= 0 ? addedIdx : Math.max(0, shots.length - 1));
        render();
      }
      return true;
    }
    if (act === "shot-delete") {
      await apiPost("/api/shot/delete", shotPayload(el));
      return true;
    }
    if (act === "shot-move") {
      const fromId = el.dataset.shotId || "";
      const delta = el.dataset.delta != null ? parseInt(el.dataset.delta, 10) : NaN;
      const body = fromId
        ? (!isNaN(delta) ? { from_shot_id: fromId, delta: delta } : { from_shot_id: fromId, to_idx: parseInt(el.dataset.to || "0", 10) })
        : { from_idx: parseInt(el.dataset.from || "0", 10), to_idx: parseInt(el.dataset.to || "0", 10) };
      const res = await apiPost("/api/shot/move", body);
      if (res) {
        if (fromId) selectShotById(fromId);
        render();
      }
      return true;
    }
    if (act === "shot-dur-delta") {
      const sid = el.dataset.shotId || "";
      const delta = parseInt(el.dataset.delta || "0", 10);
      const sh = shotById(sid);
      if (!sh) { toast("Target shot no longer exists", "err"); render(); return true; }
      const next = Math.max(24, (sh.duration_frames || 24) + delta);
      await apiPost("/api/shot/update", shotPayload(sid, { duration_frames: next }), { silent: true });
      return true;
    }
    if (act === "shot-tier") {
      await apiPost("/api/shot/update", shotPayload(el, { target_tier: el.dataset.tier }));
      return true;
    }
    if (act === "shot-save-fields") {
      const tEl = document.getElementById("plan-shot-title");
      const dEl = document.getElementById("plan-shot-direction");
      await apiPost("/api/shot/update", shotPayload(el, {
        title: tEl ? tEl.value : undefined,
        notes: dEl ? dEl.value : undefined
      }));
      return true;
    }
    if (act === "plan-add-line") {
      const sid = el.dataset.shotId || "";
      await apiPost("/api/line/add", sid ? { speaker: "Narrator", text: "New dialogue line...", assign_shot_id: sid } : { speaker: "Narrator", text: "New dialogue line..." });
      return true;
    }
    if (act === "line-offset-delta") {
      const offset = parseInt(el.dataset.offset || "0", 10);
      await apiPost("/api/line/offset", shotPayload(el, linePayload(el, { offset_frames: Math.max(0, offset) })), { silent: true });
      return true;
    }
    if (act === "batch-tier") {
      await apiPost("/api/video/batch-tier", { tier: el.dataset.tier || "draft" });
      return true;
    }
    if (act === "char-add") {
      await apiPost("/api/character/add", { name: "", notes: "" });
      return true;
    }
    if (act === "char-toggle-lock") {
      const cur = el.dataset.locked === "1";
      await apiPost("/api/character/update", sheetPayload(el, { locked: !cur }));
      return true;
    }
    if (act === "char-mock-sheet") {
      await apiPost("/api/character/mock-sheet", sheetPayload(el));
      return true;
    }
    if (act === "char-import-view") {
      const sheetId = el.dataset.sheetId || "";
      const angle = el.dataset.angle || "front";
      await openPicker({
        kind: "png",
        mode: "file",
        title: t("characters.import_sheet", "Import Sheet Image") + " (" + angle + ")",
        onSelect: async (p) => {
          await apiPost("/api/character/import-view", sheetPayload(sheetId, { angle: angle, src_path: p }));
        }
      });
      return true;
    }
    return false;
  }

  async function handlePlanCharsChange(act, el) {
    if (act === "shot-dur-sec") {
      const fps = (S.data && S.data.project && S.data.project.chapter && S.data.project.chapter.fps) || 24;
      const secs = Math.max(1, parseInt(el.value || "1", 10) || 1);
      await apiPost("/api/shot/update", shotPayload(el, { duration_frames: secs * fps }), { silent: true });
      return true;
    }
    return false;
  }

  async function handlePlanCharsBlur(act, el) {
    if (el.value === (el.dataset.orig || "")) return true;
    if (act === "shot-title") {
      await apiPost("/api/shot/update", shotPayload(el, { title: el.value }), { silent: true });
      return true;
    }
    if (act === "shot-direction") {
      await apiPost("/api/shot/update", shotPayload(el, { notes: el.value }), { silent: true });
      return true;
    }
    if (act === "char-name") {
      await apiPost("/api/character/update", sheetPayload(el, { name: el.value }), { silent: true });
      return true;
    }
    if (act === "char-age") {
      await apiPost("/api/character/update", sheetPayload(el, { age: el.value }), { silent: true });
      return true;
    }
    if (act === "char-notes") {
      await apiPost("/api/character/update", sheetPayload(el, { notes: el.value }), { silent: true });
      return true;
    }
    return false;
  }

  function renderLightboxModal(m) {
    return '<div class="modal-panel vcue-lightbox-panel">' +
      '<div class="modal-head">' +
        '<strong>' + esc(m.title || t("characters.enlarge", "Enlarge")) + "</strong>" +
        '<button class="btn btn-xs" data-act="close-modal">' + esc(t("characters.lightbox_close", "Close (Esc)")) + "</button>" +
      "</div>" +
      '<div class="vcue-lightbox-body">' +
        '<img class="vcue-lightbox-img" src="' + esc(m.src || "") + '" alt="' + esc(m.title || "") + '" />' +
      "</div>" +
      '<div class="modal-foot">' +
        '<span class="section-sub">' + esc(m.sub || t("characters.lightbox_hint", "Click outside or press Esc to close")) + "</span>" +
        '<button class="btn btn-sm" data-act="close-modal">' + esc(t("remarks.close", "Close")) + "</button>" +
      "</div>" +
    "</div>";
  }

  V.renderPlanTab = renderPlanTab;
  V.renderCharactersTab = renderCharactersTab;
  V.renderLightboxModal = renderLightboxModal;
  V.handlePlanCharsAction = handlePlanCharsAction;
  V.handlePlanCharsChange = handlePlanCharsChange;
  V.handlePlanCharsBlur = handlePlanCharsBlur;
})();
"#####;
