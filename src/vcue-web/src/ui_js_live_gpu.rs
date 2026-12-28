//! Embedded Video-tab single-click Live GPU UI controls (100% pure Rust).
//! Strictly disabled when `allow_live_gpu=false` or demo mode, and NEVER auto-triggered on load.

pub const JS_LIVE_GPU: &str = r#####"
(function () {
  const V = window.VCUE;
  const { S, t, esc, apiPost, toast, render } = V;

  S.liveGpuBusy = S.liveGpuBusy || false;

  function renderLiveGpuControls(d, shot, selIdx) {
    const allowed = Boolean(d && !d.is_demo && d.model_catalog_summary && d.model_catalog_summary.allow_live_gpu);
    const busy = Boolean(S.liveGpuBusy);
    const title = allowed
      ? t("video.live_gpu_tip", "Submit strictly ONE explicit live ComfyUI GPU render for this shot")
      : t("video.live_gpu_locked", "Disabled while allow_live_gpu=false in vcue_models.json");
    return (
      '<button class="btn btn-sm btn-primary" data-act="video-live-gpu" data-shot-id="' + esc(shot.id) +
        '" data-shot-idx="' + selIdx + '" title="' + esc(title) + '" ' +
        ((!allowed || busy) ? "disabled" : "") + ">" +
        esc(busy ? t("video.live_gpu_running", "Live GPU Running...") : t("video.live_gpu_btn", "Live GPU (1 Shot)")) +
      "</button>" +
      (busy
        ? '<button class="btn btn-sm btn-warn" data-act="video-live-gpu-cancel">' +
            esc(t("video.live_gpu_cancel", "Cancel GPU")) +
          "</button>"
        : "")
    );
  }

  async function handleLiveGpuAction(act, el) {
    if (act === "video-live-gpu") {
      const shotId = el.dataset.shotId || "";
      if (!shotId || S.liveGpuBusy) return true;
      const proj = (S.data && S.data.project) || {};
      const shot = (proj.shots || []).find((s) => s.id === shotId);
      const tier = (shot && shot.quality_tier) || "draft";
      S.liveGpuBusy = true;
      render();
      try {
        await apiPost("/api/live-gpu/submit", {
          shot_id: shotId,
          tier: tier,
          explicit_user_confirmed: true
        });
      } finally {
        S.liveGpuBusy = false;
        render();
      }
      return true;
    }
    if (act === "video-live-gpu-cancel") {
      try {
        await apiPost("/api/live-gpu/cancel", {}, { silent: true });
        toast(t("video.live_gpu_cancel_sent", "Live GPU cancel requested"), "info");
      } finally {
        S.liveGpuBusy = false;
        render();
      }
      return true;
    }
    return false;
  }

  V.renderLiveGpuControls = renderLiveGpuControls;
  V.handleLiveGpuAction = handleLiveGpuAction;
})();
"#####;
