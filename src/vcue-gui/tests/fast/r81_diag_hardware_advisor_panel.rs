//! R81 (VCUE v0.0.65) fast regression tests for the Non-Blocking Hardware Auto-Binding &
//! Pipeline Advisor panel inside the Diagnostics overlay (`진단 [d]`).

use cosmic_text::{FontSystem, SwashCache};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_gui::{compute_diag_advisor_summary, render_to_buffer, WorkbenchState};
use vcue_gui_primitives::controls::{Action, Controls, Rect};
use vcue_gui_primitives::ACCENT_AMBER;
use vcue_job::{
    validate_catalog_proposal, workspace_catalog_sha256, CatalogChange, CatalogChangeOp,
    CatalogUpdateProposal, ModelCatalog, SourceProvenance, MODELS_V1_FILENAME, PROPOSALS_REL_DIR,
    SCHEMA_CATALOG_PROPOSAL,
};
use vcue_model::{save_json_atomic, SCHEMA_CLUSTER};

struct TempWs {
    path: PathBuf,
}

impl TempWs {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "vcue_r81_{tag}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).expect("create r81 temp workspace");
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempWs {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn seed_advisor_workspace(root: &Path) {
    // 1. vcue_cluster.json: 1 allocatable 24 GiB GPU + 1 reserved GPU 7
    let cluster_json = format!(
        r#"{{
  "schema": "{SCHEMA_CLUSTER}",
  "default_node": "workstation",
  "never_gpus": ["workstation:gpu7"],
  "nodes": [
    {{
      "id": "workstation",
      "host": "127.0.0.1",
      "via": "local",
      "allow": true,
      "transport": "http",
      "reserved_gpus": [7],
      "gpus": [
        {{
          "index": 0,
          "name": "RTX 3090 24GB",
          "vram_gb": 24,
          "role": "video_segment",
          "allow": true,
          "port": 8188
        }},
        {{
          "index": 7,
          "name": "RTX 3090 24GB",
          "vram_gb": 24,
          "role": "reserved_llm",
          "allow": false,
          "port": null
        }}
      ]
    }}
  ]
}}"#
    );
    fs::write(root.join("vcue_cluster.json"), cluster_json).expect("write vcue_cluster.json");

    // 2. vcue_models.json with explicit 3840x2176 still resolution and 0.0.65 catalog version
    let mut catalog = ModelCatalog::default_pre_gpu();
    catalog.catalog_version = Some("0.0.65".to_string());
    if let Some(p_img) = catalog
        .still_providers
        .iter_mut()
        .find(|p| p.id == "p-image-oss")
    {
        p_img.preferred_resolution = Some("3840x2176".to_string());
    }
    catalog
        .save_atomic_no_fsync(root.join(MODELS_V1_FILENAME))
        .expect("write vcue_models.json");

    // 3. Valid .vcue/catalog-proposals/prop-test-001.json anchored to vcue_models.json SHA-256
    let (base_sha, existed) = workspace_catalog_sha256(root).expect("catalog sha256");
    assert!(existed);
    let proposal = CatalogUpdateProposal {
        schema: SCHEMA_CATALOG_PROPOSAL.to_string(),
        proposal_id: "prop-test-001".to_string(),
        catalog_version: "0.0.66".to_string(),
        base_catalog_sha256: base_sha,
        created_at_utc: "2027-01-02T06:00:00Z".to_string(),
        worker_id: "vcue-worker-test".to_string(),
        changes: vec![CatalogChange {
            op: CatalogChangeOp::Update,
            stage_or_kind: "still_providers".to_string(),
            provider: "p-image-oss".to_string(),
            min_vram_gib: 24,
            quant: "w4a8".to_string(),
            preferred_resolution: "3840x2176".to_string(),
            license: "Apache-2.0".to_string(),
            benchmark_summary: "24 GiB w4a8 still benchmark pass".to_string(),
            source_provenance: vec![SourceProvenance {
                url: "https://huggingface.co/example/p-image-oss-w4a8".to_string(),
                sha256: "a".repeat(64),
                retrieved_at_utc: "2027-01-02T05:59:00Z".to_string(),
                artifact_kind: "safetensors".to_string(),
            }],
            profile_id: None,
            tier: None,
            fx_chain: None,
            sample_rate: None,
            set_default: Some(true),
        }],
    };
    validate_catalog_proposal(root, &proposal, Some(24)).expect("proposal must validate");
    let prop_dir = root.join(PROPOSALS_REL_DIR);
    fs::create_dir_all(&prop_dir).expect("create proposals dir");
    save_json_atomic(prop_dir.join("prop-test-001.json"), &proposal)
        .expect("write prop-test-001.json");
}

fn render_diag_frame(state: &WorkbenchState, w: usize, h: usize) -> (Controls, FontSystem, Vec<u32>) {
    let mut controls = Controls::default();
    let mut fs_ctx = FontSystem::new();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; w * h];
    render_to_buffer(state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, w, h);
    (controls, fs_ctx, buf)
}

