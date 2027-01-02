//! UI state and bounded reference-image cache for Tab 3 (`3. Objects`).

use std::collections::BTreeMap;
use vcue_core::OBJECT_GEN_PROVIDERS;
use vcue_model::{ObjectAsset, ObjectRefImage, ProjectV4};
use vcue_splice::RgbFrame;

pub(crate) const MAX_OBJECT_REF_THUMB_DIM: u32 = 480;
pub(crate) const MAX_OBJECT_REF_LIGHTBOX_DIM: u32 = 960;
pub(crate) const MAX_OBJECT_REF_CACHE_ENTRIES: usize = 32;

pub(crate) fn object_ref_cache_key(obj_id: &str, ref_img: &ObjectRefImage) -> (String, String) {
    (
        obj_id.to_string(),
        format!("{}|{}|{}", ref_img.id, ref_img.path, ref_img.sha256),
    )
}

/// UI state and bounded preview caches for canonical objects (`3. Objects` tab).
#[derive(Clone, Debug, Default)]
pub struct ObjectsUiState {
    pub selected_idx: usize,
    pub list_scroll: usize,
    pub list_visible_slots: std::cell::Cell<usize>,
    pub list_max_scroll: std::cell::Cell<usize>,
    pub selected_ref_idx: usize,
    pub lightbox: Option<(usize, usize)>,
    pub lightbox_frame: Option<((usize, usize), RgbFrame)>,
    pub thumb_cache: BTreeMap<(String, String), Option<RgbFrame>>,
    pub provider_idx: usize,
    pub name_buf: String,
    pub notes_buf: String,
    pub prompt_buf: String,
    pub synced_object_id: Option<String>,
}

impl ObjectsUiState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear cached previews, lightbox state, and editable buffers on workspace reload.
    pub fn reset(&mut self) {
        self.selected_idx = 0;
        self.list_scroll = 0;
        self.list_visible_slots.set(0);
        self.list_max_scroll.set(0);
        self.selected_ref_idx = 0;
        self.lightbox = None;
        self.lightbox_frame = None;
        self.thumb_cache.clear();
        self.provider_idx = 0;
        self.name_buf.clear();
        self.notes_buf.clear();
        self.prompt_buf.clear();
        self.synced_object_id = None;
    }

    /// Returns the currently selected object generation provider name.
    pub fn provider(&self) -> &'static str {
        let len = OBJECT_GEN_PROVIDERS.len().max(1);
        OBJECT_GEN_PROVIDERS[self.provider_idx % len]
    }

    /// Keeps `selected_idx`, `selected_ref_idx`, and edit buffers synchronized with `project`.
    pub fn sync_from_project(&mut self, project: &ProjectV4) {
        if project.objects.is_empty() {
            self.selected_idx = 0;
            self.list_scroll = 0;
            self.selected_ref_idx = 0;
            self.lightbox = None;
            self.lightbox_frame = None;
            self.name_buf.clear();
            self.notes_buf.clear();
            self.prompt_buf.clear();
            self.synced_object_id = None;
            return;
        }
        self.selected_idx = self.selected_idx.min(project.objects.len() - 1);
        let obj = &project.objects[self.selected_idx];
        self.sync_buffers_from_object(obj);
        if obj.reference_images.is_empty() {
            self.selected_ref_idx = 0;
            self.lightbox = None;
            self.lightbox_frame = None;
        } else {
            self.selected_ref_idx = self.selected_ref_idx.min(obj.reference_images.len() - 1);
            if let Some((lb_obj, lb_ref)) = self.lightbox {
                if lb_obj != self.selected_idx || lb_ref >= obj.reference_images.len() {
                    self.lightbox = None;
                    self.lightbox_frame = None;
                }
            }
        }
    }

    /// Copies editable text fields from `obj` into the UI buffers.
    pub fn sync_buffers_from_object(&mut self, obj: &ObjectAsset) {
        self.name_buf.clone_from(&obj.name);
        self.notes_buf.clone_from(&obj.description);
        self.prompt_buf.clone_from(&obj.prompt);
        self.synced_object_id = Some(obj.id.clone());
    }

    /// Keeps `list_scroll` within bounds so `selected_idx` stays visible.
    pub fn reveal_selected(&mut self, total: usize) {
        if total == 0 {
            self.list_scroll = 0;
            return;
        }
        let vis = self.list_visible_slots.get().max(1);
        let max_scroll = total.saturating_sub(vis);
        let mut sc = self.list_scroll.min(max_scroll);
        if self.selected_idx < sc {
            sc = self.selected_idx;
        } else if self.selected_idx >= sc + vis {
            sc = self.selected_idx + 1 - vis;
        }
        self.list_scroll = sc.min(max_scroll);
    }
}
