//! Action handlers, SHA-256 reference image import, bounded preview loading, and
//! non-blocking Lico generation-request dispatch for Tab 3 (`3. Objects`).

use crate::objects_state::{
    object_ref_cache_key, MAX_OBJECT_REF_CACHE_ENTRIES, MAX_OBJECT_REF_LIGHTBOX_DIM,
    MAX_OBJECT_REF_THUMB_DIM,
};
use crate::state::WorkbenchState;
use crate::workspace::load_bounded_image_thumbnail;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use vcue_core::{
    add_object, add_object_in_project, add_object_ref_image, create_object_gen_request,
    default_object_profile, default_object_resolution, find_lico_bin, link_object_shot,
    load_v4_workspace_recovering_history, normalize_lico_session_name, toggle_object_lock,
    update_object_fields, workspace_lico_request_id, AddObjectInput, ObjectGenRequestInput,
    ObjectRefInput, OBJECT_GEN_PROVIDERS,
};
use vcue_gui_primitives::controls::{Action, FilePickerKind, TextInputTarget};
use vcue_model::{FileRef, ObjectAsset, ObjectCategory, ObjectGenRequest, ObjectGenStatus};

fn default_object_template(cat: ObjectCategory, is_ko: bool, seq: usize) -> (&'static str, &'static str, &'static str, String) {
    match (cat, is_ko) {
        (ObjectCategory::Building, true) => (
            "원뿔 움막",
            "원뿔형 초가지붕/나무기둥 정본 건물",
            "canonical conical timber-and-thatch hut exterior master reference, weathered reeds, earthen threshold, neutral overcast daylight, turntable clean silhouette, no modern materials",
            format!("원뿔 움막 {seq}"),
        ),
        (ObjectCategory::Building, false) => (
            "Conical Shelter",
            "Canonical conical timber-and-thatch shelter exterior",
            "canonical conical timber-and-thatch shelter exterior master reference, weathered reeds, earthen threshold, neutral overcast daylight, clean silhouette, no modern materials",
            format!("Conical Shelter {seq}"),
        ),
        (ObjectCategory::GarmentCloth, true) => (
            "비닐/천 가리개",
            "머리 덮개 및 벗어둔 거친 천/외투 정본 형태",
            "canonical coarse woven linen rain hood and draped cloak cloth master reference, natural folds, muted earth tone, flat studio lighting, isolated object",
            format!("천/의복 가리개 {seq}"),
        ),
        (ObjectCategory::GarmentCloth, false) => (
            "Rain Hood Cloth",
            "Canonical rain head-cover and draped cloak cloth",
            "canonical coarse woven linen rain hood and draped cloak cloth master reference, natural folds, muted earth tone, flat studio lighting, isolated object",
            format!("Rain Cloth {seq}"),
        ),
        (ObjectCategory::Sacred, true) => (
            "성물/제단 소품",
            "정본 성물 또는 제단 오브젝트",
            "canonical ancient stone altar relic master reference, hand-hewn limestone texture, neutral lighting, isolated clean background",
            format!("성물/제단 {seq}"),
        ),
        (ObjectCategory::Sacred, false) => (
            "Sacred Relic",
            "Canonical sacred relic or altar object",
            "canonical ancient stone altar relic master reference, hand-hewn limestone texture, neutral lighting, isolated clean background",
            format!("Sacred Relic {seq}"),
        ),
        (ObjectCategory::Nature, true) => (
            "자연물 정본",
            "반복 등장하는 정본 자연 오브젝트",
            "canonical weathered olive branch and stone natural prop master reference, organic silhouette, neutral lighting, isolated background",
            format!("자연물 {seq}"),
        ),
        (ObjectCategory::Nature, false) => (
            "Nature Landmark",
            "Canonical recurring natural landmark or flora item",
            "canonical weathered olive branch and stone natural prop master reference, organic silhouette, neutral lighting, isolated background",
            format!("Nature Item {seq}"),
        ),
        (ObjectCategory::Prop, true) => (
            "정본 소품",
            "장면 간 일관성 유지를 위한 정본 소품",
            "canonical weathered brass storm lantern prop master reference, hand-forged handle, thick glass globe, warm muted metal patina, clean neutral lighting, isolated object",
            format!("정본 소품 {seq}"),
        ),
        (ObjectCategory::Prop, false) => (
            "Hero Prop",
            "Canonical recurring prop for cross-shot continuity",
            "canonical weathered brass storm lantern prop master reference, hand-forged handle, thick glass globe, warm muted metal patina, clean neutral lighting, isolated object",
            format!("Hero Prop {seq}"),
        ),
    }
}

