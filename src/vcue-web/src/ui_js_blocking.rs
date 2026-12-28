//! Tab 3 (`3. Blocking`) progressive 2D/3D spatial blocking studio UI embedded in pure Rust.
//!
//! Delivers:
//! - Horizontally scrollable All-Shots Strip with mode badges & live spatial gate dots
//! - 4-Stage Escalation Segmented Control (`None | 2D Animatic | 3D Stage | Blender 3D`)
//! - Mode 1: 2D Animatic Experiment Panel (keyframes, pan/zoom toggle, render MP4, V2V clip import)
//! - Mode 2 & 3: Interactive Top-Down 3D Spatial Stage (`BlockingStage`), Shared Set & Element Editor,
//!   Characters & Key Poses + 4-View Sheet Angle Routing, Camera & Lighting + 42-deg Rainbow Arc,
//!   Live Spatial Constraint Gate + copyable Prompt Spatial Hint, and Blender 5.2/4.x Precision Pass Gallery.

pub const JS_BLOCKING: &str = r#####"(function () {
  const V = window.VCUE;
  const { S, esc, t, baseName, mediaUrl, orderedShots, shotPayload, toast, apiPost, openPicker, render } = V;
  const {
    MODES, ELEMENT_KINDS, poseLabel, modeLabel, cloneJson, getShotBlocking, evalForShot, routedViewText
  } = V.BlockingStage;

  function fmtNum(v) {
    const n = Number(v || 0);
    return isFinite(n) ? Number(n.toFixed(2)) : 0;
  }

  function render2dPanel(d, selIdx, blk) {
    const a2d = blk.animatic_2d || { keyframes: [], motion_pan_zoom: false };
    const kfs = a2d.keyframes || [];
    const rendered = a2d.rendered_animatic;
    const extClip = a2d.external_clip;
    const activeVid = rendered || extClip;
    const vidLabel = rendered
      ? t("blocking.animatic.rendered_preview", "Rendered 2D Animatic")
      : t("blocking.animatic.external_preview", "Normalized V2V Guidance Clip");

    return '<section class="card">' +
      '<div class="section-head">' +
        '<div><h3 class="section-title">' + esc(t("blocking.animatic.title", "2D Animatic Experiment & V2V Clip")) + "</h3>" +
        '<div class="section-sub">' + kfs.length + ' keyframe(s)</div></div>' +
        '<div class="row">' +
          '<label class="inline-check"><input type="checkbox" data-change="blk-2d-panzoom" data-shot-idx="' + selIdx + '" ' + (a2d.motion_pan_zoom ? "checked" : "") + " />" +
            esc(t("blocking.animatic.pan_zoom", "Pan/Zoom Motion")) + "</label>" +
          '<button class="btn btn-sm" data-act="blk-2d-add-kf" data-shot-idx="' + selIdx + '" ' + (d.is_demo ? "disabled" : "") + ">" + esc(t("blocking.animatic.add_kf", "+ Add Keyframe")) + "</button>" +
          '<button class="btn btn-sm btn-primary" data-act="blk-2d-render" data-shot-idx="' + selIdx + '" ' + (kfs.length === 0 || d.is_demo ? "disabled" : "") + ">" + esc(t("blocking.animatic.render", "Render 2D Animatic")) + "</button>" +
          '<button class="btn btn-sm" data-act="blk-2d-import-clip" data-shot-idx="' + selIdx + '" ' + (d.is_demo ? "disabled" : "") + ">" + esc(t("blocking.animatic.import_clip", "Import 2D Clip (V2V)")) + "</button>" +
        "</div>" +
      "</div>" +
      '<div class="animatic-grid">' +
        '<div>' +
          (kfs.length === 0
            ? '<div class="card-subtle section-sub">' + esc(t("blocking.animatic.empty_kfs", "No 2D keyframes yet.")) + "</div>"
            : '<div class="kf-strip">' +
                kfs.map((kf, ki) =>
                  '<div class="kf-card">' +
                    (!d.is_demo && kf.path
                      ? '<img class="kf-thumb" src="' + esc(mediaUrl(kf.path, kf.sha256)) + '" alt="KF ' + (ki + 1) + '" />'
                      : '<div class="kf-thumb"></div>') +
                    '<div class="kf-foot">' +
                      '<span class="mono">#' + (ki + 1) + "</span>" +
                      '<button class="btn btn-xs btn-danger" data-act="blk-2d-rm-kf" data-shot-idx="' + selIdx + '" data-kf-idx="' + ki + '" title="Remove">×</button>' +
                    "</div>" +
                  "</div>"
                ).join("") +
              "</div>") +
        "</div>" +
        '<div style="display:flex;flex-direction:column;gap:8px">' +
          (activeVid && activeVid.path && !d.is_demo
            ? '<div class="row-between"><span class="pill pill-ok">' + esc(vidLabel) + '</span><span class="mono section-sub">' + esc(baseName(activeVid.path)) + "</span></div>" +
              '<div class="video-player-box"><video controls preload="metadata" src="' + esc(mediaUrl(activeVid.path, activeVid.sha256)) + '"></video></div>' +
              (rendered && extClip && extClip.path
                ? '<div class="section-sub mono">V2V Clip: ' + esc(baseName(extClip.path)) + "</div>"
                : "")
            : '<div class="card-subtle section-sub">' + esc(t("blocking.animatic.no_video", "Render keyframes or import a 2D MP4 clip to preview.")) + "</div>") +
        "</div>" +
      "</div>" +
    "</section>";
  }

  function renderSetEditor(proj, selIdx, blk) {
    const sets = proj.sets || [];
    const activeSet = sets.find((s) => s.id === blk.set_id) || null;
    const bState = S.blocking;
    const els = activeSet ? (activeSet.elements || []) : [];
    const selEl = els.find((e) => e.id === bState.selectedElId) || els[0] || null;
    if (selEl) bState.selectedElId = selEl.id;

    return '<section class="card" style="display:flex;flex-direction:column;gap:10px">' +
      '<div class="row-between">' +
        '<h3 class="section-title">' + esc(t("blocking.set.title", "Shared Spatial Set & Elements")) + "</h3>" +
        '<div class="row">' +
          '<select style="width:auto;min-width:190px" data-change="blk-set-select" data-shot-idx="' + selIdx + '">' +
            '<option value=""' + (!blk.set_id ? " selected" : "") + ">" + esc(t("blocking.set.none", "(No Shared Set)")) + "</option>" +
            sets.map((st) =>
              '<option value="' + esc(st.id) + '"' + (st.id === blk.set_id ? " selected" : "") + ">" + esc(st.name || st.id) + " (" + (st.elements || []).length + ")</option>"
            ).join("") +
          "</select>" +
          '<button class="btn btn-xs btn-primary" data-act="blk-set-new-toggle">' + esc(t("blocking.set.new", "+ New Set")) + "</button>" +
          (activeSet ? '<button class="btn btn-xs btn-danger" data-act="blk-set-delete" data-set-id="' + esc(activeSet.id) + '">' + esc(t("blocking.set.delete", "Delete Set")) + "</button>" : "") +
        "</div>" +
      "</div>" +
      (bState.showNewSet
        ? '<div class="set-el-form">' +
            '<div class="compact-grid-2">' +
              '<input id="blk-new-set-id" type="text" placeholder="set_courtyard" />' +
              '<input id="blk-new-set-name" type="text" placeholder="Stone Courtyard" />' +
            "</div>" +
            '<div class="row"><button class="btn btn-xs btn-primary" data-act="blk-set-create" data-shot-idx="' + selIdx + '">Create & Attach Set</button>' +
            '<button class="btn btn-xs" data-act="blk-set-new-toggle">Cancel</button></div>' +
          "</div>"
        : "") +
      (activeSet
        ? '<div class="row-between">' +
            '<span class="section-sub mono">' + esc(activeSet.id) + " | ground_y=" + esc(fmtNum(activeSet.ground_y)) + "m</span>" +
            '<button class="btn btn-xs" data-act="blk-el-add" data-set-id="' + esc(activeSet.id) + '">' + esc(t("blocking.set.add_element", "+ Add Element")) + "</button>" +
          "</div>" +
          (els.length === 0
            ? '<div class="section-sub">' + esc(t("blocking.set.empty_elements", "No elements in this set yet.")) + "</div>"
            : '<div class="set-el-list">' +
                els.map((el) =>
                  '<div class="set-el-row' + (selEl && selEl.id === el.id ? " selected" : "") + '" data-act="blk-el-select" data-el-id="' + esc(el.id) + '">' +
                    '<div class="row">' +
                      '<span class="pill ' + (el.is_hidden_volume ? "pill-danger" : "pill-standard") + '">' + esc(el.kind) + "</span>" +
                      '<strong>' + esc(el.name || el.id) + "</strong>" +
                      (el.is_hidden_volume ? '<span class="pill pill-danger">HIDDEN</span>' : "") +
                    "</div>" +
                    '<div class="row">' +
                      '<span class="mono section-sub">(' + (el.position || [0, 0, 0]).map((n) => Number(n).toFixed(1)).join(",") + ")</span>" +
                      '<button class="btn btn-xs btn-danger" data-act="blk-el-delete" data-set-id="' + esc(activeSet.id) + '" data-el-id="' + esc(el.id) + '">×</button>' +
                    "</div>" +
                  "</div>"
                ).join("") +
              "</div>" +
              (selEl
                ? '<div class="set-el-form">' +
                    '<div class="compact-grid-2">' +
                      '<div><label class="field-label">Name</label><input id="blk-el-name" type="text" value="' + esc(selEl.name || "") + '" /></div>' +
                      '<div><label class="field-label">Kind</label><select id="blk-el-kind">' +
                        ELEMENT_KINDS.map((k) => '<option value="' + k + '"' + (selEl.kind === k ? " selected" : "") + ">" + k + "</option>").join("") +
                      "</select></div>" +
                    "</div>" +
                    '<div class="compact-grid-3">' +
                      '<div><label class="field-label">Pos X</label><input id="blk-el-px" type="number" step="0.1" value="' + esc(fmtNum((selEl.position || [0, 0, 0])[0])) + '" /></div>' +
                      '<div><label class="field-label">Pos Y</label><input id="blk-el-py" type="number" step="0.1" value="' + esc(fmtNum((selEl.position || [0, 0, 0])[1])) + '" /></div>' +
                      '<div><label class="field-label">Pos Z</label><input id="blk-el-pz" type="number" step="0.1" value="' + esc(fmtNum((selEl.position || [0, 0, 0])[2])) + '" /></div>' +
                    "</div>" +
                    '<div class="compact-grid-3">' +
                      '<div><label class="field-label">Size W(X)</label><input id="blk-el-sx" type="number" step="0.1" min="0.1" value="' + esc(fmtNum((selEl.size || [1, 1, 1])[0])) + '" /></div>' +
                      '<div><label class="field-label">Size H(Y)</label><input id="blk-el-sy" type="number" step="0.1" min="0.1" value="' + esc(fmtNum((selEl.size || [1, 1, 1])[1])) + '" /></div>' +
                      '<div><label class="field-label">Size D(Z)</label><input id="blk-el-sz" type="number" step="0.1" min="0.1" value="' + esc(fmtNum((selEl.size || [1, 1, 1])[2])) + '" /></div>' +
                    "</div>" +
                    '<div class="row-between">' +
                      '<div class="row">' +
                        '<label class="field-label" style="margin:0">Yaw</label>' +
                        '<input id="blk-el-yaw" type="number" step="5" style="width:74px" value="' + esc(fmtNum(selEl.yaw_deg)) + '" />' +
                        '<label class="inline-check"><input id="blk-el-hidden" type="checkbox" ' + (selEl.is_hidden_volume ? "checked" : "") + " />" + esc(t("blocking.set.hidden_volume", "Hidden Volume")) + "</label>" +
                      "</div>" +
                      '<button class="btn btn-xs btn-primary" data-act="blk-el-save" data-set-id="' + esc(activeSet.id) + '" data-el-id="' + esc(selEl.id) + '">' + esc(t("blocking.set.save", "Save Set")) + "</button>" +
                    "</div>" +
                  "</div>"
                : ""))
        : '<div class="section-sub">Select or create a Shared Spatial Set to place architecture, doorways, altars, and hidden volumes.</div>') +
    "</section>";
  }

  function renderInspector(d, proj, selIdx, blk, ev) {
    const presets = (d.pose_presets && d.pose_presets.length > 0)
      ? d.pose_presets
      : ["standing", "looking_up", "walking_backward_cloak", "kneeling", "sitting", "proclaiming", "resting_aged", "custom"].map((id) => ({ id, description: "" }));
    const sheets = proj.sheets || [];
    const chars = blk.characters || [];
    const bState = S.blocking;
    const cam = blk.camera || { start_pos: [0, 1.6, 5], start_look_at: [0, 1.4, 0], end_pos: [0, 1.6, 5], end_look_at: [0, 1.4, 0], focal_mm: 35 };
    const light = blk.lighting || { sun_azimuth_deg: 145, sun_elevation_deg: 28, rainbow_arc: false };
    const blender = d.blender || { found: false };
    const passes = blk.passes || {};
    const cfgBin = (d.prefs && d.prefs.blender_bin) || "";

    const charsCard =
      '<section class="card" style="display:flex;flex-direction:column;gap:9px">' +
        '<div class="row-between">' +
          '<h3 class="section-title">' + esc(t("blocking.chars.title", "Characters & Key Poses")) + "</h3>" +
          '<div class="row">' +
            '<select id="blk-add-char-sel" style="width:auto;max-width:150px">' +
              sheets.map((sh) => '<option value="' + esc(sh.id) + '">' + esc(sh.character_id || sh.id) + "</option>").join("") +
              '<option value="__custom__">Custom Character</option>' +
            "</select>" +
            '<button class="btn btn-xs btn-primary" data-act="blk-char-add" data-shot-idx="' + selIdx + '">' + esc(t("blocking.chars.add", "+ Add")) + "</button>" +
          "</div>" +
        "</div>" +
        (chars.length === 0
          ? '<div class="section-sub">' + esc(t("blocking.chars.empty", "No characters placed in this shot yet.")) + "</div>"
          : chars.map((ch, ci) => {
              const route = routedViewText(ev, ch.character_id);
              const isEnd = bState.editPhase === "end";
              const pos = (isEnd ? ch.end_pos : ch.start_pos) || [0, 0, 0];
              const yaw = isEnd ? (ch.end_yaw_deg || 0) : (ch.start_yaw_deg || 0);
              return '<div class="char-block-card' + (ci === bState.selectedCharIdx ? " selected" : "") + '">' +
                '<div class="row-between">' +
                  '<div class="row">' +
                    '<button class="btn btn-xs btn-ghost" style="padding:2px 4px;font-weight:700;color:var(--text)" data-act="blk-char-select" data-char-idx="' + ci + '">' + esc(ch.label || ch.character_id) + "</button>" +
                    (route ? '<span class="routed-badge" title="' + esc(t("blocking.chars.routed_view", "4-View Route")) + '">' + esc(route) + "</span>" : "") +
                  "</div>" +
                  '<button class="btn btn-xs btn-danger" data-act="blk-char-remove" data-shot-idx="' + selIdx + '" data-char-idx="' + ci + '">×</button>' +
                "</div>" +
                '<div class="compact-grid-2">' +
                  '<div><label class="field-label">' + esc(t("blocking.chars.start_pose", "Start Pose")) + "</label>" +
                    '<select data-change="blk-char-field" data-shot-idx="' + selIdx + '" data-char-idx="' + ci + '" data-field="start_pose">' +
                      presets.map((pr) => '<option value="' + esc(pr.id) + '"' + (ch.start_pose === pr.id ? " selected" : "") + ">" + esc(poseLabel(pr.id)) + "</option>").join("") +
                    "</select></div>" +
                  '<div><label class="field-label">' + esc(t("blocking.chars.end_pose", "End Pose")) + "</label>" +
                    '<select data-change="blk-char-field" data-shot-idx="' + selIdx + '" data-char-idx="' + ci + '" data-field="end_pose">' +
                      presets.map((pr) => '<option value="' + esc(pr.id) + '"' + (ch.end_pose === pr.id ? " selected" : "") + ">" + esc(poseLabel(pr.id)) + "</option>").join("") +
                    "</select></div>" +
                "</div>" +
                '<div class="stage-coords-bar">' +
                  '<div><label class="field-label">' + (isEnd ? "End X" : "Start X") + '</label><input type="number" step="0.1" value="' + esc(fmtNum(pos[0])) + '" data-change="blk-char-coord" data-shot-idx="' + selIdx + '" data-char-idx="' + ci + '" data-axis="0" /></div>' +
                  '<div><label class="field-label">' + (isEnd ? "End Y" : "Start Y") + '</label><input type="number" step="0.05" value="' + esc(fmtNum(pos[1])) + '" data-change="blk-char-coord" data-shot-idx="' + selIdx + '" data-char-idx="' + ci + '" data-axis="1" /></div>' +
                  '<div><label class="field-label">' + (isEnd ? "End Z" : "Start Z") + '</label><input type="number" step="0.1" value="' + esc(fmtNum(pos[2])) + '" data-change="blk-char-coord" data-shot-idx="' + selIdx + '" data-char-idx="' + ci + '" data-axis="2" /></div>' +
                  '<div><label class="field-label">' + esc(t("blocking.chars.yaw", "Yaw")) + '°</label><input type="number" step="15" value="' + esc(fmtNum(yaw)) + '" data-change="blk-char-yaw" data-shot-idx="' + selIdx + '" data-char-idx="' + ci + '" /></div>' +
                "</div>" +
                '<input type="range" min="-180" max="180" step="5" value="' + esc(fmtNum(yaw)) + '" data-change="blk-char-yaw" data-shot-idx="' + selIdx + '" data-char-idx="' + ci + '" />' +
                (ch.start_pose === "custom" || ch.end_pose === "custom"
                  ? '<input type="text" value="' + esc(ch.custom_pose_note || "") + '" placeholder="Custom pose note..." data-blur="blk-char-note" data-orig="' + esc(ch.custom_pose_note || "") + '" data-shot-idx="' + selIdx + '" data-char-idx="' + ci + '" />'
                  : "") +
              "</div>";
            }).join("")) +
      "</section>";

    const camCard =
      '<section class="card" style="display:flex;flex-direction:column;gap:9px">' +
        '<div class="row-between">' +
          '<h3 class="section-title">' + esc(t("blocking.camera.title", "Camera & Lighting Rig")) + "</h3>" +
          '<button class="btn btn-xs btn-primary" data-act="blk-save-cam-light" data-shot-idx="' + selIdx + '">' + esc(t("blocking.camera.save", "Save Blocking")) + "</button>" +
        "</div>" +
        '<div class="compact-grid-3">' +
          '<div><label class="field-label">' + esc(t("blocking.camera.focal", "Focal (mm)")) + '</label><input id="blk-cam-focal" type="number" min="12" max="200" step="1" value="' + esc(fmtNum(cam.focal_mm || 35)) + '" /></div>' +
          '<div><label class="field-label">' + esc(t("blocking.camera.sun_az", "Sun Azimuth")) + '°</label><input id="blk-sun-az" type="number" min="0" max="360" step="5" value="' + esc(fmtNum(light.sun_azimuth_deg || 145)) + '" /></div>' +
          '<div><label class="field-label">' + esc(t("blocking.camera.sun_el", "Sun Elevation")) + '°</label><input id="blk-sun-el" type="number" min="0" max="90" step="2" value="' + esc(fmtNum(light.sun_elevation_deg || 28)) + '" /></div>' +
        "</div>" +
        '<div class="compact-grid-3">' +
          '<div><label class="field-label">' + (bState.editPhase === "end" ? "Cam End X" : "Cam X") + '</label><input id="blk-cam-x" type="number" step="0.2" value="' + esc(fmtNum(((bState.editPhase === "end" ? cam.end_pos : cam.start_pos) || [0, 1.6, 5])[0])) + '" /></div>' +
          '<div><label class="field-label">' + (bState.editPhase === "end" ? "Cam End Y" : "Cam Y") + '</label><input id="blk-cam-y" type="number" step="0.1" value="' + esc(fmtNum(((bState.editPhase === "end" ? cam.end_pos : cam.start_pos) || [0, 1.6, 5])[1])) + '" /></div>' +
          '<div><label class="field-label">' + (bState.editPhase === "end" ? "Cam End Z" : "Cam Z") + '</label><input id="blk-cam-z" type="number" step="0.2" value="' + esc(fmtNum(((bState.editPhase === "end" ? cam.end_pos : cam.start_pos) || [0, 1.6, 5])[2])) + '" /></div>' +
        "</div>" +
        '<label class="inline-check"><input id="blk-rainbow-arc" type="checkbox" ' + (light.rainbow_arc ? "checked" : "") + ' data-change="blk-toggle-rainbow" data-shot-idx="' + selIdx + '" />' +
          esc(t("blocking.camera.rainbow", "42° Anti-Solar Rainbow Arc")) + "</label>" +
      "</section>";

    const checks = ev.checks || [];
    const gateCard =
      '<section class="card" style="display:flex;flex-direction:column;gap:9px">' +
        '<div class="row-between">' +
          '<h3 class="section-title">' + esc(t("blocking.gate.title", "Live Spatial Constraint Gate")) + "</h3>" +
          '<span class="pill ' + (ev.all_passed ? "pill-ok" : "pill-danger") + '">' + esc(ev.all_passed ? t("blocking.gate.pass", "PASS") : t("blocking.gate.fail", "FAIL")) + "</span>" +
        "</div>" +
        '<div class="gate-checks-grid">' +
          checks.map((ck) =>
            '<span class="gate-chip ' + (ck.passed ? "pass" : "fail") + '" title="' + esc(ck.detail || "") + '">' +
              (ck.passed ? "PASS" : "FAIL") + " | " + esc(ck.label || ck.id) +
            "</span>"
          ).join("") +
        "</div>" +
        '<div>' +
          '<div class="row-between" style="margin-bottom:4px">' +
            '<label class="field-label" style="margin:0">' + esc(t("blocking.gate.hint_label", "Prompt Spatial Hint")) + "</label>" +
            '<button class="btn btn-xs" data-act="blk-copy-hint" data-hint="' + esc(ev.prompt_spatial_hint || "") + '">' + esc(t("blocking.gate.copy", "Copy")) + "</button>" +
          "</div>" +
          '<div class="hint-box">' + esc(ev.prompt_spatial_hint || "Camera 35mm") + "</div>" +
        "</div>" +
      "</section>";

    const passTiles = [
      { key: "viewport_png", label: t("blocking.blender.viewport", "Viewport") },
      { key: "depth_png", label: t("blocking.blender.depth", "Depth") },
      { key: "pose_png", label: t("blocking.blender.pose", "Pose") }
    ].filter((pt) => passes[pt.key] && passes[pt.key].path);

    const blenderBadge = blender.found
      ? '<span class="pill pill-ok">Blender ' + esc(blender.version || "OK") + "</span>"
      : '<span class="pill pill-warn">' + esc(t("blocking.blender.not_found", "Not Found")) + "</span>";

    const blenderCard =
      '<section class="card" style="display:flex;flex-direction:column;gap:9px">' +
        '<div class="row-between">' +
          '<h3 class="section-title">' + esc(t("blocking.blender.title", "Blender 5.2 / 4.x Precision Pass")) + "</h3>" +
          blenderBadge +
        "</div>" +
        '<div class="row" style="flex-wrap:nowrap">' +
          '<input id="blk-blender-bin" type="text" value="' + esc(cfgBin) + '" placeholder="' + esc(blender.path || t("blocking.blender.bin_path", "Blender Binary Path")) + '" />' +
          '<button class="btn btn-sm" data-act="blk-save-blender-bin">' + esc(t("blocking.blender.save_path", "Save Path")) + "</button>" +
        "</div>" +
        '<div class="row">' +
          '<button class="btn btn-sm btn-primary" data-act="blk-blender-render" data-shot-idx="' + selIdx + '" ' + (d.is_demo ? "disabled" : "") + ">" + esc(t("blocking.blender.render", "Build .blend & Render Passes")) + "</button>" +
          '<button class="btn btn-sm" data-act="blk-blender-open" data-shot-idx="' + selIdx + '" ' + (d.is_demo ? "disabled" : "") + ">" + esc(t("blocking.blender.open", "Open in Blender")) + "</button>" +
          '<button class="btn btn-sm" data-act="blk-blender-reimport" data-shot-idx="' + selIdx + '" ' + (d.is_demo || !passes.blend_file ? "disabled" : "") + ">" + esc(t("blocking.blender.reimport", "Re-import Passes")) + "</button>" +
        "</div>" +
        (passTiles.length > 0 && !d.is_demo
          ? '<div class="blender-gallery">' +
              passTiles.map((pt) => {
                const fref = passes[pt.key];
                const url = mediaUrl(fref.path, fref.sha256);
                return '<div class="blender-pass-tile" data-act="blk-open-lightbox" data-title="' + esc(pt.label) + '" data-url="' + esc(url) + '" title="' + esc(t("blocking.blender.zoom_hint", "Click image to zoom")) + '">' +
                  '<img src="' + esc(url) + '" alt="' + esc(pt.label) + '" />' +
                  '<div class="blender-pass-cap"><span>' + esc(pt.label) + '</span><span class="section-sub">Zoom</span></div>' +
                "</div>";
              }).join("") +
            "</div>"
          : '<div class="section-sub">' + esc(t("blocking.blender.no_passes", "No Blender passes rendered yet.")) + "</div>") +
      "</section>";

    return '<div class="inspector-col">' + charsCard + camCard + gateCard + blenderCard + "</div>";
  }

  function renderBlockingTab() {
    const d = S.data;
    const proj = d.project || {};
    const shots = orderedShots();
    if (shots.length === 0) {
      return '<div class="card"><div class="section-sub">' + esc(t("blocking.no_shot", "No shots in project yet.")) + "</div></div>";
    }
    const selIdx = Math.min(S.selectedShotIdx, shots.length - 1);
    const shot = shots[selIdx];
    const blk = getShotBlocking(proj, shot);
    const ev = evalForShot(d, shot, selIdx);
    const mode = blk.mode || "none";
    const bState = S.blocking;

    const stripHtml =
      '<div class="blocking-shot-strip" aria-label="All Shots Blocking Strip">' +
        shots.map((sh, i) => {
          const shMode = (sh.blocking && sh.blocking.mode) || "none";
          const shEval = evalForShot(d, sh, i);
          const pass = shEval.all_passed !== false;
          return '<div class="blocking-strip-card' + (i === selIdx ? " selected" : "") + '" data-act="shot-select" data-shot-idx="' + i + '">' +
            '<div class="row-between">' +
              '<span class="mono section-sub">ACT ' + (i + 1) + "</span>" +
              '<span class="gate-dot ' + (pass ? "pass" : "warn") + '" title="' + (pass ? "PASS" : "WARN") + '"></span>' +
            "</div>" +
            '<div class="shot-item-title" style="font-size:12.5px;margin:0">' + esc(sh.title || sh.id) + "</div>" +
            '<div class="row">' +
              '<span class="pill pill-mode-' + esc(shMode) + '">' + esc(modeLabel(shMode)) + "</span>" +
            "</div>" +
          "</div>";
        }).join("") +
      "</div>";

    const topBar =
      '<div class="card row-between">' +
        '<div class="row">' +
          '<strong style="font-size:14px">#' + (selIdx + 1) + " " + esc(shot.title || shot.id) + "</strong>" +
          '<div class="segmented" role="group" aria-label="' + esc(t("blocking.mode_label", "Escalation Stage")) + '">' +
            MODES.map((m) =>
              '<button class="seg-btn mode-' + m.id + (mode === m.id ? " active" : "") + '" data-act="blk-set-mode" data-shot-idx="' + selIdx + '" data-mode="' + m.id + '">' +
                esc(t(m.key, m.fb)) +
              "</button>"
            ).join("") +
          "</div>" +
        "</div>" +
        '<button class="btn btn-sm btn-primary" data-act="tab" data-tab="audio">' + esc(t("stepper.next_audio", "Go to Audio ->")) + "</button>" +
      "</div>";

    let modeTopSection = "";
    if (mode === "animatic_2d") {
      modeTopSection = render2dPanel(d, selIdx, blk);
    } else if (mode === "none") {
      modeTopSection =
        '<div class="card-subtle row-between">' +
          '<div><strong>' + esc(t("blocking.mode.none", "None")) + '</strong> <span class="section-sub">' + esc(t("blocking.none_hint", "")) + "</span></div>" +
          '<div class="row">' +
            '<button class="btn btn-xs" data-act="blk-toggle-2d-quick">' + esc(t("blocking.quick_start_2d", "Quick-Start 2D Animatic")) + "</button>" +
            '<button class="btn btn-xs btn-primary" data-act="blk-set-mode" data-shot-idx="' + selIdx + '" data-mode="stage_3d">' + esc(t("blocking.mode.stage_3d", "3D Stage")) + "</button>" +
          "</div>" +
        "</div>" +
        (bState.show2dPanel ? render2dPanel(d, selIdx, blk) : "");
    }

    const stageCard =
      '<section class="card" style="display:flex;flex-direction:column;gap:9px">' +
        '<div class="row-between">' +
          '<div><h3 class="section-title">' + esc(t("blocking.stage.title", "Top-Down 3D Spatial Stage (+X East, +Z South)")) + "</h3>" +
          '<div class="section-sub">' + esc(t("blocking.stage.drag_hint", "Drag characters, camera, or look-at directly on canvas")) + "</div></div>" +
          '<div class="row">' +
            '<div class="segmented">' +
              '<button class="seg-btn' + (bState.editPhase === "start" ? " active" : "") + '" data-act="blk-phase" data-phase="start">' + esc(t("blocking.stage.edit_start", "Edit Start")) + "</button>" +
              '<button class="seg-btn' + (bState.editPhase === "end" ? " active" : "") + '" data-act="blk-phase" data-phase="end">' + esc(t("blocking.stage.edit_end", "Edit End")) + "</button>" +
            "</div>" +
            '<button class="btn btn-xs" data-act="blk-zoom" data-dir="in">+</button>' +
            '<button class="btn btn-xs" data-act="blk-zoom" data-dir="out">-</button>' +
            '<button class="btn btn-xs" data-act="blk-zoom" data-dir="reset">' + esc(t("blocking.stage.reset_view", "Fit")) + "</button>" +
          "</div>" +
        "</div>" +
        '<div class="stage-canvas-wrap"><canvas id="blocking-stage-canvas"></canvas></div>' +
        '<div class="row-between">' +
          '<div class="stage-legend">' +
            '<span class="legend-item"><span class="legend-swatch" style="background:#3b82f6"></span>Start</span>' +
            '<span class="legend-item"><span class="legend-swatch" style="background:#a855f7"></span>End</span>' +
            '<span class="legend-item"><span class="legend-swatch" style="background:#eab308"></span>Camera</span>' +
            '<span class="legend-item"><span class="legend-swatch" style="background:#f59e0b"></span>Altar</span>' +
            '<span class="legend-item"><span class="legend-swatch" style="background:#06b6d4"></span>Doorway</span>' +
            '<span class="legend-item"><span class="legend-swatch" style="background:#ef4444"></span>Hidden</span>' +
          "</div>" +
          '<span id="stage-pointer-readout" class="mono section-sub">X 0.00m | Z 0.00m</span>' +
        "</div>" +
      "</section>";

    const stageWorkspace =
      '<div class="blocking-workspace">' +
        '<div class="stage-col">' + stageCard + renderSetEditor(proj, selIdx, blk) + "</div>" +
        renderInspector(d, proj, selIdx, blk, ev) +
      "</div>";

    return '<div class="blocking-shell">' + stripHtml + topBar + modeTopSection + stageWorkspace + "</div>";
  }

  function afterRenderBlockingTab() {
    const d = S.data;
    if (!d || !d.project) return;
    const proj = d.project;
    const shots = orderedShots();
    if (shots.length === 0) return;
    const selIdx = Math.min(S.selectedShotIdx, shots.length - 1);
    const shot = shots[selIdx];
    const blk = getShotBlocking(proj, shot);
    const setObj = (proj.sets || []).find((s) => s.id === blk.set_id) || null;
    const ch = proj.chapter || {};
    const aspect = (ch.width || 1280) / Math.max(1, ch.height || 720);

    if (V.BlockingStage && V.BlockingStage.mountStage) {
      V.BlockingStage.mountStage({
        blocking: blk,
        setObj: setObj,
        aspect: aspect,
        onCommit: async (updatedBlk) => {
          await apiPost("/api/blocking/shot/update", shotPayload(selIdx, { blocking: updatedBlk }), { silent: true });
        },
        onSelectChar: (idx) => {
          S.blocking.selectedCharIdx = idx;
          render();
        },
        onSelectElement: (id) => {
          S.blocking.selectedElId = id;
          render();
        }
      });
    }
  }

  async function saveShotBlocking(shotIdx, mutator, silent) {
    const proj = S.data && S.data.project;
    const shot = orderedShots()[shotIdx];
    if (!proj || !shot) return null;
    const blk = getShotBlocking(proj, shot);
    mutator(blk, proj, shot);
    return apiPost("/api/blocking/shot/update", shotPayload(shotIdx, { blocking: blk }), { silent: Boolean(silent) });
  }

  async function handleBlockingAction(act, el) {
    const selIdx = parseInt(el.dataset.shotIdx || String(S.selectedShotIdx), 10) || 0;
    if (act === "blk-set-mode") {
      await apiPost("/api/blocking/mode", shotPayload(selIdx, { mode: el.dataset.mode || "none" }));
      return true;
    }
    if (act === "blk-toggle-2d-quick") {
      S.blocking.show2dPanel = !S.blocking.show2dPanel;
      render();
      return true;
    }
    if (act === "blk-phase") {
      S.blocking.editPhase = el.dataset.phase === "end" ? "end" : "start";
      render();
      return true;
    }
    if (act === "blk-zoom") {
      const dir = el.dataset.dir;
      if (dir === "in") S.blocking.pxPerMeter = Math.min(120, (S.blocking.pxPerMeter || 38) * 1.2);
      else if (dir === "out") S.blocking.pxPerMeter = Math.max(12, (S.blocking.pxPerMeter || 38) / 1.2);
      else { S.blocking.pxPerMeter = 38; S.blocking.panX = 0; S.blocking.panZ = -2.0; }
      render();
      return true;
    }
    if (act === "blk-2d-add-kf") {
      await openPicker({
        kind: "png",
        mode: "file",
        title: t("blocking.animatic.add_kf", "+ Add Keyframe"),
        onSelect: async (p) => { await apiPost("/api/blocking/2d/add-keyframe", shotPayload(selIdx, { src_path: p })); }
      });
      return true;
    }
    if (act === "blk-2d-rm-kf") {
      await apiPost("/api/blocking/2d/remove-keyframe", shotPayload(selIdx, {
        index: parseInt(el.dataset.kfIdx || "0", 10)
      }));
      return true;
    }
    if (act === "blk-2d-render") {
      const shot = orderedShots()[selIdx];
      const pz = Boolean(shot && shot.blocking && shot.blocking.animatic_2d && shot.blocking.animatic_2d.motion_pan_zoom);
      await apiPost("/api/blocking/2d/render", shotPayload(selIdx, { motion_pan_zoom: pz }));
      return true;
    }
    if (act === "blk-2d-import-clip") {
      await openPicker({
        kind: "mp4",
        mode: "file",
        title: t("blocking.animatic.import_clip", "Import 2D Clip (V2V)"),
        onSelect: async (p) => { await apiPost("/api/blocking/2d/import-clip", shotPayload(selIdx, { src_path: p })); }
      });
      return true;
    }
    if (act === "blk-set-new-toggle") {
      S.blocking.showNewSet = !S.blocking.showNewSet;
      render();
      return true;
    }
    if (act === "blk-set-create") {
      const idEl = document.getElementById("blk-new-set-id");
      const nameEl = document.getElementById("blk-new-set-name");
      const rawName = (nameEl && nameEl.value.trim()) || "New Spatial Set";
      const rawId = (idEl && idEl.value.trim()) || ("set_" + Date.now().toString(36));
      const res = await apiPost("/api/blocking/set/upsert", {
        set: { id: rawId, name: rawName, description: "", ground_y: 0.0, elements: [] }
      });
      if (res) {
        S.blocking.showNewSet = false;
        await saveShotBlocking(selIdx, (b) => { b.set_id = rawId; }, true);
      }
      return true;
    }
    if (act === "blk-set-delete") {
      await apiPost("/api/blocking/set/delete", { set_id: el.dataset.setId });
      S.blocking.selectedElId = null;
      return true;
    }
    if (act === "blk-el-select") {
      S.blocking.selectedElId = el.dataset.elId || null;
      render();
      return true;
    }
    if (act === "blk-el-add") {
      const sets = (S.data && S.data.project && S.data.project.sets) || [];
      const st = sets.find((s) => s.id === el.dataset.setId);
      if (!st) return true;
      const copy = cloneJson(st);
      const newId = "el_" + ((copy.elements || []).length + 1) + "_" + (Date.now() % 1000);
      copy.elements.push({
        id: newId, name: "New Element", kind: "prop",
        position: [0, 0, -2.5], size: [1.5, 1.2, 1.0], yaw_deg: 0, is_hidden_volume: false, notes: ""
      });
      S.blocking.selectedElId = newId;
      await apiPost("/api/blocking/set/upsert", { set: copy });
      return true;
    }
    if (act === "blk-el-delete") {
      const sets = (S.data && S.data.project && S.data.project.sets) || [];
      const st = sets.find((s) => s.id === el.dataset.setId);
      if (!st) return true;
      const copy = cloneJson(st);
      copy.elements = (copy.elements || []).filter((x) => x.id !== el.dataset.elId);
      if (S.blocking.selectedElId === el.dataset.elId) S.blocking.selectedElId = null;
      await apiPost("/api/blocking/set/upsert", { set: copy });
      return true;
    }
    if (act === "blk-el-save") {
      const sets = (S.data && S.data.project && S.data.project.sets) || [];
      const st = sets.find((s) => s.id === el.dataset.setId);
      if (!st) return true;
      const copy = cloneJson(st);
      const target = (copy.elements || []).find((x) => x.id === el.dataset.elId);
      if (!target) return true;
      const gv = (id, fb) => { const n = document.getElementById(id); return n ? n.value : fb; };
      const gf = (id, fb) => { const v = parseFloat(gv(id, fb)); return isFinite(v) ? v : fb; };
      target.name = gv("blk-el-name", target.name).trim() || target.id;
      target.kind = gv("blk-el-kind", target.kind);
      target.position = [gf("blk-el-px", 0), gf("blk-el-py", 0), gf("blk-el-pz", 0)];
      target.size = [Math.max(0.1, gf("blk-el-sx", 1)), Math.max(0.1, gf("blk-el-sy", 1)), Math.max(0.1, gf("blk-el-sz", 1))];
      target.yaw_deg = gf("blk-el-yaw", 0);
      const hid = document.getElementById("blk-el-hidden");
      target.is_hidden_volume = Boolean(hid && hid.checked) || target.kind === "occlusion_volume";
      await apiPost("/api/blocking/set/upsert", { set: copy });
      return true;
    }
    if (act === "blk-char-select") {
      S.blocking.selectedCharIdx = parseInt(el.dataset.charIdx || "0", 10) || 0;
      render();
      return true;
    }
    if (act === "blk-char-add") {
      const sel = document.getElementById("blk-add-char-sel");
      const val = (sel && sel.value) || "__custom__";
      await saveShotBlocking(selIdx, (b, proj) => {
        const sh = (proj.sheets || []).find((s) => s.id === val);
        const setObj = (proj.sets || []).find((s) => s.id === b.set_id);
        const gy = setObj ? (Number(setObj.ground_y) || 0) : 0;
        const idx = (b.characters || []).length;
        b.characters.push({
          character_id: sh ? sh.id : ("char_" + (idx + 1)),
          label: sh ? (sh.character_id || sh.id) : ("Character " + (idx + 1)),
          start_pos: [idx * 0.9, gy, 0],
          start_yaw_deg: 0,
          start_pose: "standing",
          end_pos: [idx * 0.9, gy, 0],
          end_yaw_deg: 0,
          end_pose: "standing",
          custom_pose_note: "",
          height_m: 1.72,
          body_width_m: 0.48,
          is_speaking: false
        });
        S.blocking.selectedCharIdx = b.characters.length - 1;
      }, false);
      return true;
    }
    if (act === "blk-char-remove") {
      const ci = parseInt(el.dataset.charIdx || "0", 10);
      await saveShotBlocking(selIdx, (b) => {
        b.characters.splice(ci, 1);
        S.blocking.selectedCharIdx = Math.max(0, Math.min(S.blocking.selectedCharIdx, b.characters.length - 1));
      }, false);
      return true;
    }
    if (act === "blk-save-cam-light") {
      const gf = (id, fb) => { const n = document.getElementById(id); const v = n ? parseFloat(n.value) : NaN; return isFinite(v) ? v : fb; };
      const rb = document.getElementById("blk-rainbow-arc");
      await saveShotBlocking(selIdx, (b) => {
        b.camera.focal_mm = Math.max(10, Math.min(250, gf("blk-cam-focal", 35)));
        const nextPos = [gf("blk-cam-x", 0), gf("blk-cam-y", 1.6), gf("blk-cam-z", 5)];
        if (S.blocking.editPhase === "end") {
          b.camera.end_pos = nextPos;
        } else {
          const synced = Math.hypot(b.camera.end_pos[0] - b.camera.start_pos[0], b.camera.end_pos[2] - b.camera.start_pos[2]) < 0.01;
          b.camera.start_pos = nextPos;
          if (synced) b.camera.end_pos = cloneJson(nextPos);
        }
        b.lighting.sun_azimuth_deg = gf("blk-sun-az", 145);
        b.lighting.sun_elevation_deg = gf("blk-sun-el", 28);
        b.lighting.rainbow_arc = Boolean(rb && rb.checked);
      }, false);
      return true;
    }
    if (act === "blk-copy-hint") {
      const hint = el.dataset.hint || "";
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(hint).catch(() => {});
      }
      toast(t("blocking.gate.copied", "Copied spatial hint"), "ok");
      return true;
    }
    if (act === "blk-save-blender-bin") {
      const inp = document.getElementById("blk-blender-bin");
      const val = inp ? inp.value.trim() : "";
      await apiPost("/api/blocking/set-blender-bin", { path: val || null });
      return true;
    }
    if (act === "blk-blender-render") {
      await apiPost("/api/blocking/blender/render", shotPayload(selIdx));
      return true;
    }
    if (act === "blk-blender-open") {
      await apiPost("/api/blocking/blender/open", shotPayload(selIdx));
      return true;
    }
    if (act === "blk-blender-reimport") {
      await apiPost("/api/blocking/blender/reimport", shotPayload(selIdx));
      return true;
    }
    if (act === "blk-open-lightbox") {
      S.modal = { type: "lightbox", title: el.dataset.title || "Pass Preview", url: el.dataset.url || "" };
      render();
      return true;
    }
    return false;
  }

  async function handleBlockingChange(act, el) {
    const selIdx = parseInt(el.dataset.shotIdx || String(S.selectedShotIdx), 10) || 0;
    if (act === "blk-set-select") {
      await saveShotBlocking(selIdx, (b) => { b.set_id = el.value || null; }, false);
      S.blocking.selectedElId = null;
      return true;
    }
    if (act === "blk-2d-panzoom") {
      await saveShotBlocking(selIdx, (b) => { b.animatic_2d.motion_pan_zoom = Boolean(el.checked); }, true);
      return true;
    }
    if (act === "blk-toggle-rainbow") {
      await saveShotBlocking(selIdx, (b) => { b.lighting.rainbow_arc = Boolean(el.checked); }, true);
      return true;
    }
    if (act === "blk-char-field") {
      const ci = parseInt(el.dataset.charIdx || "0", 10);
      const field = el.dataset.field;
      await saveShotBlocking(selIdx, (b) => { if (b.characters[ci]) b.characters[ci][field] = el.value; }, true);
      return true;
    }
    if (act === "blk-char-coord") {
      const ci = parseInt(el.dataset.charIdx || "0", 10);
      const axis = parseInt(el.dataset.axis || "0", 10);
      const val = parseFloat(el.value);
      if (!isFinite(val)) return true;
      await saveShotBlocking(selIdx, (b) => {
        const ch = b.characters[ci];
        if (!ch) return;
        if (S.blocking.editPhase === "end") ch.end_pos[axis] = val;
        else { ch.start_pos[axis] = val; }
      }, true);
      return true;
    }
    if (act === "blk-char-yaw") {
      const ci = parseInt(el.dataset.charIdx || "0", 10);
      const val = parseFloat(el.value);
      if (!isFinite(val)) return true;
      await saveShotBlocking(selIdx, (b) => {
        const ch = b.characters[ci];
        if (!ch) return;
        if (S.blocking.editPhase === "end") ch.end_yaw_deg = val;
        else { ch.start_yaw_deg = val; }
      }, true);
      return true;
    }
    return false;
  }

  async function handleBlockingBlur(act, el) {
    if (el.value === (el.dataset.orig || "")) return true;
    if (act === "blk-char-note") {
      const selIdx = parseInt(el.dataset.shotIdx || String(S.selectedShotIdx), 10) || 0;
      const ci = parseInt(el.dataset.charIdx || "0", 10);
      await saveShotBlocking(selIdx, (b) => { if (b.characters[ci]) b.characters[ci].custom_pose_note = el.value; }, true);
      return true;
    }
    return false;
  }

  V.renderBlockingTab = renderBlockingTab;
  V.afterRenderBlockingTab = afterRenderBlockingTab;
  V.handleBlockingAction = handleBlockingAction;
  V.handleBlockingChange = handleBlockingChange;
  V.handleBlockingBlur = handleBlockingBlur;
})();
"#####;