fn count_color_in_rect(buf: &[u32], width: usize, height: usize, r: Rect, argb: u32) -> usize {
    let x0 = (r[0].max(0.0) as usize).min(width);
    let y0 = (r[1].max(0.0) as usize).min(height);
    let x1 = (r[2].max(0.0) as usize).min(width);
    let y1 = (r[3].max(0.0) as usize).min(height);
    let mut n = 0usize;
    for py in y0..y1 {
        let row = &buf[py * width..(py + 1) * width];
        for &px in &row[x0..x1] {
            if px == argb {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn r81_diag_hardware_advisor_panel_populates_and_paints_ko_and_en() {
    let _env_read = crate::common::env_read_guard();
    let ws = TempWs::new("panel");
    seed_advisor_workspace(ws.path());

    // 1. Direct offline summary computation (pure in-process, zero subprocesses)
    let summary = compute_diag_advisor_summary(Some(ws.path()), false);
    assert_eq!(summary.hardware_tier, "24gb");
    assert_eq!(summary.max_allocatable_vram_gib, 24);
    assert_eq!(summary.probe_source, "cluster-config");
    assert_eq!(summary.allocatable_slot_count, 1);
    assert_eq!(summary.excluded_reserved_count, 1);
    assert_eq!(
        summary.load_balanced_lead_slot.as_deref(),
        Some("workstation:gpu0 (free 24 GiB)")
    );
    assert_eq!(
        summary.recommended_still.as_deref(),
        Some("p-image-oss (w4a8, 3840x2176)")
    );
    assert_eq!(
        summary.recommended_tts.as_deref(),
        Some("supertonic-3 (48kHz)")
    );
    assert_eq!(summary.catalog_version, "0.0.65");
    assert_eq!(summary.pending_proposals, vec!["prop-test-001".to_string()]);

    // 2. Open Diagnostics via Action::ToggleDiagnostics and paint at 1280x800 in both ko and en
    let w = 1280usize;
    let h = 800usize;
    let drawer_w = (w as f32 * 0.50).clamp(520.0, 660.0);
    let drawer: Rect = [
        (w as f32 - drawer_w - 14.0).max(14.0),
        60.0,
        w as f32 - 14.0,
        h.saturating_sub(38) as f32,
    ];
    let advisor_region: Rect = [drawer[0] + 10.0, 196.0, drawer[2] - 10.0, 296.0];

    for lang in ["ko", "en"] {
        let mut state = WorkbenchState::load_workspace_with_lang(Some(ws.path()), Some(lang));
        state.use_null_audio_backend();
        assert!(!state.show_diagnostics);

        state.apply_action(Action::ToggleDiagnostics);
        assert!(state.show_diagnostics);
        assert_eq!(state.diag_advisor_summary(), &summary);

        let (mut controls, mut fs_ctx, buf) = render_diag_frame(&state, w, h);

        // Verify Diagnostics drawer buttons exist, stay inside drawer bounds, and do not clip
        let close_rect = controls
            .hits
            .iter()
            .rev()
            .find(|hit| hit.action == Action::ToggleDiagnostics)
            .map(|hit| hit.rect)
            .unwrap_or_else(|| panic!("[{lang}] missing diag close button"));
        let refresh_rect = controls
            .hits
            .iter()
            .rev()
            .find(|hit| hit.action == Action::RefreshCluster)
            .map(|hit| hit.rect)
            .unwrap_or_else(|| panic!("[{lang}] missing diag refresh button"));

        for (name, r) in [("diag.close", close_rect), ("diag.refresh", refresh_rect)] {
            assert!(
                r[0] >= drawer[0] && r[1] >= drawer[1] && r[2] <= drawer[2] && r[3] <= drawer[3],
                "[{lang}] {name} {r:?} overflowed diagnostics drawer {drawer:?}"
            );
            let lbl = state.i18n.t(name);
            let need = controls.width(&mut fs_ctx, lbl) + 6.0;
            let got = r[2] - r[0];
            assert!(
                got + 0.5 >= need,
                "[{lang}] {name} '{lbl}' clipped: {got:.1} < {need:.1}"
            );
        }

        // Amber proposal badge must visibly paint inside the advisor panel region
        let amber_px = count_color_in_rect(&buf, w, h, advisor_region, ACCENT_AMBER);
        assert!(
            amber_px >= 100,
            "[{lang}] expected amber pending-proposal badge pixels inside advisor panel, got {amber_px}"
        );

        // Zero U+00B7 across all rendered advisor strings
        for key in [
            "diag.advisor_title",
            "diag.advisor_hw_line",
            "diag.advisor_bind_line",
            "diag.advisor_catalog_ver",
            "diag.advisor_proposals_pending",
            "diag.advisor_proposals_hint",
        ] {
            assert!(
                !state.i18n.t(key).contains('\u{00B7}'),
                "[{lang}] {key} must not contain U+00B7"
            );
        }
    }
}

#[test]
fn r81_diag_hardware_advisor_cpu_fallback_and_empty_proposals() {
    let _env_read = crate::common::env_read_guard();
    let empty_ws = TempWs::new("cpu_fallback");

    let summary = compute_diag_advisor_summary(Some(empty_ws.path()), false);
    assert_eq!(summary.hardware_tier, "cpu-only");
    assert_eq!(summary.max_allocatable_vram_gib, 0);
    assert_eq!(summary.probe_source, "cpu-fallback");
    assert_eq!(summary.allocatable_slot_count, 0);
    assert_eq!(summary.excluded_reserved_count, 0);
    assert!(summary.load_balanced_lead_slot.is_none());
    assert!(summary.pending_proposals.is_empty());
    assert!(summary.recommended_still.is_some());
    assert!(summary.recommended_tts.is_some());

    // Paint at 1280x800 and compact 640x420 to confirm zero panic or overflow
    for lang in ["ko", "en"] {
        let mut state = WorkbenchState::load_workspace_with_lang(Some(empty_ws.path()), Some(lang));
        state.use_null_audio_backend();
        state.apply_action(Action::ToggleDiagnostics);
        assert_eq!(state.diag_advisor_summary(), &summary);

        let (_c1, _f1, _b1) = render_diag_frame(&state, 1280, 800);
        let (_c2, _f2, _b2) = render_diag_frame(&state, 640, 420);
    }
}