/// Build the canonical `lico session send` argument list matching `vcue_core::v4_lico_bridge`.
fn lico_object_request_args(session: &str, request_id: &str) -> [String; 6] {
    [
        "session".to_string(),
        "send".to_string(),
        session.to_string(),
        "-".to_string(),
        "--request-id".to_string(),
        request_id.to_string(),
    ]
}

fn format_lico_object_request_message(
    obj_id: &str,
    obj_name: &str,
    req_id: &str,
    provider: &str,
    resolution: &str,
    prompt: &str,
    job_rel_path: &str,
) -> String {
    format!(
        "[VCUE Object Gen Request] {req_id}\nObject: {obj_name} ({obj_id})\nProvider: {provider} | Resolution: {resolution}\nJob JSON: {job_rel_path}\nPrompt: {prompt}"
    )
}

/// Dispatch a concise object-generation request to a Lico session asynchronously without blocking
/// the GUI thread or failing local job creation if the `lico` CLI is absent.
#[allow(clippy::too_many_arguments)]
fn spawn_lico_object_request_send(
    workspace_dir: std::path::PathBuf,
    session: String,
    obj_id: String,
    obj_name: String,
    req_id: String,
    provider: String,
    resolution: String,
    prompt: String,
    job_rel_path: String,
) {
    let Some(norm_session) = normalize_lico_session_name(&session) else {
        return;
    };
    let scoped_req_id =
        workspace_lico_request_id(&workspace_dir, &format!("{obj_id}_{req_id}"), 0);
    let args = lico_object_request_args(&norm_session, &scoped_req_id);
    let message = format_lico_object_request_message(
        &obj_id,
        &obj_name,
        &req_id,
        &provider,
        &resolution,
        &prompt,
        &job_rel_path,
    );
    let _ = std::thread::Builder::new()
        .name("vcue-lico-obj-req".into())
        .spawn(move || {
            let Some(lico_bin) = find_lico_bin() else {
                return;
            };
            let Ok(mut child) = Command::new(lico_bin)
                .args(&args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            else {
                return;
            };
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(message.as_bytes());
            }
            let _ = child.wait();
        });
}

impl WorkbenchState {
    pub fn current_object(&self) -> Option<&ObjectAsset> {
        self.project.objects.get(self.objects_ui.selected_idx)
    }

    pub(crate) fn reload_objects_workspace_after_core_op(&mut self) -> Result<(), String> {
        let (proj, hist, _errs) = load_v4_workspace_recovering_history(&self.workspace_dir)?;
        self.project = proj;
        self.history = hist;
        self.objects_ui.sync_from_project(&self.project);
        self.dirty = false;
        self.note_non_text_mutation();
        self.sync_disk_watch_stamps();
        self.refresh_auto_saved_note();
        self.refresh_change_impact_async();
        Ok(())
    }

    pub(crate) fn ensure_active_object_ref_thumb_loaded(&mut self) {
        self.objects_ui.sync_from_project(&self.project);
        let Some(obj) = self.current_object() else {
            return;
        };
        let obj_id = obj.id.clone();
        let refs = obj.reference_images.clone();
        if refs.is_empty() {
            return;
        }
        let sel = self.objects_ui.selected_ref_idx.min(refs.len() - 1);
        self.objects_ui.selected_ref_idx = sel;
        let ref_img = &refs[sel];
        let key = object_ref_cache_key(&obj_id, ref_img);
        if !self.objects_ui.thumb_cache.contains_key(&key) {
            if self.objects_ui.thumb_cache.len() >= MAX_OBJECT_REF_CACHE_ENTRIES {
                self.objects_ui.thumb_cache.retain(|(oid, _), _| oid == &obj_id);
                if self.objects_ui.thumb_cache.len() >= MAX_OBJECT_REF_CACHE_ENTRIES {
                    self.objects_ui.thumb_cache.clear();
                }
            }
            let fref = FileRef {
                path: ref_img.path.clone(),
                sha256: ref_img.sha256.clone(),
            };
            let decoded =
                load_bounded_image_thumbnail(&self.workspace_dir, &fref, MAX_OBJECT_REF_THUMB_DIM);
            self.objects_ui.thumb_cache.insert(key, decoded);
        }
    }

