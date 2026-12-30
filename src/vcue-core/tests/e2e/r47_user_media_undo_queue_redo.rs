//! R47 P1 regression tests (`0.0.20` Undo regression fix):
//! For ALL 4 user media-creation actions:
//!   1. Import Video (`import_takes_batch`)
//!   2. Add First Frame (`attach_shot_first_frame`)
//!   3. Mock Shot (`run_stage(VideoShot, MockSynthetic)`)
//!   4. Repair Candidate (`create_repair_and_splice_candidate`)
//! Verifies for EACH:
//!   (a) Immediate Undo reverts the user-created take/first-frame/repair and its selection
//!       without deleting the media file on disk.
//!   (b) User action -> external queue registers a take on another shot -> Undo reverts ONLY
//!       the user's created entity while preserving the queue take & its selection.
//!   (c) Redo restores the user's created entity & selection while keeping the queue take.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{
    approve_shot_first_frame, attach_shot_first_frame, create_gen09_sample_project,
    create_repair_and_splice_candidate, import_take_for_shot, load_v4_workspace, redo_v4,
    run_stage, save_v4_workspace_pair, undo_v4, StageRunRequest,
};
use vcue_job::{ModelBackendKind, ModelStage};
use vcue_model::{FileRef, QualityTier, RepairAfter, Take, TakeOrigin};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = crate::base_temp_dir().join(format!(
        "vcue_r47_user_media_undo_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir ws");
    d
}

fn queue_register_take(ws: &Path, shot_id: &str, take_id: &str) {
    let (mut p, h) = load_v4_workspace(ws).expect("load ws for queue");
    let src_rel = p
        .takes
        .iter()
        .find(|t| t.shot_id == shot_id)
        .unwrap_or(&p.takes[0])
        .video
        .path
        .clone();
    let dest_rel = format!("media/{take_id}.mp4");
    fs::copy(ws.join(&src_rel), ws.join(&dest_rel)).expect("copy queue mp4");
    let vref = FileRef::from_file(ws.join(&dest_rel), &dest_rel).expect("hash queue mp4");
    p.append_take(Take {
        id: take_id.to_string(),
        shot_id: shot_id.to_string(),
        origin: TakeOrigin::Generated,
        video: vref,
        in_frame: 0,
        frame_count: 108,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: None,
        first_frame_sha256: None,
    })
    .expect("append queue take");
    p.shot_mut(shot_id).unwrap().selected_take_id = Some(take_id.to_string());
    save_v4_workspace_pair(ws, &p, &h).expect("save queue pair");
}

