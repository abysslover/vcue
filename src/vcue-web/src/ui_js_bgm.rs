//! Embedded JavaScript for V-BGM1 Chapter BGM Candidates (non-destructive drafts,
//! inline audio preview, and selection) inside the Audio tab.

pub const JS_BGM_CANDIDATES: &str = r#####"(function () {
  const V = window.VCUE;
  const { S, esc, t, baseName, mediaUrl, apiPost, openPicker } = V;

  function renderBgmCandidatesSection() {
    const d = S.data || {};
    const ch = (d.project && d.project.chapter) || {};
    const cands = ch.bgm_candidates || [];
    const selId = ch.selected_bgm_candidate_id || null;

    const listHtml = cands.length === 0
      ? '<div class="section-sub">' + esc(t("audio.bgm_candidates_empty", "No Chapter BGM candidates imported yet. Import 4+ drafts to listen and pick without deleting unselected takes.")) + "</div>"
      : '<div style="display:flex;flex-direction:column;gap:8px">' +
          cands.map((cand, idx) => {
            const isSel = cand.id === selId;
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
                  (isSel ? '<span class="pill pill-ok">' + esc(t("audio.bgm_candidate_selected", "Selected")) + "</span>" : "") +
                "</div>" +
                '<div class="section-sub">' + metaParts.join(" | ") + " | " + esc(baseName(audioPath) || cand.id) + "</div>" +
                (cand.prompt ? '<div class="section-sub">' + esc(cand.prompt) + "</div>" : "") +
              "</div>" +
              '<div class="row" style="flex-wrap:wrap;gap:8px">' +
                playerHtml +
                '<button class="btn btn-sm ' + (isSel ? "btn-ok" : "btn-primary") + '" data-act="bgm-cand-select" data-cand-id="' + esc(cand.id) + '">' +
                  esc(isSel ? t("audio.bgm_candidate_selected", "Selected") : t("audio.bgm_candidate_select", "Select")) +
                "</button>" +
              "</div>" +
            "</div>";
          }).join("") +
        "</div>";

    return '<section class="card" style="margin-bottom:14px">' +
      '<div class="section-head">' +
        '<div>' +
          '<h3 class="section-title">' + esc(t("audio.bgm_candidates_title", "Chapter BGM Candidates")) + " (" + cands.length + ")</h3>" +
          '<div class="section-sub">' + esc(t("audio.bgm_candidates_sub", "Listen and pick the chapter BGM draft (unselected drafts are never deleted; God speech auto-mutes BGM).")) + "</div>" +
        "</div>" +
        '<button class="btn btn-sm btn-primary" data-act="bgm-cand-import" ' + (d.is_demo ? "disabled" : "") + ">" +
          esc(t("audio.bgm_candidate_import", "+ Import BGM Candidate")) +
        "</button>" +
      "</div>" +
      listHtml +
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
    return false;
  }

  V.renderBgmCandidatesSection = renderBgmCandidatesSection;
  V.handleBgmCandidateAction = handleBgmCandidateAction;
})();
"#####;
