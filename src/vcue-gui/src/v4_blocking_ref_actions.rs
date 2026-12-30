//! SpatialSet 2D reference ground-truth viewer state transitions, bounded thumbnail caching,
//! and full-window lightbox management for Tab 3 (`3. Blocking`).

use crate::state::WorkbenchState;
use crate::workspace::load_bounded_image_thumbnail;
use vcue_model::{FileRef, SpatialSet, SpatialSetReferenceImage};

const MAX_SET_REF_THUMB_DIM: u32 = 480;
const MAX_SET_REF_LIGHTBOX_DIM: u32 = 960;
const MAX_SET_REF_CACHE_ENTRIES: usize = 32;

pub(crate) fn set_ref_cache_key(set_id: &str, ref_img: &SpatialSetReferenceImage) -> (String, String) {
    (
        set_id.to_string(),
        format!("{}|{}|{}", ref_img.id, ref_img.path, ref_img.sha256),
    )
}

impl WorkbenchState {
    /// Returns the currently viewed/assigned `SpatialSet` for the active shot in Blocking.
    pub fn active_blocking_spatial_set(&self) -> Option<&SpatialSet> {
        let set_id = self
            .current_shot()
            .and_then(|s| s.blocking.as_ref())
            .and_then(|b| b.set_id.as_deref())?;
        self.project.set(set_id)
    }

    /// Synchronize `selected_set_ref_idx` with the active `SpatialSet` and lazily decode
    /// the active 2D reference thumbnail once into `blocking_ui.set_ref_thumb_cache`.
    /// Missing or corrupt files are cached as `None` so repaints never re-read or stall.
    pub fn ensure_active_set_ref_thumb_loaded(&mut self) {
        let active = self.active_blocking_spatial_set().map(|st| {
            (
                st.id.clone(),
                st.reference_images.clone(),
            )
        });

        let Some((set_id, refs)) = active else {
            self.blocking_ui.active_set_ref_set_id = None;
            self.blocking_ui.selected_set_ref_idx = 0;
            self.blocking_ui.set_ref_lightbox = None;
            self.blocking_ui.set_ref_lightbox_frame = None;
            return;
        };

        if self.blocking_ui.active_set_ref_set_id.as_deref() != Some(set_id.as_str()) {
            self.blocking_ui.active_set_ref_set_id = Some(set_id.clone());
            self.blocking_ui.selected_set_ref_idx = 0;
            if self
                .blocking_ui
                .set_ref_lightbox
                .as_ref()
                .is_some_and(|(sid, _)| sid != &set_id)
            {
                self.blocking_ui.set_ref_lightbox = None;
                self.blocking_ui.set_ref_lightbox_frame = None;
            }
        }

        if refs.is_empty() {
            self.blocking_ui.selected_set_ref_idx = 0;
            self.blocking_ui.set_ref_lightbox = None;
            self.blocking_ui.set_ref_lightbox_frame = None;
            return;
        }

        let sel_idx = self.blocking_ui.selected_set_ref_idx.min(refs.len() - 1);
        self.blocking_ui.selected_set_ref_idx = sel_idx;

        if let Some((ref lb_set, ref mut lb_idx)) = self.blocking_ui.set_ref_lightbox {
            if lb_set == &set_id {
                *lb_idx = (*lb_idx).min(refs.len() - 1);
            } else {
                self.blocking_ui.set_ref_lightbox = None;
                self.blocking_ui.set_ref_lightbox_frame = None;
            }
        }

        let ref_img = &refs[sel_idx];
        let key = set_ref_cache_key(&set_id, ref_img);
        if !self.blocking_ui.set_ref_thumb_cache.contains_key(&key) {
            if self.blocking_ui.set_ref_thumb_cache.len() >= MAX_SET_REF_CACHE_ENTRIES {
                self.blocking_ui
                    .set_ref_thumb_cache
                    .retain(|(sid, _), _| sid == &set_id);
                if self.blocking_ui.set_ref_thumb_cache.len() >= MAX_SET_REF_CACHE_ENTRIES {
                    self.blocking_ui.set_ref_thumb_cache.clear();
                }
            }
            let fref = FileRef {
                path: ref_img.path.clone(),
                sha256: ref_img.sha256.clone(),
            };
            let decoded =
                load_bounded_image_thumbnail(&self.workspace_dir, &fref, MAX_SET_REF_THUMB_DIM);
            self.blocking_ui.set_ref_thumb_cache.insert(key, decoded);
        }
    }