    fn load_object_lightbox_frame(&mut self, obj_idx: usize, ref_idx: usize) {
        let Some(ref_img) = self
            .project
            .objects
            .get(obj_idx)
            .and_then(|o| o.reference_images.get(ref_idx))
            .cloned()
        else {
            self.objects_ui.lightbox_frame = None;
            return;
        };
        let fref = FileRef {
            path: ref_img.path,
            sha256: ref_img.sha256,
        };
        self.objects_ui.lightbox_frame =
            load_bounded_image_thumbnail(&self.workspace_dir, &fref, MAX_OBJECT_REF_LIGHTBOX_DIM)
                .map(|frame| ((obj_idx, ref_idx), frame));
    }

    /// Dispatch any Tab 3 (`3. Objects`) action variant; returns `true` if handled.
    pub(crate) fn apply_object_action(&mut self, action: Action) -> bool {
        match action {
            Action::SelectObject(idx) => {
                if self.project.objects.is_empty() {
                    return true;
                }
                if matches!(
                    self.focused_text_input,
                    Some(
                        TextInputTarget::ObjectName
                            | TextInputTarget::ObjectNotes
                            | TextInputTarget::ObjectPrompt
                    )
                ) {
                    self.action_blur_text_input();
                }
                self.objects_ui.selected_idx = idx.min(self.project.objects.len() - 1);
                self.objects_ui.selected_ref_idx = 0;
                self.objects_ui.lightbox = None;
                self.objects_ui.lightbox_frame = None;
                self.objects_ui.reveal_selected(self.project.objects.len());
                self.objects_ui.sync_from_project(&self.project);
                self.ensure_active_object_ref_thumb_loaded();
                true
            }
            Action::ScrollObjectList(delta) => {
                let total = self.project.objects.len();
                let vis = self.objects_ui.list_visible_slots.get().max(1);
                let max_sc = total.saturating_sub(vis);
                self.objects_ui.list_scroll =
                    (self.objects_ui.list_scroll as isize + delta as isize)
                        .clamp(0, max_sc as isize) as usize;
                true
            }
            Action::StepObject(delta) => {
                if !self.project.objects.is_empty() {
                    let cur = self.objects_ui.selected_idx as isize;
                    let max_i = (self.project.objects.len() - 1) as isize;
                    let next = (cur + delta as isize).clamp(0, max_i) as usize;
                    return self.apply_object_action(Action::SelectObject(next));
                }
                true
            }
            Action::PageObject(delta) => {
                let step = self.objects_ui.list_visible_slots.get().max(1) as i32;
                self.apply_object_action(Action::StepObject(delta.saturating_mul(step)))
            }
            Action::AddObject(cat_code) => {
                self.action_add_object(cat_code);
                true
            }
            Action::CycleObjectCategory => {
                self.action_cycle_object_category();
                true
            }
            Action::SelectObjectRef(idx) => {
                self.action_select_object_ref(idx);
                true
            }
            Action::OpenObjectLightbox(obj_idx, ref_idx) => {
                self.action_open_object_lightbox(obj_idx, ref_idx);
                true
            }
            Action::CloseObjectLightbox => {
                self.action_close_object_lightbox();
                true
            }
            Action::ToggleObjectLock => {
                self.action_toggle_object_lock();
                true
            }
            Action::ImportObjectRefImage => {
                if self.current_object().is_some() {
                    self.action_open_file_picker(FilePickerKind::ObjectRefPng);
                }
                true
            }
            Action::CycleObjectProvider => {
                let len = OBJECT_GEN_PROVIDERS.len().max(1);
                self.objects_ui.provider_idx = (self.objects_ui.provider_idx + 1) % len;
                let p = self.objects_ui.provider();
                let res = default_object_resolution(p);
                self.status_line = format!("{p} ({res})");
                true
            }
            Action::LinkObjectCurrentShot => {
                self.action_link_object_current_shot();
                true
            }
            Action::RequestObjectGeneration => {
                self.action_request_object_generation();
                true
            }
            _ => false,
        }
    }

    fn flush_pending_object_text_edits(&mut self) {
        if matches!(
            self.focused_text_input,
            Some(
                TextInputTarget::ObjectName
                    | TextInputTarget::ObjectNotes
                    | TextInputTarget::ObjectPrompt
            )
        ) {
            self.action_blur_text_input();
        }
    }

