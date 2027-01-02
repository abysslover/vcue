//! Core reactive store, API client, i18n/theme/undo/diagnostics, Studio Header,
//! Start Screen, and server-backed File/Folder Browser modal embedded in pure Rust.

pub const JS_CORE: &str = r#####"(function () {
  const S = {
    data: null,
    activeTab: "watch",
    showStart: false,
    selectedShotIdx: 0,
    selectedShotId: null,
    selectedLineId: null,
    exportPart: "",
    busy: false,
    pendingRender: false,
    pointerDown: false,
    pointerReleaseTimer: null,
    handlingClick: 0,
    blockingDrafts: { cam: {}, el: {}, newset: null, blender: null, addchar: null },
    modal: null,
    toasts: [],
    toastSeq: 0,
    repair: {
      shotId: null,
      defectStart: 24,
      defectEnd: 48,
      beforeAnchor: null,
      afterAnchor: null,
      keepAfter: true,
      instruction: "",
      keyframePath: "",
      selectedRepairId: null,
      selectedCandidateId: null,
      loopMode: null,
      loopStartSec: 0,
      loopEndSec: 0,
      loopArmed: false
    },
    blocking: {
      editPhase: "start",
      selectedCharIdx: 0,
      selectedCharId: null,
      selectedCharOcc: 0,
      selectedElId: null,
      showNewSet: false,
      show2dPanel: false,
      pxPerMeter: 38,
      panX: 0,
      panZ: -2.0
    }
  };

  function esc(v) { return String(v == null ? "" : v).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;"); }
  function t(key, fallback) { const map = S.data && S.data.lang && S.data.lang.strings; return (map && typeof map[key] === "string" && map[key].length > 0) ? map[key] : (fallback !== undefined ? fallback : key); }
  function tf(key, vars, fallback) {
    let str = t(key, fallback);
    if (vars) { for (const k of Object.keys(vars)) str = str.split("{" + k + "}").join(String(vars[k])); }
    return str;
  }
  function baseName(p) {
    if (!p) return "";
    const norm = String(p).replace(/\\/g, "/").replace(/\/+$/, "");
    const idx = norm.lastIndexOf("/");
    return idx >= 0 ? norm.slice(idx + 1) : norm;
  }
  function fmtTimecode(frames, fps) {
    const totalSec = Math.round((frames || 0) / Math.max(1, fps || 24));
    return String(Math.floor(totalSec / 60)).padStart(2, "0") + ":" + String(totalSec % 60).padStart(2, "0");
  }

  function fmtBytes(n) { return (!n || n < 1024) ? ((n || 0) + " B") : (n < 1048576 ? (n / 1024).toFixed(1) + " KB" : (n / 1048576).toFixed(1) + " MB"); }
  function mediaUrl(relPath, sha) {
    if (!relPath) return "";
    const encoded = String(relPath).replace(/^\/+/, "").split("/").map(encodeURIComponent).join("/");
    return "/api/media/" + encoded + (sha ? "?v=" + encodeURIComponent(String(sha).slice(0, 10)) : "");
  }
  function orderedShots() {
    if (!S.data || !S.data.project) return [];
    const proj = S.data.project;
    const byId = new Map((proj.shots || []).map((sh) => [sh.id, sh]));
    return ((proj.chapter && proj.chapter.shot_ids) || []).map((id) => byId.get(id)).filter(Boolean);
  }
  function tierLabel(tier) {
    const k = String(tier || "standard").toLowerCase();
    return k === "draft" ? t("plan.tier.draft", "Draft") : (k === "highlight" ? t("plan.tier.highlight", "Highlight") : t("plan.tier.standard", "Standard"));
  }
  function tierPillClass(tier) {
    const k = String(tier || "standard").toLowerCase();
    return k === "draft" ? "pill-draft" : (k === "highlight" ? "pill-highlight" : "pill-standard");
  }
  function toast(text, kind) {
    const id = ++S.toastSeq;
    S.toasts.push({ id, text: String(text || ""), kind: kind || "info" });
    renderToasts();
    setTimeout(() => { S.toasts = S.toasts.filter((x) => x.id !== id); renderToasts(); }, 4200);
  }
  function renderToasts() {
    const root = document.getElementById("toast-root");
    if (root) root.innerHTML = S.toasts.map((item) => '<div class="toast ' + esc(item.kind) + '">' + esc(item.text) + "</div>").join("");
  }
  function applyTheme(theme) {
    let light = theme === "light";
    if (theme === "system" && window.matchMedia) light = window.matchMedia("(prefers-color-scheme: light)").matches;
    document.body.className = light ? "theme-light" : "theme-dark";
  }

  function shotById(id) { return id ? orderedShots().find((s) => s.id === id) || null : null; }
  function shotIdFrom(x) { return typeof x === "string" ? x : ((x && x.dataset && x.dataset.shotId) || ""); }
  function lineIdFrom(x) { return typeof x === "string" ? x : ((x && x.dataset && x.dataset.lineId) || ""); }
  function sheetIdFrom(x) { return typeof x === "string" ? x : ((x && x.dataset && x.dataset.sheetId) || ""); }
  function selectShotByIdx(idx) { const sh = orderedShots(); const c = sh.length ? Math.max(0, Math.min(idx, sh.length - 1)) : 0; S.selectedShotIdx = c; S.selectedShotId = sh[c] ? sh[c].id : null; }
  function selectShotById(id) { const sh = orderedShots(); const i = id ? sh.findIndex((s) => s.id === id) : -1; if (i >= 0) { S.selectedShotIdx = i; S.selectedShotId = id; } else selectShotByIdx(S.selectedShotIdx); }
  function shotPayload(x, extra) { const id = shotIdFrom(x); return Object.assign(id ? { shot_id: id } : (typeof x === "number" ? { shot_idx: x } : {}), extra || {}); }
  function linePayload(x, extra) { const id = lineIdFrom(x); return Object.assign(id ? { line_id: id } : (typeof x === "number" ? { line_idx: x } : {}), extra || {}); }
  function sheetPayload(x, extra) { const id = sheetIdFrom(x); return Object.assign(id ? { sheet_id: id } : (typeof x === "number" ? { sheet_idx: x } : {}), extra || {}); }
  function isMediaPlayingInMain() {
    const main = document.getElementById("studio-main");
    if (!main) return false;
    for (const m of main.querySelectorAll("video, audio")) {
      if (!m.paused && !m.ended) return true;
    }
    return false;
  }
  function isRenderDeferred() {
    return Boolean(S.modal || S.pointerDown || S.handlingClick > 0 || isEditableTarget(document.activeElement) || isMediaPlayingInMain());
  }
  function flushPendingRender() { if (S.pendingRender && !S.busy && !isRenderDeferred()) { S.pendingRender = false; render(); } }

  function hydrateState(stateObj) {
    const prevShotId = S.selectedShotId || (orderedShots()[S.selectedShotIdx] && orderedShots()[S.selectedShotIdx].id) || null;
    const prevLineId = S.selectedLineId || null;
    S.data = stateObj;
    applyTheme(stateObj.theme || "dark");
    const shots = orderedShots();
    if (shots.length === 0) {
      S.selectedShotIdx = 0; S.selectedShotId = null;
    } else {
      const found = prevShotId ? shots.findIndex((s) => s.id === prevShotId) : -1;
      S.selectedShotIdx = found >= 0 ? found : Math.max(0, Math.min(S.selectedShotIdx, shots.length - 1));
      S.selectedShotId = shots[S.selectedShotIdx] ? shots[S.selectedShotIdx].id : null;
    }
    const lines = (stateObj.project && stateObj.project.lines) || [];
    if (prevLineId && !lines.some((l) => l.id === prevLineId)) S.selectedLineId = lines[0] ? lines[0].id : null;
    if (!stateObj.project_loaded && stateObj.missing_project) S.showStart = true;
  }

  async function apiGet(url) {
    const res = await fetch(url, { headers: { Accept: "application/json" } });
    const data = await res.json();
    if (!res.ok || data.ok === false) {
      throw new Error(data.error || ("HTTP " + res.status));
    }
    return data;
  }

  async function apiPost(url, payload, opts) {
    const silent = opts && opts.silent;
    S.busy = true;
    try {
      const res = await fetch(url, {
        method: "POST",
        headers: { "Content-Type": "application/json", Accept: "application/json" },
        body: JSON.stringify(payload || {})
      });
      const data = await res.json();
      if (!res.ok || data.ok === false) {
        const msg = data.error || ("HTTP " + res.status);
        toast(msg, "err");
        return null;
      }
      if (data.state) {
        hydrateState(data.state);
      }
      if (!silent && data.message) {
        toast(data.message, "ok");
      }
      render();
      return data;
    } catch (err) {
      toast(String(err), "err");
      return null;
    } finally {
      S.busy = false;
      if (S.pendingRender) flushPendingRender();
    }
  }

  async function refreshState() {
    try {
      const data = await apiGet("/api/state");
      hydrateState(data);
      render();
    } catch (err) {
      toast("Failed to load studio state: " + err.message, "err");
    }
  }

  function renderHeader() {
    const el = document.getElementById("studio-header");
    if (!el || !S.data) return;
    const d = S.data;
    const proj = d.project || {};
    const shots = orderedShots();
    const sheets = proj.sheets || [];
    const lines = proj.lines || [];
    const approvedCount = shots.filter((sh) => sh.approved_take_id && sh.selected_take_id === sh.approved_take_id).length;
    const readyCount = d.tier_summary ? d.tier_summary.ready_shots : 0;
    const title = d.project_loaded ? (proj.chapter && proj.chapter.title) || "Untitled Chapter" : t("header.projects", "Projects");
    const srcPlan = d.source_plan_path || "";
    const langs = (d.lang && d.lang.available) || [{ code: "en", label: "EN" }, { code: "ko", label: "한국어" }];
    const activeLang = (d.lang && d.lang.code) || "en";
    const themeLabel = d.theme === "light" ? t("header.theme_light", "Light") : t("header.theme_dark", "Dark");

    let langControl = "";
    if (langs.length > 2) {
      langControl = '<select class="btn btn-sm" style="width:auto" data-change="set-lang">' +
        langs.map((l) => '<option value="' + esc(l.code) + '"' + (l.code === activeLang ? " selected" : "") + ">" + esc(l.label) + "</option>").join("") +
        "</select>";
    } else {
      const nextCode = activeLang === "ko" ? "en" : "ko";
      const curLabel = (d.lang && d.lang.label) || activeLang.toUpperCase();
      langControl = '<button class="btn btn-sm" data-act="set-lang" data-code="' + esc(nextCode) + '" title="Switch Language">' + esc(curLabel) + "</button>";
    }

    const objects = proj.objects || [];
    const blockingActiveCount = shots.filter((sh) => sh.blocking && sh.blocking.mode && sh.blocking.mode !== "none").length;
    const tabs = [
      { id: "watch", label: t("header.tab.watch", "0. Watch"), count: String(shots.length) },
      { id: "plan", label: t("header.tab.plan", "1. Plan"), count: String(shots.length) },
      { id: "characters", label: t("header.tab.characters", "2. Characters"), count: String(sheets.length) },
      { id: "objects", label: t("header.tab.objects", "3. Objects"), count: String(objects.length) },
      { id: "blocking", label: t("header.tab.blocking", "4. Blocking"), count: blockingActiveCount + "/" + shots.length },
      { id: "audio", label: t("header.tab.web_audio", "5. Audio"), count: String(lines.length) },
      { id: "video", label: t("header.tab.web_video", "6. Video"), count: approvedCount + "/" + shots.length },
      { id: "export", label: t("header.tab.web_export", "7. Export"), count: readyCount + "/" + shots.length }
    ];

    el.innerHTML =
      '<div class="header-left">' +
        '<span class="brand-badge" data-act="toggle-start" title="VCUE Local Web Studio">VCUE</span>' +
        '<span class="project-title-pill" title="' + esc(title) + '">' + esc(title) + "</span>" +
        (d.is_demo ? '<span class="pill pill-demo">DEMO</span>' : "") +
        (srcPlan
          ? '<span class="source-md-group" title="' + esc(srcPlan) + '">' +
              '<span class="source-md-name" data-act="browse-plan" title="' + esc(srcPlan) + '">' + esc(baseName(srcPlan)) + "</span>" +
              '<button class="btn btn-xs btn-primary" data-act="reload-plan" title="' + esc(srcPlan) + '">Reload .md</button>' +
            "</span>"
          : "") +
      "</div>" +
      (d.project_loaded
        ? '<nav class="header-tabs" aria-label="Studio Tabs">' +
            tabs.map((tb) => {
              const isAct = !S.showStart && S.activeTab === tb.id;
              return '<button class="tab-btn' + (isAct ? " active" : "") + '" data-act="tab" data-tab="' + tb.id + '">' +
                esc(tb.label) + '<span class="tab-count">' + esc(tb.count) + "</span></button>";
            }).join("") +
          "</nav>"
        : "") +
      '<div class="header-right">' +
        '<button class="btn btn-sm" data-act="toggle-start">' + esc(t("header.projects", "Projects")) + "</button>" +
        langControl +
        '<button class="btn btn-sm" data-act="toggle-theme" title="Toggle Theme">' + esc(themeLabel) + "</button>" +
        '<button class="btn btn-sm" data-act="undo" ' + (!d.undo_count ? "disabled" : "") + ' title="' + esc(t("header.undo", "Undo")) + ' (Ctrl+Z)">' + esc(t("header.undo", "Undo")) + " (" + (d.undo_count || 0) + ")</button>" +
        '<button class="btn btn-sm" data-act="redo" ' + (!d.redo_count ? "disabled" : "") + ' title="' + esc(t("header.redo", "Redo")) + ' (Ctrl+Shift+Z)">' + esc(t("header.redo", "Redo")) + " (" + (d.redo_count || 0) + ")</button>" +
        '<button class="btn btn-sm" data-act="open-diag">' + esc(t("header.diag_short", "Diag")) + "</button>" +
      "</div>";
  }

  function renderBanner() {
    const el = document.getElementById("warning-banner");
    if (!el || !S.data) return;
    const errs = S.data.load_errors || [];
    if (errs.length === 0) {
      el.classList.add("hidden");
      el.innerHTML = "";
      return;
    }
    el.classList.remove("hidden");
    el.innerHTML =
      "<div><strong>" + esc(tf("header.load_warning", { count: errs.length, details: errs.slice(0, 2).join(" | ") })) + "</strong>" +
      ' <span class="section-sub">' + esc(t("header.load_warning_hint", "")) + "</span></div>" +
      '<button class="btn btn-xs" data-act="open-diag">' + esc(t("header.diag_short", "Diag")) + "</button>";
  }

  function renderFooter() {
    const el = document.getElementById("studio-footer");
    if (!el || !S.data) return;
    const d = S.data;
    const memClass = d.mem_level === "red" ? "pill-danger" : (d.mem_level === "orange" ? "pill-warn" : "pill-ok");
    el.innerHTML =
      '<div class="footer-left">' +
        '<span class="footer-status">' + esc(d.status_message || t("status.ready", "Ready")) + "</span>" +
      "</div>" +
      '<div class="footer-right">' +
        '<span class="mono" title="' + esc(d.workspace_dir || "") + '">' + esc(baseName(d.workspace_dir || "")) + "</span>" +
        '<span class="pill ' + memClass + '">RSS ' + esc(d.rss_mib) + " MiB</span>" +
        '<span class="pill">GPU Locked</span>' +
      "</div>";
  }

  function renderStartScreen() {
    const d = S.data;
    const prefs = d.prefs || {};
    const recentPlans = prefs.recent_plans || [];
    const recentProjects = prefs.recent_projects || [];

    const recentList = (items, act, btnLabel, emptyMsg) =>
      items.length === 0
        ? '<div class="section-sub">' + esc(emptyMsg) + "</div>"
        : '<div style="display:flex;flex-direction:column;gap:7px">' +
            items.map((p) =>
              '<div class="recent-item" data-act="' + act + '" data-path="' + esc(p) + '" title="' + esc(p) + '">' +
                '<div class="recent-meta"><div class="recent-name">' + esc(baseName(p)) + '</div><div class="recent-path">' + esc(p) + "</div></div>" +
                '<span class="btn btn-xs' + (act === "quick-import-plan" ? " btn-primary" : "") + '">' + esc(btnLabel) + "</span>" +
              "</div>"
            ).join("") +
          "</div>";

    const card = (act, pillCls, pillTxt, titleKey, titleFb, descKey) =>
      '<button class="action-card" data-act="' + act + '">' +
        '<span class="pill ' + pillCls + '" style="align-self:flex-start">' + pillTxt + "</span>" +
        '<span class="action-card-title">' + esc(t(titleKey, titleFb)) + "</span>" +
        '<span class="action-card-desc">' + esc(t(descKey, "")) + "</span>" +
      "</button>";

    return '<div class="start-wrap">' +
      '<section class="start-hero">' +
        '<div><h1>' + esc(t("welcome.hero_title", "VCUE - Visual Chapter Studio")) + "</h1>" +
          "<p>" + esc(t("welcome.subtitle", "Plan, Iterate Video, Align Voice & BGM, and Frame-Anchored Repair")) + "</p>" +
          '<div class="row" style="margin-top:10px"><span class="pill mono">' + esc(tf("welcome.workspace_dir", { path: d.workspace_dir || "" })) + "</span>" +
            (prefs.last_plan_dir ? '<span class="pill mono" title="' + esc(prefs.last_plan_dir) + '">Last .md Dir: ' + esc(baseName(prefs.last_plan_dir)) + "</span>" : "") +
          "</div></div>" +
        '<div class="row">' +
          (d.project_loaded ? '<button class="btn btn-primary" data-act="close-start">Back to Studio -></button>' : "") +
          '<button class="btn" data-act="open-demo">' + esc(t("welcome.open_demo", "Open Demo Preview")) + "</button>" +
        "</div></section>" +
      '<section class="action-grid">' +
        card("browse-plan", "pill-standard", ".MD PLAN", "welcome.card.import_plan", "Import Plan (.md)", "welcome.card.import_plan_desc") +
        card("open-new-project", "pill-ok", "NEW", "welcome.card.new_project", "New Blank Project", "welcome.card.new_project_desc") +
        card("browse-project", "pill-draft", "FOLDER", "welcome.card.open_folder", "Open Project Folder", "welcome.card.open_folder_desc") +
        card("browse-episode", "pill-highlight", "EPISODE", "welcome.card.import_episode", "Import Episode Folder", "welcome.card.import_episode_desc") +
      "</section>" +
      '<section class="recent-grid">' +
        '<div class="card"><div class="section-head"><h2 class="section-title">Recent Plans (.md)</h2><span class="pill">' + recentPlans.length + "</span></div>" +
          recentList(recentPlans, "quick-import-plan", "Import", "No remembered Markdown plans yet. Import a .md plan to pin it here.") + "</div>" +
        '<div class="card"><div class="section-head"><h2 class="section-title">' + esc(t("welcome.recent_projects", "Recent Projects")) + '</h2><span class="pill">' + recentProjects.length + "</span></div>" +
          recentList(recentProjects, "quick-open-project", "Open", t("welcome.no_recent", "No recent projects yet.")) + "</div>" +
      "</section>" +
      '<section class="card-subtle row-between">' +
        '<div><strong>' + esc(t("welcome.open_demo", "Open Demo Preview")) + '</strong> <span class="section-sub">' + esc(t("welcome.open_demo_hint", "")) + "</span></div>" +
        '<button class="btn btn-sm" data-act="open-demo">' + esc(t("welcome.open_demo", "Open Demo Preview")) + "</button>" +
      "</section></div>";
  }

  async function openPicker(opts) {
    const kind = opts.kind || "plan";
    const isFolder = opts.mode === "folder" || kind === "project" || kind === "episode";
    S.modal = {
      type: "picker",
      kind: kind,
      mode: isFolder ? "folder" : "file",
      title: opts.title || t("picker.title.file", "Select File"),
      currentDir: opts.initialDir || "",
      parentDir: null,
      homeDir: "",
      workspaceDir: "",
      rememberedDir: null,
      dirs: [],
      files: [],
      filter: "",
      loading: true,
      onSelect: opts.onSelect
    };
    renderModal();
    await loadPickerDir(opts.initialDir || "");
  }

  async function loadPickerDir(dir) {
    if (!S.modal || S.modal.type !== "picker") return;
    S.modal.loading = true;
    renderModal();
    try {
      const q = "kind=" + encodeURIComponent(S.modal.kind) + (dir ? "&dir=" + encodeURIComponent(dir) : "");
      const res = await apiGet("/api/fs/list?" + q);
      if (!S.modal || S.modal.type !== "picker") return;
      S.modal.currentDir = res.current_dir || "";
      S.modal.parentDir = res.parent_dir || null;
      S.modal.homeDir = res.home_dir || "";
      S.modal.workspaceDir = res.workspace_dir || "";
      S.modal.rememberedDir = res.remembered_dir || S.modal.rememberedDir;
      S.modal.dirs = res.dirs || [];
      S.modal.files = res.files || [];
      S.modal.loading = false;
      renderModal();
    } catch (err) {
      if (S.modal && S.modal.type === "picker") S.modal.loading = false;
      toast(err.message, "err");
      renderModal();
    }
  }

  function renderBreadcrumbs(dirStr) {
    if (!dirStr) return "";
    const parts = dirStr.split("/").filter(Boolean);
    let html = '<button class="crumb-btn" data-act="picker-go" data-path="/">/</button>';
    let acc = "";
    for (const part of parts) {
      acc += "/" + part;
      html += '<span class="section-sub">/</span><button class="crumb-btn" data-act="picker-go" data-path="' + esc(acc) + '">' + esc(part) + "</button>";
    }
    return html;
  }

  function renderPickerModal() {
    const m = S.modal;
    const q = (m.filter || "").trim().toLowerCase();
    const dirs = (m.dirs || []).filter((d) => !q || d.name.toLowerCase().includes(q));
    const files = (m.files || []).filter((f) => !q || f.name.toLowerCase().includes(q));

    return '<div class="modal-panel">' +
      '<div class="modal-head">' +
        '<div><strong>' + esc(m.title) + '</strong> <span class="pill mono">' + esc(m.kind) + "</span></div>" +
        '<button class="btn btn-xs" data-act="close-modal">X</button>' +
      "</div>" +
      '<div class="modal-body">' +
        '<div class="breadcrumbs">' + renderBreadcrumbs(m.currentDir) + "</div>" +
        '<div class="row">' +
          (m.parentDir ? '<button class="btn btn-sm" data-act="picker-go" data-path="' + esc(m.parentDir) + '">' + esc(t("picker.up", "Up (..)")) + "</button>" : "") +
          (m.rememberedDir ? '<button class="btn btn-sm" data-act="picker-go" data-path="' + esc(m.rememberedDir) + '" title="' + esc(m.rememberedDir) + '">Last Folder</button>' : "") +
          (m.homeDir ? '<button class="btn btn-sm" data-act="picker-go" data-path="' + esc(m.homeDir) + '">' + esc(t("picker.home", "Home")) + "</button>" : "") +
          (m.workspaceDir ? '<button class="btn btn-sm" data-act="picker-go" data-path="' + esc(m.workspaceDir) + '">' + esc(t("picker.workspace", "Workspace")) + "</button>" : "") +
        "</div>" +
        '<div class="row" style="flex-wrap:nowrap">' +
          '<input id="picker-path-input" type="text" value="' + esc(m.currentDir) + '" placeholder="/path/to/folder" />' +
          '<button class="btn btn-sm" data-act="picker-go-input">Go</button>' +
        "</div>" +
        '<input id="picker-filter-input" type="text" value="' + esc(m.filter) + '" placeholder="Filter files & folders..." data-input="picker-filter" />' +
        '<div class="fs-list">' +
          (m.loading
            ? '<div style="padding:18px;text-align:center" class="section-sub">Loading directory...</div>'
            : (dirs.length === 0 && files.length === 0
                ? '<div style="padding:18px;text-align:center" class="section-sub">' + esc(t("picker.empty_dir", "No matching files or folders.")) + "</div>"
                : dirs.map((d) =>
                    '<div class="fs-row" data-act="picker-go" data-path="' + esc(d.path) + '">' +
                      '<div class="fs-row-left">' +
                        '<span class="pill ' + (d.has_project ? "pill-ok" : "pill-draft") + '">' + (d.has_project ? "[VCUE]" : "[DIR]") + "</span>" +
                        '<span class="fs-name">' + esc(d.name) + "</span>" +
                      "</div>" +
                      (m.mode === "folder" && d.has_project
                        ? '<button class="btn btn-xs btn-primary" data-act="picker-choose" data-path="' + esc(d.path) + '">Open</button>'
                        : '<span class="section-sub">-></span>') +
                    "</div>"
                  ).join("") +
                  files.map((f) =>
                    '<div class="fs-row" data-act="picker-choose" data-path="' + esc(f.path) + '">' +
                      '<div class="fs-row-left">' +
                        '<span class="pill pill-standard">FILE</span>' +
                        '<span class="fs-name">' + esc(f.name) + "</span>" +
                      "</div>" +
                      '<span class="mono section-sub">' + esc(fmtBytes(f.size_bytes)) + "</span>" +
                    "</div>"
                  ).join(""))) +
        "</div>" +
      "</div>" +
      '<div class="modal-foot">' +
        '<button class="btn btn-sm" data-act="picker-native">' + esc(t("picker.system_dialog", "System Dialog")) + "</button>" +
        '<div class="row">' +
          (m.mode === "folder"
            ? '<button class="btn btn-primary" data-act="picker-choose" data-path="' + esc(m.currentDir) + '">' + esc(t("picker.select_folder", "Select This Folder")) + "</button>"
            : "") +
          '<button class="btn" data-act="close-modal">' + esc(t("picker.cancel", "Cancel")) + "</button>" +
        "</div>" +
      "</div>" +
    "</div>";
  }

  function renderNewProjectModal() {
    const m = S.modal;
    return '<div class="modal-panel" style="width:min(500px,94vw)">' +
      '<div class="modal-head"><strong>' + esc(t("welcome.card.new_project", "New Blank Project")) + '</strong><button class="btn btn-xs" data-act="close-modal">X</button></div>' +
      '<div class="modal-body">' +
        '<div><label class="field-label">Chapter Title</label><input id="new-proj-title" type="text" value="' + esc(m.title || "Untitled Chapter") + '" /></div>' +
        '<div><label class="field-label">Parent Folder</label><input id="new-proj-dir" type="text" value="' + esc(m.parentDir || (S.data && S.data.workspace_dir) || "") + '" /></div>' +
      "</div>" +
      '<div class="modal-foot">' +
        '<span></span>' +
        '<div class="row">' +
          '<button class="btn" data-act="close-modal">' + esc(t("picker.cancel", "Cancel")) + "</button>" +
          '<button class="btn btn-primary" data-act="submit-new-project">Create Project</button>' +
        "</div>" +
      "</div>" +
    "</div>";
  }

  function renderDiagModal() {
    const d = S.data || {};
    const jobs = d.jobs || [];
    const cluster = d.cluster || {};
    const nodes = cluster.nodes || [];
    const errs = d.load_errors || [];
    const memClass = d.mem_level === "red" ? "pill-danger" : (d.mem_level === "orange" ? "pill-warn" : "pill-ok");

    return '<div class="modal-panel">' +
      '<div class="modal-head"><strong>' + esc(t("diag.title", "Diagnostics & Cluster Queue")) + '</strong><button class="btn btn-xs" data-act="close-modal">X</button></div>' +
      '<div class="modal-body">' +
        '<div class="card-subtle row-between">' +
          '<div><strong>' + esc(t("diag.memory", "Memory Guard (<= 100 MiB)")) + "</strong><div class=\"section-sub\">Workspace: " + esc(d.workspace_dir || "") + "</div></div>" +
          '<span class="pill ' + memClass + '">' + esc(d.rss_mib) + " MiB (" + esc(d.mem_level) + ")</span>" +
        "</div>" +
        '<div class="card-subtle row-between">' +
          '<div><strong>' + esc(t("diag.model_registry", "Model Plugin Registry")) + "</strong><div class=\"section-sub\">Profiles: " + esc((d.model_catalog_summary && d.model_catalog_summary.profile_count) || 0) + "</div></div>" +
          '<span class="pill pill-warn">' + esc(t("diag.gpu_locked", "GPU Locked (allow_live_gpu=false)")) + "</span>" +
        "</div>" +
        '<div class="card-subtle">' +
          "<strong>" + esc(t("diag.gpu_slots", "GPU Slots")) + "</strong>" +
          (nodes.length === 0
            ? '<div class="section-sub">' + esc(t("diag.no_cluster", "No vcue_cluster.json")) + "</div>"
            : nodes.map((n) => '<div class="mono" style="margin-top:4px">' + esc(n.id) + " (" + esc(n.host) + ") GPUs: " + (n.gpus ? n.gpus.length : 0) + "</div>").join("")) +
        "</div>" +
        '<div class="card-subtle">' +
          "<strong>" + esc(tf("diag.jobs", { count: jobs.length })) + "</strong>" +
          (jobs.length === 0
            ? '<div class="section-sub">' + esc(t("diag.jobs_empty", "No background jobs queued.")) + "</div>"
            : jobs.map((j) => '<div class="mono" style="margin-top:4px">' + esc(j.id) + " [" + esc(j.state) + "] " + esc(j.kind) + " -> " + esc(j.node_id) + ":gpu" + esc(j.gpu_index) + "</div>").join("")) +
        "</div>" +
        (errs.length > 0
          ? '<div class="seam-fail-box"><strong>Load / File Warnings (' + errs.length + ")</strong>" +
              errs.map((e) => '<div class="mono">' + esc(e) + "</div>").join("") +
            "</div>"
          : "") +
      "</div>" +
      '<div class="modal-foot"><span></span><button class="btn" data-act="close-modal">' + esc(t("diag.close", "Close")) + "</button></div>" +
    "</div>";
  }

  function renderModal() {
    const root = document.getElementById("modal-root");
    if (!root) return;
    if (!S.modal) {
      root.classList.add("hidden");
      root.innerHTML = "";
      return;
    }
    root.classList.remove("hidden");
    if (S.modal.type === "picker") root.innerHTML = renderPickerModal();
    else if (S.modal.type === "diag") root.innerHTML = renderDiagModal();
    else if (S.modal.type === "newProject") root.innerHTML = renderNewProjectModal();
    else if (S.modal.type === "lightbox") {
      root.innerHTML = window.VCUE.renderLightboxModal
        ? window.VCUE.renderLightboxModal({ src: S.modal.src || S.modal.url || "", title: S.modal.title || "Preview", sub: S.modal.sub || "" })
        : '<div class="modal-panel"><div class="modal-body"><img class="vcue-lightbox-img" src="' + esc(S.modal.src || S.modal.url || "") + '" /></div></div>';
    }
  }

  function render() {
    if (!S.data) return;
    S.pendingRender = false;
    renderHeader();
    renderBanner();
    renderFooter();
    const main = document.getElementById("studio-main");
    if (!main) return;
    if ((S.showStart || !S.data.project_loaded || S.activeTab !== "watch") && window.VCUE.onTabLeaveWatch) window.VCUE.onTabLeaveWatch();
    if (S.showStart || !S.data.project_loaded) {
      main.innerHTML = renderStartScreen();
    } else if (S.activeTab === "watch") {
      main.innerHTML = window.VCUE.renderWatchTab();
      if (window.VCUE.afterRenderWatchTab) window.VCUE.afterRenderWatchTab();
      if (S.pendingFocusRemark) { const r = document.getElementById("watch-remark-input"); if (r) { S.pendingFocusRemark = false; r.focus(); } }
    } else if (S.activeTab === "plan") {
      main.innerHTML = window.VCUE.renderPlanTab();
    } else if (S.activeTab === "characters") {
      main.innerHTML = window.VCUE.renderCharactersTab();
    } else if (S.activeTab === "objects") {
      main.innerHTML = window.VCUE.renderObjectsTab
        ? window.VCUE.renderObjectsTab()
        : '<div class="card"><div class="section-head"><h2 class="section-title">' + esc(tf("objects.count", { count: ((S.data.project && S.data.project.objects) || []).length }, "Canonical Objects")) + '</h2></div><div class="section-sub">' + esc(t("objects.empty", "No canonical objects yet.")) + "</div></div>";
    } else if (S.activeTab === "blocking") {
      main.innerHTML = window.VCUE.renderBlockingTab();
      if (window.VCUE.afterRenderBlockingTab) window.VCUE.afterRenderBlockingTab();
    } else if (S.activeTab === "audio") {
      main.innerHTML = window.VCUE.renderAudioTab();
    } else if (S.activeTab === "video") {
      main.innerHTML = window.VCUE.renderVideoTab();
      window.VCUE.afterRenderVideoTab();
    } else if (S.activeTab === "export") {
      main.innerHTML = window.VCUE.renderExportTab();
    }
    renderModal();
  }

  async function handleCoreAction(act, el) {
    const enterStudio = (res) => { if (res) { S.showStart = false; S.activeTab = "watch"; S.blockingDrafts = { cam: {}, el: {}, newset: null, blender: null, addchar: null }; if (window.VCUE.invalidateWatchData) window.VCUE.invalidateWatchData(); render(); } };
    switch (act) {
      case "tab": S.activeTab = el.dataset.tab || "watch"; S.showStart = false; if (S.activeTab === "watch" && window.VCUE.invalidateWatchData) window.VCUE.invalidateWatchData(); render(); return true;
      case "toggle-start": S.showStart = !S.showStart; render(); return true;
      case "close-start": S.showStart = false; render(); return true;
      case "set-lang": await apiPost("/api/lang", { code: el.dataset.code || "en" }); return true;
      case "toggle-theme": await apiPost("/api/theme", { theme: S.data && S.data.theme === "light" ? "dark" : "light" }); return true;
      case "undo": await apiPost("/api/undo", {}); return true;
      case "redo": await apiPost("/api/redo", {}); return true;
      case "open-diag": S.modal = { type: "diag" }; renderModal(); return true;
      case "close-modal": S.modal = null; renderModal(); flushPendingRender(); return true;
      case "open-lightbox":
        S.modal = { type: "lightbox", src: el.dataset.src || "", title: el.dataset.title || "", sub: el.dataset.sub || "" };
        renderModal();
        return true;
      case "open-demo": enterStudio(await apiPost("/api/project/demo", {})); return true;
      case "reload-plan": await apiPost("/api/project/reload-plan", {}); return true;
      case "browse-plan":
        await openPicker({ kind: "plan", mode: "file", title: t("picker.title.plan", "Import Markdown Plan (.md)"),
          onSelect: async (p) => enterStudio(await apiPost("/api/project/import-plan", { plan_path: p })) });
        return true;
      case "browse-project":
        await openPicker({ kind: "project", mode: "folder", title: t("picker.title.project_folder", "Open Project Folder"),
          onSelect: async (p) => { const r = await apiPost("/api/project/open", { dir: p }); if (r && r.state && r.state.project_loaded) enterStudio(r); } });
        return true;
      case "browse-episode":
        await openPicker({ kind: "episode", mode: "folder", title: t("picker.title.episode_folder", "Import Episode Folder"),
          onSelect: async (p) => enterStudio(await apiPost("/api/project/import-episode", { source_dir: p })) });
        return true;
      case "open-new-project":
        S.modal = { type: "newProject", title: "Untitled Chapter", parentDir: (S.data && S.data.workspace_dir) || "" };
        renderModal();
        return true;
      case "submit-new-project": {
        const titleEl = document.getElementById("new-proj-title");
        const dirEl = document.getElementById("new-proj-dir");
        S.modal = null;
        enterStudio(await apiPost("/api/project/new", {
          title: (titleEl && titleEl.value.trim()) || "Untitled Chapter",
          parent_dir: (dirEl && dirEl.value.trim()) || undefined
        }));
        return true;
      }
      case "quick-import-plan": enterStudio(await apiPost("/api/project/import-plan", { plan_path: el.dataset.path })); return true;
      case "quick-open-project": {
        const r = await apiPost("/api/project/open", { dir: el.dataset.path });
        if (r && r.state && r.state.project_loaded) enterStudio(r);
        return true;
      }
      case "picker-go": await loadPickerDir(el.dataset.path || ""); return true;
      case "picker-go-input": {
        const inp = document.getElementById("picker-path-input");
        if (inp) await loadPickerDir(inp.value.trim());
        return true;
      }
      case "picker-choose": {
        const chosen = el.dataset.path || "";
        const cb = S.modal && S.modal.onSelect;
        S.modal = null;
        renderModal();
        if (cb && chosen) await cb(chosen);
        return true;
      }
      case "picker-native": {
        if (!S.modal || S.modal.type !== "picker") return true;
        const cb = S.modal.onSelect;
        const res = await apiPost("/api/fs/native-dialog", { kind: S.modal.kind, initial_dir: S.modal.currentDir }, { silent: true });
        if (res && res.path) { S.modal = null; renderModal(); if (cb) await cb(res.path); }
        return true;
      }
      default: return false;
    }
  }

  function isEditableTarget(target) {
    if (!target) return false;
    if (target.isContentEditable) return true;
    const tag = (target.tagName || "").toUpperCase();
    if (tag === "TEXTAREA" || tag === "SELECT") return true;
    if (tag === "INPUT") {
      const tp = (target.type || "text").toLowerCase();
      return !["range", "button", "checkbox", "radio", "submit", "reset", "color"].includes(tp);
    }
    return false;
  }

  function bindGlobalEvents() {
    const onPtrDown = () => {
      S.pointerDown = true;
      if (S.pointerReleaseTimer) { clearTimeout(S.pointerReleaseTimer); S.pointerReleaseTimer = null; }
    };
    const onPtrUp = () => {
      if (!S.pointerDown) return;
      if (S.pointerReleaseTimer) clearTimeout(S.pointerReleaseTimer);
      S.pointerReleaseTimer = setTimeout(() => { S.pointerReleaseTimer = null; S.pointerDown = false; flushPendingRender(); }, 40);
    };
    document.addEventListener("pointerdown", onPtrDown, true);
    document.addEventListener("mousedown", onPtrDown, true);
    document.addEventListener("pointerup", onPtrUp, true);
    document.addEventListener("mouseup", onPtrUp, true);
    document.addEventListener("pointercancel", onPtrUp, true);
    window.addEventListener("blur", () => { if (S.pointerDown) { S.pointerDown = false; flushPendingRender(); } });
    document.addEventListener("pause", () => { if (S.pendingRender) flushPendingRender(); }, true);
    document.addEventListener("ended", () => { if (S.pendingRender) flushPendingRender(); }, true);

    document.addEventListener("click", async (ev) => {
      const modalBg = ev.target && ev.target.id === "modal-root";
      if (modalBg) { S.modal = null; renderModal(); flushPendingRender(); return; }
      const btn = ev.target && ev.target.closest ? ev.target.closest("[data-act]") : null;
      if (!btn) return;
      ev.stopPropagation();
      const act = btn.dataset.act;
      S.handlingClick++;
      try {
        if (await handleCoreAction(act, btn)) return;
        if (window.VCUE.handleWatchAction && await window.VCUE.handleWatchAction(act, btn)) return;
        if (window.VCUE.handlePlanCharsAction && await window.VCUE.handlePlanCharsAction(act, btn)) return;
        if (window.VCUE.handleObjectsAction && await window.VCUE.handleObjectsAction(act, btn)) return;
        if (window.VCUE.handleBlockingAction && await window.VCUE.handleBlockingAction(act, btn)) return;
        if (window.VCUE.handleFirstFrameAction && await window.VCUE.handleFirstFrameAction(act, btn)) return;
        if (window.VCUE.handleBgmCandidateAction && await window.VCUE.handleBgmCandidateAction(act, btn)) return;
        if (window.VCUE.handleAudioVideoAction && await window.VCUE.handleAudioVideoAction(act, btn)) return;
      } finally {
        S.handlingClick = Math.max(0, S.handlingClick - 1);
        flushPendingRender();
      }
    });

    document.addEventListener("change", async (ev) => {
      const el = ev.target && ev.target.closest ? ev.target.closest("[data-change]") : null;
      if (!el) return;
      const act = el.dataset.change;
    if (act === "set-lang") { await apiPost("/api/lang", { code: el.value }); return; }
      if (window.VCUE.handlePlanCharsChange && await window.VCUE.handlePlanCharsChange(act, el)) return;
      if (window.VCUE.handleObjectsChange && await window.VCUE.handleObjectsChange(act, el)) return;
      if (window.VCUE.handleBlockingChange && await window.VCUE.handleBlockingChange(act, el)) return;
      if (window.VCUE.handleAudioVideoChange && await window.VCUE.handleAudioVideoChange(act, el)) return;
    });
    document.addEventListener("blur", async (ev) => {
      const el = ev.target && ev.target.closest ? ev.target.closest("[data-blur]") : null;
      if (!el) return;
      const act = el.dataset.blur;
      if (window.VCUE.handlePlanCharsBlur && await window.VCUE.handlePlanCharsBlur(act, el)) return;
      if (window.VCUE.handleObjectsBlur && await window.VCUE.handleObjectsBlur(act, el)) return;
      if (window.VCUE.handleBlockingBlur && await window.VCUE.handleBlockingBlur(act, el)) return;
      if (window.VCUE.handleAudioVideoBlur && await window.VCUE.handleAudioVideoBlur(act, el)) return;
    }, true);

    document.addEventListener("focusout", () => { if (S.pendingRender) setTimeout(flushPendingRender, 150); });

    document.addEventListener("input", (ev) => {
      const el = ev.target && ev.target.closest ? ev.target.closest("[data-input]") : null;
      if (!el) return;
      const act = el.dataset.input;
      if (act === "picker-filter" && S.modal && S.modal.type === "picker") {
        S.modal.filter = el.value;
        const pos = el.selectionStart;
        renderModal();
        const nextInp = document.getElementById("picker-filter-input");
        if (nextInp) { nextInp.focus(); if (pos != null) nextInp.setSelectionRange(pos, pos); }
        return;
      }
      if (window.VCUE.handleWatchInput) window.VCUE.handleWatchInput(act, el);
      if (window.VCUE.handleBlockingInput) window.VCUE.handleBlockingInput(act, el);
      if (window.VCUE.handleAudioVideoInput) window.VCUE.handleAudioVideoInput(act, el);
    });

    document.addEventListener("keydown", async (ev) => {
      if (ev.key === "Escape" && S.modal) { S.modal = null; renderModal(); flushPendingRender(); return; }
      if (ev.key === "Tab" && !ev.ctrlKey && !ev.metaKey && !ev.altKey && !S.modal && S.data && S.data.project_loaded && !S.showStart) {
        ev.preventDefault();
        const curRem = document.getElementById("watch-remark-input");
        if (curRem) { curRem.focus(); return; }
        S.pendingFocusRemark = true;
        S.activeTab = "watch";
        if (window.VCUE.invalidateWatchData) window.VCUE.invalidateWatchData();
        render();
        return;
      }
      if ((ev.ctrlKey || ev.metaKey) && !isEditableTarget(ev.target)) {
        const k = ev.key.toLowerCase();
        if (k === "z" && !ev.shiftKey) { ev.preventDefault(); await apiPost("/api/undo", {}); return; }
        if ((k === "z" && ev.shiftKey) || k === "y") { ev.preventDefault(); await apiPost("/api/redo", {}); return; }
      }
      if (isEditableTarget(ev.target) || S.modal) return;
      if (window.VCUE.handleWatchKeydown && window.VCUE.handleWatchKeydown(ev)) return;
      if (ev.key === "d" || ev.key === "D") { S.modal = { type: "diag" }; renderModal(); return; }
      if (S.data && S.data.project_loaded && !S.showStart && ["0", "1", "2", "3", "4", "5", "6", "7"].includes(ev.key)) {
        const map = { "0": "watch", "1": "plan", "2": "characters", "3": "objects", "4": "blocking", "5": "audio", "6": "video", "7": "export" };
        S.activeTab = map[ev.key];
        if (S.activeTab === "watch" && window.VCUE.invalidateWatchData) window.VCUE.invalidateWatchData();
        render();
      }
    });
  }

  window.VCUE = {
    S, esc, t, tf, baseName, fmtTimecode, mediaUrl, orderedShots,
    shotById, shotIdFrom, lineIdFrom, sheetIdFrom, selectShotByIdx, selectShotById,
    shotPayload, linePayload, sheetPayload, isRenderDeferred, flushPendingRender,
    tierLabel, tierPillClass, toast, apiGet, apiPost, openPicker,
    hydrateState, renderHeader, render,
    boot: function () { bindGlobalEvents(); refreshState(); if (window.VCUE.startVersionPoller) window.VCUE.startVersionPoller(); }
  };
})();
"#####;
