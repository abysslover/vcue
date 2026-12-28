//! Embedded CSS styles for V10 Unified `0. Watch` main screen, whole-chapter Bible script,
//! interactive full-chapter waveform canvas, and live Lico remarks dock.

pub const WATCH_CSS: &str = r#####"
/* V10 Unified 0. Watch Studio Layout */
.watch-shell {
  display: flex;
  flex-direction: column;
  gap: 10px;
  height: 100%;
  min-height: 0;
}
.watch-top {
  display: grid;
  grid-template-columns: minmax(420px, 58%) minmax(280px, 42%);
  gap: 10px;
  min-height: 0;
  align-items: stretch;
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
}
.watch-viewport {
  position: relative;
  width: 100%;
  aspect-ratio: 16 / 9;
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
  max-height: 430px;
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
.watch-remarks-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
  max-height: 240px;
  overflow-y: auto;
}
.watch-remark-item {
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 8px 10px;
  display: flex;
  flex-direction: column;
  gap: 5px;
}
.watch-remark-top {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  font-size: 11.5px;
}
.watch-remark-text { font-size: 13px; color: var(--text); line-height: 1.4; }
.watch-remark-reply {
  padding: 5px 9px;
  border-radius: 6px;
  background: rgba(16, 185, 129, 0.12);
  border-left: 3px solid var(--ok);
  font-size: 12px;
  color: var(--text);
  line-height: 1.4;
}
.btn-fixed-again {
  background: #16a34a !important;
  border-color: #15803d !important;
  color: #ffffff !important;
  font-weight: 700 !important;
}
.btn-fixed-again:hover { background: #15803d !important; }

@media (max-width: 980px) {
  .watch-top { grid-template-columns: 1fr; }
}
"#####;