    fn action_add_object(&mut self, cat_code: u8) {
        self.flush_pending_object_text_edits();
        let cat = ObjectCategory::from_code(cat_code);
        let is_ko = self.i18n.active_code() == "ko";
        let seq = self.project.objects.len() + 1;
        let (_base, desc, prompt, name) = default_object_template(cat, is_ko, seq);
        let input = AddObjectInput {
            id: None,
            name: name.clone(),
            category: cat,
            description: desc.to_string(),
            prompt: prompt.to_string(),
            state_variants: Vec::new(),
            linked_set_id: None,
            shot_ids: Vec::new(),
        };
        if self.is_demo {
            let prev = self.project.clone();
            match add_object_in_project(&mut self.project, &input) {
                Ok(asset) => {
                    self.history
                        .push_undo(format!("[Demo] Add object: {}", asset.id), prev);
                    self.objects_ui.selected_idx = self.project.objects.len() - 1;
                    self.objects_ui.selected_ref_idx = 0;
                    self.objects_ui.reveal_selected(self.project.objects.len());
                    self.objects_ui.sync_from_project(&self.project);
                    self.note_non_text_mutation();
                    self.status_line = self
                        .i18n
                        .tf("objects.status.added", &[("name", &asset.name)]);
                }
                Err(e) => self.status_line = e,
            }
            return;
        }
        if !self.project_loaded {
            self.status_line = self.i18n.t("status.no_project_note").to_string();
            return;
        }
        match add_object(&self.workspace_dir, &input) {
            Ok((asset, _depth)) => {
                let _ = self.reload_objects_workspace_after_core_op();
                if let Some(pos) = self.project.objects.iter().position(|o| o.id == asset.id) {
                    self.objects_ui.selected_idx = pos;
                }
                self.objects_ui.selected_ref_idx = 0;
                self.objects_ui.reveal_selected(self.project.objects.len());
                self.objects_ui.sync_from_project(&self.project);
                self.status_line = self
                    .i18n
                    .tf("objects.status.added", &[("name", &asset.name)]);
            }
            Err(e) => self.status_line = e,
        }
    }

    fn action_cycle_object_category(&mut self) {
        self.flush_pending_object_text_edits();
        let Some(obj) = self.current_object().cloned() else {
            return;
        };
        let next_cat = obj.category.next();
        if self.is_demo {
            self.history
                .push_undo(format!("[Demo] Object category: {}", obj.id), self.project.clone());
            if let Some(o) = self.project.object_mut(&obj.id) {
                o.category = next_cat;
            }
            self.note_non_text_mutation();
            self.status_line = self.i18n.t(next_cat.label_key()).to_string();
            return;
        }
        match update_object_fields(
            &self.workspace_dir,
            &obj.id,
            None,
            Some(next_cat),
            None,
            None,
            None,
        ) {
            Ok(_) => {
                let _ = self.reload_objects_workspace_after_core_op();
                self.status_line = self.i18n.t(next_cat.label_key()).to_string();
            }
            Err(e) => self.status_line = e,
        }
    }

    fn action_select_object_ref(&mut self, idx: usize) {
        let Some(obj) = self.current_object() else {
            return;
        };
        if obj.reference_images.is_empty() {
            return;
        }
        let clamped = idx.min(obj.reference_images.len() - 1);
        self.objects_ui.selected_ref_idx = clamped;
        let obj_idx = self.objects_ui.selected_idx;
        self.ensure_active_object_ref_thumb_loaded();
        if self.objects_ui.lightbox.is_some() {
            self.objects_ui.lightbox = Some((obj_idx, clamped));
            self.load_object_lightbox_frame(obj_idx, clamped);
        }
    }

    fn action_open_object_lightbox(&mut self, obj_idx: usize, ref_idx: usize) {
        let Some(obj) = self.project.objects.get(obj_idx) else {
            return;
        };
        if obj.reference_images.is_empty() {
            return;
        }
        let r_idx = ref_idx.min(obj.reference_images.len() - 1);
        self.objects_ui.selected_idx = obj_idx;
        self.objects_ui.selected_ref_idx = r_idx;
        self.objects_ui.sync_from_project(&self.project);
        self.ensure_active_object_ref_thumb_loaded();
        self.objects_ui.lightbox = Some((obj_idx, r_idx));
        self.load_object_lightbox_frame(obj_idx, r_idx);
    }

