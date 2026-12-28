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
  const { S, esc, t, baseName, mediaUrl, orderedShots, shotById, shotPayload, toast, apiPost, openPicker, render } = V;
  const {
    MODES, ELEMENT_KINDS, poseLabel, modeLabel, cloneJson, getShotBlocking, evalForShot, routedViewText
  } = V.BlockingStage;

  function fmtNum(v) { const n = Number(v || 0); return isFinite(n) ? Number(n.toFixed(2)) : 0; }
  function bDrafts() {
    if (!S.blockingDrafts) S.blockingDrafts = { cam: {}, el: {}, newset: null, blender: null, addchar: null };
    return S.blockingDrafts;
  }
  function camDraftFor(shotId) { return (bDrafts().cam && bDrafts().cam[shotId]) || {}; }
  function clearCamDraftPhase(shotId, phase, includeCommon) {
    const map = bDrafts().cam, cd = map && map[shotId];
    if (!cd) return;
    for (const k of ["x_" + phase, "y_" + phase, "z_" + phase]) delete cd[k];
    if (includeCommon) { for (const k of ["focal", "sun_az", "sun_el"]) delete cd[k]; }
    if (Object.keys(cd).length === 0) delete map[shotId];
  }
  function charPayload(shotId, el, extra) {
    const cid = el.dataset.charId || "";
    const occ = parseInt(el.dataset.charOcc || "0", 10) || 0;
    const occCount = parseInt(el.dataset.charOccCount || "1", 10) || 1;
    return shotPayload(shotId, Object.assign({ char_id: cid, char_occ: occ, char_occ_count: occCount }, extra || {}));
  }
  function elDraftFor(elKey) { return (bDrafts().el && bDrafts().el[elKey]) || {}; }
  function recordBlockingDraft(el) {
    const d = bDrafts(), scope = el.dataset.draftScope || "", key = el.dataset.draftKey || "";
    const val = el.type === "checkbox" ? Boolean(el.checked) : el.value;
    if (scope === "cam") { const sid = el.dataset.shotId || S.selectedShotId || ""; if (sid && key) { if (!d.cam[sid]) d.cam[sid] = {}; d.cam[sid][key] = val; } }
    else if (scope === "el") { const ek = el.dataset.elKey || ""; if (ek && key) { if (!d.el[ek]) d.el[ek] = {}; d.el[ek][key] = val; } }
    else if (scope === "newset") { if (!d.newset) d.newset = {}; d.newset[key] = val; }
    else if (scope === "blender") d.blender = val;
    else if (scope === "addchar") d.addchar = val;
  }

  function render2dPanel(d, selIdx, shotId, blk) {
    const sidAttr = ' data-shot-id="' + esc(shotId) + '" data-shot-idx="' + selIdx + '"';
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
          '<label class="inline-check"><input type="checkbox" data-change="blk-2d-panzoom"' + sidAttr + ' ' + (a2d.motion_pan_zoom ? "checked" : "") + " />" +
            esc(t("blocking.animatic.pan_zoom", "Pan/Zoom Motion")) + "</label>" +
          '<button class="btn btn-sm" data-act="blk-2d-add-kf"' + sidAttr + ' ' + (d.is_demo ? "disabled" : "") + ">" + esc(t("blocking.animatic.add_kf", "+ Add Keyframe")) + "</button>" +
          '<button class="btn btn-sm btn-primary" data-act="blk-2d-render"' + sidAttr + ' ' + (kfs.length === 0 || d.is_demo ? "disabled" : "") + ">" + esc(t("blocking.animatic.render", "Render 2D Animatic")) + "</button>" +
          '<button class="btn btn-sm" data-act="blk-2d-import-clip"' + sidAttr + ' ' + (d.is_demo ? "disabled" : "") + ">" + esc(t("blocking.animatic.import_clip", "Import 2D Clip (V2V)")) + "</button>" +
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
                      '<button class="btn btn-xs btn-danger" data-act="blk-2d-rm-kf"' + sidAttr + ' data-kf-path="' + esc(kf.path || "") + '" title="Remove">×</button>' +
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

  function renderSetEditor(proj, selIdx, shotId, blk) {
    const sidAttr = ' data-shot-id="' + esc(shotId) + '" data-shot-idx="' + selIdx + '"';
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
          '<select style="width:auto;min-width:190px" data-change="blk-set-select"' + sidAttr + '>' +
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
        ? (() => {
            const nsd = bDrafts().newset || {};
            return '<div class="set-el-form">' +
              '<div class="compact-grid-2">' +
                '<input id="blk-new-set-id" type="text" value="' + esc(nsd.id || "") + '" placeholder="set_courtyard" data-input="blk-draft" data-draft-scope="newset" data-draft-key="id" />' +
                '<input id="blk-new-set-name" type="text" value="' + esc(nsd.name || "") + '" placeholder="Stone Courtyard" data-input="blk-draft" data-draft-scope="newset" data-draft-key="name" />' +
              "</div>" +
              '<div class="row"><button class="btn btn-xs btn-primary" data-act="blk-set-create"' + sidAttr + '>Create & Attach Set</button>' +
              '<button class="btn btn-xs" data-act="blk-set-new-toggle">Cancel</button></div>' +
            "</div>";
          })()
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
                ? (() => {
                    const ek = activeSet.id + "|" + selEl.id;
                    const ed = elDraftFor(ek);
                    const eAttr = ' data-draft-scope="el" data-el-key="' + esc(ek) + '"';
                    const ev = (k, fb) => (ed[k] !== undefined ? ed[k] : fb);
                    const eKind = ev("kind", selEl.kind);
                    const eHid = ed.hidden !== undefined ? Boolean(ed.hidden) : Boolean(selEl.is_hidden_volume);
                    return '<div class="set-el-form">' +
                      '<div class="compact-grid-2">' +
                        '<div><label class="field-label">Name</label><input id="blk-el-name" type="text" value="' + esc(ev("name", selEl.name || "")) + '" data-input="blk-draft"' + eAttr + ' data-draft-key="name" /></div>' +
                        '<div><label class="field-label">Kind</label><select id="blk-el-kind" data-change="blk-draft"' + eAttr + ' data-draft-key="kind">' +
                          ELEMENT_KINDS.map((k) => '<option value="' + k + '"' + (eKind === k ? " selected" : "") + ">" + k + "</option>").join("") +
                        "</select></div>" +
                      "</div>" +
                      '<div class="compact-grid-3">' +
                        '<div><label class="field-label">Pos X</label><input id="blk-el-px" type="number" step="0.1" value="' + esc(ev("px", fmtNum((selEl.position || [0, 0, 0])[0]))) + '" data-input="blk-draft"' + eAttr + ' data-draft-key="px" /></div>' +
                        '<div><label class="field-label">Pos Y</label><input id="blk-el-py" type="number" step="0.1" value="' + esc(ev("py", fmtNum((selEl.position || [0, 0, 0])[1]))) + '" data-input="blk-draft"' + eAttr + ' data-draft-key="py" /></div>' +
                        '<div><label class="field-label">Pos Z</label><input id="blk-el-pz" type="number" step="0.1" value="' + esc(ev("pz", fmtNum((selEl.position || [0, 0, 0])[2]))) + '" data-input="blk-draft"' + eAttr + ' data-draft-key="pz" /></div>' +
                      "</div>" +
                      '<div class="compact-grid-3">' +
                        '<div><label class="field-label">Size W(X)</label><input id="blk-el-sx" type="number" step="0.1" min="0.1" value="' + esc(ev("sx", fmtNum((selEl.size || [1, 1, 1])[0]))) + '" data-input="blk-draft"' + eAttr + ' data-draft-key="sx" /></div>' +
                        '<div><label class="field-label">Size H(Y)</label><input id="blk-el-sy" type="number" step="0.1" min="0.1" value="' + esc(ev("sy", fmtNum((selEl.size || [1, 1, 1])[1]))) + '" data-input="blk-draft"' + eAttr + ' data-draft-key="sy" /></div>' +
                        '<div><label class="field-label">Size D(Z)</label><input id="blk-el-sz" type="number" step="0.1" min="0.1" value="' + esc(ev("sz", fmtNum((selEl.size || [1, 1, 1])[2]))) + '" data-input="blk-draft"' + eAttr + ' data-draft-key="sz" /></div>' +
                      "</div>" +
                      '<div class="row-between">' +
                        '<div class="row">' +
                          '<label class="field-label" style="margin:0">Yaw</label>' +
                          '<input id="blk-el-yaw" type="number" step="5" style="width:74px" value="' + esc(ev("yaw", fmtNum(selEl.yaw_deg))) + '" data-input="blk-draft"' + eAttr + ' data-draft-key="yaw" />' +
                          '<label class="inline-check"><input id="blk-el-hidden" type="checkbox" ' + (eHid ? "checked" : "") + ' data-change="blk-draft"' + eAttr + ' data-draft-key="hidden" />' + esc(t("blocking.set.hidden_volume", "Hidden Volume")) + "</label>" +
                        "</div>" +
                        '<button class="btn btn-xs btn-primary" data-act="blk-el-save" data-set-id="' + esc(activeSet.id) + '" data-el-id="' + esc(selEl.id) + '">' + esc(t("blocking.set.save", "Save Set")) + "</button>" +
                      "</div>" +
                    "</div>";
                  })()
                : ""))
        : '<div class="section-sub">Select or create a Shared Spatial Set to place architecture, doorways, altars, and hidden volumes.</div>') +
    "</section>";
  }

  function renderInspector(d, proj, selIdx, shotId, blk, ev) {
    const sidAttr = ' data-shot-id="' + esc(shotId) + '" data-shot-idx="' + selIdx + '"';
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
    const cfgBin = bDrafts().blender != null ? bDrafts().blender : ((d.prefs && d.prefs.blender_bin) || "");
    const addCharSel = bDrafts().addchar;
    const camD = camDraftFor(shotId);
    const phaseKey = bState.editPhase === "end" ? "end" : "start";
    const camPos = (bState.editPhase === "end" ? cam.end_pos : cam.start_pos) || [0, 1.6, 5];
    const cdv = (k, fb) => (camD[k] !== undefined ? camD[k] : fmtNum(fb));
    const cDraftAttr = ' data-input="blk-draft" data-draft-scope="cam"' + sidAttr;

    const charsCard =
      '<section class="card" style="display:flex;flex-direction:column;gap:9px">' +
        '<div class="row-between">' +
          '<h3 class="section-title">' + esc(t("blocking.chars.title", "Characters & Key Poses")) + "</h3>" +
          '<div class="row">' +
            '<select id="blk-add-char-sel" style="width:auto;max-width:150px" data-change="blk-draft" data-draft-scope="addchar">' +
              sheets.map((sh) => '<option value="' + esc(sh.id) + '"' + (addCharSel === sh.id ? " selected" : "") + '>' + esc(sh.character_id || sh.id) + "</option>").join("") +
              '<option value="__custom__"' + (addCharSel === "__custom__" ? " selected" : "") + '>Custom Character</option>' +
            "</select>" +
            '<button class="btn btn-xs btn-primary" data-act="blk-char-add"' + sidAttr + '>' + esc(t("blocking.chars.add", "+ Add")) + "</button>" +
          "</div>" +
        "</div>" +
        (chars.length === 0
          ? '<div class="section-sub">' + esc(t("blocking.chars.empty", "No characters placed in this shot yet.")) + "</div>"
          : (() => {
              const cidTotals = {}, cidSeen = {};
              for (const c of chars) { const k = c.character_id || ""; cidTotals[k] = (cidTotals[k] || 0) + 1; }
              return chars.map((ch, ci) => {
              const cid = ch.character_id || "";
              const occ = cidSeen[cid] || 0;
              cidSeen[cid] = occ + 1;
              const cidAttr = ' data-char-id="' + esc(cid) + '" data-char-occ="' + occ + '" data-char-occ-count="' + (cidTotals[cid] || 1) + '"';
              const route = routedViewText(ev, cid);
              const isEnd = bState.editPhase === "end";
              const pos = (isEnd ? ch.end_pos : ch.start_pos) || [0, 0, 0];
              const yaw = isEnd ? (ch.end_yaw_deg || 0) : (ch.start_yaw_deg || 0);
              const isSel = bState.selectedCharId ? (bState.selectedCharId === cid && (bState.selectedCharOcc || 0) === occ) : (ci === bState.selectedCharIdx);
              return '<div class="char-block-card' + (isSel ? " selected" : "") + '">' +
                '<div class="row-between">' +
                  '<div class="row">' +
                    '<button class="btn btn-xs btn-ghost" style="padding:2px 4px;font-weight:700;color:var(--text)" data-act="blk-char-select"' + cidAttr + '>' + esc(ch.label || cid) + "</button>" +
                    (route ? '<span class="routed-badge" title="' + esc(t("blocking.chars.routed_view", "4-View Route")) + '">' + esc(route) + "</span>" : "") +
                  "</div>" +
                  '<button class="btn btn-xs btn-danger" data-act="blk-char-remove"' + sidAttr + cidAttr + '>×</button>' +
                "</div>" +
                '<div class="compact-grid-2">' +
                  '<div><label class="field-label">' + esc(t("blocking.chars.start_pose", "Start Pose")) + "</label>" +
                    '<select data-change="blk-char-field"' + sidAttr + cidAttr + ' data-field="start_pose">' +
                      presets.map((pr) => '<option value="' + esc(pr.id) + '"' + (ch.start_pose === pr.id ? " selected" : "") + ">" + esc(poseLabel(pr.id)) + "</option>").join("") +
                    "</select></div>" +
                  '<div><label class="field-label">' + esc(t("blocking.chars.end_pose", "End Pose")) + "</label>" +
                    '<select data-change="blk-char-field"' + sidAttr + cidAttr + ' data-field="end_pose">' +
                      presets.map((pr) => '<option value="' + esc(pr.id) + '"' + (ch.end_pose === pr.id ? " selected" : "") + ">" + esc(poseLabel(pr.id)) + "</option>").join("") +
                    "</select></div>" +
                "</div>" +
                '<div class="stage-coords-bar">' +
                  '<div><label class="field-label">' + (isEnd ? "End X" : "Start X") + '</label><input type="number" step="0.1" value="' + esc(fmtNum(pos[0])) + '" data-change="blk-char-coord"' + sidAttr + cidAttr + ' data-axis="0" /></div>' +
                  '<div><label class="field-label">' + (isEnd ? "End Y" : "Start Y") + '</label><input type="number" step="0.05" value="' + esc(fmtNum(pos[1])) + '" data-change="blk-char-coord"' + sidAttr + cidAttr + ' data-axis="1" /></div>' +
                  '<div><label class="field-label">' + (isEnd ? "End Z" : "Start Z") + '</label><input type="number" step="0.1" value="' + esc(fmtNum(pos[2])) + '" data-change="blk-char-coord"' + sidAttr + cidAttr + ' data-axis="2" /></div>' +
                  '<div><label class="field-label">' + esc(t("blocking.chars.yaw", "Yaw")) + '°</label><input type="number" step="15" value="' + esc(fmtNum(yaw)) + '" data-change="blk-char-yaw"' + sidAttr + cidAttr + ' /></div>' +
                "</div>" +
                '<input type="range" min="-180" max="180" step="5" value="' + esc(fmtNum(yaw)) + '" data-change="blk-char-yaw"' + sidAttr + cidAttr + ' />' +
                (ch.start_pose === "custom" || ch.end_pose === "custom"
                  ? '<input type="text" value="' + esc(ch.custom_pose_note || "") + '" placeholder="Custom pose note..." data-blur="blk-char-note" data-orig="' + esc(ch.custom_pose_note || "") + '"' + sidAttr + cidAttr + ' />'
                  : "") +
              "</div>";
            }).join(""); })()) +
      "</section>";

    const camCard =
      '<section class="card" style="display:flex;flex-direction:column;gap:9px">' +
        '<div class="row-between">' +
          '<h3 class="section-title">' + esc(t("blocking.camera.title", "Camera & Lighting Rig")) + "</h3>" +
          '<button class="btn btn-xs btn-primary" data-act="blk-save-cam-light"' + sidAttr + '>' + esc(t("blocking.camera.save", "Save Blocking")) + "</button>" +
        "</div>" +
        '<div class="compact-grid-3">' +
          '<div><label class="field-label">' + esc(t("blocking.camera.focal", "Focal (mm)")) + '</label><input id="blk-cam-focal" type="number" min="12" max="200" step="1" value="' + esc(cdv("focal", cam.focal_mm || 35)) + '"' + cDraftAttr + ' data-draft-key="focal" /></div>' +
          '<div><label class="field-label">' + esc(t("blocking.camera.sun_az", "Sun Azimuth")) + '°</label><input id="blk-sun-az" type="number" min="0" max="360" step="5" value="' + esc(cdv("sun_az", light.sun_azimuth_deg || 145)) + '"' + cDraftAttr + ' data-draft-key="sun_az" /></div>' +
          '<div><label class="field-label">' + esc(t("blocking.camera.sun_el", "Sun Elevation")) + '°</label><input id="blk-sun-el" type="number" min="0" max="90" step="2" value="' + esc(cdv("sun_el", light.sun_elevation_deg || 28)) + '"' + cDraftAttr + ' data-draft-key="sun_el" /></div>' +
        "</div>" +
        '<div class="compact-grid-3">' +
          '<div><label class="field-label">' + (bState.editPhase === "end" ? "Cam End X" : "Cam X") + '</label><input id="blk-cam-x" type="number" step="0.2" value="' + esc(cdv("x_" + phaseKey, camPos[0])) + '"' + cDraftAttr + ' data-draft-key="x_' + phaseKey + '" /></div>' +
          '<div><label class="field-label">' + (bState.editPhase === "end" ? "Cam End Y" : "Cam Y") + '</label><input id="blk-cam-y" type="number" step="0.1" value="' + esc(cdv("y_" + phaseKey, camPos[1])) + '"' + cDraftAttr + ' data-draft-key="y_' + phaseKey + '" /></div>' +
          '<div><label class="field-label">' + (bState.editPhase === "end" ? "Cam End Z" : "Cam Z") + '</label><input id="blk-cam-z" type="number" step="0.2" value="' + esc(cdv("z_" + phaseKey, camPos[2])) + '"' + cDraftAttr + ' data-draft-key="z_' + phaseKey + '" /></div>' +
        "</div>" +
        '<label class="inline-check"><input id="blk-rainbow-arc" type="checkbox" ' + (light.rainbow_arc ? "checked" : "") + ' data-change="blk-toggle-rainbow"' + sidAttr + ' />' +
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
          '<input id="blk-blender-bin" type="text" value="' + esc(cfgBin) + '" placeholder="' + esc(blender.path || t("blocking.blender.bin_path", "Blender Binary Path")) + '" data-input="blk-draft" data-draft-scope="blender" />' +
          '<button class="btn btn-sm" data-act="blk-save-blender-bin">' + esc(t("blocking.blender.save_path", "Save Path")) + "</button>" +
        "</div>" +
        '<div class="row">' +
          '<button class="btn btn-sm btn-primary" data-act="blk-blender-render"' + sidAttr + ' ' + (d.is_demo ? "disabled" : "") + ">" + esc(t("blocking.blender.render", "Build .blend & Render Passes")) + "</button>" +
          '<button class="btn btn-sm" data-act="blk-blender-open"' + sidAttr + ' ' + (d.is_demo ? "disabled" : "") + ">" + esc(t("blocking.blender.open", "Open in Blender")) + "</button>" +
          '<button class="btn btn-sm" data-act="blk-blender-reimport"' + sidAttr + ' ' + (d.is_demo || !passes.blend_file ? "disabled" : "") + ">" + esc(t("blocking.blender.reimport", "Re-import Passes")) + "</button>" +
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
          return '<div class="blocking-strip-card' + (i === selIdx ? " selected" : "") + '" data-act="shot-select" data-shot-id="' + esc(sh.id) + '" data-shot-idx="' + i + '">' +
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
              '<button class="seg-btn mode-' + m.id + (mode === m.id ? " active" : "") + '" data-act="blk-set-mode" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" data-mode="' + m.id + '">' +
                esc(t(m.key, m.fb)) +
              "</button>"
            ).join("") +
          "</div>" +
        "</div>" +
        '<button class="btn btn-sm btn-primary" data-act="tab" data-tab="audio">' + esc(t("stepper.next_audio", "Go to Audio ->")) + "</button>" +
      "</div>";

    let modeTopSection = "";
    if (mode === "animatic_2d") {
      modeTopSection = render2dPanel(d, selIdx, shot.id, blk);
    } else if (mode === "none") {
      modeTopSection =
        '<div class="card-subtle row-between">' +
          '<div><strong>' + esc(t("blocking.mode.none", "None")) + '</strong> <span class="section-sub">' + esc(t("blocking.none_hint", "")) + "</span></div>" +
          '<div class="row">' +
            '<button class="btn btn-xs" data-act="blk-toggle-2d-quick">' + esc(t("blocking.quick_start_2d", "Quick-Start 2D Animatic")) + "</button>" +
            '<button class="btn btn-xs btn-primary" data-act="blk-set-mode" data-shot-id="' + esc(shot.id) + '" data-shot-idx="' + selIdx + '" data-mode="stage_3d">' + esc(t("blocking.mode.stage_3d", "3D Stage")) + "</button>" +
          "</div>" +
        "</div>" +
        (bState.show2dPanel ? render2dPanel(d, selIdx, shot.id, blk) : "");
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
        '<div class="stage-col">' + stageCard + renderSetEditor(proj, selIdx, shot.id, blk) + "</div>" +
        renderInspector(d, proj, selIdx, shot.id, blk, ev) +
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

    const shotId = shot.id;
    if (V.BlockingStage && V.BlockingStage.mountStage) {
      V.BlockingStage.mountStage({
        blocking: blk,
        setObj: setObj,
        aspect: aspect,
        onCommit: async (updatedBlk) => {
          const ph = S.blocking.editPhase === "end" ? "end" : "start";
          const res = await apiPost("/api/blocking/shot/update", shotPayload(shotId, { blocking: updatedBlk }), { silent: true });
          if (res) clearCamDraftPhase(shotId, ph, false);
        },
        onSelectChar: (idx) => {
          S.blocking.selectedCharIdx = idx;
          const list = blk.characters || [];
          const picked = list[idx];
          S.blocking.selectedCharId = picked ? picked.character_id : null;
          S.blocking.selectedCharOcc = picked ? list.slice(0, idx).filter((c) => c.character_id === picked.character_id).length : 0;
          render();
        },
        onSelectElement: (id) => {
          S.blocking.selectedElId = id;
          render();
        }
      });
    }
  }

  async function saveShotBlocking(shotId, mutator, silent) {
    const proj = S.data && S.data.project;
    const shot = shotById(shotId);
    if (!proj || !shot) return null;
    const blk = getShotBlocking(proj, shot);
    mutator(blk, proj, shot);
    return apiPost("/api/blocking/shot/update", shotPayload(shotId, { blocking: blk }), { silent: Boolean(silent) });
  }

  async function handleBlockingAction(act, el) {
    const shotId = el.dataset.shotId || S.selectedShotId || "";
    if (act === "blk-set-mode") {
      await apiPost("/api/blocking/mode", shotPayload(shotId, { mode: el.dataset.mode || "none" }));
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
        onSelect: async (p) => { await apiPost("/api/blocking/2d/add-keyframe", shotPayload(shotId, { src_path: p })); }
      });
      return true;
    }
    if (act === "blk-2d-rm-kf") {
      const kfPath = el.dataset.kfPath || "";
      await apiPost("/api/blocking/2d/remove-keyframe", shotPayload(shotId, kfPath ? { kf_path: kfPath } : { index: parseInt(el.dataset.kfIdx || "0", 10) }));
      return true;
    }
    if (act === "blk-2d-render") {
      const shot = shotById(shotId);
      const pz = Boolean(shot && shot.blocking && shot.blocking.animatic_2d && shot.blocking.animatic_2d.motion_pan_zoom);
      await apiPost("/api/blocking/2d/render", shotPayload(shotId, { motion_pan_zoom: pz }));
      return true;
    }
    if (act === "blk-2d-import-clip") {
      await openPicker({
        kind: "mp4",
        mode: "file",
        title: t("blocking.animatic.import_clip", "Import 2D Clip (V2V)"),
        onSelect: async (p) => { await apiPost("/api/blocking/2d/import-clip", shotPayload(shotId, { src_path: p })); }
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
        bDrafts().newset = null;
        await saveShotBlocking(shotId, (b) => { b.set_id = rawId; }, true);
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
      const res = await apiPost("/api/blocking/set/upsert", { set: copy });
      if (res && bDrafts().el) { delete bDrafts().el[st.id + "|" + target.id]; render(); }
      return true;
    }
    if (act === "blk-char-select") {
      const cid = el.dataset.charId || null;
      const occ = parseInt(el.dataset.charOcc || "0", 10) || 0;
      S.blocking.selectedCharId = cid;
      S.blocking.selectedCharOcc = occ;
      const sh = shotById(S.selectedShotId);
      const chars = (sh && sh.blocking && sh.blocking.characters) || [];
      let seen = 0, found = -1;
      for (let i = 0; i < chars.length; i++) { if (chars[i].character_id === cid) { if (seen === occ) { found = i; break; } seen++; } }
      if (found >= 0) S.blocking.selectedCharIdx = found;
      render();
      return true;
    }
    if (act === "blk-char-add") {
      const sel = document.getElementById("blk-add-char-sel");
      const val = (sel && sel.value) || "__custom__";
      await saveShotBlocking(shotId, (b, proj) => {
        const sh = (proj.sheets || []).find((s) => s.id === val);
        const setObj = (proj.sets || []).find((s) => s.id === b.set_id);
        const gy = setObj ? (Number(setObj.ground_y) || 0) : 0;
        const idx = (b.characters || []).length;
        const baseCid = sh ? sh.id : ("char_" + (idx + 1));
        let cid = baseCid;
        let k = 2;
        while ((b.characters || []).some((c) => c.character_id === cid)) { cid = baseCid + "_" + (k++); }
        b.characters.push({
          character_id: cid, label: sh ? (sh.character_id || sh.id) : ("Character " + (idx + 1)),
          start_pos: [idx * 0.9, gy, 0], start_yaw_deg: 0, start_pose: "standing",
          end_pos: [idx * 0.9, gy, 0], end_yaw_deg: 0, end_pose: "standing",
          custom_pose_note: "", height_m: 1.72, body_width_m: 0.48, is_speaking: false
        });
        S.blocking.selectedCharIdx = b.characters.length - 1;
        S.blocking.selectedCharId = cid;
        S.blocking.selectedCharOcc = 0;
      }, false);
      return true;
    }
    if (act === "blk-char-remove") {
      const cid = el.dataset.charId || "";
      const res = await apiPost("/api/blocking/shot/update", charPayload(shotId, el, { char_op: "remove" }), { silent: false });
      if (res && S.blocking.selectedCharId === cid) { S.blocking.selectedCharId = null; S.blocking.selectedCharOcc = 0; }
      return true;
    }
    if (act === "blk-save-cam-light") {
      const ph = S.blocking.editPhase === "end" ? "end" : "start";
      const gf = (id, fb) => { const n = document.getElementById(id); const v = n ? parseFloat(n.value) : NaN; return isFinite(v) ? v : fb; };
      const rb = document.getElementById("blk-rainbow-arc");
      const res = await saveShotBlocking(shotId, (b) => {
        b.camera.focal_mm = Math.max(10, Math.min(250, gf("blk-cam-focal", 35)));
        const nextPos = [gf("blk-cam-x", 0), gf("blk-cam-y", 1.6), gf("blk-cam-z", 5)];
        if (ph === "end") {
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
      if (res) { clearCamDraftPhase(shotId, ph, true); render(); }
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
      const res = await apiPost("/api/blocking/set-blender-bin", { path: val || null });
      if (res) { bDrafts().blender = null; render(); }
      return true;
    }
    if (act === "blk-blender-render") { await apiPost("/api/blocking/blender/render", shotPayload(shotId)); return true; }
    if (act === "blk-blender-open") { await apiPost("/api/blocking/blender/open", shotPayload(shotId)); return true; }
    if (act === "blk-blender-reimport") { await apiPost("/api/blocking/blender/reimport", shotPayload(shotId)); return true; }
    if (act === "blk-open-lightbox") {
      S.modal = { type: "lightbox", title: el.dataset.title || "Pass Preview", url: el.dataset.url || "" };
      render();
      return true;
    }
    return false;
  }

  async function handleBlockingChange(act, el) {
    if (act === "blk-draft") { recordBlockingDraft(el); return true; }
    const shotId = el.dataset.shotId || S.selectedShotId || "";
    if (act === "blk-set-select") {
      await saveShotBlocking(shotId, (b) => { b.set_id = el.value || null; }, false);
      S.blocking.selectedElId = null;
      return true;
    }
    if (act === "blk-2d-panzoom") {
      await saveShotBlocking(shotId, (b) => { b.animatic_2d.motion_pan_zoom = Boolean(el.checked); }, true);
      return true;
    }
    if (act === "blk-toggle-rainbow") {
      await saveShotBlocking(shotId, (b) => { b.lighting.rainbow_arc = Boolean(el.checked); }, true);
      return true;
    }
    if (act === "blk-char-field") {
      await apiPost("/api/blocking/shot/update", charPayload(shotId, el, { char_op: "patch", field: el.dataset.field, value: el.value }), { silent: true });
      return true;
    }
    if (act === "blk-char-coord") {
      const axis = parseInt(el.dataset.axis || "0", 10), val = parseFloat(el.value);
      if (!isFinite(val)) return true;
      await apiPost("/api/blocking/shot/update", charPayload(shotId, el, { char_op: "patch", phase: S.blocking.editPhase, axis, value: val }), { silent: true });
      return true;
    }
    if (act === "blk-char-yaw") {
      const val = parseFloat(el.value);
      if (!isFinite(val)) return true;
      await apiPost("/api/blocking/shot/update", charPayload(shotId, el, { char_op: "patch", phase: S.blocking.editPhase, yaw: val }), { silent: true });
      return true;
    }
    return false;
  }

  async function handleBlockingBlur(act, el) {
    if (el.value === (el.dataset.orig || "")) return true;
    if (act === "blk-char-note") {
      const shotId = el.dataset.shotId || S.selectedShotId || "";
      await apiPost("/api/blocking/shot/update", charPayload(shotId, el, { char_op: "patch", field: "custom_pose_note", value: el.value }), { silent: true });
      return true;
    }
    return false;
  }

  function handleBlockingInput(act, el) {
    if (act === "blk-draft") recordBlockingDraft(el);
  }

  V.renderBlockingTab = renderBlockingTab;
  V.afterRenderBlockingTab = afterRenderBlockingTab;
  V.handleBlockingAction = handleBlockingAction;
  V.handleBlockingChange = handleBlockingChange;
  V.handleBlockingBlur = handleBlockingBlur;
  V.handleBlockingInput = handleBlockingInput;
})();
"#####;
