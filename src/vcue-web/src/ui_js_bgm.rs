//! Embedded JavaScript for V-BGM1/V-BGM2 Chapter BGM Candidates (Main Track designation,
//! non-destructive drafts, inline audio preview) and active multi-piece `bgm_regions`
//! shot-anchored piece timeline inside the Audio tab.

pub const JS_BGM_CANDIDATES: &str = r#####"(function () {
  const V = window.VCUE;
  const { S, esc, t, baseName, mediaUrl, apiPost, openPicker } = V;

  function renderBgmCandidatesSection() {
    const d = S.data || {};
    const ch = (d.project && d.project.chapter) || {};
    const cands = ch.bgm_candidates || [];
    const regions = ch.bgm_regions || [];
    const selId = ch.selected_bgm_candidate_id || null;

    const candById = {};
    cands.forEach((c) => { candById[c.id] = c; });

    const listHtml = cands.length === 0
      ? '<div class="section-sub">' + esc(t("audio.bgm_candidates_empty", "No Chapter BGM candidates imported yet. Import 4+ drafts to listen and designate the Main Track without deleting unselected takes.")) + "</div>"
      : '<div style="display:flex;flex-direction:column;gap:8px">' +
          cands.map((cand, idx) => {
            const isMain = cand.id === selId;
            const audioPath = cand.audio && cand.audio.path;
            const audioSha = cand.audio && cand.audio.sha256;
            const playerHtml = audioPath && !d.is_demo
              ? '<audio controls preload="metadata" src="' + esc(mediaUrl(audioPath, audioSha)) + '"></audio>'
              : '<span class="pill">' + esc(baseName(audioPath) || cand.id) + "</span>";
            const metaParts = [
              "Seed " + esc(cand.seed != null ? cand.seed : 0),
              (cand.duration_sec ? (esc(cand.duration_sec) + "s") : "auto")
            ];
            if (cand.structure) metaParts.push(esc(cand.structure));
            return '<div class="card-subtle row-between" style="flex-wrap:wrap;gap:8px">' +
              '<div style="flex:1;min-width:220px">' +
                '<div class="row" style="flex-wrap:wrap;gap:6px">' +
                  '<span class="pill mono">#' + (idx + 1) + "</span>" +
                  "<strong>" + esc(cand.label || cand.id) + "</strong>" +
                  (isMain ? '<span class="pill pill-ok">' + esc(t("audio.bgm_main_track", "Main Track")) + "</span>" : "") +
                "</div>" +
                '<div class="section-sub">' + metaParts.join(" | ") + " | " + esc(baseName(audioPath) || cand.id) + "</div>" +
                (cand.prompt ? '<div class="section-sub">' + esc(cand.prompt) + "</div>" : "") +
              "</div>" +
              '<div class="row" style="flex-wrap:wrap;gap:8px">' +
                playerHtml +
                '<button class="btn btn-sm" data-act="bgm-cand-rename" data-cand-id="' + esc(cand.id) + '" data-cand-label="' + esc(cand.label || cand.id) + '">' +
                  esc(t("audio.bgm_rename", "Rename")) +
                "</button>" +
                '<button class="btn btn-sm ' + (isMain ? "btn-ok" : "btn-primary") + '" data-act="bgm-cand-select" data-cand-id="' + esc(cand.id) + '">' +
                  esc(isMain ? t("audio.bgm_main_track", "Main Track") : t("audio.bgm_set_main_track", "Set Main Track")) +
                "</button>" +
              "</div>" +
            "</div>";
          }).join("") +
        "</div>";

    const regionsHtml = regions.length === 0
      ? '<div class="section-sub">' + esc(t("audio.bgm_regions_empty", "No multi-piece BGM regions configured yet. Import a JSON plan via CLI (vcue import-bgm-plan) or POST /api/audio/bgm-regions/set; otherwise export falls back to the Main Track.")) + "</div>"
      : '<div style="display:flex;flex-direction:column;gap:8px">' +
          regions.map((reg, idx) => {
            const cand = reg.candidate_id ? candById[reg.candidate_id] : null;
            const songLabel = cand
              ? (cand.label || cand.id)
              : (baseName(reg.audio && reg.audio.path) || reg.id);
            const startShot = (reg.start && reg.start.shot_id) || "-";
            const startOff = (reg.start && reg.start.offset_frames) || 0;
            const endShot = (reg.end && reg.end.shot_id) || "-";
            const endOff = (reg.end && reg.end.offset_frames) || 0;
            const srcIn = reg.source_in_ms != null ? reg.source_in_ms : 0;
            const srcOut = reg.source_out_ms != null ? (reg.source_out_ms + "ms") : "end";
            const fadeIn = reg.fade_in_ms != null ? reg.fade_in_ms : 0;
            const fadeOut = reg.fade_out_ms != null ? reg.fade_out_ms : 0;
            const gainDb = reg.gain_db != null ? reg.gain_db : 0;
            const duckDb = reg.duck_db != null ? reg.duck_db : -12;
            const audioPath = reg.audio && reg.audio.path;
            const audioSha = reg.audio && reg.audio.sha256;
            const playerHtml = audioPath && !d.is_demo
              ? '<audio controls preload="metadata" src="' + esc(mediaUrl(audioPath, audioSha)) + '"></audio>'
              : '<span class="pill">' + esc(baseName(audioPath) || reg.id) + "</span>";
            return '<div class="card-subtle row-between" style="flex-wrap:wrap;gap:8px">' +
              '<div style="flex:1;min-width:240px">' +
                '<div class="row" style="flex-wrap:wrap;gap:6px">' +
                  '<span class="pill mono">P' + (idx + 1) + "</span>" +
                  '<span class="pill pill-standard mono">' + esc(reg.id) + "</span>" +
                  "<strong>" + esc(songLabel) + "</strong>" +
                  (reg.candidate_id ? '<span class="pill mono">' + esc(reg.candidate_id) + "</span>" : "") +
                "</div>" +
                '<div class="section-sub mono">' +
                  "Start " + esc(startShot) + " +" + esc(startOff) + "f -> End " + esc(endShot) + " +" + esc(endOff) + "f" +
                  " | Trim " + esc(srcIn) + "ms.." + esc(srcOut) +
                  " | Fade " + esc(fadeIn) + "/" + esc(fadeOut) + "ms" +
                  " | Gain " + esc(gainDb) + " dB (Duck " + esc(duckDb) + " dB)" +
                "</div>" +
              "</div>" +
              '<div class="row" style="flex-wrap:wrap;gap:8px">' + playerHtml + "</div>" +
            "</div>";
          }).join("") +
        "</div>";

    return '<section class="card" style="margin-bottom:14px">' +
      '<div class="section-head">' +
        '<div>' +
          '<h3 class="section-title">' + esc(t("audio.bgm_candidates_title", "Chapter BGM Candidates")) + " (" + cands.length + ")</h3>" +
          '<div class="section-sub">' + esc(t("audio.bgm_candidates_sub", "Listen to all drafts and designate the Main Track (unselected drafts are never deleted; God speech auto-mutes BGM).")) + "</div>" +
        "</div>" +
        '<button class="btn btn-sm btn-primary" data-act="bgm-cand-import" ' + (d.is_demo ? "disabled" : "") + ">" +
          esc(t("audio.bgm_candidate_import", "+ Import BGM Candidate")) +
        "</button>" +
      "</div>" +
      listHtml +
      '<div style="margin-top:14px;padding-top:12px;border-top:1px solid var(--border,rgba(255,255,255,0.1))">' +
        '<div class="section-head" style="margin-bottom:8px">' +
          '<div>' +
            '<h4 class="section-title" style="font-size:0.95rem">' + esc(t("audio.bgm_regions_title", "Active BGM Piece Timeline")) + " (" + regions.length + ")</h4>" +
            '<div class="section-sub">' + esc(t("audio.bgm_regions_sub", "Shot-anchored multi-piece BGM arrangement with source trim and equal-power overlap crossfade.")) + "</div>" +
          "</div>" +
        "</div>" +
        regionsHtml +
      "</div>" +
    "</section>";
  }

  async function handleBgmCandidateAction(act, el) {
    if (act === "bgm-cand-import") {
      await openPicker({
        kind: "wav",
        mode: "file",
        title: t("picker.title.bgm_candidate", "Import Chapter BGM Candidate (.wav)"),
        onSelect: async (p) => {
          await apiPost("/api/audio/bgm-candidate/import", { src_path: p });
        }
      });
      return true;
    }
    if (act === "bgm-cand-select") {
      const candId = el.dataset.candId || "";
      if (!candId) return true;
      await apiPost("/api/audio/bgm-candidate/select", { candidate_id: candId });
      return true;
    }
    if (act === "bgm-cand-rename") {
      const candId = el.dataset.candId || "";
      if (!candId) return true;
      const curLabel = el.dataset.candLabel || candId;
      const next = window.prompt(t("audio.bgm_rename_prompt", "New BGM track label:"), curLabel);
      if (next === null) return true;
      const trimmed = String(next).trim();
      if (!trimmed) return true;
      await apiPost("/api/audio/bgm-candidates/rename", { candidate_id: candId, label: trimmed });
      return true;
    }
    return false;
  }

  V.renderBgmCandidatesSection = renderBgmCandidatesSection;
  V.handleBgmCandidateAction = handleBgmCandidateAction;
})();
"#####;
