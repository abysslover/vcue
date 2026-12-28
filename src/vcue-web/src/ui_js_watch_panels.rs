//! Embedded JS helpers for V10 `0. Watch` right-side Bible Script panel,
//! bottom interactive full-chapter waveform `<canvas>`, and live Lico remarks list.

pub const JS_WATCH_PANELS: &str = r#####"(function () {
  const V = window.VCUE;
  const { esc, t, tf } = V;
  const WAVE_COLORS = ["#3b82f6", "#10b981", "#a855f7", "#06b6d4", "#f97316", "#ec4899"];

  function fmtSec(sec) {
    const s = Math.max(0, Number.isFinite(sec) ? sec : 0);
    const m = Math.floor(s / 60);
    const r = Math.floor(s % 60);
    return String(m).padStart(2, "0") + ":" + String(r).padStart(2, "0");
  }

  function isGodSpeaker(spk) {
    const s = String(spk || "").trim().toLowerCase();
    return s === "god" || s === "lord" || s.includes("하나님") || s.includes("여호와") || s.includes("주님");
  }

  function formatContextPill(ctx) {
    if (!ctx || !ctx.shot_id) return "watch";
    const timeTxt = ctx.chapter_time_sec != null ? " (" + fmtSec(ctx.chapter_time_sec) + ")" : "";
    if (ctx.range_start_frame != null && ctx.range_end_frame != null) {
      return ctx.shot_id + " f" + ctx.range_start_frame + "~f" + ctx.range_end_frame + timeTxt;
    }
    if (ctx.local_frame != null) return ctx.shot_id + " f" + ctx.local_frame + timeTxt;
    return ctx.shot_id + timeTxt;
  }

  function drawWaveform(W, totalFrames, curGlobalFrame, hasRange) {
    const canvas = document.getElementById("watch-wave-canvas");
    if (!canvas || !W.watch || !W.watch.waveform) return;
    const wf = W.watch.waveform;
    const rect = canvas.getBoundingClientRect();
    const cssW = Math.max(200, Math.floor(rect.width || 640));
    const cssH = Math.max(60, Math.floor(rect.height || 96));
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    if (canvas.width !== cssW * dpr || canvas.height !== cssH * dpr) {
      canvas.width = cssW * dpr;
      canvas.height = cssH * dpr;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.save();
    ctx.scale(dpr, dpr);

    ctx.fillStyle = "#0b0f17";
    ctx.fillRect(0, 0, cssW, cssH);

    const spans = wf.music_spans || [];
    for (const ms of spans) {
      const x0 = ms.start_frac * cssW;
      const x1 = ms.end_frac * cssW;
      const col = WAVE_COLORS[(ms.color_index || 0) % WAVE_COLORS.length];
      ctx.fillStyle = col + "22";
      ctx.fillRect(x0, 0, Math.max(1, x1 - x0), cssH);
    }

    for (const gw of (wf.god_windows || [])) {
      const x0 = gw[0] * cssW;
      const x1 = gw[1] * cssW;
      ctx.fillStyle = "rgba(5, 7, 11, 0.88)";
      ctx.fillRect(x0, 0, Math.max(2, x1 - x0), cssH);
      ctx.fillStyle = "rgba(245, 185, 66, 0.45)";
      ctx.fillRect(x0, cssH - 3, Math.max(2, x1 - x0), 3);
    }

    ctx.fillStyle = "#f5b942";
    for (const vw of (wf.voice_windows || [])) {
      const x0 = vw[0] * cssW;
      const x1 = vw[1] * cssW;
      ctx.fillRect(x0, 2, Math.max(2, x1 - x0), 5);
    }

    const peaks = wf.peaks || [];
    const midY = cssH * 0.56;
    const maxAmp = cssH * 0.36;
    if (peaks.length > 0) {
      const barW = cssW / peaks.length;
      for (let i = 0; i < peaks.length; i++) {
        const amp = Math.max(0, Math.min(1, peaks[i] || 0));
        if (amp <= 0.002) continue;
        const frac = (i + 0.5) / peaks.length;
        const ms = spans.find((s) => frac >= s.start_frac && frac <= s.end_frac);
        ctx.fillStyle = ms ? WAVE_COLORS[(ms.color_index || 0) % WAVE_COLORS.length] : "#64748b";
        const h = Math.max(2, amp * maxAmp * 2);
        ctx.fillRect(i * barW, midY - h / 2, Math.max(1, barW - 0.5), h);
      }
    }

    const partBorders = wf.part_borders || [];
    const actLabelY = partBorders.length > 0 ? 25 : 18;
    ctx.font = "10px monospace";
    for (const ab of (wf.act_borders || [])) {
      const x = Math.round(ab[0] * cssW) + 0.5;
      ctx.strokeStyle = "rgba(255,255,255,0.55)";
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(x, 0);
      ctx.lineTo(x, cssH);
      ctx.stroke();
      ctx.fillStyle = "rgba(255,255,255,0.8)";
      ctx.fillText(String(ab[1] || "").slice(0, 14), x + 4, actLabelY);
    }

    if (partBorders.length > 0) {
      ctx.font = "bold 10.5px monospace";
      for (const pb of partBorders) {
        const x = Math.round(pb[0] * cssW) + 0.5;
        const lbl = String(pb[1] || "").slice(0, 12);
        ctx.strokeStyle = "#a78bfa";
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.moveTo(x, 0);
        ctx.lineTo(x, cssH);
        ctx.stroke();
        const tw = Math.max(24, ctx.measureText(lbl).width + 8);
        ctx.fillStyle = "rgba(40, 31, 66, 0.92)";
        ctx.fillRect(x + 2, 1, tw, 13);
        ctx.fillStyle = "#c4b5fd";
        ctx.fillText(lbl, x + 5, 11);
      }
    }

    const total = Math.max(1, totalFrames);
    for (const r of (W.remarks || [])) {
      const c = r.context || {};
      const g = c.range_start_global != null ? c.range_start_global : c.global_frame;
      if (g == null) continue;
      const rx = Math.max(2, Math.min(cssW - 2, (g / total) * cssW));
      ctx.strokeStyle = "#ef4444";
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      ctx.moveTo(rx, 8);
      ctx.lineTo(rx, cssH);
      ctx.stroke();
      ctx.fillStyle = "#ef4444";
      ctx.beginPath();
      ctx.arc(rx, 11, 3.2, 0, Math.PI * 2);
      ctx.fill();
    }

    if (hasRange) {
      const rs = Math.min(W.rangeStartGlobal, W.rangeEndGlobal);
      const re = Math.max(W.rangeStartGlobal, W.rangeEndGlobal);
      const x0 = (rs / total) * cssW;
      const x1 = (re / total) * cssW;
      ctx.fillStyle = "rgba(59, 130, 246, 0.28)";
      ctx.fillRect(x0, 0, Math.max(3, x1 - x0), cssH);
      ctx.strokeStyle = "#60a5fa";
      ctx.lineWidth = 1.5;
      ctx.strokeRect(x0, 0.5, Math.max(3, x1 - x0), cssH - 1);
    }

    const px = Math.max(1, Math.min(cssW - 1, (curGlobalFrame / total) * cssW));
    ctx.strokeStyle = "#ffffff";
    ctx.lineWidth = 2;
    ctx.beginPath();
    ctx.moveTo(px, 0);
    ctx.lineTo(px, cssH);
    ctx.stroke();
    ctx.restore();
  }

  function inferPartLabel(e) {
    const exp = (e.part_label || "").trim();
    if (exp) return exp;
    const act = (e.act_label || "").trim();
    const ko = act.match(/^(\d+부)(?:[\s:\-_/]|$)/);
    if (ko) return ko[1];
    const en = act.match(/^(Part\s+\d+)(?:[\s:\-_/]|$)/i);
    if (en) return en[1];
    return "";
  }

  function renderScriptListHtml(entries, activeShotId) {
    if (!entries || !entries.length) {
      return '<div class="section-sub" style="padding:12px">' + esc(t("v0.script.empty", "No script entries yet.")) + "</div>";
    }
    let lastPart = null;
    let lastAct = null;
    let html = "";
    for (const e of entries) {
      const part = inferPartLabel(e);
      if (part && part !== lastPart) {
        lastPart = part;
        lastAct = null;
        html += '<div class="watch-part-hdr">=== ' + esc(part) + " ===</div>";
      }
      const act = (e.act_label || "").trim();
      if (act && act !== lastAct) {
        lastAct = act;
        html += '<div class="watch-act-hdr">' + esc(act) + "</div>";
      }
      const isSub = e.say === "subtitle_only";
      const spkCls = isGodSpeaker(e.speaker) ? "spk-god" : (isSub ? "spk-sub" : "spk-cast");
      const isAct = activeShotId && e.shot_id === activeShotId;
      const pill = e.adapted
        ? '<span class="watch-verse-pill adapted">' + esc(t("v0.script.adapted", "Adapted")) + "</span>"
        : (e.verse ? '<span class="watch-verse-pill">' + esc(tf("v0.script.verse_fmt", { num: e.verse }, "v." + e.verse)) + "</span>" : "");
      html +=
        '<div class="watch-script-row ' + spkCls + (isAct ? " active" : "") + '" data-act="watch-jump-shot" data-shot-id="' + esc(e.shot_id || "") + '">' +
          pill +
          '<span class="watch-spk">' + esc(e.speaker || "") + "</span>" +
          '<span class="watch-script-txt">' + esc(e.text || "") + "</span>" +
        "</div>";
    }
    return html;
  }

  function renderRemarksListHtml(remarks, defaultLicoSession) {
    const list = (remarks || []).slice().reverse();
    if (!list.length) {
      return '<div class="section-sub" style="padding:4px 2px">' + esc(t("remarks.empty", "No remarks yet.")) + "</div>";
    }
    return list.map((r) => {
      const c = r.context || {};
      const ctxLabel = formatContextPill(c);
      const sess = r.lico_session || defaultLicoSession || "lico";
      let licoPill = '<span class="pill">Saved locally</span>';
      if (r.lico_status === "sending") {
        licoPill = '<span class="pill pill-warn">' + esc(tf("remarks.lico_sending", { session: sess }, "Sending...")) + "</span>";
      } else if (r.lico_status === "replied") {
        licoPill = '<span class="pill pill-ok">' + esc(tf("remarks.lico_replied", { session: sess }, "Replied")) + "</span>";
      } else if (r.lico_status === "offline_saved") {
        licoPill = '<span class="pill">' + esc(t("remarks.lico_offline", "Saved locally (Lico offline)")) + "</span>";
      }
      const isFixed = r.fixed_watch_again === true || r.status === "done";
      return '<div class="watch-remark-item">' +
        '<div class="watch-remark-top">' +
          '<span class="mono"><strong>' + esc(r.id) + "</strong></span>" +
          '<button class="btn btn-xs" data-act="watch-jump-remark" data-remark-id="' + esc(r.id) + '">' + esc(ctxLabel) + "</button>" +
          licoPill +
          (isFixed
            ? '<button class="btn btn-xs btn-fixed-again" data-act="watch-fixed-again" data-remark-id="' + esc(r.id) + '">' +
                esc(t("remarks.fixed_watch_again", "Fixed - Watch again")) + "</button>"
            : "") +
        "</div>" +
        '<div class="watch-remark-text">' + esc(r.text || "") + "</div>" +
        (r.reply
          ? '<div class="watch-remark-reply">' + esc(tf("remarks.reply_prefix", { text: r.reply }, "Reply: " + r.reply)) + "</div>"
          : "") +
      "</div>";
    }).join("");
  }

  function bindWaveCanvas(W, hooks) {
    const canvas = document.getElementById("watch-wave-canvas");
    if (!canvas || canvas.dataset.bound) return;
    canvas.dataset.bound = "1";
    const xToGlobal = (clientX) => {
      const el = document.getElementById("watch-wave-canvas");
      if (!el) return 0;
      const r = el.getBoundingClientRect();
      const frac = Math.max(0, Math.min(1, (clientX - r.left) / Math.max(1, r.width)));
      return Math.floor(frac * Math.max(0, hooks.totalFrames() - 1));
    };
    canvas.addEventListener("mousedown", (ev) => {
      if (ev.button !== 0 || !hooks.totalFrames()) return;
      W.drag = { active: true, startX: ev.clientX, startGlobal: xToGlobal(ev.clientX), dragged: false };
    });
    if (W.windowDragBound) return;
    W.windowDragBound = true;
    window.addEventListener("mousemove", (ev) => {
      if (!W.drag.active) return;
      if (Math.abs(ev.clientX - W.drag.startX) >= 6) {
        W.drag.dragged = true;
        const curG = xToGlobal(ev.clientX);
        W.rangeStartGlobal = Math.min(W.drag.startGlobal, curG);
        W.rangeEndGlobal = Math.max(W.drag.startGlobal, curG);
        drawWaveform(W, hooks.totalFrames(), hooks.curGlobalFrame(), hooks.hasRange());
        const ctxEl = document.getElementById("watch-remark-ctx");
        if (ctxEl) ctxEl.textContent = formatContextPill(hooks.buildRemarkContext());
      }
    });
    window.addEventListener("mouseup", (ev) => {
      if (!W.drag.active) return;
      const d = W.drag;
      W.drag = { active: false, startX: 0, startGlobal: 0, dragged: false };
      const endG = xToGlobal(ev.clientX);
      if (d.dragged) {
        W.rangeStartGlobal = Math.min(d.startGlobal, endG);
        W.rangeEndGlobal = Math.max(d.startGlobal, endG);
        if (W.rangeEndGlobal <= W.rangeStartGlobal) W.rangeEndGlobal = Math.min(hooks.totalFrames() - 1, W.rangeStartGlobal + 1);
        W.loopMode = "range";
        hooks.seekToGlobalFrame(W.rangeStartGlobal, true);
        V.render();
      } else {
        hooks.seekToGlobalFrame(endG, true);
      }
    });
  }

  V.WatchPanels = {
    fmtSec,
    isGodSpeaker,
    formatContextPill,
    drawWaveform,
    bindWaveCanvas,
    renderScriptListHtml,
    renderRemarksListHtml
  };
})();
"#####;
