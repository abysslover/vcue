//! Lico-grade modern studio dark & light CSS embedded as a pure-Rust raw string literal.

pub const STUDIO_CSS: &str = r#####":root {
  --bg: #0d1117;
  --surface: #161b22;
  --surface-2: #1c2330;
  --surface-3: #242d3d;
  --border: #2a3444;
  --border-strong: #3b485e;
  --text: #eef3f9;
  --text-2: #a9b6c9;
  --muted: #7b899f;
  --accent: #3b82f6;
  --accent-hover: #2563eb;
  --accent-soft: rgba(59, 130, 246, 0.16);
  --ok: #22c55e;
  --ok-soft: rgba(34, 197, 94, 0.16);
  --warn: #f59e0b;
  --warn-soft: rgba(245, 158, 11, 0.16);
  --danger: #ef4444;
  --danger-soft: rgba(239, 68, 68, 0.16);
  --purple: #a855f7;
  --purple-soft: rgba(168, 85, 247, 0.18);
  --shadow: 0 8px 24px rgba(0, 0, 0, 0.32);
  --radius: 10px;
  --radius-sm: 7px;
  --font-sans: "Pretendard", "Noto Sans KR", "Apple SD Gothic Neo", "Malgun Gothic", -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
  --font-mono: "JetBrains Mono", "Fira Code", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
}

body.theme-light {
  --bg: #f6f7fa;
  --surface: #ffffff;
  --surface-2: #f1f4f9;
  --surface-3: #e5ebf3;
  --border: #d7dfe9;
  --border-strong: #b8c4d6;
  --text: #111827;
  --text-2: #374151;
  --muted: #64748b;
  --accent: #2563eb;
  --accent-hover: #1d4ed8;
  --accent-soft: rgba(37, 99, 235, 0.12);
  --ok: #16a34a;
  --ok-soft: rgba(22, 163, 74, 0.12);
  --warn: #d97706;
  --warn-soft: rgba(217, 119, 6, 0.14);
  --danger: #dc2626;
  --danger-soft: rgba(220, 38, 38, 0.12);
  --purple: #7e22ce;
  --purple-soft: rgba(126, 34, 206, 0.12);
  --shadow: 0 6px 20px rgba(15, 23, 42, 0.08);
}

*, *::before, *::after { box-sizing: border-box; }
html, body { height: 100%; margin: 0; }
body {
  font-family: var(--font-sans);
  font-size: 13.5px;
  line-height: 1.5;
  background: var(--bg);
  color: var(--text);
  -webkit-font-smoothing: antialiased;
}
.hidden { display: none !important; }

/* Slim custom scrollbars */
::-webkit-scrollbar { width: 8px; height: 8px; }
::-webkit-scrollbar-track { background: transparent; }
::-webkit-scrollbar-thumb { background: var(--border-strong); border-radius: 99px; }
::-webkit-scrollbar-thumb:hover { background: var(--muted); }

