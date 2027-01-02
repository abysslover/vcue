//! Embedded JS module for Tab 3 (`3. Objects`): canonical buildings, garments/cloth,
//! hero props, sacred items, nature landmarks, reference master previews, lock badges,
//! linked shots, and structured generation request forms/history.

pub const JS_OBJECTS: &str = r#####"(function () {
  const V = window.VCUE;
  const { S, esc, t, tf, mediaUrl, orderedShots, toast, apiPost, openPicker, render } = V;

  const CATS = [
    { id: "building", key: "objects.cat.building", fb: "Building" },
    { id: "garment_cloth", key: "objects.cat.garment_cloth", fb: "Cloth/Garment" },
    { id: "prop", key: "objects.cat.prop", fb: "Prop" },
    { id: "sacred", key: "objects.cat.sacred", fb: "Sacred" },
    { id: "nature", key: "objects.cat.nature", fb: "Nature" }
  ];

  const PROVIDERS = ["p-image-oss", "qwen-edit", "ideogram-4.6"];

  if (!S.objectsUi) {
    S.objectsUi = { filterCat: "all", reqDraft: {} };
  }

  function catLabel(catId) {
    const found = CATS.find((c) => c.id === catId) || CATS[2];
    return t(found.key, found.fb);
  }

  function getReqDraft(objId) {
    if (!S.objectsUi.reqDraft[objId]) {
      S.objectsUi.reqDraft[objId] = { provider: "p-image-oss", lico_session: "", notes: "" };
    }
    return S.objectsUi.reqDraft[objId];
  }

  function statusPillClass(status) {
    const k = String(status || "pending").toLowerCase();
    if (k === "done") return "pill-ok";
    if (k === "failed") return "pill-danger";
    if (k === "dispatched_lico") return "pill-highlight";
    if (k === "emitted_job") return "pill-standard";
    return "pill-draft";
  }

  function renderObjectsTab() {
    const d = S.data || {};
    const proj = d.project || {};
    const allObjects = proj.objects || [];
    const shots = orderedShots();
    const curShot = shots[S.selectedShotIdx] || null;
    const activeCat = (S.objectsUi && S.objectsUi.filterCat) || "all";
    const visible = activeCat === "all"
      ? allObjects
      : allObjects.filter((o) => (o.category || "prop") === activeCat);

    const filterBar =
      '<div class="row" style="margin-bottom:12px;gap:6px">' +
        '<button class="btn btn-xs' + (activeCat === "all" ? " btn-primary" : "") + '" data-act="obj-filter-cat" data-cat="all">All (' + allObjects.length + ")</button>" +
        CATS.map((c) => {
          const n = allObjects.filter((o) => (o.category || "prop") === c.id).length;
          return '<button class="btn btn-xs' + (activeCat === c.id ? " btn-primary" : "") + '" data-act="obj-filter-cat" data-cat="' + esc(c.id) + '">' +
            esc(t(c.key, c.fb)) + " (" + n + ")</button>";
        }).join("") +
      "</div>";

    const header =
      '<div class="card row-between" style="margin-bottom:12px">' +
        '<div>' +
          '<h2 class="section-title">' + esc(tf("objects.count", { count: allObjects.length }, "Canonical Objects (" + allObjects.length + ")")) + "</h2>" +
          '<div class="section-sub">' + esc(t("objects.field.refs", "Reference Images")) + " / " + esc(t("objects.field.requests", "Generation Requests")) +
            (curShot ? (' | Current Shot: ' + esc(curShot.id)) : "") +
          "</div>" +
        "</div>" +
        '<div class="row">' +
          '<button class="btn btn-sm btn-primary" data-act="obj-add" data-cat="building">' + esc(t("objects.add_building", "+ Building")) + "</button>" +
          '<button class="btn btn-sm btn-primary" data-act="obj-add" data-cat="garment_cloth">' + esc(t("objects.add_cloth", "+ Cloth")) + "</button>" +
          '<button class="btn btn-sm btn-primary" data-act="obj-add" data-cat="prop">' + esc(t("objects.add_prop", "+ Prop")) + "</button>" +
          '<button class="btn btn-sm btn-primary" data-act="tab" data-tab="blocking">' + esc(t("objects.next_blocking", "Next: 4. Blocking ->")) + "</button>" +
        "</div>" +
      "</div>" + filterBar;

    if (allObjects.length === 0) {
      return header + '<div class="card"><div class="section-sub">' +
        esc(t("objects.empty", "No canonical objects yet. Add a building, cloth/garment, or hero prop and request generation.")) +
        "</div></div>";
    }

    if (visible.length === 0) {
      return header + '<div class="card"><div class="section-sub">No objects in category: ' + esc(catLabel(activeCat)) + "</div></div>";
    }

    const cards = visible.map((obj) => {
      const oid = obj.id || "";
      const refs = obj.reference_images || [];
      const shotIds = obj.shot_ids || [];
      const reqs = obj.requests || [];
      const variants = obj.state_variants || [];
      const isLinkedCur = curShot ? shotIds.includes(curShot.id) : false;
      const draft = getReqDraft(oid);

      const refsHtml = refs.length === 0
        ? '<div class="view-empty" style="padding:12px;border:1px dashed var(--border);border-radius:8px">' +
            esc(t("objects.empty_ref_hint", "No reference images yet. Import an image or request generation.")) +
          "</div>"
        : '<div class="char-views-grid" style="grid-template-columns:repeat(auto-fill,minmax(120px,1fr))">' +
            refs.map((r, rIdx) => {
              const srcUrl = r.path && !d.is_demo ? mediaUrl(r.path, r.sha256) : "";
              const dims = (r.width && r.height) ? (r.width + "x" + r.height) : "";
              const imgInner = srcUrl
                ? '<img class="is-zoomable" src="' + esc(srcUrl) + '" alt="' + esc(obj.name + " " + r.label) + '" loading="lazy" data-act="open-lightbox" data-src="' + esc(srcUrl) + '" data-title="' + esc(obj.name + " | " + r.label) + '" data-sub="' + esc(r.notes || r.path || "") + '" />'
                : '<div class="view-empty">' + esc(r.path || r.label) + "</div>";
              return '<div class="view-slot">' +
                '<div class="view-img-wrap">' + imgInner + "</div>" +
                '<div class="view-foot" style="gap:4px">' +
                  '<span title="' + esc(r.sha256 || "") + '">' + esc(r.label || r.id) + "</span>" +
                  (rIdx === 0 ? '<span class="pill pill-ok">' + esc(t("objects.set_master_badge", "Master")) + "</span>" : "") +
                "</div>" +
                (dims ? '<div class="mono section-sub" style="padding:0 6px 5px;font-size:10px">' + esc(dims) + "</div>" : "") +
              "</div>";
            }).join("") +
          "</div>";

      const reqsHtml = reqs.length === 0
        ? '<div class="section-sub">No generation requests yet.</div>'
        : '<div style="display:flex;flex-direction:column;gap:5px;max-height:150px;overflow:auto">' +
            reqs.slice().reverse().map((q) =>
              '<div class="card-subtle" style="padding:7px 9px;display:flex;flex-direction:column;gap:3px">' +
                '<div class="row-between" style="gap:6px">' +
                  '<div class="row" style="gap:6px">' +
                    '<span class="mono" style="font-size:11px;font-weight:700">' + esc(q.id) + "</span>" +
                    '<span class="pill ' + statusPillClass(q.status) + '">' + esc(q.status || "pending") + "</span>" +
                    '<span class="mono section-sub">' + esc(q.provider + " / " + (q.profile || "") + " / " + (q.resolution || "")) + "</span>" +
                  "</div>" +
                  '<span class="mono section-sub" style="font-size:10px">' + esc(q.created_at || "") + "</span>" +
                "</div>" +
                '<div class="section-sub" style="font-size:11px">' + esc(q.prompt || "") + "</div>" +
                ((q.job_path || q.lico_session)
                  ? '<div class="mono section-sub" style="font-size:10px">' +
                      (q.job_path ? ("job: " + esc(q.job_path)) : "") +
                      (q.job_path && q.lico_session ? " | " : "") +
                      (q.lico_session ? ("lico: " + esc(q.lico_session)) : "") +
                    "</div>"
                  : "") +
              "</div>"
            ).join("") +
          "</div>";

      return '<article class="card" style="display:flex;flex-direction:column;gap:10px">' +
        '<div class="row-between" style="gap:8px;align-items:flex-start">' +
          '<div style="display:flex;flex-direction:column;gap:5px;flex:1;min-width:0">' +
            '<div class="row" style="gap:6px;flex-wrap:wrap">' +
              '<span class="pill pill-standard">' + esc(catLabel(obj.category)) + "</span>" +
              '<span class="pill ' + (obj.locked ? "pill-warn" : "pill-draft") + '">' + esc(obj.locked ? t("objects.badge.locked", "Locked") : t("objects.badge.draft", "Draft")) + "</span>" +
              '<span class="pill">' + esc(tf("objects.badge.refs_count", { count: refs.length }, refs.length + " ref(s)")) + "</span>" +
              '<span class="pill">' + esc(tf("objects.badge.shots_count", { count: shotIds.length }, shotIds.length + " shot(s)")) + "</span>" +
              '<span class="pill">' + esc(tf("objects.badge.reqs_count", { count: reqs.length }, reqs.length + " req(s)")) + "</span>" +
              (obj.linked_set_id ? ('<span class="pill mono">set: ' + esc(obj.linked_set_id) + "</span>") : "") +
            "</div>" +
            '<div class="row" style="gap:6px;flex-wrap:nowrap">' +
              '<input type="text" style="flex:1;min-width:120px;font-weight:600" value="' + esc(obj.name || "") + '" data-orig="' + esc(obj.name || "") + '" data-blur="obj-name" data-object-id="' + esc(oid) + '" placeholder="' + esc(t("objects.field.name", "Object Name")) + '" />' +
              '<select style="width:140px" data-change="obj-category" data-object-id="' + esc(oid) + '">' +
                CATS.map((c) => '<option value="' + esc(c.id) + '"' + ((obj.category || "prop") === c.id ? " selected" : "") + ">" + esc(t(c.key, c.fb)) + "</option>").join("") +
              "</select>" +
            "</div>" +
          "</div>" +
          '<div class="row">' +
            '<button class="btn btn-xs ' + (obj.locked ? "btn-warn" : "") + '" data-act="obj-toggle-lock" data-object-id="' + esc(oid) + '" data-locked="' + (obj.locked ? "1" : "0") + '">' +
              esc(obj.locked ? t("objects.btn.unlock", "Unlock Object") : t("objects.btn.lock", "Lock Object")) +
            "</button>" +
          "</div>" +
        "</div>" +
        '<div>' +
          '<label class="field-label">' + esc(t("objects.field.notes", "Notes")) + "</label>" +
          '<textarea rows="2" data-orig="' + esc(obj.description || "") + '" data-blur="obj-notes" data-object-id="' + esc(oid) + '" placeholder="Material, era, scale, continuity notes...">' + esc(obj.description || "") + "</textarea>" +
        "</div>" +
        '<div>' +
          '<label class="field-label">' + esc(t("objects.field.prompt", "Generation Prompt")) + "</label>" +
          '<textarea rows="2" data-orig="' + esc(obj.prompt || "") + '" data-blur="obj-prompt" data-object-id="' + esc(oid) + '" placeholder="Isolated canonical object reference prompt...">' + esc(obj.prompt || "") + "</textarea>" +
        "</div>" +
        (variants.length > 0
          ? '<div class="row" style="gap:5px"><span class="field-label" style="margin:0">Variants:</span>' +
              variants.map((v) => '<span class="pill mono">' + esc(v) + "</span>").join("") +
            "</div>"
          : "") +
        '<div>' +
          '<div class="row-between" style="margin-bottom:6px">' +
            '<label class="field-label" style="margin:0">' + esc(t("objects.field.refs", "Reference Images")) + "</label>" +
            '<button class="btn btn-xs" data-act="obj-import-ref" data-object-id="' + esc(oid) + '">' + esc(t("objects.btn.import_ref", "Import Ref")) + "</button>" +
          "</div>" +
          refsHtml +
        "</div>" +
        '<div>' +
          '<div class="row-between" style="margin-bottom:5px">' +
            '<label class="field-label" style="margin:0">' + esc(t("objects.field.shots", "Linked Shots")) + "</label>" +
            (curShot
              ? '<button class="btn btn-xs ' + (isLinkedCur ? "btn-warn" : "") + '" data-act="obj-link-shot" data-object-id="' + esc(oid) + '" data-shot-id="' + esc(curShot.id) + '" data-unlink="' + (isLinkedCur ? "1" : "0") + '">' +
                  esc(isLinkedCur ? t("objects.btn.unlink_shot", "Unlink Current Shot") : t("objects.btn.link_shot", "Link Current Shot")) + " (" + esc(curShot.id) + ")" +
                "</button>"
              : "") +
          "</div>" +
          '<div class="row" style="gap:5px">' +
            (shotIds.length === 0
              ? '<span class="section-sub">None linked yet.</span>'
              : shotIds.map((sid) => '<span class="pill mono">' + esc(sid) + "</span>").join("")) +
          "</div>" +
        "</div>" +
        '<div class="card-subtle" style="display:flex;flex-direction:column;gap:7px">' +
          '<div class="row-between">' +
            '<strong style="font-size:12px">' + esc(t("objects.field.requests", "Generation Requests")) + "</strong>" +
            '<span class="mono section-sub">' + esc(oid) + "</span>" +
          "</div>" +
          '<div class="row" style="gap:6px;flex-wrap:wrap">' +
            '<select id="obj-req-provider-' + esc(oid) + '" style="width:140px" data-change="obj-req-provider" data-object-id="' + esc(oid) + '">' +
              PROVIDERS.map((p) => '<option value="' + esc(p) + '"' + (draft.provider === p ? " selected" : "") + ">" + esc(p) + "</option>").join("") +
            "</select>" +
            '<input id="obj-req-lico-' + esc(oid) + '" type="text" style="flex:1;min-width:120px" value="' + esc(draft.lico_session || "") + '" placeholder="lico_session (optional)" />' +
            '<input id="obj-req-notes-' + esc(oid) + '" type="text" style="flex:1;min-width:120px" value="' + esc(draft.notes || "") + '" placeholder="Request notes..." />' +
            '<button class="btn btn-xs btn-primary" data-act="obj-request-gen" data-object-id="' + esc(oid) + '">' + esc(t("objects.btn.request_gen", "Request Gen")) + "</button>" +
          "</div>" +
          reqsHtml +
        "</div>" +
      "</article>";
    }).join("");

    return header + '<div class="char-grid">' + cards + "</div>";
  }

  async function handleObjectsAction(act, el) {
    if (act === "obj-filter-cat") {
      S.objectsUi.filterCat = el.dataset.cat || "all";
      render();
      return true;
    }
    if (act === "obj-add") {
      const cat = el.dataset.cat || "prop";
      const label = catLabel(cat);
      const count = (((S.data && S.data.project && S.data.project.objects) || []).length) + 1;
      await apiPost("/api/v0/objects", {
        op: "add",
        name: label + " " + count,
        category: cat,
        description: "",
        prompt: ""
      });
      return true;
    }
    if (act === "obj-toggle-lock") {
      const oid = el.dataset.objectId || "";
      const cur = el.dataset.locked === "1";
      await apiPost("/api/v0/objects/lock", { object_id: oid, locked: !cur });
      return true;
    }
    if (act === "obj-link-shot") {
      const oid = el.dataset.objectId || "";
      const sid = el.dataset.shotId || "";
      const unlink = el.dataset.unlink === "1";
      if (!sid) { toast("No shot selected", "err"); return true; }
      await apiPost("/api/v0/objects/link-shot", { object_id: oid, shot_id: sid, unlink: unlink });
      return true;
    }
    if (act === "obj-import-ref") {
      const oid = el.dataset.objectId || "";
      await openPicker({
        kind: "png",
        mode: "file",
        title: t("picker.title.object_ref", "Select Object Reference Image"),
        onSelect: async (p) => {
          await apiPost("/api/v0/objects/add-ref", { object_id: oid, label: "Master Ref", src_path: p, replace: true });
        }
      });
      return true;
    }
    if (act === "obj-request-gen") {
      const oid = el.dataset.objectId || "";
      const draft = getReqDraft(oid);
      const provEl = document.getElementById("obj-req-provider-" + oid);
      const licoEl = document.getElementById("obj-req-lico-" + oid);
      const notesEl = document.getElementById("obj-req-notes-" + oid);
      const provider = (provEl && provEl.value) || draft.provider || "p-image-oss";
      const licoSession = (licoEl && licoEl.value.trim()) || "";
      const notes = (notesEl && notesEl.value.trim()) || "";
      draft.provider = provider;
      draft.lico_session = licoSession;
      draft.notes = notes;
      const res = await apiPost("/api/v0/objects/request", {
        object_id: oid,
        provider: provider,
        lico_session: licoSession || undefined,
        notes: notes
      });
      if (res) {
        draft.notes = "";
      }
      return true;
    }
    return false;
  }

  async function handleObjectsChange(act, el) {
    if (act === "obj-category") {
      const oid = el.dataset.objectId || "";
      await apiPost("/api/v0/objects/update", { object_id: oid, category: el.value }, { silent: true });
      return true;
    }
    if (act === "obj-req-provider") {
      const oid = el.dataset.objectId || "";
      getReqDraft(oid).provider = el.value || "p-image-oss";
      return true;
    }
    return false;
  }

  async function handleObjectsBlur(act, el) {
    if (el.value === (el.dataset.orig || "")) return true;
    const oid = el.dataset.objectId || "";
    if (act === "obj-name") {
      await apiPost("/api/v0/objects/update", { object_id: oid, name: el.value }, { silent: true });
      return true;
    }
    if (act === "obj-notes") {
      await apiPost("/api/v0/objects/update", { object_id: oid, description: el.value }, { silent: true });
      return true;
    }
    if (act === "obj-prompt") {
      await apiPost("/api/v0/objects/update", { object_id: oid, prompt: el.value }, { silent: true });
      return true;
    }
    return false;
  }

  V.renderObjectsTab = renderObjectsTab;
  V.handleObjectsAction = handleObjectsAction;
  V.handleObjectsChange = handleObjectsChange;
  V.handleObjectsBlur = handleObjectsBlur;
})();
"#####;