#[test]
fn r47_import_video_first_frame_mock_shot_and_repair_undo_queue_redo() {
    // 1. Import Video
    {
        let ws = temp_ws("import_video");
        create_gen09_sample_project(&ws).expect("sample");
        let (p0, _) = load_v4_workspace(&ws).expect("load0");
        let s1 = p0.chapter.shot_ids[0].clone();
        let s2 = p0.chapter.shot_ids[1].clone();
        let orig_s1 = p0.shot(&s1).unwrap().selected_take_id.clone().unwrap();
        let base_takes = p0.takes.len();
        let src_mp4 = ws.join("ext_import.mp4");
        fs::copy(ws.join(&p0.take(&orig_s1).unwrap().video.path), &src_mp4).expect("copy src");

        let item = import_take_for_shot(&ws, &s1, &src_mp4, false).expect("import take");
        let new_tid = item.take_id.clone();
        let new_mp4 = ws.join(&item.video_rel_path);
        assert!(new_mp4.is_file());

        // (a) Immediate Undo reverts take & selection while preserving MP4 on disk.
        let (mut p, mut h) = load_v4_workspace(&ws).expect("load1");
        undo_v4(&ws, &mut p, &mut h).expect("undo import");
        assert_eq!(p.takes.len(), base_takes);
        assert!(p.take(&new_tid).is_none());
        assert_eq!(p.shot(&s1).unwrap().selected_take_id.as_deref(), Some(orig_s1.as_str()));
        assert!(new_mp4.is_file(), "MP4 on disk must never be deleted on Undo");

        // (c) Redo brings back user's imported take & selection.
        redo_v4(&ws, &mut p, &mut h).expect("redo import");
        assert!(p.take(&new_tid).is_some());
        assert_eq!(p.shot(&s1).unwrap().selected_take_id.as_deref(), Some(new_tid.as_str()));

        // (b) External queue registers take on s2 -> Undo reverts ONLY user's import, keeps queue!
        queue_register_take(&ws, &s2, "tk_q_after_import");
        let (mut p2, mut h2) = load_v4_workspace(&ws).expect("load2");
        undo_v4(&ws, &mut p2, &mut h2).expect("undo import after queue");
        assert!(p2.take(&new_tid).is_none(), "user import must revert");
        assert_eq!(p2.shot(&s1).unwrap().selected_take_id.as_deref(), Some(orig_s1.as_str()));
        assert!(p2.take("tk_q_after_import").is_some(), "queue take must survive");
        assert_eq!(p2.shot(&s2).unwrap().selected_take_id.as_deref(), Some("tk_q_after_import"));

        // (c2) Redo restores user import while keeping queue take!
        redo_v4(&ws, &mut p2, &mut h2).expect("redo import after queue");
        assert!(p2.take(&new_tid).is_some());
        assert_eq!(p2.shot(&s1).unwrap().selected_take_id.as_deref(), Some(new_tid.as_str()));
        assert!(p2.take("tk_q_after_import").is_some());
        assert_eq!(p2.shot(&s2).unwrap().selected_take_id.as_deref(), Some("tk_q_after_import"));
        let _ = fs::remove_dir_all(&ws);
    }

    // 2. Add First Frame
    {
        let ws = temp_ws("first_frame");
        create_gen09_sample_project(&ws).expect("sample");
        let (mut p, mut h) = load_v4_workspace(&ws).expect("load0");
        let s1 = p.chapter.shot_ids[0].clone();
        let s2 = p.chapter.shot_ids[1].clone();
        let orig_kfs = p.shot(&s1).unwrap().first_frames.len();
        let orig_sel_kf = p.shot(&s1).unwrap().selected_first_frame_id.clone();
        let src_png = ws.join("sheets/shem_front.png");

        let cand = attach_shot_first_frame(&ws, &mut p, &mut h, &s1, &src_png, None)
            .expect("attach kf");
        let kf_abs = ws.join(&cand.image.path);
        save_v4_workspace_pair(&ws, &p, &h).expect("save kf");

        // (a) Immediate Undo removes user's first-frame & selection while keeping PNG on disk.
        undo_v4(&ws, &mut p, &mut h).expect("undo kf");
        assert_eq!(p.shot(&s1).unwrap().first_frames.len(), orig_kfs);
        assert_eq!(p.shot(&s1).unwrap().selected_first_frame_id, orig_sel_kf);
        assert!(kf_abs.is_file());

        // (c) Redo restores first-frame & selection.
        redo_v4(&ws, &mut p, &mut h).expect("redo kf");
        assert!(p.shot(&s1).unwrap().first_frame(&cand.id).is_some());
        assert_eq!(
            p.shot(&s1).unwrap().selected_first_frame_id.as_deref(),
            Some(cand.id.as_str())
        );

        // (b) Queue registers take on s2 -> Undo reverts ONLY first-frame, keeps queue take!
        queue_register_take(&ws, &s2, "tk_q_after_kf");
        let (mut p2, mut h2) = load_v4_workspace(&ws).expect("load2");
        undo_v4(&ws, &mut p2, &mut h2).expect("undo kf after queue");
        assert!(p2.shot(&s1).unwrap().first_frame(&cand.id).is_none());
        assert_eq!(p2.shot(&s1).unwrap().selected_first_frame_id, orig_sel_kf);
        assert!(p2.take("tk_q_after_kf").is_some());
        assert_eq!(p2.shot(&s2).unwrap().selected_take_id.as_deref(), Some("tk_q_after_kf"));
        redo_v4(&ws, &mut p2, &mut h2).expect("redo kf after queue");
        assert!(p2.shot(&s1).unwrap().first_frame(&cand.id).is_some());
        assert!(p2.take("tk_q_after_kf").is_some());
        let _ = fs::remove_dir_all(&ws);
    }

    // 3. Mock Shot (`run_stage(VideoShot, MockSynthetic)`)
    {
        let ws = temp_ws("mock_shot");
        create_gen09_sample_project(&ws).expect("sample");
        let (mut p0, mut h0) = load_v4_workspace(&ws).expect("load0");
        let s1 = p0.chapter.shot_ids[0].clone();
        let s2 = p0.chapter.shot_ids[1].clone();
        let orig_s1 = p0.shot(&s1).unwrap().selected_take_id.clone().unwrap();
        let kf = attach_shot_first_frame(&ws, &mut p0, &mut h0, &s1, &ws.join("sheets/shem_front.png"), None)
            .expect("attach kf");
        approve_shot_first_frame(&mut p0, &mut h0, &s1, &kf.id).expect("approve kf");
        save_v4_workspace_pair(&ws, &p0, &h0).expect("save kf");

        let r = run_stage(
            &ws,
            &StageRunRequest {
                stage: ModelStage::VideoShot,
                tier_override: Some(QualityTier::Standard),
                shot_id: Some(s1.clone()),
                backend_override: Some(ModelBackendKind::MockSynthetic),
                max_items: Some(1),
            },
        )
        .expect("run mock shot");
        let mock_tid = r.items[0].produced_take_ids[0].clone();

        // Queue registers take on s2 -> Undo reverts ONLY mock shot, keeps queue take!
        queue_register_take(&ws, &s2, "tk_q_after_mock");
        let (mut p, mut h) = load_v4_workspace(&ws).expect("load after mock+q");
        undo_v4(&ws, &mut p, &mut h).expect("undo mock shot");
        assert!(p.take(&mock_tid).is_none(), "mock take must revert on Undo");
        assert_eq!(p.shot(&s1).unwrap().selected_take_id.as_deref(), Some(orig_s1.as_str()));
        assert!(p.take("tk_q_after_mock").is_some(), "queue take must survive mock Undo");
        assert_eq!(p.shot(&s2).unwrap().selected_take_id.as_deref(), Some("tk_q_after_mock"));

        redo_v4(&ws, &mut p, &mut h).expect("redo mock shot");
        assert!(p.take(&mock_tid).is_some());
        assert_eq!(p.shot(&s1).unwrap().selected_take_id.as_deref(), Some(mock_tid.as_str()));
        assert!(p.take("tk_q_after_mock").is_some());
        let _ = fs::remove_dir_all(&ws);
    }

    // 4. Repair Candidate
    {
        let ws = temp_ws("repair_cand");
        create_gen09_sample_project(&ws).expect("sample");
        let (mut p, mut h) = load_v4_workspace(&ws).expect("load0");
        let s1 = p.chapter.shot_ids[0].clone();
        let s2 = p.chapter.shot_ids[1].clone();

        let rep = create_repair_and_splice_candidate(
            &ws,
            &mut p,
            &mut h,
            &s2,
            [36, 84],
            24,
            RepairAfter::KeepAfter { frame: 96 },
            "수리 테스트",
            "media/candidates/cand_bridge_good_a.mp4",
            "H3",
            false,
        )
        .expect("create repair");
        let cand_tid = rep.candidate_take_id.clone();
        let rep_id = rep.repair_id.clone();

        queue_register_take(&ws, &s1, "tk_q_after_repair");
        let (mut p2, mut h2) = load_v4_workspace(&ws).expect("load after repair+q");
        undo_v4(&ws, &mut p2, &mut h2).expect("undo repair after queue");
        assert!(p2.take(&cand_tid).is_none(), "repair candidate take must revert on Undo");
        assert!(p2.repair(&rep_id).is_none(), "newly created repair must revert on Undo");
        assert!(p2.take("tk_q_after_repair").is_some(), "queue take must survive repair Undo");
        assert_eq!(p2.shot(&s1).unwrap().selected_take_id.as_deref(), Some("tk_q_after_repair"));

        redo_v4(&ws, &mut p2, &mut h2).expect("redo repair after queue");
        assert!(p2.take(&cand_tid).is_some());
        assert!(p2.repair(&rep_id).is_some());
        assert!(p2.take("tk_q_after_repair").is_some());
        let _ = fs::remove_dir_all(&ws);
    }
}