/* Layout shell */
.studio-app {
  display: flex;
  flex-direction: column;
  height: 100vh;
  overflow: hidden;
}
.studio-header {
  display: flex; align-items: center; justify-content: space-between;
  gap: 8px; padding: 7px 12px;
  background: var(--surface); border-bottom: 1px solid var(--border);
  flex-shrink: 0; flex-wrap: wrap;
}
.header-left, .header-tabs, .header-right { display: flex; align-items: center; gap: 5px; min-width: 0; }
.brand-badge {
  display: inline-flex; align-items: center; padding: 4px 9px; border-radius: 7px;
  background: linear-gradient(135deg, var(--accent), var(--purple));
  color: #fff; font-weight: 800; font-size: 12px; letter-spacing: 0.06em; cursor: pointer;
}
.project-title-pill {
  font-weight: 600; font-size: 13px; max-width: 165px;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.source-md-group {
  display: inline-flex; align-items: center; gap: 4px;
  background: var(--surface-2); border: 1px solid var(--border); border-radius: 99px;
  padding: 2px 3px 2px 8px; max-width: 195px;
}
.source-md-name {
  font-size: 11.5px; color: var(--text-2); font-family: var(--font-mono);
  max-width: 112px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; cursor: pointer;
}
.source-md-name:hover { color: var(--accent); }
.header-tabs { background: var(--surface-2); border: 1px solid var(--border); border-radius: 9px; padding: 3px; gap: 2px; }
.tab-btn {
  display: inline-flex; align-items: center; gap: 5px; border: none; background: transparent;
  color: var(--text-2); padding: 5px 9px; border-radius: 7px;
  font-size: 12px; font-weight: 600; cursor: pointer;
  transition: background 140ms ease, color 140ms ease; white-space: nowrap;
}
.tab-btn:hover { background: var(--surface-3); color: var(--text); }
.tab-btn.active {
  background: var(--accent);
  color: #fff;
  box-shadow: 0 2px 8px rgba(59, 130, 246, 0.35);
}
.tab-count {
  font-size: 11px;
  padding: 1px 6px;
  border-radius: 99px;
  background: rgba(255, 255, 255, 0.14);
}
.tab-btn:not(.active) .tab-count {
  background: var(--surface-3);
  color: var(--muted);
}

.warning-banner {
  background: var(--danger-soft);
  border-bottom: 1px solid var(--danger);
  color: var(--text);
  padding: 7px 16px;
  font-size: 12.5px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-shrink: 0;
}

.studio-main {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding: 16px;
}
.studio-footer {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 6px 16px;
  background: var(--surface);
  border-top: 1px solid var(--border);
  font-size: 12px;
  color: var(--muted);
  flex-shrink: 0;
}
.footer-left, .footer-right { display: flex; align-items: center; gap: 10px; min-width: 0; }
.footer-status {
  color: var(--text-2);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* Buttons, badges, inputs */
.btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  border: 1px solid var(--border);
  background: var(--surface-2);
  color: var(--text);
  padding: 6px 11px;
  border-radius: var(--radius-sm);
  font-family: inherit;
  font-size: 12.5px;
  font-weight: 600;
  cursor: pointer;
  transition: background 140ms ease, border-color 140ms ease, transform 80ms ease;
  white-space: nowrap;
}
.btn:hover:not(:disabled) { background: var(--surface-3); border-color: var(--border-strong); }
.btn:active:not(:disabled) { transform: translateY(1px); }
.btn:disabled { opacity: 0.45; cursor: not-allowed; }
.btn-sm { padding: 3px 8px; font-size: 11.5px; }
.btn-xs { padding: 2px 6px; font-size: 11px; }
.btn-primary {
  background: var(--accent);
  border-color: var(--accent);
  color: #fff;
}
.btn-primary:hover:not(:disabled) { background: var(--accent-hover); border-color: var(--accent-hover); }
.btn-ok { background: var(--ok-soft); border-color: var(--ok); color: var(--ok); }
.btn-ok:hover:not(:disabled) { background: var(--ok); color: #fff; }
.btn-warn { background: var(--warn-soft); border-color: var(--warn); color: var(--warn); }
.btn-danger { background: var(--danger-soft); border-color: var(--danger); color: var(--danger); }
.btn-danger:hover:not(:disabled) { background: var(--danger); color: #fff; }
.btn-ghost { background: transparent; border-color: transparent; color: var(--text-2); }
.btn-ghost:hover:not(:disabled) { background: var(--surface-2); color: var(--text); }

.pill {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 2px 8px;
  border-radius: 99px;
  font-size: 11px;
  font-weight: 700;
  border: 1px solid var(--border);
  background: var(--surface-2);
  color: var(--text-2);
  white-space: nowrap;
}
.pill-draft { background: var(--surface-3); color: var(--text-2); border-color: var(--border-strong); }
.pill-standard { background: var(--accent-soft); color: var(--accent); border-color: rgba(59,130,246,0.4); }
.pill-highlight { background: var(--purple-soft); color: var(--purple); border-color: rgba(168,85,247,0.45); }
.pill-ok { background: var(--ok-soft); color: var(--ok); border-color: rgba(34,197,94,0.4); }
.pill-warn { background: var(--warn-soft); color: var(--warn); border-color: rgba(245,158,11,0.45); }
.pill-danger { background: var(--danger-soft); color: var(--danger); border-color: rgba(239,68,68,0.45); }
.pill-demo { background: var(--purple-soft); color: var(--purple); border-color: var(--purple); }

input[type="text"], input[type="number"], textarea, select {
  width: 100%;
  background: var(--bg);
  color: var(--text);
  border: 1px solid var(--border);
  border-radius: var(--radius-sm);
  padding: 7px 10px;
  font-family: inherit;
  font-size: 13px;
  line-height: 1.45;
  transition: border-color 140ms ease, box-shadow 140ms ease;
}
textarea { resize: vertical; }
input:focus, textarea:focus, select:focus {
  outline: none;
  border-color: var(--accent);
  box-shadow: 0 0 0 3px var(--accent-soft);
}
label.field-label {
  display: block;
  font-size: 11.5px;
  font-weight: 700;
  text-transform: uppercase;
  letter-spacing: 0.04em;
  color: var(--muted);
  margin-bottom: 5px;
}

.card {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: var(--radius);
  padding: 14px 16px;
  box-shadow: var(--shadow);
}
.card-subtle {
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: var(--radius);
  padding: 12px 14px;
}
.section-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  margin-bottom: 12px;
  flex-wrap: wrap;
}
.section-title { font-size: 15px; font-weight: 700; margin: 0; }
.section-sub { font-size: 12.5px; color: var(--muted); }
.row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.row-between { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
.mono { font-family: var(--font-mono); font-size: 12px; }

/* Segmented control */
.segmented {
  display: inline-flex;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 3px;
  gap: 3px;
}
.seg-btn {
  border: none;
  background: transparent;
  color: var(--text-2);
  padding: 5px 12px;
  border-radius: 6px;
  font-size: 12.5px;
  font-weight: 600;
  cursor: pointer;
}
.seg-btn:hover { color: var(--text); background: var(--surface-2); }
.seg-btn.active { background: var(--accent); color: #fff; }
.seg-btn.active.tier-highlight { background: var(--purple); }
.seg-btn.active.tier-draft { background: #475569; }

/* Start Screen */
.start-wrap { max-width: 1120px; margin: 0 auto; display: flex; flex-direction: column; gap: 18px; }
.start-hero {
  background: linear-gradient(135deg, var(--surface), var(--surface-2));
  border: 1px solid var(--border);
  border-radius: 14px;
  padding: 22px 24px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  flex-wrap: wrap;
}
.start-hero h1 { margin: 0 0 4px 0; font-size: 22px; letter-spacing: -0.01em; }
.start-hero p { margin: 0; color: var(--text-2); }
.action-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(225px, 1fr));
  gap: 12px;
}
.action-card {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: var(--radius);
  padding: 16px;
  text-align: left;
  cursor: pointer;
  color: var(--text);
  transition: border-color 140ms ease, transform 120ms ease, background 140ms ease;
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.action-card:hover {
  border-color: var(--accent);
  background: var(--surface-2);
  transform: translateY(-2px);
}
.action-card-title { font-size: 14.5px; font-weight: 700; }
.action-card-desc { font-size: 12.5px; color: var(--text-2); line-height: 1.45; }
.recent-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(320px, 1fr));
  gap: 14px;
}
.recent-item {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 9px 11px;
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: 8px;
  cursor: pointer;
  transition: border-color 140ms ease, background 140ms ease;
}
.recent-item:hover { border-color: var(--accent); background: var(--surface-3); }
.recent-meta { min-width: 0; flex: 1; }
.recent-name { font-weight: 700; font-size: 13px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.recent-path { font-size: 11.5px; color: var(--muted); font-family: var(--font-mono); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

/* Tab 1: Plan split */
.plan-shell { display: flex; flex-direction: column; gap: 12px; height: 100%; min-height: 0; }
.plan-split {
  display: grid;
  grid-template-columns: minmax(290px, 360px) minmax(0, 1fr);
  gap: 14px;
  flex: 1;
  min-height: 0;
}
.shot-list-pane {
  display: flex;
  flex-direction: column;
  min-height: 0;
  overflow: hidden;
}
.shot-list-scroll {
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding-right: 4px;
  flex: 1;
}
.shot-item {
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: 9px;
  padding: 10px 11px;
  cursor: pointer;
  transition: border-color 130ms ease, background 130ms ease;
}
.shot-item:hover { border-color: var(--border-strong); background: var(--surface-3); }
.shot-item.selected {
  border-color: var(--accent);
  background: var(--accent-soft);
}
.shot-item-title {
  font-weight: 700;
  font-size: 13px;
  word-break: break-word;
  margin-bottom: 5px;
}
.shot-editor-pane {
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 14px;
  min-height: 0;
}
.assigned-line-row {
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 9px 11px;
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.assigned-line-text {
  white-space: pre-wrap;
  word-break: break-word;
  font-size: 13.5px;
  line-height: 1.5;
}
.cast-chips { display: flex; flex-wrap: wrap; gap: 7px; }
.cast-chip {
  display: inline-flex; align-items: baseline; gap: 6px; padding: 6px 10px;
  border-radius: 10px; background: var(--surface-2); border: 1px solid var(--border);
  color: var(--text); font-family: inherit; font-size: 12.5px; font-weight: 600;
  text-align: left; max-width: 100%; cursor: pointer;
}
.cast-chip > span:first-child { white-space: nowrap; flex-shrink: 0; font-weight: 600; }
.cast-chip > .section-sub { font-weight: 400; line-height: 1.35; }
.cast-chip:hover { border-color: var(--accent); color: var(--accent); }

/* Tab 2: Characters */
.char-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(460px, 1fr));
  gap: 14px;
}
.char-views-grid {
  display: grid;
  grid-template-columns: repeat(4, 1fr);
  gap: 8px;
  margin-top: 10px;
}
.view-slot {
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: 8px;
  overflow: hidden;
  display: flex;
  flex-direction: column;
}
.view-img-wrap {
  aspect-ratio: 3 / 4;
  background: var(--surface-2);
  display: flex;
  align-items: center;
  justify-content: center;
  overflow: hidden;
}
.view-img-wrap img { width: 100%; height: 100%; object-fit: cover; display: block; }
.view-empty { font-size: 11px; color: var(--muted); text-align: center; padding: 6px; }
.view-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 4px 6px;
  border-top: 1px solid var(--border);
  font-size: 11px;
}

/* Tab 3: Audio */
.audio-list { display: flex; flex-direction: column; gap: 10px; }
.dialogue-card {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: var(--radius);
  padding: 12px 14px;
  display: flex;
  flex-direction: column;
  gap: 9px;
}
.dialogue-top {
  display: grid;
  grid-template-columns: max-content minmax(120px, 180px) minmax(170px, 240px) max-content 1fr;
  gap: 8px;
  align-items: center;
}
audio { height: 34px; max-width: 340px; width: 100%; }

/* Tab 4: Video & Repair */
.video-shot-strip {
  display: flex;
  flex-wrap: nowrap;
  gap: 8px;
  overflow-x: auto;
  padding-bottom: 8px;
  margin-bottom: 12px;
}
.strip-card {
  flex: 0 0 210px;
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 9px;
  padding: 9px 11px;
  cursor: pointer;
  transition: border-color 130ms ease, background 130ms ease;
}
.strip-card:hover { border-color: var(--border-strong); background: var(--surface-2); }
.strip-card.selected { border-color: var(--accent); background: var(--accent-soft); }
.video-workspace {
  display: grid;
  grid-template-columns: minmax(0, 1.15fr) minmax(340px, 0.85fr);
  gap: 14px;
  align-items: start;
}
.video-player-box {
  background: #000;
  border-radius: 9px;
  overflow: hidden;
  border: 1px solid var(--border);
  aspect-ratio: 16 / 9;
  display: flex;
  align-items: center;
  justify-content: center;
}
.video-player-box video { width: 100%; height: 100%; object-fit: contain; display: block; }
.defect-bar {
  position: relative;
  height: 12px;
  background: var(--surface-3);
  border-radius: 99px;
  overflow: hidden;
  margin: 8px 0;
}
.defect-bar-fill {
  position: absolute;
  top: 0;
  bottom: 0;
  background: var(--danger);
  opacity: 0.8;
}
.anchor-strip {
  display: flex;
  gap: 6px;
  overflow-x: auto;
  padding: 6px 2px;
}
.anchor-thumb {
  flex: 0 0 112px;
  background: var(--bg);
  border: 2px solid var(--border);
  border-radius: 7px;
  overflow: hidden;
  cursor: pointer;
  text-align: center;
}
.anchor-thumb:hover { border-color: var(--border-strong); }
.anchor-thumb.picked { border-color: var(--accent); box-shadow: 0 0 0 2px var(--accent-soft); }
.anchor-thumb img { width: 100%; aspect-ratio: 16 / 9; object-fit: cover; display: block; }
.anchor-thumb-cap { font-size: 11px; padding: 3px 4px; color: var(--text-2); }
.ff-section { display: flex; flex-direction: column; gap: 8px; }
.ff-strip { display: flex; gap: 8px; overflow-x: auto; padding: 4px 2px; }
.ff-card {
  flex: 0 0 156px;
  background: var(--bg);
  border: 2px solid var(--border);
  border-radius: 8px;
  overflow: hidden;
  display: flex;
  flex-direction: column;
}
.ff-card.selected { border-color: var(--accent); }
.ff-card.approved { border-color: var(--ok); box-shadow: 0 0 0 2px rgba(34, 197, 94, 0.2); }
.ff-thumb { position: relative; aspect-ratio: 16 / 9; background: var(--surface-2); cursor: pointer; overflow: hidden; }
.ff-thumb img { width: 100%; height: 100%; object-fit: cover; display: block; }
.ff-badges { position: absolute; top: 4px; left: 4px; display: flex; gap: 4px; flex-wrap: wrap; }
.ff-meta { padding: 6px; display: flex; flex-direction: column; gap: 5px; }
.ff-id { font-size: 11px; color: var(--text-2); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.repair-step {
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: 9px;
  padding: 11px 12px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.repair-step-title { font-weight: 700; font-size: 13px; }
.seam-fail-box {
  background: var(--danger-soft);
  border: 1px solid var(--danger);
  border-radius: 8px;
  padding: 10px 12px;
  display: flex;
  flex-direction: column;
  gap: 7px;
}

/* Tab 5: Export */
.export-grid {
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(320px, 460px);
  gap: 14px;
  align-items: start;
}
.check-row {
  display: flex;
  align-items: flex-start;
  gap: 10px;
  padding: 9px 11px;
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: 8px;
}
.check-dot {
  width: 10px;
  height: 10px;
  border-radius: 99px;
  margin-top: 5px;
  flex-shrink: 0;
}
.check-dot.ok { background: var(--ok); }
.check-dot.warn { background: var(--warn); }
.check-dot.fail { background: var(--danger); }

/* Modals & File Browser */
.modal-root {
  position: fixed;
  inset: 0;
  background: rgba(5, 8, 14, 0.72);
  backdrop-filter: blur(4px);
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 20px;
  z-index: 1000;
}
.modal-panel {
  background: var(--surface);
  border: 1px solid var(--border-strong);
  border-radius: 12px;
  width: min(820px, 96vw);
  max-height: 88vh;
  display: flex;
  flex-direction: column;
  box-shadow: 0 20px 56px rgba(0, 0, 0, 0.55);
  overflow: hidden;
}
.modal-head {
  padding: 13px 16px;
  border-bottom: 1px solid var(--border);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}
.modal-body {
  padding: 14px 16px;
  overflow-y: auto;
  flex: 1;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.modal-foot {
  padding: 11px 16px;
  border-top: 1px solid var(--border);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  flex-wrap: wrap;
}
.breadcrumbs {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 4px;
  font-size: 12px;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: 7px;
  padding: 5px 8px;
}
.crumb-btn {
  border: none;
  background: transparent;
  color: var(--text-2);
  padding: 2px 5px;
  border-radius: 5px;
  cursor: pointer;
  font-family: var(--font-mono);
  font-size: 12px;
}
.crumb-btn:hover { background: var(--surface-2); color: var(--accent); }
.fs-list {
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--bg);
  max-height: 330px;
  overflow-y: auto;
}
.fs-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 7px 11px;
  border-bottom: 1px solid var(--border);
  cursor: pointer;
}
.fs-row:last-child { border-bottom: none; }
.fs-row:hover { background: var(--surface-2); }
.fs-row-left { display: flex; align-items: center; gap: 8px; min-width: 0; flex: 1; }
.fs-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 13px; }

/* Toasts */
.toast-root {
  position: fixed;
  right: 16px;
  bottom: 44px;
  display: flex;
  flex-direction: column;
  gap: 8px;
  z-index: 1200;
  max-width: 420px;
}
.toast {
  background: var(--surface);
  border: 1px solid var(--border-strong);
  border-left: 4px solid var(--accent);
  border-radius: 8px;
  padding: 9px 13px;
  font-size: 12.5px;
  box-shadow: var(--shadow);
}
.toast.ok { border-left-color: var(--ok); }
.toast.err { border-left-color: var(--danger); }

.loading-shell {
  display: flex;
  align-items: center;
  justify-content: center;
  height: 100%;
  color: var(--muted);
}

@media (max-width: 960px) {
  .plan-split, .video-workspace, .export-grid { grid-template-columns: 1fr; }
  .char-grid { grid-template-columns: 1fr; }
  .dialogue-top { grid-template-columns: 1fr 1fr; }
}
"#####;