    pub(crate) fn action_close_object_lightbox(&mut self) {
        self.objects_ui.lightbox = None;
        self.objects_ui.lightbox_frame = None;
    }

    fn action_toggle_object_lock(&mut self) {
        self.flush_pending_object_text_edits();
        let Some(obj) = self.current_object().cloned() else {
            return;
        };
        if self.is_demo {
            self.history
                .push_undo(format!("[Demo] Toggle object lock: {}", obj.id), self.project.clone());
            let mut now_locked = false;
            if let Some(o) = self.project.object_mut(&obj.id) {
                o.locked = !o.locked;
                now_locked = o.locked;
            }
            self.note_non_text_mutation();
            let key = if now_locked {
                "objects.status.locked"
            } else {
                "objects.status.unlocked"
            };
            self.status_line = self.i18n.tf(key, &[("name", &obj.name)]);
            return;
        }
        match toggle_object_lock(&self.workspace_dir, &obj.id, None) {
            Ok((locked, _depth)) => {
                let _ = self.reload_objects_workspace_after_core_op();
                let key = if locked {
                    "objects.status.locked"
                } else {
                    "objects.status.unlocked"
                };
                self.status_line = self.i18n.tf(key, &[("name", &obj.name)]);
            }
            Err(e) => self.status_line = e,
        }
    }

    fn action_link_object_current_shot(&mut self) {
        self.flush_pending_object_text_edits();
        let Some(obj) = self.current_object().cloned() else {
            return;
        };
        let Some(shot_id) = self.current_shot().map(|s| s.id.clone()) else {
            return;
        };
        let currently_linked = obj.shot_ids.iter().any(|s| s == &shot_id);
        if self.is_demo {
            self.history.push_undo(
                format!("[Demo] Toggle shot link {} <-> {}", obj.id, shot_id),
                self.project.clone(),
            );
            if let Some(o) = self.project.object_mut(&obj.id) {
                if currently_linked {
                    o.shot_ids.retain(|s| s != &shot_id);
                } else {
                    o.shot_ids.push(shot_id);
                }
            }
            self.note_non_text_mutation();
            let key = if currently_linked {
                "objects.status.unlinked"
            } else {
                "objects.status.linked"
            };
            self.status_line = self.i18n.tf(key, &[("name", &obj.name)]);
            return;
        }
        match link_object_shot(&self.workspace_dir, &obj.id, &shot_id, currently_linked) {
            Ok((is_linked, _ids, _depth)) => {
                let _ = self.reload_objects_workspace_after_core_op();
                let key = if is_linked {
                    "objects.status.linked"
                } else {
                    "objects.status.unlinked"
                };
                self.status_line = self.i18n.tf(key, &[("name", &obj.name)]);
            }
            Err(e) => self.status_line = e,
        }
    }

