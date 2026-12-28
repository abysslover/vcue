//! Dedicated Lico-grade studio CSS for Tab 3 (`3. Blocking`) and 6-tab single-row header layout.

pub const BLOCKING_CSS: &str = r#####"
/* 6-tab single-row header guarantee at 1440px */
.studio-header {
  gap: 6px;
  padding: 6px 12px;
  flex-wrap: nowrap;
}
.header-left, .header-right { gap: 4px; flex-shrink: 0; }
.header-tabs { gap: 2px; padding: 2px 3px; flex-shrink: 0; }
.project-title-pill { max-width: 140px; font-size: 12.5px; }
.source-md-group { max-width: 165px; }
.source-md-name { max-width: 92px; }
.tab-btn { padding: 5px 9px; font-size: 12px; gap: 4px; }
.tab-count { font-size: 10.5px; padding: 1px 5px; }
@media (max-width: 1220px) {
  .studio-header { flex-wrap: wrap; }
}

/* Blocking tab shell */
.blocking-shell {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

/* All-shots horizontal strip */
.blocking-shot-strip {
  display: flex;
  flex-wrap: nowrap;
  gap: 8px;
  overflow-x: auto;
  padding-bottom: 6px;
}
.blocking-strip-card {
  flex: 0 0 215px;
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 9px;
  padding: 8px 10px;
  cursor: pointer;
  transition: border-color 130ms ease, background 130ms ease;
  display: flex;
  flex-direction: column;
  gap: 5px;
}
.blocking-strip-card:hover {
  border-color: var(--border-strong);
  background: var(--surface-2);
}
.blocking-strip-card.selected {
  border-color: var(--accent);
  background: var(--accent-soft);
}
.gate-dot {
  width: 9px;
  height: 9px;
  border-radius: 99px;
  display: inline-block;
  flex-shrink: 0;
}
.gate-dot.pass { background: var(--ok); box-shadow: 0 0 0 2px var(--ok-soft); }
.gate-dot.warn { background: var(--warn); box-shadow: 0 0 0 2px var(--warn-soft); }

/* Mode badges */
.pill-mode-none { background: var(--surface-3); color: var(--muted); border-color: var(--border); }
.pill-mode-animatic_2d { background: var(--warn-soft); color: var(--warn); border-color: rgba(245,158,11,0.45); }
.pill-mode-stage_3d { background: var(--accent-soft); color: var(--accent); border-color: rgba(59,130,246,0.45); }
.pill-mode-blender_3d { background: var(--purple-soft); color: var(--purple); border-color: rgba(168,85,247,0.5); }

.seg-btn.mode-animatic_2d.active { background: var(--warn); color: #111827; }
.seg-btn.mode-stage_3d.active { background: var(--accent); color: #fff; }
.seg-btn.mode-blender_3d.active { background: var(--purple); color: #fff; }
.seg-btn.mode-none.active { background: #475569; color: #fff; }

/* 2D Animatic Panel */
.animatic-grid {
  display: grid;
  grid-template-columns: minmax(0, 1.1fr) minmax(300px, 0.9fr);
  gap: 14px;
  align-items: start;
}
.kf-strip {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.kf-card {
  width: 118px;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: 8px;
  overflow: hidden;
  display: flex;
  flex-direction: column;
}
.kf-thumb {
  width: 100%;
  aspect-ratio: 16 / 9;
  object-fit: cover;
  display: block;
  background: var(--surface-2);
}
.kf-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 4px 6px;
  font-size: 11px;
  border-top: 1px solid var(--border);
}

/* 3D Spatial Stage + Right Inspector */
.blocking-workspace {
  display: grid;
  grid-template-columns: minmax(0, 1.25fr) minmax(360px, 0.85fr);
  gap: 14px;
  align-items: start;
}
.stage-col, .inspector-col {
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-width: 0;
}
.stage-canvas-wrap {
  position: relative;
  width: 100%;
  height: 430px;
  border-radius: 9px;
  border: 1px solid var(--border-strong);
  background: var(--bg);
  overflow: hidden;
  user-select: none;
  touch-action: none;
}
#blocking-stage-canvas {
  width: 100%;
  height: 100%;
  display: block;
  cursor: crosshair;
}
.stage-legend {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 10px;
  font-size: 11.5px;
  color: var(--text-2);
}
.legend-item {
  display: inline-flex;
  align-items: center;
  gap: 5px;
}
.legend-swatch {
  width: 10px;
  height: 10px;
  border-radius: 3px;
  display: inline-block;
}
.stage-coords-bar {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 8px;
  align-items: end;
}

/* Shared Set & Element Editor */
.set-el-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
  max-height: 220px;
  overflow-y: auto;
}
.set-el-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 6px 9px;
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: 7px;
  cursor: pointer;
}
.set-el-row:hover { border-color: var(--border-strong); }
.set-el-row.selected { border-color: var(--accent); background: var(--accent-soft); }
.set-el-form {
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 10px 12px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.compact-grid-3 {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 6px;
}
.compact-grid-2 {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 8px;
}

/* Character blocking cards */
.char-block-card {
  background: var(--surface-2);
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 10px 11px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.char-block-card.selected {
  border-color: var(--accent);
}
.routed-badge {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 2px 7px;
  border-radius: 99px;
  font-size: 11px;
  font-weight: 700;
  font-family: var(--font-mono);
  background: var(--accent-soft);
  color: var(--accent);
  border: 1px solid rgba(59,130,246,0.4);
}

/* Spatial Gate chips */
.gate-checks-grid {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.gate-chip {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 4px 8px;
  border-radius: 7px;
  font-size: 11.5px;
  font-weight: 600;
  border: 1px solid var(--border);
}
.gate-chip.pass {
  background: var(--ok-soft);
  border-color: rgba(34,197,94,0.45);
  color: var(--ok);
}
.gate-chip.fail {
  background: var(--danger-soft);
  border-color: rgba(239,68,68,0.5);
  color: var(--danger);
}
.hint-box {
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: 7px;
  padding: 7px 9px;
  font-family: var(--font-mono);
  font-size: 11.5px;
  color: var(--text-2);
  word-break: break-word;
}

/* Blender pass gallery & lightbox */
.blender-gallery {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 8px;
}
.blender-pass-tile {
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: 8px;
  overflow: hidden;
  cursor: pointer;
  transition: border-color 130ms ease, transform 100ms ease;
}
.blender-pass-tile:hover {
  border-color: var(--purple);
  transform: translateY(-1px);
}
.blender-pass-tile img {
  width: 100%;
  aspect-ratio: 16 / 9;
  object-fit: cover;
  display: block;
}
.blender-pass-cap {
  padding: 4px 7px;
  font-size: 11px;
  font-weight: 700;
  display: flex;
  align-items: center;
  justify-content: space-between;
  border-top: 1px solid var(--border);
}
.lightbox-img {
  max-width: 100%;
  max-height: 74vh;
  object-fit: contain;
  border-radius: 8px;
  background: #000;
  display: block;
  margin: 0 auto;
}

.inline-check {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12.5px;
  color: var(--text);
  cursor: pointer;
}
.inline-check input[type="checkbox"] {
  width: auto;
  margin: 0;
  accent-color: var(--accent);
}

@media (max-width: 1080px) {
  .blocking-workspace, .animatic-grid { grid-template-columns: 1fr; }
}
"#####;
