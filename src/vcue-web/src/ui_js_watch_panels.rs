//! Embedded JS helpers for V12 `0. Watch` right-side Bible Script panel,
//! bottom interactive dual-lane dB-scale (`-56..-10 dB`) Voice & Music waveform `<canvas>`
//! with per-track Mute/Volume controls, and live Lico remarks list.

pub const JS_WATCH_PANELS: &str = r#####"(function () {
  const V = window.VCUE;
  const { esc, t, tf } = V;
  const WAVE_COLORS = ["#4f9dde", "#d9774f", "#9a87df", "#6fae5a", "#ec4899", "#06b6d4"];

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
    if (ctx.cross_shot_end_id && ctx.cross_shot_end_id !== ctx.shot_id && ctx.range_start_frame != null && ctx.range_end_frame != null) {
      return ctx.shot_id + " f" + ctx.range_start_frame + " ~ " + ctx.cross_shot_end_id + " f" + ctx.range_end_frame + timeTxt;
    }
    if (ctx.range_start_frame != null && ctx.range_end_frame != null) {
      return ctx.shot_id + " f" + ctx.range_start_frame + "~f" + ctx.range_end_frame + timeTxt;
    }
    if (ctx.local_frame != null) return ctx.shot_id + " f" + ctx.local_frame + timeTxt;
    return ctx.shot_id + timeTxt;
  }

  function fmtGodDuckDb(db) {
    if (db == null || !Number.isFinite(db)) return "";
    return Math.abs(db - Math.round(db)) < 0.05 ? String(Math.round(db)) : db.toFixed(1);
  }

  function renderWaveCardHtml(W) {
    const wf = (W.watch && W.watch.waveform) || {};
    const spans = wf.music_spans || [];
    const seen = [];
    for (const sp of spans) {
      const ci = sp.color_index || 0;
      if (!seen.some((x) => x.ci === ci)) seen.push({ ci, label: sp.label || "" });
      if (seen.length >= 4) break;
    }
    const pieceLegend = seen.length
      ? seen.map((p) => {
          const col = WAVE_COLORS[p.ci % WAVE_COLORS.length];
          return '<span class="watch-leg-item"><span class="watch-leg-dot" style="background:' + col + '"></span>' + esc(p.label) + "</span>";
        }).join("")
      : '<span class="watch-leg-item"><span class="watch-leg-dot" style="background:' + WAVE_COLORS[0] + '"></span>' + esc(t("v0.wave.legend_music", "Music")) + "</span>";

    const hasGodDuck = wf.god_duck_db != null && Number.isFinite(wf.god_duck_db);
    const godLabel = hasGodDuck
      ? tf("v0.wave.legend_god_duck", { db: fmtGodDuckDb(wf.god_duck_db) }, "God (" + fmtGodDuckDb(wf.god_duck_db) + " dB)")
      : t("v0.wave.legend_god", "God (No Music)");
    const godDotStyle = hasGodDuck
      ? "background:#d99b26;border:1px solid #fbbf24"
      : "background:#0a0d12;border:1px solid #f5b942";
    const hasDips = Array.isArray(wf.dip_windows) && wf.dip_windows.length > 0;
    const onLbl = t("v0.track.on", "ON");
    const mutedLbl = t("v0.track.muted", "MUTE");

    return '<section class="watch-wave-card">' +
      '<div class="watch-wave-legend">' +
        pieceLegend +
        '<span class="watch-leg-item"><span class="watch-leg-dot" style="' + godDotStyle + '"></span>' + esc(godLabel) + "</span>" +
        (hasDips
          ? '<span class="watch-leg-item"><span class="watch-leg-dot" style="background:#ec4899"></span>' + esc(t("v0.wave.legend_dip", "Dip")) + "</span>"
          : "") +
        '<span class="watch-leg-item"><span class="watch-leg-dot" style="background:#fbbf24"></span>' + esc(t("v0.wave.legend_voice", "Voice")) + "</span>" +
        '<span class="watch-leg-item"><span class="watch-leg-dot" style="background:#ef4444"></span>' + esc(t("v0.wave.legend_remark", "Remark")) + "</span>" +
        '<span id="watch-active-music" class="watch-active-music-pill"></span>' +
        '<span class="watch-db-badge">' + esc(t("v0.wave.db_scale", "-56..-10 dB")) + "</span>" +
        '<span class="section-sub">' + esc(t("remarks.range_hint", "Drag waveform to select range")) + "</span>" +
      "</div>" +
      '<div class="watch-wave-grid">' +
        '<div class="watch-track-col">' +
          '<div class="watch-track-ctrl voice' + (W.voiceMuted ? " is-muted" : "") + '">' +
            '<div class="watch-track-head">' +
              '<span class="watch-track-name"><span class="watch-track-swatch" style="background:#fbbf24"></span>' + esc(t("v0.track.voice", "Voice")) + "</span>" +
              '<button id="watch-voice-mute-btn" class="watch-track-mute ' + (W.voiceMuted ? "is-muted" : "is-on") + '" data-act="watch-toggle-voice-mute">' + esc(W.voiceMuted ? mutedLbl : onLbl) + "</button>" +
            "</div>" +
            '<div class="watch-vol-row">' +
              '<input id="watch-voice-vol" class="watch-vol-slider" type="range" min="0" max="150" step="5" value="' + esc(String(W.voiceVol)) + '" data-input="watch-voice-vol" />' +
              '<span id="watch-voice-vol-val" class="watch-vol-val">' + esc(String(W.voiceVol)) + "%</span>" +
            "</div>" +
          "</div>" +
          '<div class="watch-track-ctrl music' + (W.musicMuted ? " is-muted" : "") + '">' +
            '<div class="watch-track-head">' +
              '<span class="watch-track-name"><span class="watch-track-swatch" style="background:#4f9dde"></span>' + esc(t("v0.track.music", "Music")) + "</span>" +
              '<button id="watch-music-mute-btn" class="watch-track-mute ' + (W.musicMuted ? "is-muted" : "is-on") + '" data-act="watch-toggle-music-mute">' + esc(W.musicMuted ? mutedLbl : onLbl) + "</button>" +
            "</div>" +
            '<div class="watch-vol-row">' +
              '<input id="watch-music-vol" class="watch-vol-slider" type="range" min="0" max="150" step="5" value="' + esc(String(W.musicVol)) + '" data-input="watch-music-vol" />' +
              '<span id="watch-music-vol-val" class="watch-vol-val">' + esc(String(W.musicVol)) + "%</span>" +
            "</div>" +
          "</div>" +
        "</div>" +
        '<div class="watch-wave-wrap"><canvas id="watch-wave-canvas" class="watch-wave-canvas"></canvas></div>' +
      "</div>" +
    "</section>";
  }

  function drawWaveform(W, totalFrames, curGlobalFrame, hasRange) {
    const canvas = document.getElementById("watch-wave-canvas");
    if (!canvas || !W.watch || !W.watch.waveform) return;
    const wf = W.watch.waveform;
    const rect = canvas.getBoundingClientRect();
    const cssW = Math.max(200, Math.floor(rect.width || 640));
    const cssH = Math.max(84, Math.floor(rect.height || 112));
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    if (canvas.width !== cssW * dpr || canvas.height !== cssH * dpr) {
      canvas.width = cssW * dpr;
      canvas.height = cssH * dpr;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.save();
    ctx.scale(dpr, dpr);

    const sepH = 2;
    const voiceH = Math.floor((cssH - sepH) / 2);
    const musicY = voiceH + sepH;
    const musicH = cssH - musicY;

    // Base dark canvas
    ctx.fillStyle = "#0b0f17";
    ctx.fillRect(0, 0, cssW, cssH);

    // --- TOP LANE: VOICE (-56..-10 dB) ---
    const voiceMidY = voiceH * 0.5;
    const voiceMaxAmp = Math.max(6, voiceH * 0.43);
    ctx.fillStyle = "rgba(148, 163, 184, 0.14)";
    ctx.fillRect(0, Math.round(voiceMidY), cssW, 1);

    const vPeaks = wf.voice_peaks_db || [];
    const hasVoicePeaks = vPeaks.some((v) => v > 0.002);
    ctx.fillStyle = W.voiceMuted ? "rgba(251, 191, 36, 0.28)" : "#fbbf24";
    if (hasVoicePeaks) {
      const barW = cssW / vPeaks.length;
      for (let i = 0; i < vPeaks.length; i++) {
        const amp = Math.max(0, Math.min(1, vPeaks[i] || 0));
        if (amp <= 0.002) continue;
        const h = Math.max(2, amp * voiceMaxAmp * 2);
        ctx.fillRect(i * barW, voiceMidY - h / 2, Math.max(1, barW - 0.5), h);
      }
    } else {
      const indH = Math.max(5, Math.min(10, Math.round(voiceH * 0.22)));
      for (const vw of (wf.voice_windows || [])) {
        const x0 = vw[0] * cssW;
        const x1 = vw[1] * cssW;
        ctx.fillRect(x0, voiceMidY - indH / 2, Math.max(2, x1 - x0), indH);
      }
    }

    // Lane separator
    ctx.fillStyle = "#263042";
    ctx.fillRect(0, voiceH, cssW, sepH);

    // --- BOTTOM LANE: MUSIC (-56..-10 dB) ---
    const spans = wf.music_spans || [];
    for (const ms of spans) {
      const x0 = ms.start_frac * cssW;
      const x1 = ms.end_frac * cssW;
      const col = WAVE_COLORS[(ms.color_index || 0) % WAVE_COLORS.length];
      ctx.fillStyle = col + "22";
      ctx.fillRect(x0, musicY, Math.max(1, x1 - x0), musicH);
    }

    const hasGodDuck = wf.god_duck_db != null && Number.isFinite(wf.god_duck_db);
    for (const gw of (wf.god_windows || [])) {
      const x0 = gw[0] * cssW;
      const x1 = gw[1] * cssW;
      ctx.fillStyle = hasGodDuck ? "rgba(217, 155, 38, 0.16)" : "rgba(5, 7, 11, 0.85)";
      ctx.fillRect(x0, musicY, Math.max(2, x1 - x0), musicH);
      ctx.fillStyle = hasGodDuck ? "rgba(251, 191, 36, 0.65)" : "rgba(245, 185, 66, 0.45)";
      ctx.fillRect(x0, musicY, Math.max(2, x1 - x0), 2);
    }

    for (const dw of (wf.dip_windows || [])) {
      const x0 = dw[0] * cssW;
      const x1 = dw[1] * cssW;
      ctx.fillStyle = "rgba(236, 72, 153, 0.20)";
      ctx.fillRect(x0, musicY, Math.max(2, x1 - x0), musicH);
      ctx.fillStyle = "#ec4899";
      ctx.fillRect(x0, musicY, Math.max(2, x1 - x0), 2);
    }

    const musicMidY = musicY + musicH * 0.5;
    const musicMaxAmp = Math.max(6, musicH * 0.43);
    ctx.fillStyle = "rgba(148, 163, 184, 0.14)";
    ctx.fillRect(0, Math.round(musicMidY), cssW, 1);

    const mPeaks = (wf.music_peaks_db && wf.music_peaks_db.length) ? wf.music_peaks_db : (wf.peaks || []);
    if (mPeaks.length > 0) {
      const barW = cssW / mPeaks.length;
      ctx.save();
      if (W.musicMuted) ctx.globalAlpha = 0.28;
      for (let i = 0; i < mPeaks.length; i++) {
        const amp = Math.max(0, Math.min(1, mPeaks[i] || 0));
        if (amp <= 0.002) continue;
        const frac = (i + 0.5) / mPeaks.length;
        if (!hasGodDuck && (wf.god_windows || []).some((gw) => frac >= gw[0] && frac < gw[1])) continue;
        const ms = spans.find((s) => frac >= s.start_frac && frac <= s.end_frac);
        ctx.fillStyle = ms ? WAVE_COLORS[(ms.color_index || 0) % WAVE_COLORS.length] : "#64748b";
        const h = Math.max(2, amp * musicMaxAmp * 2);
        ctx.fillRect(i * barW, musicMidY - h / 2, Math.max(1, barW - 0.5), h);
      }
      ctx.restore();
    }

    // --- SHARED OVERLAYS SPANNING BOTH LANES ---
    // Red remark pins drawn BEFORE act/part border pills so act labels stay legible (V17 #10)
    const total = Math.max(1, totalFrames);
    for (const r of (W.remarks || [])) {
      if (r && r.version_state && r.version_state !== "current") continue;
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
      ctx.arc(rx, 10, 3.0, 0, Math.PI * 2);
      ctx.fill();
    }

    const partBorders = wf.part_borders || [];
    const actLabelY = partBorders.length > 0 ? 24 : 12;
    ctx.font = "bold 10px monospace";
    for (const ab of (wf.act_borders || [])) {
      const x = Math.round(ab[0] * cssW) + 0.5;
      const lbl = String(ab[1] || "").slice(0, 14);
      ctx.strokeStyle = "rgba(255,255,255,0.48)";
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(x, 0);
      ctx.lineTo(x, cssH);
      ctx.stroke();
      const tw = Math.max(22, ctx.measureText(lbl).width + 8);
      ctx.fillStyle = "rgba(10, 14, 22, 0.86)";
      ctx.fillRect(x + 2, actLabelY - 9, tw, 12);
      ctx.fillStyle = "#f8fafc";
      ctx.fillText(lbl, x + 5, actLabelY);
    }

    if (partBorders.length > 0) {
      ctx.font = "bold 10px monospace";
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

    if (hasRange) {
      const rs = Math.min(W.rangeStartGlobal, W.rangeEndGlobal);
      const re = Math.max(W.rangeStartGlobal, W.rangeEndGlobal);
      const x0 = (rs / total) * cssW;
      const x1 = (re / total) * cssW;
      ctx.fillStyle = "rgba(56, 189, 248, 0.25)";
      ctx.fillRect(x0, 0, Math.max(3, x1 - x0), cssH);
      ctx.strokeStyle = "#38bdf8";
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
          '<span class="watch-spk">' + esc(e.speaker_display || e.speaker || "") + "</span>" +
          '<span class="watch-script-txt">' + esc(e.text || "") + "</span>" +
        "</div>";
    }
    return html;
  }

  function isPriorRemark(r) { return !!(r && r.version_state && r.version_state !== "current"); }

  function remarkBoardStatus(r) {
    const hasReply = !!(r && r.reply && String(r.reply).trim());
    if (!hasReply) {
      if (r && (r.status === "done" || r.status === "wont_fix")) return "answered";
      return "waiting";
    }
    if (r.status === "open") return "in_progress";
    if (r.status === "done" && r.fixed_watch_again === true) return "fixed";
    return "answered";
  }

  function remarkAboutLabel(ab) {
    if (ab === "voice") return t("remarks.about.voice", "Voice");
    if (ab === "music") return t("remarks.about.music", "Music");
    return t("remarks.about.video", "Video");
  }

  function renderPriorOldVideoHtml(r, fps) {
    if (!r || !r.old_video_url) return "";
    const f = (r.context && r.context.local_frame != null) ? Number(r.context.local_frame) : 0;
    const seekSec = (Math.max(0, f) / Math.max(1, fps || 24)).toFixed(3);
    return '<div class="rem-prior-old-wrap">' +
      '<video class="rem-prior-old-video" src="' + esc(r.old_video_url) + '" preload="metadata" controls muted onloadedmetadata="try{this.currentTime=' + seekSec + ';}catch(_){}"></video>' +
      '<span class="section-sub">' + esc(t("remarks.prior.old_frame_title", "Frame from that version")) + " (f" + f + ")</span>" +
    "</div>";
  }

  function renderShotPriorBarHtml(W, activeShotId, fps) {
    if (!activeShotId) return "";
    const list = (W.remarks || []).slice().reverse().filter((r) => isPriorRemark(r) && r.context && r.context.shot_id === activeShotId);
    if (!list.length) return "";
    const hdr = tf("remarks.prior.shot_collapsed", { count: list.length }, "Prior version remarks: " + list.length);
    let body = "";
    if (W.shotPriorOpen) {
      body = list.map((r) => {
        const badge = r.version_state === "unknown"
          ? t("remarks.version.unknown_badge", "Unknown Version")
          : t("remarks.version.prior_badge", "Prior Version");
        return '<div class="rem-prior-card">' +
          renderPriorOldVideoHtml(r, fps) +
          '<div class="rem-prior-body">' +
            '<div class="row-between">' +
              '<div class="row">' +
                '<span class="mono"><strong>' + esc(r.id) + "</strong></span>" +
                '<span class="rem-prior-badge">' + esc(badge) + "</span>" +
                '<span class="pill">' + esc(remarkAboutLabel(r.about)) + "</span>" +
                '<span class="watch-ctx-pill">' + esc(formatContextPill(r.context || {})) + "</span>" +
              "</div>" +
              '<div class="rem-prior-actions">' +
                '<button class="btn btn-xs" data-act="watch-resolve-remark" data-remark-id="' + esc(r.id) + '">' + esc(t("remarks.prior.resolve", "Resolved")) + "</button>" +
                '<button class="btn btn-xs btn-primary" data-act="watch-carry-remark" data-remark-id="' + esc(r.id) + '">' + esc(t("remarks.prior.still_here", "Still Here")) + "</button>" +
                '<button class="btn btn-xs" data-act="watch-jump-remark" data-remark-id="' + esc(r.id) + '">' + esc(t("remarks.prior.watch_current_frame", "Watch current version frame")) + "</button>" +
              "</div>" +
            "</div>" +
            '<div class="watch-remark-text">' + esc(r.text || "") + "</div>" +
            (r.reply ? '<div class="watch-remark-reply">' + esc(tf("remarks.reply_prefix", { text: r.reply }, "Reply: " + r.reply)) + "</div>" : "") +
          "</div>" +
        "</div>";
      }).join("");
    }
    return '<div class="rem-shot-prior-bar">' +
      '<button class="rem-shot-prior-toggle" data-act="watch-toggle-shot-prior">' +
        '<span>' + esc(hdr) + " (" + esc(activeShotId) + ")</span>" +
        '<span>' + (W.shotPriorOpen ? "▴" : "▾") + "</span>" +
      "</button>" +
      body +
    "</div>";
  }

  function remarkStatusLabel(st) {
    if (st === "waiting") return t("remarks.board.status.waiting", "Waiting");
    if (st === "in_progress") return t("remarks.board.status.in_progress", "In Progress");
    if (st === "fixed") return t("remarks.board.status.fixed", "Fixed");
    return t("remarks.board.status.answered", "Answered");
  }

  function fmtShortTime(iso) {
    const s = String(iso || "").trim();
    const dt = new Date(s);
    if (!Number.isNaN(dt.getTime())) {
      const p2 = (n) => String(n).padStart(2, "0");
      return p2(dt.getMonth() + 1) + "-" + p2(dt.getDate()) + " " + p2(dt.getHours()) + ":" + p2(dt.getMinutes());
    }
    if (s.length >= 16 && s[10] === "T") return s.slice(5, 10) + " " + s.slice(11, 16);
    return s.slice(0, 16);
  }

  function firstLine(txt) {
    const line = String(txt || "").split(/\r?\n/)[0].trim();
    return line.length > 68 ? (line.slice(0, 68) + "...") : line;
  }

  function renderShotCharsStripHtml(sh) {
    const chars = (sh && sh.characters) || [];
    return '<aside class="watch-chars-strip">' +
      '<div class="watch-chars-head">' +
        '<span>' + esc(t("v0.shot_chars.title", "Canonical Faces in Shot")) + "</span>" +
        '<button class="btn btn-xs" data-act="watch-toggle-chars">×</button>' +
      "</div>" +
      (chars.length === 0
        ? '<div class="section-sub">' + esc(t("v0.shot_chars.empty", "No linked character sheets on this shot.")) + "</div>"
        : '<div class="watch-chars-grid">' +
            chars.map((ch) => {
              const imgUrl = ch.face_url || ch.front_url || "";
              const title = ch.title || ((ch.display_name || ch.character_id) + (ch.age_label ? (" (" + ch.age_label + ")") : ""));
              return '<div class="watch-char-card"' + (imgUrl
                  ? ' data-act="open-lightbox" data-src="' + esc(imgUrl) + '" data-title="' + esc(title) + '" data-sub="' + esc(ch.outfit || "") + '"'
                  : "") + ">" +
                (imgUrl
                  ? '<img class="watch-char-face" src="' + esc(imgUrl) + '" alt="' + esc(title) + '" />'
                  : '<div class="view-empty" style="height:86px">' + esc(t("characters.empty_view", "No image")) + "</div>") +
                '<div class="watch-char-meta">' +
                  '<div class="watch-char-name">' + esc(ch.display_name || ch.character_id || "") + "</div>" +
                  '<div class="watch-char-age">' + esc(ch.age_label || ch.age || "") + "</div>" +
                "</div>" +
              "</div>";
            }).join("") +
          "</div>") +
    "</aside>";
  }

  function renderRemarksListHtml(W, activeShotId, fps) {
    const remarks = W.remarks || [];
    const defaultLicoSession = W.licoSession || "";
    const counts = { all: 0, waiting: 0, in_progress: 0, fixed: 0, answered: 0, prior: 0 };
    for (const r of remarks) {
      if (isPriorRemark(r)) counts.prior++;
      else { counts.all++; counts[remarkBoardStatus(r)]++; }
    }

    const shotPriorHtml = renderShotPriorBarHtml(W, activeShotId, fps);
    const activeFilter = W.boardFilter || "all";
    const filterDefs = [
      ["all", t("remarks.board.filter.all", "All"), counts.all],
      ["waiting", t("remarks.board.status.waiting", "Waiting"), counts.waiting],
      ["in_progress", t("remarks.board.status.in_progress", "In Progress"), counts.in_progress],
      ["fixed", t("remarks.board.status.fixed", "Fixed"), counts.fixed],
      ["answered", t("remarks.board.status.answered", "Answered"), counts.answered],
      ["prior", t("remarks.board.filter.prior", "Prior Version"), counts.prior]
    ];
    const filtersHtml = shotPriorHtml + '<div class="rem-board-filters">' +
      filterDefs.map(([key, lbl, cnt]) =>
        '<button class="rem-board-filter' + (activeFilter === key ? " active" : "") + '" data-act="watch-board-filter" data-filter="' + key + '">' +
          esc(lbl) + " (" + cnt + ")</button>"
      ).join("") +
      '<span class="section-sub" style="margin-left:auto">' + esc(t("remarks.board.click_row_hint", "Click a row to expand")) + "</span>" +
    "</div>";

    const ordered = remarks.slice().reverse().filter((r) => {
      if (activeFilter === "prior") return isPriorRemark(r);
      if (isPriorRemark(r)) return false;
      return activeFilter === "all" || remarkBoardStatus(r) === activeFilter;
    });
    if (!ordered.length) {
      const emptyMsg = remarks.length > 0
        ? t("remarks.board.empty_filtered", "No remarks match this filter.")
        : t("remarks.empty", "No remarks yet.");
      return filtersHtml + '<div class="section-sub" style="padding:6px 2px">' + esc(emptyMsg) + "</div>";
    }

    const pageSize = 10;
    const totalPages = Math.max(1, Math.ceil(ordered.length / pageSize));
    const page = Math.max(0, Math.min(totalPages - 1, W.boardPage || 0));
    W.boardPage = page;
    const slice = ordered.slice(page * pageSize, (page + 1) * pageSize);

    const rowsHtml = slice.map((r) => {
      const st = remarkBoardStatus(r);
      const expanded = W.expandedRemarkId === r.id;
      const loc = formatContextPill(r.context || {});
      const num = r.seq != null ? ("#" + r.seq) : r.id;
      const rowStFail = st === "waiting" && (r.lico_status === "delivery_failed" || r.lico_status === "offline_saved");
      const rowStInt = st === "waiting" && r.lico_status === "delivered_interrupted";
      const rowStUnsent = st === "waiting" && !r.lico_status && !r.reply;
      const rowStLbl = rowStFail ? t("remarks.lico_not_delivered", "Not delivered") : (rowStInt ? t("remarks.lico_interrupted_short", "Interrupted") : (rowStUnsent ? t("remarks.lico_not_sent", "Not sent") : remarkStatusLabel(st)));
      const rowStCls = rowStFail ? "pill pill-err" : (rowStUnsent ? "rem-status-pill rem-st-answered" : ("rem-status-pill rem-st-" + st));
      let html =
        '<tr class="rem-board-row' + (expanded ? " expanded" : "") + '" data-act="watch-board-toggle" data-remark-id="' + esc(r.id) + '">' +
          '<td class="rem-col-no">' + esc(num) + "</td>" +
          '<td class="rem-col-where" title="' + esc(loc) + '">' + esc(loc) + "</td>" +
          '<td class="rem-col-summary" title="' + esc(r.text || "") + '">' + esc(firstLine(r.text)) + "</td>" +
          '<td class="rem-col-status"><span class="' + rowStCls + '">' + esc(rowStLbl) + "</span></td>" +
          '<td class="rem-col-when">' + esc(fmtShortTime(r.created_at)) + "</td>" +
        "</tr>";
      if (expanded) {
        const prior = isPriorRemark(r);
        const sess = r.lico_session || defaultLicoSession || "lico";
        const isFixed = !prior && r.fixed_watch_again === true;
        const btnLbl = prior
          ? t("remarks.prior.watch_current_frame", "Watch current version frame")
          : (isFixed ? t("remarks.fixed_watch_again", "Fixed - Watch again") : t("remarks.board.watch_spot", "Watch this spot"));
        let licoPill = "";
        if (r.lico_status === "sending") licoPill = '<span class="pill pill-warn">' + esc(tf("remarks.lico_sending", { session: sess }, "Sending...")) + "</span>";
        else if (r.lico_status === "delivered_waiting") licoPill = '<span class="pill pill-warn">' + esc(tf("remarks.lico_delivered_waiting", { session: sess }, "Delivered, waiting for reply")) + "</span>";
        else if (r.lico_status === "delivered_interrupted") licoPill = '<span class="pill pill-warn">' + esc(r.lico_error ? tf("remarks.lico_delivered_interrupted_reason", { reason: r.lico_error }, "Delivered, reply interrupted (" + r.lico_error + ")") : tf("remarks.lico_delivered_interrupted", { session: sess }, "Delivered, reply interrupted")) + "</span>";
        else if (r.lico_status === "replied") licoPill = '<span class="pill pill-ok">' + esc(tf("remarks.lico_replied", { session: sess }, "Replied")) + "</span>";
        else if (r.lico_status === "delivery_failed" || r.lico_status === "offline_saved") licoPill = '<span class="pill pill-err">' + esc(r.lico_error ? tf("remarks.lico_not_delivered_reason", { reason: r.lico_error }, "Not delivered (" + r.lico_error + ")") : t("remarks.lico_not_delivered", "Not delivered")) + "</span>";
        else if (!r.lico_status && !r.reply) licoPill = '<span class="pill">' + esc(t("remarks.lico_not_sent", "Not sent")) + "</span>";
        const retryBtn = r.lico_status === "sending"
          ? '<button class="btn btn-xs" disabled>' + esc(t("remarks.lico_retry", "Retry send")) + "</button>"
          : ((!r.lico_status || r.lico_status === "delivery_failed" || r.lico_status === "offline_saved") && !r.reply && (defaultLicoSession || r.lico_session))
            ? '<button class="btn btn-xs" data-act="watch-retry-remark" data-remark-id="' + esc(r.id) + '">' + esc(t("remarks.lico_retry", "Retry send")) + "</button>" : "";
        const verPill = prior
          ? '<span class="rem-prior-badge">' + esc(r.version_state === "unknown" ? t("remarks.version.unknown_badge", "Unknown Version") : t("remarks.version.prior_badge", "Prior Version")) + "</span>"
          : "";
        const priorBtns = retryBtn + (prior
          ? '<button class="btn btn-xs" data-act="watch-resolve-remark" data-remark-id="' + esc(r.id) + '">' + esc(t("remarks.prior.resolve", "Resolved")) + "</button>" +
            '<button class="btn btn-xs btn-primary" data-act="watch-carry-remark" data-remark-id="' + esc(r.id) + '">' + esc(t("remarks.prior.still_here", "Still Here")) + "</button>"
          : "");
        html +=
          '<tr class="rem-board-detail-row"><td colspan="5">' +
            '<div class="' + (prior ? "rem-prior-card" : "rem-board-detail") + '">' +
              (prior ? renderPriorOldVideoHtml(r, fps) : "") +
              '<div class="rem-prior-body">' +
                '<div class="row-between">' +
                  '<div class="row">' +
                    '<span class="mono"><strong>' + esc(r.id) + "</strong></span>" +
                    '<span class="pill">' + esc(remarkAboutLabel(r.about)) + "</span>" +
                    verPill +
                    '<span class="watch-ctx-pill">' + esc(loc) + "</span>" +
                    licoPill +
                  "</div>" +
                  '<div class="rem-prior-actions">' +
                    priorBtns +
                    '<button class="btn btn-xs ' + (isFixed ? "btn-fixed-again" : "btn-primary") + '" data-act="' + (isFixed ? "watch-fixed-again" : "watch-jump-remark") + '" data-remark-id="' + esc(r.id) + '">' + esc(btnLbl) + "</button>" +
                  "</div>" +
                "</div>" +
                '<div class="watch-remark-text">' + esc(r.text || "") + "</div>" +
                (r.reply ? '<div class="watch-remark-reply">' + esc(tf("remarks.reply_prefix", { text: r.reply }, "Reply: " + r.reply)) + "</div>" : "") +
              "</div>" +
            "</div>" +
          "</td></tr>";
      }
      return html;
    }).join("");

    const maxBtns = Math.min(totalPages, 9);
    const winStart = Math.max(0, Math.min(page - 4, totalPages - maxBtns));
    let pageBtns = "";
    for (let p = winStart; p < winStart + maxBtns; p++) {
      pageBtns += '<button class="btn btn-xs' + (p === page ? " btn-primary" : "") + '" data-act="watch-board-page" data-page="' + p + '">' + (p + 1) + "</button>";
    }

    return filtersHtml +
      '<div class="rem-board-table-wrap">' +
        '<table class="rem-board-table">' +
          '<thead><tr>' +
            '<th class="rem-col-no">' + esc(t("remarks.board.col.no", "#")) + "</th>" +
            '<th class="rem-col-where">' + esc(t("remarks.board.col.where", "Location")) + "</th>" +
            '<th class="rem-col-summary">' + esc(t("remarks.board.col.summary", "Remark")) + "</th>" +
            '<th class="rem-col-status">' + esc(t("remarks.board.col.status", "Status")) + "</th>" +
            '<th class="rem-col-when">' + esc(t("remarks.board.col.when", "Time")) + "</th>" +
          "</tr></thead>" +
          "<tbody>" + rowsHtml + "</tbody>" +
        "</table>" +
      "</div>" +
      '<div class="rem-board-pager">' +
        '<div class="rem-board-pages">' +
          '<button class="btn btn-xs" data-act="watch-board-page" data-page="' + Math.max(0, page - 1) + '"' + (page === 0 ? " disabled" : "") + ">" + esc(t("remarks.prev", "Prev")) + "</button>" +
          pageBtns +
          '<button class="btn btn-xs" data-act="watch-board-page" data-page="' + Math.min(totalPages - 1, page + 1) + '"' + (page + 1 >= totalPages ? " disabled" : "") + ">" + esc(t("remarks.next", "Next")) + "</button>" +
        "</div>" +
        '<span>' + esc(tf("remarks.board.page_fmt", { page: page + 1, total: totalPages }, "Page " + (page + 1) + " / " + totalPages)) + " (" + ordered.length + ")</span>" +
      "</div>";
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

  function getStemElements() {
    return {
      watchVoiceAudio: document.getElementById("watch-voice-audio"),
      watchBgmAudio: document.getElementById("watch-bgm-audio")
    };
  }

  function hasSeparateStems(W) {
    return !!(W.stems && (W.stems.has_voice || W.stems.has_bgm));
  }

  function applyGainToAudioEl(W, el, muted, volPct) {
    if (!el) return;
    const gainVal = Math.max(0, Math.min(1.5, (Number(volPct) || 0) / 100));
    el.muted = !!muted;
    let node = W.stemGains.get(el);
    if (gainVal > 1.0 && !node && (window.AudioContext || window.webkitAudioContext)) {
      try {
        if (!W.audioCtx) {
          const Ctx = window.AudioContext || window.webkitAudioContext;
          W.audioCtx = new Ctx();
        }
        const src = W.audioCtx.createMediaElementSource(el);
        node = W.audioCtx.createGain();
        src.connect(node);
        node.connect(W.audioCtx.destination);
        W.stemGains.set(el, node);
      } catch (_) {
        node = null;
      }
    }
    if (node) {
      if (W.audioCtx && W.audioCtx.state === "suspended") W.audioCtx.resume().catch(() => {});
      el.volume = 1;
      node.gain.value = muted ? 0 : gainVal;
    } else {
      el.volume = Math.max(0, Math.min(1, gainVal));
    }
  }

  function applyTrackAudioSettings(W) {
    const { watchVoiceAudio, watchBgmAudio } = getStemElements();
    applyGainToAudioEl(W, watchVoiceAudio, W.voiceMuted, W.voiceVol);
    applyGainToAudioEl(W, watchBgmAudio, W.musicMuted, W.musicVol);
    const vid = document.getElementById("watch-video");
    if (vid) vid.muted = hasSeparateStems(W);
  }

  function bindStemSources(W) {
    const { watchVoiceAudio, watchBgmAudio } = getStemElements();
    const st = W.stems || {};
    for (const [el, url] of [[watchVoiceAudio, st.voice_url || ""], [watchBgmAudio, st.bgm_url || ""]]) {
      if (!el) continue;
      if (el.dataset.stemSrc !== url) {
        el.dataset.stemSrc = url;
        if (url) el.src = url;
        else el.removeAttribute("src");
      }
    }
    applyTrackAudioSettings(W);
  }

  function pauseStemAudio() {
    const { watchVoiceAudio, watchBgmAudio } = getStemElements();
    for (const aud of [watchVoiceAudio, watchBgmAudio]) {
      if (aud && !aud.paused) { try { aud.pause(); } catch (_) {} }
    }
  }

  function setStemPlaybackRate(speed) {
    const { watchVoiceAudio, watchBgmAudio } = getStemElements();
    if (watchVoiceAudio) watchVoiceAudio.playbackRate = speed;
    if (watchBgmAudio) watchBgmAudio.playbackRate = speed;
  }

  function ensureStemsLoaded(W, onReadyPlay) {
    if (!W.watch || (V.S && V.S.data && V.S.data.is_demo)) return Promise.resolve(null);
    const rev = W.watch.project_rev;
    if (W.stems && W.stems.rev === rev) {
      bindStemSources(W);
      return Promise.resolve(W.stems);
    }
    if (W.stemsPromise) return W.stemsPromise;
    W.stemsPromise = V.apiGet("/api/v0/audio-stems")
      .then((res) => {
        W.stems = res || null;
        bindStemSources(W);
        if (W.playing && onReadyPlay) onReadyPlay();
        return W.stems;
      })
      .catch(() => null)
      .finally(() => { W.stemsPromise = null; });
    return W.stemsPromise;
  }

  function syncStemAudio(W, targetSec, shouldPlay, forceSeek) {
    const { watchVoiceAudio, watchBgmAudio } = getStemElements();
    const vid = document.getElementById("watch-video");
    if (!hasSeparateStems(W)) {
      if (vid) vid.muted = false;
      if (shouldPlay && W.watch && !W.stems && !W.stemsPromise) {
        ensureStemsLoaded(W, () => syncStemAudio(W, targetSec, true, true));
      }
      return;
    }
    if (vid) vid.muted = true;
    applyTrackAudioSettings(W);
    for (const aud of [watchVoiceAudio, watchBgmAudio]) {
      if (!aud || !aud.dataset.stemSrc) continue;
      if (!shouldPlay) {
        if (!aud.paused) { try { aud.pause(); } catch (_) {} }
        if (forceSeek && aud.readyState >= 1) { try { aud.currentTime = targetSec; } catch (_) {} }
        continue;
      }
      const drift = Math.abs((aud.currentTime || 0) - targetSec);
      if ((forceSeek || drift > 0.35) && aud.readyState >= 1) {
        try { aud.currentTime = targetSec; } catch (_) {}
      } else if (aud.readyState < 1) {
        aud.addEventListener("loadedmetadata", () => {
          try { aud.currentTime = targetSec; } catch (_) {}
          if (W.playing) { aud.playbackRate = W.speed; aud.play().catch(() => {}); }
        }, { once: true });
      }
      aud.playbackRate = W.speed;
      if (aud.paused) aud.play().catch(() => {});
    }
  }

  V.WatchPanels = {
    fmtSec, isGodSpeaker, formatContextPill, renderWaveCardHtml, drawWaveform, bindWaveCanvas,
    renderScriptListHtml, renderShotCharsStripHtml, renderRemarksListHtml, hasSeparateStems,
    applyTrackAudioSettings, bindStemSources, pauseStemAudio, setStemPlaybackRate,
    ensureStemsLoaded, syncStemAudio
  };
})();
"#####;
