//! Embedded JavaScript for the V2 Shot "First Frame (Keyframe)" visual picker,
//! human approval gate, and text-only (`no_first_frame`) toggle inside Tab 5 (`5. Video`).

pub const JS_FIRST_FRAME: &str = r#####"(function () {
  const V = window.VCUE;
  const { S, esc, t, baseName, mediaUrl, apiPost, openPicker } = V;

  function renderFirstFrameSection(shot) {
    const d = S.data || {};
    const cands = shot.first_frames || [];
    const selId = shot.selected_first_frame_id || null;
    const apprId = shot.approved_first_frame_id || null;
    const noFf = Boolean(shot.no_first_frame);
    const isApprovedReady = Boolean(apprId && selId === apprId && cands.some((c) => c.id === apprId));

    let statusPill = "";
    if (noFf) {
      statusPill = '<span class="pill pill-standard">' +
        esc(t("video.first_frame.status_text_only", "Text-only mode")) +
      "</span>";
    } else if (isApprovedReady) {
      statusPill = '<span class="pill pill-ok">' +
        esc(t("video.first_frame.status_ready", "Approved first frame ready")) +
      "</span>";
    } else {
      statusPill = '<span class="pill pill-warn">' +
        esc(t("video.first_frame.status_blocked", "Approval required for Standard/Highlight video")) +
      "</span>";
    }

    const cardsHtml = cands.length === 0
      ? '<div class="section-sub">' + esc(t("video.first_frame.empty", "No first-frame candidates yet. Import an image or enable text-only mode.")) + "</div>"
      : '<div class="ff-strip">' +
          cands.map((cand) => {
            const isSel = cand.id === selId;
            const isAppr = cand.id === apprId;
            const cls = "ff-card" + (isSel ? " selected" : "") + (isAppr ? " approved" : "");
            const imgPath = cand.image && cand.image.path;
            const imgSha = cand.image && cand.image.sha256;
            const imgHtml = imgPath && !d.is_demo
              ? '<img src="' + esc(mediaUrl(imgPath, imgSha)) + '" alt="' + esc(cand.id) + '" />'
              : '<div class="view-empty">' + esc(baseName(imgPath) || cand.id) + "</div>";
            return '<div class="' + cls + '">' +
              '<div class="ff-thumb" data-act="ff-select" data-shot-id="' + esc(shot.id) + '" data-cand-id="' + esc(cand.id) + '">' +
                imgHtml +
                '<div class="ff-badges">' +
                  (isSel ? '<span class="pill pill-standard">' + esc(t("video.first_frame.badge_selected", "Selected")) + "</span>" : "") +
                  (isAppr ? '<span class="pill pill-ok">' + esc(t("video.first_frame.badge_approved", "Approved")) + "</span>" : "") +
                "</div>" +
              "</div>" +
              '<div class="ff-meta">' +
                '<span class="mono ff-id" title="' + esc(imgPath || cand.id) + '">' + esc(baseName(imgPath) || cand.id) + "</span>" +
                '<div class="row">' +
                  '<button class="btn btn-xs' + (isSel ? " btn-primary" : "") + '" data-act="ff-select" data-shot-id="' + esc(shot.id) + '" data-cand-id="' + esc(cand.id) + '">' +
                    esc(t("video.first_frame.select", "Select")) +
                  "</button>" +
                  '<button class="btn btn-xs ' + (isAppr ? "btn-ok" : "btn-primary") + '" data-act="ff-approve" data-shot-id="' + esc(shot.id) + '" data-cand-id="' + esc(cand.id) + '">' +
                    esc(isAppr ? t("video.first_frame.badge_approved", "Approved") : t("video.first_frame.approve", "Approve")) +
                  "</button>" +
                "</div>" +
              "</div>" +
            "</div>";
          }).join("") +
        "</div>";

    return '<div class="card-subtle ff-section">' +
      '<div class="row-between" style="flex-wrap:wrap;gap:6px">' +
        '<div class="row">' +
          "<strong>" + esc(t("video.first_frame.title", "First Frame (Keyframe)")) + "</strong>" +
          statusPill +
        "</div>" +
        '<div class="row">' +
          '<button class="btn btn-xs btn-primary" data-act="ff-import" data-shot-id="' + esc(shot.id) + '" ' + (d.is_demo ? "disabled" : "") + ">" +
            esc(t("video.first_frame.import", "+ Import First Frame")) +
          "</button>" +
          '<button class="btn btn-xs' + (noFf ? " btn-warn" : "") + '" data-act="ff-toggle-mode" data-shot-id="' + esc(shot.id) + '" data-next-mode="' + (noFf ? "0" : "1") + '">' +
            esc(noFf ? t("video.first_frame.text_only_on", "Text-only ON") : t("video.first_frame.text_only", "No first frame (text-only)")) +
          "</button>" +
        "</div>" +
      "</div>" +
      cardsHtml +
    "</div>";
  }

  async function handleFirstFrameAction(act, el) {
    if (act === "ff-import") {
      const shotId = el.dataset.shotId || "";
      if (!shotId) return true;
      await openPicker({
        kind: "png",
        mode: "file",
        title: t("picker.title.shot_first_frame", "Import Shot First Frame (.png / .jpg / .webp)"),
        onSelect: async (p) => {
          await apiPost("/api/shots/first-frame/import", { shot_id: shotId, path: p });
        }
      });
      return true;
    }
    if (act === "ff-select") {
      const shotId = el.dataset.shotId || "";
      const candId = el.dataset.candId || "";
      if (!shotId || !candId) return true;
      await apiPost("/api/shots/first-frame/select", { shot_id: shotId, candidate_id: candId });
      return true;
    }
    if (act === "ff-approve") {
      const shotId = el.dataset.shotId || "";
      const candId = el.dataset.candId || "";
      if (!shotId || !candId) return true;
      await apiPost("/api/shots/first-frame/approve", { shot_id: shotId, candidate_id: candId });
      return true;
    }
    if (act === "ff-toggle-mode") {
      const shotId = el.dataset.shotId || "";
      if (!shotId) return true;
      const nextMode = el.dataset.nextMode === "1";
      await apiPost("/api/shots/first-frame/mode", { shot_id: shotId, no_first_frame: nextMode });
      return true;
    }
    return false;
  }

  V.renderFirstFrameSection = renderFirstFrameSection;
  V.handleFirstFrameAction = handleFirstFrameAction;
})();
"#####;
