//! V10 Unified `0. Watch` Tab UI: continuous joined chapter player (4-tier fallback + live
//! `at_frame` subtitles), transport controls, drag-range waveform binding, live Lico remarks
//! actions, and 1500ms zero-refresh disk hot-reload poller.

pub const JS_WATCH: &str = r#####"(function () {
  const V = window.VCUE;
  const P = V.WatchPanels;
  const { S, esc, t, tf, toast, apiGet, apiPost } = V;
  const SPEEDS = [1, 0.5, 0.25, 0.125];

  const W = {
    watch: null,
    loading: false,
    remarks: [],
    licoSession: "",
    licoDraft: null,
    remarkDraft: "",
    jumpDraft: "",
    shotIdx: 0,
    localFrame: 0,
    playing: false,
    loopMode: "full",
    rangeStartGlobal: null,
    rangeEndGlobal: null,
    speed: 1,
    manualScrollUntil: 0,
    drag: { active: false, startX: 0, startGlobal: 0, dragged: false },
    rafId: null,
    lastTickTs: 0,
    fallbackAcc: 0,
    loadedMediaKey: "",
    windowDragBound: false,
    pollTimer: null,
    polling: false,
    voiceMuted: false,
    voiceVol: 100,
    musicMuted: false,
    musicVol: 100,
    stems: null,
    stemsPromise: null,
    audioCtx: null,
    stemGains: new WeakMap(),
    showShotChars: false,
    remarkAbout: "video",
    shotPriorOpen: false,
    lastPriorShotId: "",
    boardFilter: "all",
    boardPage: 0,
    expandedRemarkId: null,
    ver: { projectMtimeMs: null, remarksMtimeMs: null, projectRev: null, remarksRev: null }
  };

  function formatPartAct(sh) {
    if (!sh) return "";
    const p = (sh.part_label || "").trim();
    const a = (sh.act_label || "").trim();
    if (p && a) {
      if (a.toLowerCase().startsWith(p.toLowerCase())) {
        const rest = a.slice(p.length).replace(/^[\s:\-|]+/, "").trim();
        return rest ? (p + " | " + rest) : p;
      }
      return p + " | " + a;
    }
    return p || a;
  }

  function fpsVal() { return Math.max(1, (W.watch && W.watch.fps) || (S.data && S.data.project && S.data.project.chapter && S.data.project.chapter.fps) || 24); }
  function watchShots() { return (W.watch && W.watch.shots_watch) || []; }
  function totalFrames() {
    const sh = watchShots();
    if (W.watch && W.watch.total_frames > 0) return W.watch.total_frames;
    return sh.length ? (sh[sh.length - 1].end_frame || 0) : 0;
  }
  function curShot() {
    const sh = watchShots();
    if (!sh.length) return null;
    if (W.shotIdx >= sh.length) W.shotIdx = sh.length - 1;
    if (W.shotIdx < 0) W.shotIdx = 0;
    return sh[W.shotIdx];
  }
  function curGlobalFrame() {
    const sh = curShot();
    if (!sh) return 0;
    const dur = Math.max(1, sh.duration_frames || 1);
    return (sh.start_frame || 0) + Math.max(0, Math.min(dur - 1, W.localFrame));
  }
  function hasRange() {
    return W.rangeStartGlobal !== null && W.rangeEndGlobal !== null && W.rangeEndGlobal > W.rangeStartGlobal;
  }
  function shotAndLocalForGlobal(gf) {
    const sh = watchShots();
    if (!sh.length) return { idx: 0, local: 0 };
    const total = Math.max(1, totalFrames());
    const clamped = Math.max(0, Math.min(total - 1, Math.floor(gf)));
    for (let i = 0; i < sh.length; i++) {
      if (clamped < sh[i].end_frame || i === sh.length - 1) {
        const dur = Math.max(1, sh[i].duration_frames || 1);
        return { idx: i, local: Math.max(0, Math.min(dur - 1, clamped - sh[i].start_frame)) };
      }
    }
    return { idx: 0, local: 0 };
  }

  function subtitleAtFrame(shot, localFrame) {
    if (!shot) return "";
    const lines = shot.lines || [];
    if (lines.length > 0) {
      let activeOff = lines[0].offset_frames || 0;
      for (let i = lines.length - 1; i >= 0; i--) {
        if ((lines[i].offset_frames || 0) <= localFrame) { activeOff = lines[i].offset_frames || 0; break; }
      }
      const parts = lines.filter((l) => (l.offset_frames || 0) === activeOff && (l.text || "").trim()).map((l) => l.text.trim());
      if (parts.length > 0) return parts.join(" ");
    }
    const script = (W.watch && W.watch.script) || [];
    return script.filter((e) => e.shot_id === shot.id && (e.text || "").trim()).map((e) => e.text.trim()).slice(0, 2).join(" ");
  }

  function buildRemarkContext() {
    const sh = curShot();
    const fps = fpsVal();
    const gf = curGlobalFrame();
    const ctx = {
      tab: "watch",
      shot_id: sh ? sh.id : null,
      local_frame: sh ? W.localFrame : null,
      global_frame: sh ? gf : null,
      chapter_time_sec: Math.round((gf / fps) * 100) / 100,
      video_path: (sh && sh.video_path) || null
    };
    if (hasRange()) {
      const rs = Math.min(W.rangeStartGlobal, W.rangeEndGlobal);
      const re = Math.max(W.rangeStartGlobal, W.rangeEndGlobal);
      const startPos = shotAndLocalForGlobal(rs);
      const endPos = shotAndLocalForGlobal(re);
      const startShot = watchShots()[startPos.idx];
      const endShot = watchShots()[endPos.idx];
      ctx.range_start_global = rs;
      ctx.range_end_global = re;
      if (startShot) {
        ctx.shot_id = startShot.id;
        ctx.video_path = startShot.video_path || ctx.video_path;
        ctx.range_start_frame = startPos.local;
        ctx.range_end_frame = (endShot && endShot.id === startShot.id)
          ? endPos.local
          : endPos.local;
        if (endShot && endShot.id !== startShot.id) ctx.cross_shot_end_id = endShot.id;
        ctx.local_frame = startPos.local;
        ctx.global_frame = rs;
        ctx.chapter_time_sec = Math.round((rs / fps) * 100) / 100;
      }
    }
    return ctx;
  }

  function stopPlaybackLoop() {
    if (W.rafId !== null) { cancelAnimationFrame(W.rafId); W.rafId = null; }
    const vid = document.getElementById("watch-video");
    if (vid && !vid.paused) { try { vid.pause(); } catch (_) {} }
    P.pauseStemAudio();
  }

  function syncStems(shouldPlay, forceSeek) {
    P.syncStemAudio(W, curGlobalFrame() / fpsVal(), shouldPlay, forceSeek);
  }

  function applyMediaSourceForCurrentShot(forceReload) {
    const sh = curShot();
    const mediaHost = document.getElementById("watch-media-host");
    const tierEl = document.getElementById("watch-tier-badge");
    if (!mediaHost || !sh) return;
    const key = sh.id + "|" + (sh.video_url || "") + "|" + (sh.first_frame_url || "") + "|" + (sh.blocking_url || "");
    if (!forceReload && W.loadedMediaKey === key) return;
    W.loadedMediaKey = key;

    if (sh.video_url) {
      mediaHost.innerHTML = '<video id="watch-video" class="watch-video" playsinline preload="auto" src="' + esc(sh.video_url) + '"></video>';
      if (tierEl) tierEl.innerHTML = "";
      const vid = document.getElementById("watch-video");
      if (vid) {
        vid.muted = P.hasSeparateStems(W);
        vid.playbackRate = W.speed;
        const seekSec = W.localFrame / fpsVal();
        const onReady = () => {
          try { vid.currentTime = Math.min(seekSec, Math.max(0, (vid.duration || seekSec) - 0.01)); } catch (_) {}
          if (W.playing) vid.play().catch(() => {});
        };
        if (vid.readyState >= 1) onReady();
        else vid.addEventListener("loadedmetadata", onReady, { once: true });
        vid.addEventListener("ended", () => { if (W.playing) advanceAtShotEnd(); });
      }
    } else if (sh.first_frame_url) {
      mediaHost.innerHTML = '<img class="watch-fallback-img" src="' + esc(sh.first_frame_url) + '" alt="' + esc(sh.id) + '" />';
      if (tierEl) tierEl.innerHTML = '<span class="watch-tier-badge ff">' + esc(t("video.review.first_frame_badge", "FIRST FRAME")) + "</span>";
    } else if (sh.blocking_url) {
      mediaHost.innerHTML = '<img class="watch-fallback-img" src="' + esc(sh.blocking_url) + '" alt="' + esc(sh.id) + '" />';
      if (tierEl) tierEl.innerHTML = '<span class="watch-tier-badge blk">' + esc(t("v0.viewport.blocking_badge", "BLOCKING LAYOUT")) + "</span>";
    } else {
      const sub = subtitleAtFrame(sh, W.localFrame);
      const partAct = formatPartAct(sh);
      mediaHost.innerHTML =
        '<div class="watch-slate">' +
          (partAct ? '<div class="watch-slate-act">' + esc(partAct) + "</div>" : "") +
          '<div class="watch-slate-id">' + esc(sh.id) + "</div>" +
          '<div class="watch-slate-title">' + esc(sh.direction || sh.title || "") + "</div>" +
          (sub ? '<div class="section-sub" style="max-width:85%;color:#94a3b8">' + esc(sub) + "</div>" : "") +
        "</div>";
      if (tierEl) tierEl.innerHTML = "";
    }
    syncStems(W.playing, true);
  }

  function advanceAtShotEnd() {
    const sh = watchShots();
    if (!sh.length) return;
    if (W.loopMode === "range" && hasRange()) {
      const rs = Math.min(W.rangeStartGlobal, W.rangeEndGlobal);
      const re = Math.max(W.rangeStartGlobal, W.rangeEndGlobal);
      const cur = sh[W.shotIdx];
      if (cur && cur.end_frame <= re && W.shotIdx + 1 < sh.length) {
        seekToShotAndFrame(W.shotIdx + 1, 0, true);
      } else {
        seekToGlobalFrame(rs, true);
      }
    } else if (W.loopMode === "shot") { seekToShotAndFrame(W.shotIdx, 0, true);
    } else if (W.shotIdx + 1 < sh.length) { seekToShotAndFrame(W.shotIdx + 1, 0, true);
    } else { W.localFrame = Math.max(0, ((sh[W.shotIdx] && sh[W.shotIdx].duration_frames) || 1) - 1); pausePlayback(); updateLiveUI(false); }
  }

  function seekToShotAndFrame(idx, localFrame, keepPlaying) {
    const sh = watchShots();
    if (!sh.length) return;
    const clampedIdx = Math.max(0, Math.min(sh.length - 1, idx));
    const shot = sh[clampedIdx];
    const dur = Math.max(1, shot.duration_frames || 1);
    const clampedFrame = Math.max(0, Math.min(dur - 1, Math.floor(localFrame)));
    const shotChanged = clampedIdx !== W.shotIdx;
    W.shotIdx = clampedIdx;
    W.localFrame = clampedFrame;
    S.selectedShotIdx = clampedIdx;
    S.selectedShotId = sh[clampedIdx] ? sh[clampedIdx].id : null;
    W.fallbackAcc = 0;

    if (shotChanged) {
      applyMediaSourceForCurrentShot(false);
    } else {
      const vid = document.getElementById("watch-video");
      if (vid && shot.video_url) {
        try { vid.currentTime = clampedFrame / fpsVal(); } catch (_) {}
        if (keepPlaying && W.playing && vid.paused) vid.play().catch(() => {});
      }
    }
    if (W.playing || W.stems) syncStems(W.playing, true);
    else P.ensureStemsLoaded(W, () => syncStems(true, true));
    updateLiveUI(shotChanged);
  }

  function seekToGlobalFrame(gf, keepPlaying) {
    const pos = shotAndLocalForGlobal(gf);
    seekToShotAndFrame(pos.idx, pos.local, keepPlaying);
  }

  function startPlayback() {
    if (!watchShots().length) return;
    W.playing = true;
    W.lastTickTs = performance.now();
    W.fallbackAcc = 0;
    const sh = curShot();
    if (W.loopMode === "range" && hasRange()) {
      const gf = curGlobalFrame();
      const rs = Math.min(W.rangeStartGlobal, W.rangeEndGlobal);
      const re = Math.max(W.rangeStartGlobal, W.rangeEndGlobal);
      if (gf < rs || gf >= re) seekToGlobalFrame(rs, true);
    } else if (W.loopMode !== "shot" && totalFrames() > 1 && curGlobalFrame() >= totalFrames() - 1) { seekToGlobalFrame(0, true); }
    const vid = document.getElementById("watch-video");
    if (vid && sh && sh.video_url) { vid.muted = P.hasSeparateStems(W); vid.playbackRate = W.speed; vid.play().catch(() => {}); }
    P.ensureStemsLoaded(W, () => syncStems(true, true));
    syncStems(true, true);
    const btn = document.getElementById("watch-play-btn");
    if (btn) btn.textContent = t("common.pause", "Pause");
    if (W.rafId === null) W.rafId = requestAnimationFrame(onPlaybackTick);
  }

  function pausePlayback() {
    W.playing = false;
    stopPlaybackLoop();
    const btn = document.getElementById("watch-play-btn");
    if (btn) btn.textContent = t("common.play", "Play");
  }

  function onPlaybackTick(now) {
    if (!W.playing || S.activeTab !== "watch" || S.showStart) { W.rafId = null; return; }
    const sh = curShot();
    if (!sh) { W.playing = false; W.rafId = null; return; }
    const fps = fpsVal();
    const dur = Math.max(1, sh.duration_frames || 1);
    const vid = document.getElementById("watch-video");

    if (vid && sh.video_url) {
      if (vid.readyState >= 2) W.localFrame = Math.max(0, Math.min(dur - 1, Math.floor(vid.currentTime * fps + 1e-4)));
      if (W.loopMode === "range" && hasRange() && curGlobalFrame() >= Math.max(W.rangeStartGlobal, W.rangeEndGlobal)) {
        seekToGlobalFrame(Math.min(W.rangeStartGlobal, W.rangeEndGlobal), true);
      }
    } else {
      const dt = Math.min(0.25, Math.max(0, (now - W.lastTickTs) / 1000));
      W.fallbackAcc += dt * fps * W.speed;
      if (W.fallbackAcc >= 1) {
        const step = Math.floor(W.fallbackAcc);
        W.fallbackAcc -= step;
        const nextLocal = W.localFrame + step;
        if (W.loopMode === "range" && hasRange() && sh.start_frame + nextLocal >= Math.max(W.rangeStartGlobal, W.rangeEndGlobal)) {
          seekToGlobalFrame(Math.min(W.rangeStartGlobal, W.rangeEndGlobal), true);
        } else if (nextLocal >= dur) {
          advanceAtShotEnd();
        } else {
          W.localFrame = nextLocal;
        }
      }
    }
    W.lastTickTs = now;
    if (P.hasSeparateStems(W)) syncStems(true, false);
    updateLiveUI(false);
    W.rafId = requestAnimationFrame(onPlaybackTick);
  }

  function updateLiveUI(scrollScript) {
    const sh = curShot();
    const fps = fpsVal();
    const gf = curGlobalFrame();
    const total = totalFrames();
    const dur = sh ? Math.max(1, sh.duration_frames || 1) : 1;

    const hud = document.getElementById("watch-hud-badge");
    if (hud && sh) {
      const pa = formatPartAct(sh);
      hud.textContent = (pa ? pa + " | " : "") + sh.id + " | " + W.localFrame + "/" + dur + " (g" + gf + ")";
    }
    const subWrap = document.getElementById("watch-subtitle");
    if (subWrap && sh) {
      const txt = subtitleAtFrame(sh, W.localFrame);
      subWrap.innerHTML = txt ? '<span class="watch-subtitle-inner">' + esc(txt) + "</span>" : "";
    }
    const lookEl = document.getElementById("watch-look-line");
    if (lookEl && sh) lookEl.textContent = sh.direction || sh.title || t("video.review.no_direction", "");
    const timeEl = document.getElementById("watch-time-readout");
    if (timeEl) timeEl.textContent = P.fmtSec(gf / fps) + " / " + P.fmtSec(total / fps);
    const frameEl = document.getElementById("watch-frame-readout");
    if (frameEl && sh) frameEl.textContent = sh.id + " " + W.localFrame + "/" + dur + " (g" + gf + ")";
    const ctxEl = document.getElementById("watch-remark-ctx");
    if (ctxEl) ctxEl.textContent = P.formatContextPill(buildRemarkContext());
    const musEl = document.getElementById("watch-active-music");
    if (musEl && W.watch && W.watch.waveform) {
      const wf = W.watch.waveform;
      const frac = total > 0 ? gf / total : 0;
      const inGodHard = wf.god_duck_db == null && (wf.god_windows || []).some((w) => frac >= w[0] && frac < w[1]);
      const span = !inGodHard ? (wf.music_spans || []).find((m) => frac >= m.start_frac && frac <= m.end_frac) : null;
      musEl.textContent = span ? tf("v0.wave.music_prefix", { label: span.label }, "Music: " + span.label) : t("v0.wave.no_music", "No Music");
    }

    const scriptList = document.getElementById("watch-script-list");
    if (scriptList && sh) {
      let firstActive = null;
      for (const r of scriptList.querySelectorAll(".watch-script-row")) {
        const isAct = r.dataset.shotId === sh.id;
        r.classList.toggle("active", isAct);
        if (isAct && !firstActive) firstActive = r;
      }
      if (scrollScript && firstActive && Date.now() >= W.manualScrollUntil) {
        firstActive.scrollIntoView({ block: "nearest", behavior: "smooth" });
      }
    }
    const charsHost = document.getElementById("watch-chars-host");
    if (charsHost && sh) {
      charsHost.innerHTML = W.showShotChars ? P.renderShotCharsStripHtml(sh) : "";
    }
    const charsBtn = document.getElementById("watch-chars-btn");
    if (charsBtn && sh) {
      const cnt = (sh.characters || []).length;
      charsBtn.textContent = cnt > 0
        ? tf("v0.shot_chars.btn_count", { count: cnt }, "Shot Characters (" + cnt + ")")
        : t("v0.shot_chars.btn", "Shot Characters");
      charsBtn.classList.toggle("is-on", !!W.showShotChars);
    }
    if (sh && sh.id !== W.lastPriorShotId) {
      W.lastPriorShotId = sh.id;
      const rl = document.getElementById("watch-remarks-list");
      if (rl) rl.innerHTML = P.renderRemarksListHtml(W, sh.id, fps);
    }
    P.drawWaveform(W, total, gf, hasRange());
  }

  function renderWatchTab() {
    if (!W.watch) {
      if (!W.loading) loadWatchAndRemarks();
      return '<div class="loading-shell">Loading Chapter Watch...</div>';
    }
    const sh = curShot();
    const fps = fpsVal();
    const gf = curGlobalFrame();
    const total = totalFrames();
    const dur = sh ? Math.max(1, sh.duration_frames || 1) : 1;
    const licoVal = W.licoDraft !== null ? W.licoDraft : W.licoSession;
    const ctxPill = P.formatContextPill(buildRemarkContext());

    const shotCharsCnt = sh && sh.characters ? sh.characters.length : 0;
    const shotCharsLbl = shotCharsCnt > 0
      ? tf("v0.shot_chars.btn_count", { count: shotCharsCnt }, "Shot Characters (" + shotCharsCnt + ")")
      : t("v0.shot_chars.btn", "Shot Characters");

    return '<div class="watch-shell">' +
      '<div class="watch-top">' +
        '<section class="watch-player-card">' +
          '<div class="watch-stage-row">' +
            '<div id="watch-viewport" class="watch-viewport" data-act="watch-toggle-play">' +
              '<div id="watch-media-host" style="width:100%;height:100%;display:flex;align-items:center;justify-content:center"></div>' +
              '<div class="watch-hud-top">' +
                '<span id="watch-hud-badge" class="watch-hud-badge">' + esc(sh ? ((formatPartAct(sh) ? formatPartAct(sh) + " | " : "") + sh.id + " | " + W.localFrame + "/" + dur + " (g" + gf + ")") : "No shots") + "</span>" +
                '<span id="watch-tier-badge"></span>' +
              "</div>" +
              '<div id="watch-subtitle" class="watch-subtitle"></div>' +
            "</div>" +
            '<div id="watch-chars-host">' + (W.showShotChars && sh ? P.renderShotCharsStripHtml(sh) : "") + "</div>" +
          "</div>" +
          '<audio id="watch-voice-audio" preload="auto"></audio>' +
          '<audio id="watch-bgm-audio" preload="auto"></audio>' +
          '<div id="watch-look-line" class="watch-look-line">' + esc(sh ? (sh.direction || sh.title || "") : "") + "</div>" +
          '<div class="watch-transport">' +
            '<button id="watch-play-btn" class="btn btn-xs btn-primary" data-act="watch-toggle-play">' + esc(W.playing ? t("common.pause", "Pause") : t("common.play", "Play")) + "</button>" +
            '<button class="btn btn-xs" data-act="watch-step" data-delta="-1">-1f</button>' +
            '<button class="btn btn-xs" data-act="watch-step" data-delta="1">+1f</button>' +
            '<button class="btn btn-xs' + (W.loopMode === "full" ? " is-on" : "") + '" data-act="watch-loop" data-mode="full">' + esc(t("video.review.badge_full", "Full")) + "</button>" +
            '<button class="btn btn-xs' + (W.loopMode === "shot" ? " is-on" : "") + '" data-act="watch-loop" data-mode="shot">' + esc(t("video.review.badge_shot", "Shot")) + "</button>" +
            '<button class="btn btn-xs' + (W.loopMode === "range" ? " is-on" : "") + '" data-act="watch-loop" data-mode="range">' + esc(t("video.review.badge_range", "Range")) + "</button>" +
            '<button class="btn btn-xs" data-act="watch-mark-in" title="Mark Range In">[</button>' +
            '<button class="btn btn-xs" data-act="watch-mark-out" title="Mark Range Out">]</button>' +
            '<button class="btn btn-xs" data-act="watch-clear-range">' + esc(t("video.review.clear_range", "Clear")) + "</button>" +
            SPEEDS.map((sp) => '<button class="btn btn-xs' + (W.speed === sp ? " is-on" : "") + '" data-act="watch-speed" data-speed="' + sp + '">' + sp + "x</button>").join("") +
            '<button id="watch-chars-btn" class="btn btn-xs' + (W.showShotChars ? " is-on" : "") + '" data-act="watch-toggle-chars">' + esc(shotCharsLbl) + "</button>" +
            '<button class="btn btn-xs" data-act="watch-copy-ref">' + esc(t("video.review.copy_ref", "Copy Ref")) + "</button>" +
            '<input id="watch-jump-input" class="watch-jump-input" type="text" value="' + esc(W.jumpDraft) + '" placeholder="sh_01 / g120" data-input="watch-jump" />' +
            '<button class="btn btn-xs" data-act="watch-jump-go">' + esc(t("video.review.jump_btn", "Jump")) + "</button>" +
            '<div class="watch-readout">' +
              '<span id="watch-time-readout">' + esc(P.fmtSec(gf / fps) + " / " + P.fmtSec(total / fps)) + "</span>" +
              '<span id="watch-frame-readout">' + esc(sh ? (sh.id + " " + W.localFrame + "/" + dur + " (g" + gf + ")") : "-") + "</span>" +
            "</div>" +
          "</div>" +
        "</section>" +
        '<section class="watch-script-card">' +
          '<div class="watch-script-head">' +
            '<div class="row-between"><strong>' + esc(t("v0.script.title", "Whole Chapter Script")) + '</strong><span class="pill">' + ((W.watch.script || []).length) + "</span></div>" +
            '<div class="section-sub">' + esc(t("v0.script.hint", "Click a verse to jump | Gold: God, Blue: Cast, Dim: Subtitle-only")) + "</div>" +
          "</div>" +
          '<div id="watch-script-list" class="watch-script-list">' + P.renderScriptListHtml(W.watch.script, sh ? sh.id : "") + "</div>" +
        "</section>" +
      "</div>" +
      P.renderWaveCardHtml(W) +
      '<section class="watch-remarks-card">' +
        '<div class="watch-lico-row">' +
          '<strong>' + esc(t("remarks.lico_session_label", "Lico:")) + "</strong>" +
          '<input id="watch-lico-input" class="watch-lico-input" type="text" value="' + esc(licoVal) + '" placeholder="' + esc(t("remarks.lico_session_placeholder", "Lico session name (optional)")) + '" data-input="watch-lico-input" />' +
          '<button class="btn btn-xs" data-act="watch-save-lico">' + esc(t("common.save", "Save")) + "</button>" +
          '<span class="rem-about-group">' +
            [["video", "remarks.about.video", "Video"], ["voice", "remarks.about.voice", "Voice"], ["music", "remarks.about.music", "Music"]]
              .map(([k, tk, fb]) => '<button class="rem-about-btn' + (W.remarkAbout === k ? " active" : "") + '" data-act="watch-remark-about" data-about="' + k + '">' + esc(t(tk, fb)) + "</button>").join("") +
          "</span>" +
          '<span id="watch-remark-ctx" class="watch-ctx-pill">' + esc(ctxPill) + "</span>" +
        "</div>" +
        '<div class="watch-remark-bar">' +
          '<textarea id="watch-remark-input" class="watch-remark-input" rows="2" placeholder="' + esc(t("remarks.placeholder", "Leave a remark for the agent (context auto-attached)...")) + '" data-input="watch-remark-input">' + esc(W.remarkDraft) + "</textarea>" +
          '<button class="btn btn-sm btn-primary" data-act="watch-send-remark">' + esc(t("remarks.send", "Send")) + "</button>" +
        "</div>" +
        '<div id="watch-remarks-list">' + P.renderRemarksListHtml(W, sh ? sh.id : "", fps) + "</div>" +
      "</section>" +
    "</div>";
  }

  function afterRenderWatchTab() {
    if (!W.watch) return;
    W.loadedMediaKey = "";
    P.bindStemSources(W);
    applyMediaSourceForCurrentShot(true);
    updateLiveUI(false);
    P.bindWaveCanvas(W, { totalFrames, curGlobalFrame, hasRange, buildRemarkContext, seekToGlobalFrame });
    const scriptList = document.getElementById("watch-script-list");
    if (scriptList && !scriptList.dataset.bound) {
      scriptList.dataset.bound = "1";
      const hold = () => { W.manualScrollUntil = Date.now() + 4000; };
      scriptList.addEventListener("wheel", hold, { passive: true });
      scriptList.addEventListener("pointerdown", hold, { passive: true });
    }
    const remInp = document.getElementById("watch-remark-input");
    if (remInp && !remInp.dataset.bound) {
      remInp.dataset.bound = "1";
      remInp.addEventListener("keydown", (ev) => {
        if (ev.isComposing || ev.keyCode === 229) return;
        if (ev.key === "Enter" && !ev.shiftKey) { ev.preventDefault(); submitRemark(); }
      });
    }
    const jumpInp = document.getElementById("watch-jump-input");
    if (jumpInp && !jumpInp.dataset.bound) {
      jumpInp.dataset.bound = "1";
      jumpInp.addEventListener("keydown", (ev) => { if (ev.key === "Enter") { ev.preventDefault(); runJumpInput(); jumpInp.blur(); } });
    }
    if (W.playing && W.rafId === null) { W.lastTickTs = performance.now(); W.rafId = requestAnimationFrame(onPlaybackTick); }
  }

  async function loadWatchAndRemarks() {
    if (!S.data || !S.data.project_loaded) return;
    W.loading = true;
    try {
      const [wData, rData] = await Promise.all([apiGet("/api/v0/watch"), apiGet("/api/remarks")]);
      W.watch = wData;
      W.remarks = rData.remarks || [];
      W.licoSession = rData.lico_session || "";
      W.ver = { projectMtimeMs: wData.project_mtime_ms, remarksMtimeMs: wData.remarks_mtime_ms, projectRev: wData.project_rev, remarksRev: wData.remarks_rev };
      if (S.activeTab === "watch" && !S.showStart) V.render();
    } catch (err) {
      toast("Watch load error: " + err.message, "err");
    } finally {
      W.loading = false;
    }
  }

  async function refreshRemarksOnly() {
    try {
      const rData = await apiGet("/api/remarks");
      W.remarks = rData.remarks || [];
      W.licoSession = rData.lico_session || "";
      if (W.licoDraft === null) {
        const licoEl = document.getElementById("watch-lico-input");
        if (licoEl && document.activeElement !== licoEl) licoEl.value = W.licoSession;
      }
      const sh = curShot();
      const listEl = document.getElementById("watch-remarks-list");
      if (listEl) listEl.innerHTML = P.renderRemarksListHtml(W, sh ? sh.id : "", fpsVal());
      P.drawWaveform(W, totalFrames(), curGlobalFrame(), hasRange());
    } catch (_) {}
  }

  async function submitRemark() {
    const text = (W.remarkDraft || "").trim();
    if (!text) { toast(t("remarks.empty_err", "Type a remark before sending"), "err"); return; }
    if (S.data && S.data.is_demo) { toast(t("remarks.demo_blocked", "[Demo] Remarks blocked"), "err"); return; }
    const ctx = buildRemarkContext();
    const res = await apiPost("/api/remarks/add", { text, about: W.remarkAbout || "video", context: ctx }, { silent: true });
    if (res && res.remark) {
      W.remarkDraft = "";
      const inp = document.getElementById("watch-remark-input");
      if (inp) inp.value = "";
      toast(tf("remarks.saved", { id: res.remark.id, ctx: P.formatContextPill(ctx) }, "Saved " + res.remark.id), "ok");
      await refreshRemarksOnly();
    }
  }

  function jumpToRemark(remarkId, autoplay) {
    const r = (W.remarks || []).find((x) => x.id === remarkId);
    if (!r || !r.context) return;
    const c = r.context;
    const sh = watchShots();
    if (c.range_start_global != null && c.range_end_global != null && c.range_end_global > c.range_start_global) {
      W.rangeStartGlobal = c.range_start_global;
      W.rangeEndGlobal = c.range_end_global;
      W.loopMode = "range";
      seekToGlobalFrame(c.range_start_global, true);
    } else if (c.shot_id) {
      const idx = sh.findIndex((s) => s.id === c.shot_id);
      if (idx >= 0) {
        const shot = sh[idx];
        if (c.range_start_frame != null && c.range_end_frame != null && c.range_end_frame > c.range_start_frame) {
          W.rangeStartGlobal = shot.start_frame + c.range_start_frame;
          W.rangeEndGlobal = shot.start_frame + c.range_end_frame;
          W.loopMode = "range";
          seekToShotAndFrame(idx, c.range_start_frame, true);
        } else {
          W.loopMode = autoplay ? "shot" : W.loopMode;
          seekToShotAndFrame(idx, c.local_frame || 0, true);
        }
      }
    } else if (c.global_frame != null) {
      seekToGlobalFrame(c.global_frame, true);
    }
    V.render();
    const vp = document.getElementById("watch-viewport");
    if (vp && vp.scrollIntoView) vp.scrollIntoView({ behavior: "smooth", block: "start" });
    if (autoplay) startPlayback();
  }

  function runJumpInput() {
    const raw = (W.jumpDraft || "").trim();
    if (!raw) return;
    const jEl = document.getElementById("watch-jump-input");
    if (jEl && document.activeElement === jEl) jEl.blur();
    const sh = watchShots();
    const byId = sh.findIndex((s) => s.id.toLowerCase() === raw.toLowerCase());
    if (byId >= 0) { seekToShotAndFrame(byId, 0, true); return; }
    if (/^g\d+$/i.test(raw)) { seekToGlobalFrame(parseInt(raw.slice(1), 10), true); return; }
    if (/^f?\d+$/i.test(raw)) { seekToShotAndFrame(W.shotIdx, parseInt(raw.replace(/^f/i, ""), 10), true); return; }
    const mmss = raw.match(/^(\d+):(\d{1,2})(?:\.(\d+))?$/);
    if (mmss) {
      const sec = parseInt(mmss[1], 10) * 60 + parseInt(mmss[2], 10) + (mmss[3] ? parseFloat("0." + mmss[3]) : 0);
      seekToGlobalFrame(Math.round(sec * fpsVal()), true);
      return;
    }
    toast("Jump target not found: " + raw, "err");
  }

  async function pollVersionTick() {
    if (W.polling || S.busy || !S.data || !S.data.project_loaded || S.data.is_demo) return;
    W.polling = true;
    try {
      const v = await apiGet("/api/version");
      if (W.ver.projectRev === null) {
        W.ver = { projectMtimeMs: v.project_mtime_ms, remarksMtimeMs: v.remarks_mtime_ms, projectRev: v.project_rev, remarksRev: v.remarks_rev };
        return;
      }
      const projChanged = v.project_mtime_ms !== W.ver.projectMtimeMs || v.project_rev !== W.ver.projectRev;
      const remChanged = v.remarks_mtime_ms !== W.ver.remarksMtimeMs || v.remarks_rev !== W.ver.remarksRev;
      W.ver = { projectMtimeMs: v.project_mtime_ms, remarksMtimeMs: v.remarks_mtime_ms, projectRev: v.project_rev, remarksRev: v.remarks_rev };

      if (projChanged) {
        const prevShot = curShot();
        const prevShotId = prevShot ? prevShot.id : null;
        const prevLocal = W.localFrame;
        const [stData, wData] = await Promise.all([apiGet("/api/state"), apiGet("/api/v0/watch")]);
        V.hydrateState(stData);
        W.watch = wData;
        W.stems = null;
        W.stemsPromise = null;
        const wShots = watchShots();
        if (prevShotId) {
          const idx = wShots.findIndex((s) => s.id === prevShotId);
          W.shotIdx = idx >= 0 ? idx : Math.max(0, Math.min(W.shotIdx, Math.max(0, wShots.length - 1)));
          if (wShots[W.shotIdx]) {
            W.localFrame = Math.min(Math.max(0, (wShots[W.shotIdx].duration_frames || 1) - 1), prevLocal);
            if (S.activeTab === "watch") { S.selectedShotIdx = W.shotIdx; S.selectedShotId = wShots[W.shotIdx].id; }
          }
        }
        if (S.activeTab === "watch" && !S.showStart) {
          applyMediaSourceForCurrentShot(true);
          const scriptList = document.getElementById("watch-script-list");
          if (scriptList) scriptList.innerHTML = P.renderScriptListHtml(W.watch.script, prevShotId || "");
          updateLiveUI(false);
          V.renderHeader && V.renderHeader();
          toast(tf("v0.reloaded_external", { shot: prevShotId || "-" }, "Updated from disk"), "ok");
        } else if (!S.showStart) {
          if (V.isRenderDeferred && V.isRenderDeferred()) { S.pendingRender = true; V.renderHeader && V.renderHeader(); }
          else V.render();
        }
      }
      if (remChanged || projChanged) await refreshRemarksOnly();
    } catch (_) {
    } finally {
      W.polling = false;
    }
  }

  async function handleWatchAction(act, el) {
    switch (act) {
      case "watch-toggle-play": if (W.playing) pausePlayback(); else startPlayback(); return true;
      case "watch-step": pausePlayback(); seekToGlobalFrame(curGlobalFrame() + parseInt(el.dataset.delta || "0", 10), false); return true;
      case "watch-loop": W.loopMode = el.dataset.mode || "full"; V.render(); return true;
      case "watch-mark-in":
        W.rangeStartGlobal = curGlobalFrame();
        if (W.rangeEndGlobal !== null && W.rangeEndGlobal <= W.rangeStartGlobal) W.rangeEndGlobal = null;
        if (hasRange()) W.loopMode = "range";
        updateLiveUI(false);
        return true;
      case "watch-mark-out":
        W.rangeEndGlobal = curGlobalFrame();
        if (W.rangeStartGlobal === null) W.rangeStartGlobal = 0;
        if (W.rangeEndGlobal < W.rangeStartGlobal) { const t0 = W.rangeStartGlobal; W.rangeStartGlobal = W.rangeEndGlobal; W.rangeEndGlobal = t0; }
        if (hasRange()) W.loopMode = "range";
        V.render();
        return true;
      case "watch-clear-range": W.rangeStartGlobal = null; W.rangeEndGlobal = null; if (W.loopMode === "range") W.loopMode = "full"; V.render(); return true;
      case "watch-speed": {
        W.speed = parseFloat(el.dataset.speed || "1") || 1;
        const vid = document.getElementById("watch-video");
        if (vid) vid.playbackRate = W.speed;
        P.setStemPlaybackRate(W.speed);
        V.render();
        return true;
      }
      case "watch-toggle-voice-mute": {
        W.voiceMuted = !W.voiceMuted;
        const btn = document.getElementById("watch-voice-mute-btn");
        if (btn) {
          btn.textContent = W.voiceMuted ? t("v0.track.muted", "MUTE") : t("v0.track.on", "ON");
          btn.classList.toggle("is-muted", W.voiceMuted);
          btn.classList.toggle("is-on", !W.voiceMuted);
          const row = btn.closest(".watch-track-ctrl");
          if (row) row.classList.toggle("is-muted", W.voiceMuted);
        }
        P.applyTrackAudioSettings(W);
        if (W.playing && !P.hasSeparateStems(W)) P.ensureStemsLoaded(W, () => syncStems(true, true));
        P.drawWaveform(W, totalFrames(), curGlobalFrame(), hasRange());
        return true;
      }
      case "watch-toggle-music-mute": {
        W.musicMuted = !W.musicMuted;
        const btn = document.getElementById("watch-music-mute-btn");
        if (btn) {
          btn.textContent = W.musicMuted ? t("v0.track.muted", "MUTE") : t("v0.track.on", "ON");
          btn.classList.toggle("is-muted", W.musicMuted);
          btn.classList.toggle("is-on", !W.musicMuted);
          const row = btn.closest(".watch-track-ctrl");
          if (row) row.classList.toggle("is-muted", W.musicMuted);
        }
        P.applyTrackAudioSettings(W);
        if (W.playing && !P.hasSeparateStems(W)) P.ensureStemsLoaded(W, () => syncStems(true, true));
        P.drawWaveform(W, totalFrames(), curGlobalFrame(), hasRange());
        return true;
      }
      case "watch-copy-ref": {
        const ref = P.formatContextPill(buildRemarkContext()) + " (g" + curGlobalFrame() + ")";
        if (navigator.clipboard && navigator.clipboard.writeText) navigator.clipboard.writeText(ref).catch(() => {});
        toast("Copied: " + ref, "ok");
        return true;
      }
      case "watch-jump-go": runJumpInput(); return true;
      case "watch-jump-shot": {
        const idx = watchShots().findIndex((s) => s.id === el.dataset.shotId);
        if (idx >= 0) seekToShotAndFrame(idx, 0, true);
        return true;
      }
      case "watch-save-lico": {
        const raw = (W.licoDraft !== null ? W.licoDraft : W.licoSession).trim();
        const res = await apiPost("/api/remarks/lico-session", { session: raw }, { silent: true });
        if (res) {
          W.licoSession = res.lico_session || "";
          W.licoDraft = null;
          const st = (res.session_state || "").toLowerCase(), disc = st === "disconnected" || st === "stopped" || st === "closed" || st === "dead";
          const msg = !W.licoSession ? t("remarks.lico_session_cleared", "Lico session cleared")
            : res.verification === "unverified" ? tf("remarks.lico_session_saved_unverified", { session: W.licoSession, reason: res.verification_reason || "" }, "Lico session saved (unverified)")
            : disc ? tf("remarks.lico_session_saved_state", { session: W.licoSession, state: res.session_state }, "Lico session saved") : tf("remarks.lico_session_saved", { session: W.licoSession }, "Lico session saved");
          toast(msg, (res.verification === "unverified" || disc) ? "warn" : "ok");
          await refreshRemarksOnly();
        }
        return true;
      }
      case "watch-toggle-chars": W.showShotChars = !W.showShotChars; updateLiveUI(false); return true;
      case "watch-board-filter": W.boardFilter = el.dataset.filter || "all"; W.boardPage = 0; W.expandedRemarkId = null; { const sh = curShot(); const l = document.getElementById("watch-remarks-list"); if (l) l.innerHTML = P.renderRemarksListHtml(W, sh ? sh.id : "", fpsVal()); } return true;
      case "watch-board-page": W.boardPage = Math.max(0, parseInt(el.dataset.page || "0", 10) || 0); W.expandedRemarkId = null; { const sh = curShot(); const l = document.getElementById("watch-remarks-list"); if (l) l.innerHTML = P.renderRemarksListHtml(W, sh ? sh.id : "", fpsVal()); } return true;
      case "watch-board-toggle": { const rid = el.dataset.remarkId || ""; W.expandedRemarkId = (W.expandedRemarkId === rid) ? null : rid; const sh = curShot(); const l = document.getElementById("watch-remarks-list"); if (l) l.innerHTML = P.renderRemarksListHtml(W, sh ? sh.id : "", fpsVal()); return true; }
      case "watch-remark-about": W.remarkAbout = el.dataset.about || "video"; document.querySelectorAll(".rem-about-btn").forEach((b) => b.classList.toggle("active", b.dataset.about === W.remarkAbout)); return true;
      case "watch-toggle-shot-prior": { W.shotPriorOpen = !W.shotPriorOpen; const sh = curShot(); const l = document.getElementById("watch-remarks-list"); if (l) l.innerHTML = P.renderRemarksListHtml(W, sh ? sh.id : "", fpsVal()); return true; }
      case "watch-resolve-remark": { const res = await apiPost("/api/remarks/resolve", { id: el.dataset.remarkId }, { silent: true }); if (res && res.remark) { toast(tf("remarks.prior.resolved_toast", { id: res.remark.id }, "Resolved"), "ok"); await refreshRemarksOnly(); } return true; }
      case "watch-carry-remark": { const oldId = el.dataset.remarkId || ""; const res = await apiPost("/api/remarks/carry-forward", { id: oldId }, { silent: true }); if (res && res.remark) { W.boardFilter = "all"; W.boardPage = 0; W.expandedRemarkId = res.remark.id; toast(tf("remarks.prior.carried_toast", { old: oldId, new: res.remark.id }, "Carried forward"), "ok"); await refreshRemarksOnly(); } return true; }
      case "watch-retry-remark": { const rid = el.dataset.remarkId || ""; const res = await apiPost("/api/remarks/retry", { id: rid }, { silent: true }); if (res && res.ok) { toast(tf("remarks.lico_sending", { session: (res.remark && res.remark.lico_session) || W.licoSession || "Lico" }, "Retrying..."), "ok"); await refreshRemarksOnly(); } return true; }
      case "watch-send-remark": await submitRemark(); return true;
      case "watch-jump-remark": jumpToRemark(el.dataset.remarkId, false); return true;
      case "watch-fixed-again": jumpToRemark(el.dataset.remarkId, true); return true;
      default: return false;
    }
  }

  function handleWatchInput(act, el) {
    if (act === "watch-remark-input") W.remarkDraft = el.value;
    else if (act === "watch-lico-input") W.licoDraft = el.value;
    else if (act === "watch-jump") W.jumpDraft = el.value;
    else if (act === "watch-voice-vol") {
      W.voiceVol = Math.max(0, Math.min(150, parseInt(el.value, 10) || 0));
      const lbl = document.getElementById("watch-voice-vol-val");
      if (lbl) lbl.textContent = W.voiceVol + "%";
      P.applyTrackAudioSettings(W);
    } else if (act === "watch-music-vol") {
      W.musicVol = Math.max(0, Math.min(150, parseInt(el.value, 10) || 0));
      const lbl = document.getElementById("watch-music-vol-val");
      if (lbl) lbl.textContent = W.musicVol + "%";
      P.applyTrackAudioSettings(W);
    }
  }

  function handleWatchKeydown(ev) {
    if (S.activeTab !== "watch" || S.showStart || !S.data || !S.data.project_loaded) return false;
    if (ev.code === "Space") { ev.preventDefault(); if (W.playing) pausePlayback(); else startPlayback(); return true; }
    if (ev.key === "ArrowLeft") { const step = (ev.ctrlKey || ev.metaKey) ? Math.max(1, (W.watch && W.watch.fps) || 24) : 1; ev.preventDefault(); pausePlayback(); seekToGlobalFrame(curGlobalFrame() - step, false); return true; }
    if (ev.key === "ArrowRight") { const step = (ev.ctrlKey || ev.metaKey) ? Math.max(1, (W.watch && W.watch.fps) || 24) : 1; ev.preventDefault(); pausePlayback(); seekToGlobalFrame(curGlobalFrame() + step, false); return true; }
    return false;
  }

  V.renderWatchTab = renderWatchTab;
  V.afterRenderWatchTab = afterRenderWatchTab;
  V.handleWatchAction = handleWatchAction;
  V.handleWatchInput = handleWatchInput;
  V.handleWatchKeydown = handleWatchKeydown;
  V.invalidateWatchData = function () {
    W.watch = null;
    W.stems = null;
    W.stemsPromise = null;
    W.loadedMediaKey = "";
    W.ver = { projectMtimeMs: null, remarksMtimeMs: null, projectRev: null, remarksRev: null };
  };
  V.onTabLeaveWatch = function () { if (W.playing) pausePlayback(); };
  V.startVersionPoller = function () { if (W.pollTimer === null) W.pollTimer = setInterval(pollVersionTick, 1500); };
})();
"#####;
