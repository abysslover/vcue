//! Interactive HTML5 `<canvas>` Top-Down 3D Spatial Stage for Tab 3 (`3. Blocking`).
//!
//! Coordinate convention matches `vcue-model` & `vcue-block`:
//! right-handed world meters, `+X` East (canvas right), `+Z` South (canvas down), `-Z` North (canvas up).
//! Supports pointer drag-to-place for Character Start/End, Camera, and Camera Look-At reticle,
//! plus FOV cone, Sun direction arrow, 42-degree anti-solar Rainbow indicator, and Shared Set elements.

pub const JS_BLOCKING_STAGE: &str = r#####"(function () {
  const V = window.VCUE;

  function round2(n) {
    return Math.round((Number(n) || 0) * 100) / 100;
  }

  function getPalette() {
    const isLight = document.body.classList.contains("theme-light");
    return {
      bg: isLight ? "#f8fafc" : "#0b0f16",
      gridMinor: isLight ? "rgba(15,23,42,0.07)" : "rgba(148,163,184,0.10)",
      gridMajor: isLight ? "rgba(15,23,42,0.16)" : "rgba(148,163,184,0.22)",
      axis: isLight ? "rgba(37,99,235,0.45)" : "rgba(96,165,250,0.40)",
      text: isLight ? "#1e293b" : "#e2e8f0",
      muted: isLight ? "#64748b" : "#94a3b8",
      charStart: "#3b82f6",
      charEnd: "#a855f7",
      cam: "#eab308",
      camFill: "rgba(234,179,8,0.15)",
      sun: "#fbbf24"
    };
  }

  function worldToScreen(wx, wz, vp) {
    return {
      x: vp.cx + (wx - vp.panX) * vp.ppm,
      y: vp.cy + (wz - vp.panZ) * vp.ppm
    };
  }

  function screenToWorld(sx, sy, vp) {
    return {
      x: (sx - vp.cx) / vp.ppm + vp.panX,
      z: (sy - vp.cy) / vp.ppm + vp.panZ
    };
  }

  function elementStyle(el) {
    const kind = String(el.kind || "architecture").toLowerCase();
    if (el.is_hidden_volume || kind === "occlusion_volume") {
      return { fill: "rgba(239,68,68,0.18)", stroke: "#ef4444", hatched: true, label: "HIDDEN ZONE" };
    }
    if (kind === "altar") {
      return { fill: "rgba(245,158,11,0.28)", stroke: "#f59e0b", hatched: false };
    }
    if (kind === "doorway") {
      return { fill: "rgba(6,182,212,0.26)", stroke: "#06b6d4", hatched: false, doorway: true };
    }
    if (kind === "prop") {
      return { fill: "rgba(34,197,94,0.24)", stroke: "#22c55e", hatched: false };
    }
    if (kind === "landmark") {
      return { fill: "rgba(129,140,248,0.16)", stroke: "#818cf8", hatched: false };
    }
    return { fill: "rgba(100,116,139,0.26)", stroke: "#64748b", hatched: false };
  }

  function drawArrowHead(ctx, x1, y1, x2, y2, size, color) {
    const ang = Math.atan2(y2 - y1, x2 - x1);
    ctx.save();
    ctx.fillStyle = color;
    ctx.beginPath();
    ctx.moveTo(x2, y2);
    ctx.lineTo(x2 - size * Math.cos(ang - 0.45), y2 - size * Math.sin(ang - 0.45));
    ctx.lineTo(x2 - size * Math.cos(ang + 0.45), y2 - size * Math.sin(ang + 0.45));
    ctx.closePath();
    ctx.fill();
    ctx.restore();
  }

  function drawGrid(ctx, vp, pal) {
    const w = vp.w;
    const h = vp.h;
    ctx.fillStyle = pal.bg;
    ctx.fillRect(0, 0, w, h);

    const tl = screenToWorld(0, 0, vp);
    const br = screenToWorld(w, h, vp);
    const minX = Math.floor(tl.x) - 1;
    const maxX = Math.ceil(br.x) + 1;
    const minZ = Math.floor(tl.z) - 1;
    const maxZ = Math.ceil(br.z) + 1;

    for (let x = minX; x <= maxX; x++) {
      const p = worldToScreen(x, 0, vp);
      ctx.beginPath();
      ctx.moveTo(p.x, 0);
      ctx.lineTo(p.x, h);
      ctx.strokeStyle = x === 0 ? pal.axis : (x % 5 === 0 ? pal.gridMajor : pal.gridMinor);
      ctx.lineWidth = x === 0 ? 1.5 : 1;
      ctx.stroke();
      if (x % 2 === 0 && vp.ppm >= 20) {
        ctx.fillStyle = pal.muted;
        ctx.font = "10px monospace";
        ctx.fillText(x + "m", p.x + 3, h - 6);
      }
    }
    for (let z = minZ; z <= maxZ; z++) {
      const p = worldToScreen(0, z, vp);
      ctx.beginPath();
      ctx.moveTo(0, p.y);
      ctx.lineTo(w, p.y);
      ctx.strokeStyle = z === 0 ? pal.axis : (z % 5 === 0 ? pal.gridMajor : pal.gridMinor);
      ctx.lineWidth = z === 0 ? 1.5 : 1;
      ctx.stroke();
      if (z % 2 === 0 && vp.ppm >= 20) {
        ctx.fillStyle = pal.muted;
        ctx.font = "10px monospace";
        ctx.fillText(z + "m", 6, p.y - 3);
      }
    }

    // Cardinal direction labels
    ctx.fillStyle = pal.muted;
    ctx.font = "bold 11px sans-serif";
    ctx.fillText("-Z North", vp.cx - 24, 16);
    ctx.fillText("+Z South", vp.cx - 24, h - 18);
    ctx.fillText("+X East", w - 54, vp.cy - 6);
  }

  function drawSetElements(ctx, setObj, selectedElId, vp, pal) {
    if (!setObj || !Array.isArray(setObj.elements)) return;
    for (const el of setObj.elements) {
      const st = elementStyle(el);
      const pos = el.position || [0, 0, 0];
      const sz = el.size || [1, 1, 1];
      const ctr = worldToScreen(pos[0], pos[2], vp);
      const rw = Math.max(8, Math.abs(sz[0]) * vp.ppm);
      const rd = Math.max(6, Math.abs(sz[2]) * vp.ppm);
      const rad = -((Number(el.yaw_deg) || 0) * Math.PI) / 180;
      const isSel = selectedElId && el.id === selectedElId;

      ctx.save();
      ctx.translate(ctr.x, ctr.y);
      ctx.rotate(rad);

      ctx.fillStyle = st.fill;
      ctx.strokeStyle = isSel ? "#ffffff" : st.stroke;
      ctx.lineWidth = isSel ? 2.6 : 1.8;
      if (st.doorway) ctx.setLineDash([5, 3]);
      ctx.fillRect(-rw / 2, -rd / 2, rw, rd);
      ctx.strokeRect(-rw / 2, -rd / 2, rw, rd);
      ctx.setLineDash([]);

      if (st.hatched) {
        ctx.save();
        ctx.beginPath();
        ctx.rect(-rw / 2, -rd / 2, rw, rd);
        ctx.clip();
        ctx.strokeStyle = "rgba(239,68,68,0.55)";
        ctx.lineWidth = 1.2;
        const step = 9;
        for (let k = -rw - rd; k <= rw + rd; k += step) {
          ctx.beginPath();
          ctx.moveTo(k, -rd);
          ctx.lineTo(k + rd * 2, rd);
          ctx.stroke();
        }
        ctx.restore();
      }

      if (st.doorway) {
        // Draw doorway side jambs
        ctx.fillStyle = "#06b6d4";
        ctx.fillRect(-rw / 2 - 3, -rd / 2 - 2, 5, rd + 4);
        ctx.fillRect(rw / 2 - 2, -rd / 2 - 2, 5, rd + 4);
      }

      ctx.fillStyle = st.hatched ? "#fca5a5" : pal.text;
      ctx.font = st.hatched ? "bold 10px sans-serif" : "11px sans-serif";
      ctx.textAlign = "center";
      ctx.fillText(st.hatched ? (st.label + ": " + (el.name || el.id)) : (el.name || el.id), 0, -rd / 2 - 5);
      ctx.restore();
    }
  }

  function drawSunAndRainbow(ctx, lighting, camPos, vp, pal) {
    if (!lighting) return;
    const az = Number(lighting.sun_azimuth_deg) || 145;
    const el = Number(lighting.sun_elevation_deg) || 28;
    const aRad = (az * Math.PI) / 180;
    // Matches vcue_block::sun_dir: dx = sin(a), dz = -cos(a)
    const sx = Math.sin(aRad);
    const sz = -Math.cos(aRad);

    // Sun indicator in top-right corner
    const ox = vp.w - 48;
    const oy = 46;
    const len = 24;
    ctx.save();
    ctx.beginPath();
    ctx.arc(ox, oy, 26, 0, Math.PI * 2);
    ctx.fillStyle = "rgba(15,23,42,0.42)";
    ctx.fill();
    ctx.strokeStyle = "rgba(251,191,36,0.45)";
    ctx.lineWidth = 1;
    ctx.stroke();

    const tipX = ox + sx * len;
    const tipY = oy + sz * len;
    ctx.beginPath();
    ctx.moveTo(ox - sx * 10, oy - sz * 10);
    ctx.lineTo(tipX, tipY);
    ctx.strokeStyle = pal.sun;
    ctx.lineWidth = 2.2;
    ctx.stroke();
    drawArrowHead(ctx, ox, oy, tipX, tipY, 7, pal.sun);

    ctx.fillStyle = pal.sun;
    ctx.font = "bold 10px monospace";
    ctx.textAlign = "center";
    ctx.fillText("SUN " + Math.round(az) + "°/" + Math.round(el) + "°", ox, oy + 38);
    ctx.restore();

    // 42-degree anti-solar Rainbow arc indicator when rainbow_arc is active
    if (lighting.rainbow_arc && camPos) {
      const antiAng = Math.atan2(-sz, -sx);
      const cp = worldToScreen(camPos[0], camPos[2], vp);
      const rArc = Math.max(70, Math.min(vp.w, vp.h) * 0.36);
      const halfSpan = (42 * Math.PI) / 180;
      const colors = ["#ef4444", "#f97316", "#eab308", "#22c55e", "#3b82f6", "#a855f7"];
      ctx.save();
      ctx.globalAlpha = 0.55;
      colors.forEach((col, ci) => {
        ctx.beginPath();
        ctx.arc(cp.x, cp.y, rArc + ci * 2.5, antiAng - halfSpan, antiAng + halfSpan);
        ctx.strokeStyle = col;
        ctx.lineWidth = 2.2;
        ctx.stroke();
      });
      const lblX = cp.x + Math.cos(antiAng) * (rArc + 20);
      const lblY = cp.y + Math.sin(antiAng) * (rArc + 20);
      ctx.globalAlpha = 0.95;
      ctx.fillStyle = "#fde047";
      ctx.font = "bold 10.5px sans-serif";
      ctx.textAlign = "center";
      ctx.fillText("42° RAINBOW ARC", lblX, lblY);
      ctx.restore();
    }
  }

  function drawCamera(ctx, cam, editPhase, aspect, vp, pal) {
    if (!cam) return;
    const useEnd = editPhase === "end";
    const pos = (useEnd ? cam.end_pos : cam.start_pos) || [0, 1.6, 5];
    const look = (useEnd ? cam.end_look_at : cam.start_look_at) || [0, 1.4, 0];
    const focal = Math.max(10, Number(cam.focal_mm) || 35);
    const pCam = worldToScreen(pos[0], pos[2], vp);
    const pLook = worldToScreen(look[0], look[2], vp);
    const ang = Math.atan2(pLook.y - pCam.y, pLook.x - pCam.x);

    // Horizontal FOV from 24mm vertical sensor gate & aspect ratio
    const tanV = 12.0 / focal;
    const halfFov = Math.atan(tanV * (aspect || 16 / 9));
    const coneLen = Math.max(90, Math.hypot(pLook.x - pCam.x, pLook.y - pCam.y) * 1.15);

    ctx.save();
    // FOV cone
    ctx.beginPath();
    ctx.moveTo(pCam.x, pCam.y);
    ctx.lineTo(pCam.x + Math.cos(ang - halfFov) * coneLen, pCam.y + Math.sin(ang - halfFov) * coneLen);
    ctx.lineTo(pCam.x + Math.cos(ang + halfFov) * coneLen, pCam.y + Math.sin(ang + halfFov) * coneLen);
    ctx.closePath();
    ctx.fillStyle = pal.camFill;
    ctx.fill();
    ctx.strokeStyle = "rgba(234,179,8,0.45)";
    ctx.lineWidth = 1.2;
    ctx.stroke();

    // Dashed line to Look-At reticle
    ctx.beginPath();
    ctx.setLineDash([5, 4]);
    ctx.moveTo(pCam.x, pCam.y);
    ctx.lineTo(pLook.x, pLook.y);
    ctx.strokeStyle = pal.cam;
    ctx.lineWidth = 1.5;
    ctx.stroke();
    ctx.setLineDash([]);

    // Look-At reticle
    ctx.beginPath();
    ctx.arc(pLook.x, pLook.y, 7, 0, Math.PI * 2);
    ctx.strokeStyle = pal.cam;
    ctx.lineWidth = 2;
    ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(pLook.x - 10, pLook.y);
    ctx.lineTo(pLook.x + 10, pLook.y);
    ctx.moveTo(pLook.x, pLook.y - 10);
    ctx.lineTo(pLook.x, pLook.y + 10);
    ctx.stroke();
    ctx.fillStyle = pal.cam;
    ctx.font = "bold 10px sans-serif";
    ctx.fillText("LOOK-AT", pLook.x + 11, pLook.y + 3);

    // Camera yellow triangle
    ctx.save();
    ctx.translate(pCam.x, pCam.y);
    ctx.rotate(ang);
    ctx.beginPath();
    ctx.moveTo(13, 0);
    ctx.lineTo(-10, -9);
    ctx.lineTo(-10, 9);
    ctx.closePath();
    ctx.fillStyle = pal.cam;
    ctx.fill();
    ctx.strokeStyle = "#0f172a";
    ctx.lineWidth = 1.5;
    ctx.stroke();
    ctx.restore();

    ctx.fillStyle = pal.cam;
    ctx.font = "bold 10.5px monospace";
    ctx.fillText("CAM " + Math.round(focal) + "mm", pCam.x + 14, pCam.y - 8);
    ctx.restore();
  }

  function drawCharDot(ctx, pos, yawDeg, rPx, fill, stroke, label, isSelected) {
    const yawRad = ((Number(yawDeg) || 0) * Math.PI) / 180;
    // Matches vcue_block::yaw_to_forward: dx = sin(r), dz = cos(r)
    const fx = Math.sin(yawRad);
    const fz = Math.cos(yawRad);

    ctx.save();
    if (isSelected) {
      ctx.beginPath();
      ctx.arc(pos.x, pos.y, rPx + 5, 0, Math.PI * 2);
      ctx.strokeStyle = "rgba(255,255,255,0.65)";
      ctx.lineWidth = 2;
      ctx.stroke();
    }
    ctx.beginPath();
    ctx.arc(pos.x, pos.y, rPx, 0, Math.PI * 2);
    ctx.fillStyle = fill;
    ctx.fill();
    ctx.strokeStyle = stroke;
    ctx.lineWidth = 2;
    ctx.stroke();

    // Facing arrow
    const ax = pos.x + fx * (rPx + 14);
    const ay = pos.y + fz * (rPx + 14);
    ctx.beginPath();
    ctx.moveTo(pos.x, pos.y);
    ctx.lineTo(ax, ay);
    ctx.strokeStyle = stroke;
    ctx.lineWidth = 2.2;
    ctx.stroke();
    drawArrowHead(ctx, pos.x, pos.y, ax, ay, 7, stroke);

    if (label) {
      ctx.fillStyle = "#ffffff";
      ctx.font = "bold 11px sans-serif";
      ctx.textAlign = "center";
      ctx.fillText(label, pos.x, pos.y - rPx - 6);
    }
    ctx.restore();
  }

  function drawCharacters(ctx, chars, selectedCharIdx, editPhase, vp, pal) {
    if (!Array.isArray(chars)) return;
    chars.forEach((ch, idx) => {
      const sp = ch.start_pos || [0, 0, 0];
      const ep = ch.end_pos || sp;
      const pS = worldToScreen(sp[0], sp[2], vp);
      const pE = worldToScreen(ep[0], ep[2], vp);
      const rPx = Math.max(9, Math.min(18, ((Number(ch.body_width_m) || 0.48) * 0.5) * vp.ppm));
      const moved = Math.hypot(ep[0] - sp[0], ep[2] - sp[2]) > 0.05;
      const isSel = idx === selectedCharIdx;
      const name = ch.label || ch.character_id || ("Char " + (idx + 1));

      if (moved) {
        ctx.save();
        ctx.beginPath();
        ctx.setLineDash([6, 4]);
        ctx.moveTo(pS.x, pS.y);
        ctx.lineTo(pE.x, pE.y);
        ctx.strokeStyle = pal.charEnd;
        ctx.lineWidth = 2;
        ctx.stroke();
        ctx.setLineDash([]);
        drawArrowHead(ctx, pS.x, pS.y, pE.x, pE.y, 8, pal.charEnd);
        ctx.restore();

        drawCharDot(ctx, pE, ch.end_yaw_deg, Math.max(8, rPx - 1), "rgba(168,85,247,0.85)", "#e9d5ff", name + " (End)", isSel && editPhase === "end");
      } else if (editPhase === "end" && isSel) {
        drawCharDot(ctx, pE, ch.end_yaw_deg, rPx, "rgba(168,85,247,0.9)", "#f3e8ff", name + " (End)", true);
      }

      if (!(editPhase === "end" && isSel && !moved)) {
        drawCharDot(ctx, pS, ch.start_yaw_deg, rPx, pal.charStart, "#dbeafe", name, isSel && editPhase === "start");
      }
    });
  }

  function mountStage(opts) {
    const canvas = document.getElementById("blocking-stage-canvas");
    if (!canvas) return;
    const wrap = canvas.parentElement;
    const rect = wrap.getBoundingClientRect();
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = Math.max(300, Math.floor(rect.width || 620));
    const h = Math.max(260, Math.floor(rect.height || 430));
    canvas.width = Math.floor(w * dpr);
    canvas.height = Math.floor(h * dpr);
    const ctx = canvas.getContext("2d");
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    const bState = V.S.blocking;
    const vp = {
      w,
      h,
      cx: w / 2,
      cy: h / 2,
      ppm: bState.pxPerMeter || 38,
      panX: bState.panX || 0,
      panZ: bState.panZ != null ? bState.panZ : -2.0
    };

    const blk = opts.blocking;
    const setObj = opts.setObj;
    const aspect = opts.aspect || 16 / 9;

    function redraw() {
      const pal = getPalette();
      drawGrid(ctx, vp, pal);
      drawSetElements(ctx, setObj, bState.selectedElId, vp, pal);
      const activeCamPos = (bState.editPhase === "end" ? blk.camera.end_pos : blk.camera.start_pos) || [0, 1.6, 5];
      drawSunAndRainbow(ctx, blk.lighting, activeCamPos, vp, pal);
      drawCamera(ctx, blk.camera, bState.editPhase, aspect, vp, pal);
      let selCharIdx = bState.selectedCharIdx;
      if (bState.selectedCharId) {
        const list = blk.characters || [];
        let seen = 0, want = bState.selectedCharOcc || 0;
        selCharIdx = -1;
        for (let i = 0; i < list.length; i++) {
          if (list[i].character_id === bState.selectedCharId) {
            if (seen === want) { selCharIdx = i; break; }
            seen++;
          }
        }
        if (selCharIdx < 0) selCharIdx = 0;
      }
      drawCharacters(ctx, blk.characters, selCharIdx, bState.editPhase, vp, pal);
    }

    redraw();

    let drag = null;

    function hitTest(sx, sy) {
      const camPos = (bState.editPhase === "end" ? blk.camera.end_pos : blk.camera.start_pos) || [0, 1.6, 5];
      const camLook = (bState.editPhase === "end" ? blk.camera.end_look_at : blk.camera.start_look_at) || [0, 1.4, 0];
      const pCam = worldToScreen(camPos[0], camPos[2], vp);
      if (Math.hypot(sx - pCam.x, sy - pCam.y) <= 16) return { kind: "cam_pos" };
      const pLook = worldToScreen(camLook[0], camLook[2], vp);
      if (Math.hypot(sx - pLook.x, sy - pLook.y) <= 15) return { kind: "cam_look" };

      const chars = blk.characters || [];
      // Prefer active edit phase handle first, then opposite endpoint
      for (let idx = chars.length - 1; idx >= 0; idx--) {
        const ch = chars[idx];
        const priPos = bState.editPhase === "end" ? (ch.end_pos || ch.start_pos) : ch.start_pos;
        const pPri = worldToScreen(priPos[0], priPos[2], vp);
        if (Math.hypot(sx - pPri.x, sy - pPri.y) <= 16) {
          return { kind: "char", idx, phase: bState.editPhase };
        }
        const altPhase = bState.editPhase === "end" ? "start" : "end";
        const altPos = altPhase === "end" ? (ch.end_pos || ch.start_pos) : ch.start_pos;
        const pAlt = worldToScreen(altPos[0], altPos[2], vp);
        if (Math.hypot(sx - pAlt.x, sy - pAlt.y) <= 15) {
          return { kind: "char", idx, phase: altPhase };
        }
      }

      if (setObj && Array.isArray(setObj.elements)) {
        const wPt = screenToWorld(sx, sy, vp);
        for (let i = setObj.elements.length - 1; i >= 0; i--) {
          const el = setObj.elements[i];
          const p = el.position || [0, 0, 0];
          const sz = el.size || [1, 1, 1];
          if (Math.abs(wPt.x - p[0]) <= Math.abs(sz[0]) * 0.55 && Math.abs(wPt.z - p[2]) <= Math.abs(sz[2]) * 0.55) {
            return { kind: "element", id: el.id };
          }
        }
      }
      return { kind: "pan", startSx: sx, startSy: sy, origPanX: vp.panX, origPanZ: vp.panZ };
    }

    canvas.onpointerdown = (ev) => {
      const r = canvas.getBoundingClientRect();
      const sx = ev.clientX - r.left;
      const sy = ev.clientY - r.top;
      const hit = hitTest(sx, sy);
      if (hit.kind === "element") {
        bState.selectedElId = hit.id;
        if (opts.onSelectElement) opts.onSelectElement(hit.id);
        return;
      }
      drag = hit;
      drag.moved = false;
      if (hit.kind === "char") {
        bState.selectedCharIdx = hit.idx;
        const list = blk.characters || [];
        const picked = list[hit.idx];
        bState.selectedCharId = picked ? picked.character_id : null;
        bState.selectedCharOcc = picked ? list.slice(0, hit.idx).filter((c) => c.character_id === picked.character_id).length : 0;
      }
      canvas.setPointerCapture(ev.pointerId);
    };

    canvas.onpointermove = (ev) => {
      const r = canvas.getBoundingClientRect();
      const sx = ev.clientX - r.left;
      const sy = ev.clientY - r.top;
      const wPt = screenToWorld(sx, sy, vp);
      const readout = document.getElementById("stage-pointer-readout");
      if (readout) readout.textContent = "X " + round2(wPt.x).toFixed(2) + "m | Z " + round2(wPt.z).toFixed(2) + "m";
      if (!drag) return;
      drag.moved = true;
      const rx = round2(wPt.x);
      const rz = round2(wPt.z);

      if (drag.kind === "pan") {
        vp.panX = drag.origPanX - (sx - drag.startSx) / vp.ppm;
        vp.panZ = drag.origPanZ - (sy - drag.startSy) / vp.ppm;
        bState.panX = vp.panX;
        bState.panZ = vp.panZ;
      } else if (drag.kind === "cam_pos") {
        if (bState.editPhase === "end") {
          blk.camera.end_pos = [rx, blk.camera.end_pos[1], rz];
        } else {
          const synced = Math.hypot(blk.camera.end_pos[0] - blk.camera.start_pos[0], blk.camera.end_pos[2] - blk.camera.start_pos[2]) < 0.01;
          blk.camera.start_pos = [rx, blk.camera.start_pos[1], rz];
          if (synced) blk.camera.end_pos = [rx, blk.camera.end_pos[1], rz];
        }
      } else if (drag.kind === "cam_look") {
        if (bState.editPhase === "end") {
          blk.camera.end_look_at = [rx, blk.camera.end_look_at[1], rz];
        } else {
          const synced = Math.hypot(blk.camera.end_look_at[0] - blk.camera.start_look_at[0], blk.camera.end_look_at[2] - blk.camera.start_look_at[2]) < 0.01;
          blk.camera.start_look_at = [rx, blk.camera.start_look_at[1], rz];
          if (synced) blk.camera.end_look_at = [rx, blk.camera.end_look_at[1], rz];
        }
      } else if (drag.kind === "char") {
        const ch = blk.characters[drag.idx];
        if (ch) {
          if (drag.phase === "end") {
            ch.end_pos = [rx, ch.end_pos[1], rz];
          } else {
            const synced = Math.hypot(ch.end_pos[0] - ch.start_pos[0], ch.end_pos[2] - ch.start_pos[2]) < 0.01;
            ch.start_pos = [rx, ch.start_pos[1], rz];
            if (synced) ch.end_pos = [rx, ch.end_pos[1], rz];
          }
        }
      }
      redraw();
    };

    const finishDrag = () => {
      if (!drag) return;
      const done = drag;
      drag = null;
      if (done.kind === "pan") return;
      if (done.moved && opts.onCommit) {
        opts.onCommit(blk);
      } else if (done.kind === "char" && opts.onSelectChar) {
        opts.onSelectChar(done.idx);
      }
    };

    canvas.onpointerup = finishDrag;
    canvas.onpointercancel = finishDrag;
    canvas.onwheel = (ev) => {
      ev.preventDefault();
      const factor = ev.deltaY < 0 ? 1.12 : 0.89;
      vp.ppm = Math.max(12, Math.min(120, vp.ppm * factor));
      bState.pxPerMeter = vp.ppm;
      redraw();
    };
  }

  const MODES = [
    { id: "none", key: "blocking.mode.none", fb: "None" },
    { id: "animatic_2d", key: "blocking.mode.animatic_2d", fb: "2D Animatic" },
    { id: "stage_3d", key: "blocking.mode.stage_3d", fb: "3D Stage" },
    { id: "blender_3d", key: "blocking.mode.blender_3d", fb: "Blender 3D" }
  ];

  const ELEMENT_KINDS = [
    "architecture", "doorway", "altar", "shelter", "prop", "occlusion_volume", "landmark"
  ];

  function poseLabel(id) {
    const fallbacks = {
      standing: "Standing", looking_up: "Looking Up",
      walking_backward_cloak: "Walking Backward (Cloak)", kneeling: "Kneeling",
      sitting: "Sitting", proclaiming: "Proclaiming",
      resting_aged: "Resting Aged", custom: "Custom"
    };
    return V.t("blocking.pose." + String(id || "standing"), fallbacks[id] || id);
  }

  function modeLabel(mode) {
    const m = MODES.find((x) => x.id === mode) || MODES[0];
    return V.t(m.key, m.fb);
  }

  function cloneJson(obj) {
    return JSON.parse(JSON.stringify(obj));
  }

  function defaultBlocking(proj, shot) {
    const firstSet = (proj.sets || [])[0];
    const groundY = firstSet ? (Number(firstSet.ground_y) || 0) : 0;
    const sheets = proj.sheets || [];
    const sids = (shot && shot.sheet_ids) || [];
    const chars = sids.map((sid, idx) => {
      const sh = sheets.find((x) => x.id === sid);
      const x = sids.length <= 1 ? 0 : -0.45 * (sids.length - 1) + idx * 0.9;
      return {
        character_id: sid, label: (sh && sh.character_id) || sid,
        start_pos: [x, groundY, 0], start_yaw_deg: 0, start_pose: "standing",
        end_pos: [x, groundY, 0], end_yaw_deg: 0, end_pose: "standing",
        custom_pose_note: "", height_m: 1.72, body_width_m: 0.48, is_speaking: false
      };
    });
    return {
      mode: "none",
      set_id: firstSet ? firstSet.id : null,
      characters: chars,
      camera: { start_pos: [0, 1.6, 5], start_look_at: [0, 1.4, 0], end_pos: [0, 1.6, 5], end_look_at: [0, 1.4, 0], focal_mm: 35 },
      lighting: { sun_azimuth_deg: 145, sun_elevation_deg: 28, mood: "", rainbow_arc: false },
      animatic_2d: { keyframes: [], external_clip: null, rendered_animatic: null, motion_pan_zoom: false },
      passes: { blend_file: null, viewport_png: null, depth_png: null, pose_png: null, routed_sheet_views: {} },
      override_geometry_gate: false,
      notes: ""
    };
  }

  function getShotBlocking(proj, shot) {
    return (shot && shot.blocking) ? cloneJson(shot.blocking) : defaultBlocking(proj, shot);
  }

  function evalForShot(d, shot, fallbackIdx) {
    const evals = d.blocking_evals || [];
    const rawShots = (d.project && d.project.shots) || [];
    const rawIdx = shot ? rawShots.findIndex((s) => s.id === shot.id) : -1;
    return evals[rawIdx >= 0 ? rawIdx : fallbackIdx] || { all_passed: true, checks: [], routed_views: [], prompt_spatial_hint: "" };
  }

  function routedViewText(ev, charId) {
    const rv = (ev.routed_views || []).find((r) => r.character_id === charId);
    if (!rv) return "";
    const pPct = Math.round((Number(rv.primary_weight) || 1) * 100);
    if (rv.secondary_angle) {
      const sPct = Math.round((Number(rv.secondary_weight) || 0) * 100);
      return rv.primary_angle + " " + pPct + "% + " + rv.secondary_angle + " " + sPct + "%";
    }
    return rv.primary_angle + " " + pPct + "%";
  }

  V.BlockingStage = {
    mountStage, MODES, ELEMENT_KINDS, poseLabel, modeLabel,
    cloneJson, defaultBlocking, getShotBlocking, evalForShot, routedViewText
  };
})();
"#####;
