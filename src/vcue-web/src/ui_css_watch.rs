//! Embedded CSS styles for V10 Unified `0. Watch` main screen, whole-chapter Bible script,
//! interactive full-chapter waveform canvas, and live Lico remarks dock.

pub const WATCH_CSS: &str = r#####"
/* V10/V15 Unified 0. Watch Studio Layout (non-overlapping flex flow) */
.watch-shell {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.watch-top {
  display: grid;
  grid-template-columns: minmax(420px, 58%) minmax(280px, 42%);
  gap: 10px;
  align-items: stretch;
  flex-shrink: 0;
}
.watch-player-card,
.watch-script-card,
.watch-wave-card,
.watch-remarks-card {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 10px;
  display: flex;
  flex-direction: column;
  gap: 8px;
  min-width: 0;
  flex-shrink: 0;
}
.watch-stage-row {
  display: flex;
  align-items: stretch;
  gap: 8px;
  min-width: 0;
}
.watch-viewport {
  position: relative;
  flex: 1;
  min-width: 0;
  width: 100%;
  aspect-ratio: 16 / 9;
  max-height: clamp(240px, 44vh, 450px);
  background: #06080c;
  border: 1px solid var(--border-strong);
  border-radius: 8px;
  overflow: hidden;
  cursor: pointer;
  display: flex;
  align-items: center;
  justify-content: center;
  user-select: none;
}
.watch-chars-strip {
  width: 210px;
  flex-shrink: 0;
  max-height: clamp(240px, 44vh, 450px);
  overflow-y: auto;
  background: #0b0f17;
  border: 1px solid var(--accent);
  border-radius: 8px;
  padding: 7px;
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.watch-chars-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 4px;
  font-size: 11px;
  font-weight: 700;
  color: var(--text);
}
.watch-chars-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(84px, 1fr));
  gap: 6px;
}
.watch-char-card {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 7px;
  overflow: hidden;
  cursor: pointer;
  display: flex;
  flex-direction: column;
}
.watch-char-card:hover { border-color: var(--accent); }
.watch-char-face {
  width: 100%;
  aspect-ratio: 3 / 4;
  object-fit: cover;
  display: block;
  background: #06080c;
}
.watch-char-meta {
  padding: 4px 5px;
  font-size: 11px;
  line-height: 1.25;
}
.watch-char-name { font-weight: 700; color: var(--text); }
.watch-char-age { font-size: 10px; color: var(--muted); }
.watch-video,
.watch-fallback-img {
  width: 100%;
  height: 100%;
  object-fit: contain;
  display: block;
  background: #06080c;
}
.watch-slate {
  width: 100%;
  height: 100%;
  padding: 28px 24px 56px;
  background: radial-gradient(circle at 50% 35%, #1c2433 0%, #0d1118 100%);
  color: #e5e7eb;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  text-align: center;
  gap: 8px;
}
.watch-slate-act {
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.04em;
  color: #f5b942;
  text-transform: uppercase;
}
.watch-slate-id {
  font-family: var(--font-mono);
  font-size: 26px;
  font-weight: 800;
  letter-spacing: 0.04em;
  color: #f8fafc;
}
.watch-slate-title {
  font-size: 13px;
  color: #cbd5e1;
  max-width: 86%;
  line-height: 1.45;
}
.watch-hud-top {
  position: absolute;
  top: 8px;
  left: 8px;
  right: 8px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  pointer-events: none;
}
.watch-hud-badge {
  background: rgba(16, 22, 32, 0.88);
  border: 1px solid rgba(148, 163, 184, 0.35);
  color: #f1f5f9;
  font-family: var(--font-mono);
  font-size: 11px;
  font-weight: 600;
  padding: 3px 8px;
  border-radius: 6px;
  max-width: 72%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.watch-tier-badge {
  font-size: 10.5px;
  font-weight: 700;
  padding: 3px 8px;
  border-radius: 6px;
}
.watch-tier-badge.ff { background: #f59e0b; color: #0a0d12; }
.watch-tier-badge.blk { background: #2d4768; color: #f8fafc; }
.watch-subtitle {
  position: absolute;
  left: 14px;
  right: 14px;
  bottom: 10px;
  text-align: center;
  pointer-events: none;
}
.watch-subtitle-inner {
  display: inline-block;
  background: rgba(6, 8, 12, 0.78);
  color: #f8fafc;
  padding: 5px 12px;
  border-radius: 6px;
  font-size: 14px;
  font-weight: 600;
  line-height: 1.4;
  max-width: 96%;
  text-shadow: 0 1px 2px rgba(0, 0, 0, 0.85);
}
.watch-look-line {
  font-size: 12px;
  color: var(--text-2);
  line-height: 1.38;
  min-height: 18px;
  overflow: hidden;
  text-overflow: ellipsis;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
}
.watch-transport {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 5px;
}
.watch-transport .btn-xs { padding: 4px 8px; font-size: 11.5px; }
.watch-transport .btn.is-on {
  background: var(--accent);
  border-color: var(--accent);
  color: #fff;
}
.watch-jump-input {
  width: 96px !important;
  padding: 3px 7px !important;
  font-size: 11.5px !important;
  font-family: var(--font-mono);
}
.watch-readout {
  margin-left: auto;
  display: flex;
  align-items: center;
  gap: 8px;
  font-family: var(--font-mono);
  font-size: 11.5px;
  color: var(--text-2);
}

/* Top-Right Whole-Chapter Bible Script */
.watch-script-head {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.watch-script-list {
  flex: 1;
  min-height: 220px;
  max-height: clamp(260px, 48vh, 470px);
  overflow-y: auto;
  border: 1px solid var(--border);
  border-radius: 8px;
  background: var(--bg);
  padding: 6px;
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.watch-part-hdr {
  margin-top: 8px;
  padding: 5px 9px;
  border-radius: 6px;
  background: rgba(56, 189, 248, 0.16);
  border-left: 3px solid #38bdf8;
  color: #38bdf8;
  font-size: 12px;
  font-weight: 800;
  letter-spacing: 0.03em;
}
.watch-part-hdr:first-child { margin-top: 0; }
.watch-act-hdr {
  margin-top: 6px;
  padding: 4px 8px;
  border-radius: 6px;
  background: rgba(245, 185, 66, 0.14);
  border-left: 3px solid #f5b942;
  color: #f5b942;
  font-size: 11.5px;
  font-weight: 700;
}
.watch-act-hdr:first-child { margin-top: 0; }
.watch-script-row {
  display: flex;
  align-items: flex-start;
  gap: 7px;
  padding: 5px 7px;
  border-radius: 6px;
  border: 1px solid transparent;
  cursor: pointer;
  font-size: 12.5px;
  line-height: 1.42;
}
.watch-script-row:hover { background: var(--surface-2); }
.watch-script-row.active {
  background: rgba(59, 130, 246, 0.18);
  border-color: rgba(59, 130, 246, 0.55);
}
.watch-verse-pill {
  flex-shrink: 0;
  font-family: var(--font-mono);
  font-size: 10.5px;
  font-weight: 700;
  padding: 1px 6px;
  border-radius: 99px;
  background: var(--surface-2);
  color: var(--text-2);
}
.watch-verse-pill.adapted {
  background: rgba(168, 85, 247, 0.2);
  color: #c084fc;
}
.watch-spk {
  flex-shrink: 0;
  font-size: 11px;
  font-weight: 700;
}
.watch-script-row.spk-god .watch-spk,
.watch-script-row.spk-god .watch-script-txt { color: #f5b942; }
.watch-script-row.spk-cast .watch-spk { color: #60a5fa; }
.watch-script-row.spk-sub { opacity: 0.62; font-style: italic; }

/* Bottom Interactive Dual-Lane dB-Scale Full-Chapter Waveform */
.watch-wave-legend {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 10px;
  font-size: 11px;
  color: var(--text-2);
}
.watch-leg-item { display: inline-flex; align-items: center; gap: 4px; }
.watch-leg-dot {
  width: 9px;
  height: 9px;
  border-radius: 2px;
  display: inline-block;
}
.watch-active-music-pill {
  margin-left: auto;
  font-family: var(--font-mono);
  font-size: 10.5px;
  color: var(--text-2);
}
.watch-db-badge {
  font-family: var(--font-mono);
  font-size: 10.5px;
  padding: 1px 6px;
  border-radius: 4px;
  background: var(--surface-2);
  border: 1px solid var(--border);
  color: var(--text-2);
}
.watch-wave-grid {
  display: grid;
  grid-template-columns: 196px 1fr;
  gap: 8px;
  align-items: stretch;
}
.watch-track-col {
  display: flex;
  flex-direction: column;
  gap: 4px;
  justify-content: space-between;
}
.watch-track-ctrl {
  flex: 1;
  display: flex;
  flex-direction: column;
  justify-content: center;
  gap: 4px;
  padding: 5px 8px;
  border-radius: 7px;
  border: 1px solid var(--border);
  background: var(--bg);
}
.watch-track-ctrl.is-muted {
  opacity: 0.72;
}
.watch-track-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
}
.watch-track-name {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  font-size: 11.5px;
  font-weight: 700;
  color: var(--text);
}
.watch-track-swatch {
  width: 4px;
  height: 12px;
  border-radius: 2px;
  display: inline-block;
}
.watch-track-mute {
  border: 1px solid var(--border);
  border-radius: 5px;
  padding: 1px 8px;
  font-size: 10.5px;
  font-weight: 700;
  cursor: pointer;
}
.watch-track-mute.is-on {
  background: #16a34a;
  border-color: #15803d;
  color: #ffffff;
}
.watch-track-mute.is-muted {
  background: #991b1b;
  border-color: #7f1d1d;
  color: #ffffff;
}
.watch-vol-row {
  display: flex;
  align-items: center;
  gap: 6px;
}
.watch-vol-slider {
  flex: 1;
  min-width: 0;
  height: 4px;
  accent-color: var(--accent);
  cursor: pointer;
}
.watch-vol-val {
  width: 36px;
  text-align: right;
  font-family: var(--font-mono);
  font-size: 10.5px;
  color: var(--text-2);
}
.watch-wave-wrap {
  position: relative;
  width: 100%;
  height: 112px;
  border-radius: 8px;
  overflow: hidden;
  border: 1px solid var(--border-strong);
  background: #0b0f17;
}
.watch-wave-canvas {
  width: 100%;
  height: 100%;
  display: block;
  cursor: crosshair;
}

/* Remarks & Live Lico Bar */
.watch-lico-row,
.watch-remark-bar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 7px;
}
.watch-lico-input { width: 220px !important; font-size: 12px !important; padding: 5px 8px !important; }
.watch-remark-input { flex: 1; min-width: 220px; font-size: 12.5px !important; padding: 6px 10px !important; }
.watch-ctx-pill {
  font-family: var(--font-mono);
  font-size: 11px;
  padding: 3px 8px;
  border-radius: 99px;
  background: rgba(59, 130, 246, 0.16);
  border: 1px solid rgba(59, 130, 246, 0.4);
  color: var(--accent);
  white-space: nowrap;
}
/* V14 Remarks Bulletin Board (fixed-height 10-row paginated table) */
.rem-board-filters {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}
.rem-board-filter {
  border: 1px solid var(--border);
  background: var(--surface-2);
  color: var(--text-2);
  border-radius: 99px;
  padding: 3px 10px;
  font-size: 11.5px;
  font-weight: 600;
  cursor: pointer;
}
.rem-board-filter:hover { border-color: var(--border-strong); color: var(--text); }
.rem-board-filter.active {
  background: var(--accent);
  border-color: var(--accent);
  color: #ffffff;
}
.rem-board-table-wrap {
  border: 1px solid var(--border);
  border-radius: 8px;
  overflow: hidden;
  background: var(--bg);
}
.rem-board-table {
  width: 100%;
  border-collapse: collapse;
  font-size: 12px;
  table-layout: fixed;
}
.rem-board-table th {
  text-align: left;
  padding: 6px 8px;
  background: var(--surface-2);
  color: var(--muted);
  font-size: 11px;
  font-weight: 700;
  border-bottom: 1px solid var(--border);
}
.rem-board-row {
  cursor: pointer;
  border-bottom: 1px solid var(--border);
}
.rem-board-row:last-child { border-bottom: none; }
.rem-board-row:hover { background: var(--surface-2); }
.rem-board-row.expanded { background: rgba(59, 130, 246, 0.14); }
.rem-board-row td {
  padding: 6px 8px;
  vertical-align: middle;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.rem-col-no { width: 58px; font-family: var(--font-mono); font-weight: 700; }
.rem-col-where { width: 22%; font-family: var(--font-mono); color: var(--accent); }
.rem-col-summary { color: var(--text); }
.rem-col-status { width: 96px; }
.rem-col-when { width: 104px; font-family: var(--font-mono); color: var(--muted); font-size: 11px; }
.rem-board-detail-row td {
  padding: 10px 12px;
  background: var(--surface-2);
  border-bottom: 1px solid var(--border);
  white-space: normal;
}
.rem-board-detail {
  display: flex;
  flex-direction: column;
  gap: 7px;
}
.rem-board-pager {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 11.5px;
  color: var(--text-2);
}
.rem-board-pages { display: flex; align-items: center; gap: 4px; flex-wrap: wrap; }
.rem-status-pill {
  display: inline-block;
  padding: 1px 7px;
  border-radius: 99px;
  font-size: 10.5px;
  font-weight: 700;
}
.rem-st-waiting { background: rgba(245, 158, 11, 0.22); color: #fbbf24; border: 1px solid rgba(245, 158, 11, 0.45); }
.rem-st-in_progress { background: rgba(59, 130, 246, 0.2); color: #60a5fa; border: 1px solid rgba(59, 130, 246, 0.45); }
.rem-st-fixed { background: rgba(34, 197, 94, 0.22); color: #4ade80; border: 1px solid rgba(34, 197, 94, 0.45); }
.rem-st-answered { background: var(--surface-3); color: var(--text-2); border: 1px solid var(--border-strong); }

/* V13-3 Full-Resolution Image Lightbox Modal */
.view-img-wrap img.is-zoomable { cursor: zoom-in; }
.vcue-lightbox-panel {
  width: min(1080px, 94vw);
  max-height: 92vh;
}
.vcue-lightbox-body {
  display: flex;
  align-items: center;
  justify-content: center;
  background: #06080c;
  padding: 12px;
  overflow: auto;
}
.vcue-lightbox-img {
  max-width: 100%;
  max-height: 76vh;
  object-fit: contain;
  border-radius: 6px;
}

.watch-remark-text { font-size: 13px; color: var(--text); line-height: 1.45; white-space: pre-wrap; }
.watch-remark-reply {
  padding: 6px 10px;
  border-radius: 6px;
  background: rgba(16, 185, 129, 0.12);
  border-left: 3px solid var(--ok);
  font-size: 12.5px;
  color: var(--text);
  line-height: 1.45;
  white-space: pre-wrap;
}
.btn-fixed-again {
  background: #16a34a !important;
  border-color: #15803d !important;
  color: #ffffff !important;
  font-weight: 700 !important;
}
.btn-fixed-again:hover { background: #15803d !important; }

/* V16 Version-Scoped Remarks (About Pills, Collapsed Shot Prior Bar & Old-Frame Preview) */
.rem-about-group { display: inline-flex; gap: 3px; align-items: center; }
.rem-about-btn {
  padding: 3px 8px;
  border-radius: 6px;
  border: 1px solid var(--border);
  background: var(--surface-2);
  color: var(--text-2);
  font-size: 11px;
  font-weight: 600;
  cursor: pointer;
}
.rem-about-btn.active { border-color: var(--accent); background: rgba(59, 130, 246, 0.22); color: #93c5fd; }
.rem-about-btn[data-about="voice"].active { border-color: #f59e0b; background: rgba(245, 158, 11, 0.22); color: #fcd34d; }
.rem-about-btn[data-about="music"].active { border-color: #a855f7; background: rgba(168, 85, 247, 0.22); color: #d8b4fe; }
.rem-prior-badge {
  display: inline-block;
  padding: 1px 7px;
  border-radius: 99px;
  font-size: 10.5px;
  font-weight: 700;
  background: rgba(245, 158, 11, 0.2);
  color: #fbbf24;
  border: 1px solid rgba(245, 158, 11, 0.45);
}
.rem-shot-prior-bar {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: 6px 8px;
  border-radius: 6px;
  background: rgba(245, 158, 11, 0.08);
  border: 1px solid rgba(245, 158, 11, 0.3);
}
.rem-shot-prior-toggle {
  display: flex;
  align-items: center;
  justify-content: space-between;
  background: transparent;
  border: none;
  color: #fbbf24;
  font-size: 12px;
  font-weight: 700;
  cursor: pointer;
  padding: 0;
  text-align: left;
}
.rem-prior-card {
  display: flex;
  gap: 10px;
  align-items: flex-start;
  padding: 8px;
  border-radius: 6px;
  background: var(--surface-2);
  border: 1px solid var(--border);
}
.rem-prior-old-wrap { flex: 0 0 192px; display: flex; flex-direction: column; gap: 3px; }
.rem-prior-old-video {
  width: 192px;
  height: 108px;
  object-fit: contain;
  background: #06080c;
  border-radius: 4px;
  border: 1px solid var(--border);
}
.rem-prior-body { flex: 1 1 auto; min-width: 0; display: flex; flex-direction: column; gap: 5px; }
.rem-prior-actions { display: flex; flex-wrap: wrap; gap: 5px; align-items: center; }
textarea.watch-remark-input {
  resize: vertical;
  min-height: 40px;
  max-height: 112px;
  line-height: 1.4;
  font-family: inherit;
  padding: 6px 10px;
}

@media (max-width: 980px) {
  .watch-top { grid-template-columns: 1fr; }
  .watch-stage-row { flex-direction: column; }
  .watch-chars-strip { width: 100%; max-height: 220px; }
  .rem-prior-card { flex-direction: column; }
}
"#####;