    fn action_request_object_generation(&mut self) {
        self.flush_pending_object_text_edits();
        let Some(obj) = self.current_object().cloned() else {
            return;
        };
        let provider = self.objects_ui.provider().to_string();
        let profile = default_object_profile(&provider).to_string();
        let resolution = default_object_resolution(&provider).to_string();
        let prompt = if !self.objects_ui.prompt_buf.trim().is_empty() {
            self.objects_ui.prompt_buf.trim().to_string()
        } else if !obj.prompt.trim().is_empty() {
            obj.prompt.trim().to_string()
        } else if !obj.description.trim().is_empty() {
            obj.description.trim().to_string()
        } else {
            obj.name.clone()
        };
        let lico_session = self
            .remarks
            .lico_session
            .as_deref()
            .and_then(normalize_lico_session_name);

        if self.is_demo {
            let next_n = obj.requests.len() + 1;
            let req_id = format!("req_{next_n:04}");
            let req = ObjectGenRequest {
                id: req_id.clone(),
                created_at: "demo".to_string(),
                provider,
                profile,
                prompt,
                resolution,
                status: ObjectGenStatus::Pending,
                lico_session: lico_session.clone(),
                job_path: Some(format!("work/object_requests/{}_{}.json", obj.id, req_id)),
                notes: "demo".to_string(),
            };
            self.history
                .push_undo(format!("[Demo] Request object gen: {}", obj.id), self.project.clone());
            if let Some(o) = self.project.object_mut(&obj.id) {
                o.requests.push(req);
            }
            self.note_non_text_mutation();
            self.status_line = self
                .i18n
                .tf("objects.status.requested", &[("id", &req_id), ("name", &obj.name)]);
            return;
        }

        let name_to_save = if self.objects_ui.name_buf.trim().is_empty() {
            None
        } else {
            Some(self.objects_ui.name_buf.as_str())
        };
        if let Err(e) = update_object_fields(
            &self.workspace_dir,
            &obj.id,
            name_to_save,
            None,
            Some(self.objects_ui.notes_buf.as_str()),
            Some(&prompt),
            None,
        ) {
            self.status_line = e;
            return;
        }

        let req_input = ObjectGenRequestInput {
            object_id: obj.id.clone(),
            provider: Some(provider.clone()),
            profile: Some(profile),
            prompt: Some(prompt.clone()),
            resolution: Some(resolution.clone()),
            lico_session: lico_session.clone(),
            notes: String::new(),
        };
        match create_object_gen_request(&self.workspace_dir, &req_input) {
            Ok((req, _job_abs, _depth)) => {
                let _ = self.reload_objects_workspace_after_core_op();
                if let Some(ref sess) = lico_session {
                    let job_rel = req.job_path.clone().unwrap_or_default();
                    spawn_lico_object_request_send(
                        self.workspace_dir.clone(),
                        sess.clone(),
                        obj.id.clone(),
                        obj.name.clone(),
                        req.id.clone(),
                        provider,
                        resolution,
                        prompt,
                        job_rel,
                    );
                    self.status_line = self.i18n.tf(
                        "objects.status.requested_lico",
                        &[("id", &req.id), ("session", sess)],
                    );
                } else {
                    self.status_line = self.i18n.tf(
                        "objects.status.requested",
                        &[("id", &req.id), ("name", &obj.name)],
                    );
                }
            }
            Err(e) => self.status_line = e,
        }
    }

    pub(crate) fn import_object_ref_image_file(&mut self, src: &Path) {
        let Some(obj) = self.current_object().cloned() else {
            self.status_line = self.i18n.t("objects.empty").to_string();
            return;
        };
        let label = src
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("master")
            .to_string();
        let ref_input = ObjectRefInput {
            object_id: obj.id.clone(),
            id: None,
            label,
            image: src.to_path_buf(),
            notes: String::new(),
            replace: false,
        };
        match add_object_ref_image(&self.workspace_dir, &ref_input) {
            Ok((_entry, _depth)) => {
                let _ = self.reload_objects_workspace_after_core_op();
                if let Some(cur) = self.current_object() {
                    self.objects_ui.selected_ref_idx = cur.reference_images.len().saturating_sub(1);
                }
                self.ensure_active_object_ref_thumb_loaded();
                self.status_line = self
                    .i18n
                    .tf("objects.status.imported_ref", &[("name", &obj.name)]);
            }
            Err(e) => self.status_line = e,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lico_object_request_args_match_bridge_contract() {
        let ws = std::path::Path::new("ws_sample");
        let norm = normalize_lico_session_name("@Shot-Art-Gen ").expect("normalized session");
        let req_id = workspace_lico_request_id(ws, "obj_hut_01_req_0001", 0);
        assert!(req_id.starts_with("vcue_"));
        assert!(req_id.ends_with("_obj_hut_01_req_0001"));

        let args = lico_object_request_args(&norm, &req_id);
        assert_eq!(args[0], "session");
        assert_eq!(args[1], "send");
        assert_eq!(args[2], "Shot-Art-Gen");
        assert_eq!(args[3], "-");
        assert_eq!(args[4], "--request-id");
        assert_eq!(args[5], req_id);

        let msg = format_lico_object_request_message(
            "obj_hut_01",
            "Conical Hut",
            "req_0001",
            "qwen-edit",
            "1024x1024",
            "weathered timber hut",
            "work/object_requests/obj_hut_01_req_0001.json",
        );
        assert!(msg.contains("[VCUE Object Gen Request] req_0001"));
        assert!(msg.contains("Object: Conical Hut (obj_hut_01)"));
        assert!(msg.contains("Provider: qwen-edit | Resolution: 1024x1024"));
        assert!(msg.contains("Job JSON: work/object_requests/obj_hut_01_req_0001.json"));
        assert!(msg.contains("Prompt: weathered timber hut"));
    }
}