    fn load_set_ref_lightbox_frame(&mut self, set_id: &str, ref_idx: usize) {
        let Some(ref_img) = self
            .project
            .set(set_id)
            .and_then(|st| st.reference_images.get(ref_idx))
            .cloned()
        else {
            self.blocking_ui.set_ref_lightbox_frame = None;
            return;
        };
        let fref = FileRef {
            path: ref_img.path,
            sha256: ref_img.sha256,
        };
        self.blocking_ui.set_ref_lightbox_frame =
            load_bounded_image_thumbnail(&self.workspace_dir, &fref, MAX_SET_REF_LIGHTBOX_DIM)
                .map(|frame| ((set_id.to_string(), ref_idx), frame));
    }

    pub(crate) fn action_select_blocking_set_ref(&mut self, idx: usize) {
        let Some((set_id, set_name, count, label)) = self.active_blocking_spatial_set().and_then(|st| {
            if st.reference_images.is_empty() {
                return None;
            }
            let clamped = idx.min(st.reference_images.len() - 1);
            Some((
                st.id.clone(),
                st.name.clone(),
                st.reference_images.len(),
                st.reference_images[clamped].label.clone(),
            ))
        }) else {
            return;
        };
        let clamped = idx.min(count - 1);
        self.blocking_ui.active_set_ref_set_id = Some(set_id.clone());
        self.blocking_ui.selected_set_ref_idx = clamped;
        self.ensure_active_set_ref_thumb_loaded();
        if self.blocking_ui.set_ref_lightbox.is_some() {
            self.blocking_ui.set_ref_lightbox = Some((set_id.clone(), clamped));
            self.load_set_ref_lightbox_frame(&set_id, clamped);
        }
        let cur_s = (clamped + 1).to_string();
        let tot_s = count.to_string();
        self.status_line = self.i18n.tf(
            "blocking.ref2d.status_selected",
            &[
                ("set", &set_name),
                ("label", &label),
                ("cur", &cur_s),
                ("total", &tot_s),
            ],
        );
    }

    pub(crate) fn action_step_blocking_set_ref(&mut self, delta: i32) {
        let count = self
            .active_blocking_spatial_set()
            .map(|st| st.reference_images.len())
            .unwrap_or(0);
        if count <= 1 {
            return;
        }
        let cur = self.blocking_ui.selected_set_ref_idx.min(count - 1) as isize;
        let next = (cur + delta as isize).rem_euclid(count as isize) as usize;
        self.action_select_blocking_set_ref(next);
    }

    pub(crate) fn action_open_blocking_set_ref_lightbox(&mut self, ref_idx: usize) {
        let Some((set_id, count)) = self
            .active_blocking_spatial_set()
            .filter(|st| !st.reference_images.is_empty())
            .map(|st| (st.id.clone(), st.reference_images.len()))
        else {
            return;
        };
        let clamped = ref_idx.min(count - 1);
        self.blocking_ui.active_set_ref_set_id = Some(set_id.clone());
        self.blocking_ui.selected_set_ref_idx = clamped;
        self.ensure_active_set_ref_thumb_loaded();
        self.blocking_ui.set_ref_lightbox = Some((set_id.clone(), clamped));
        self.load_set_ref_lightbox_frame(&set_id, clamped);
    }

    pub(crate) fn action_close_blocking_set_ref_lightbox(&mut self) {
        self.blocking_ui.set_ref_lightbox = None;
        self.blocking_ui.set_ref_lightbox_frame = None;
    }
}
