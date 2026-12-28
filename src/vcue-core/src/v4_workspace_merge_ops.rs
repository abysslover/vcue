//! Pure in-memory 3-way merge operations for `ProjectV4` and `ProjectHistoryV4`.
//!
//! Merge DAG order guarantees foreign-key safety (`ProjectV4::validate()`):
//! 0. Independent chapter fields (`title`, `bgm_mix`), `sheets`, `sets`.
//! 1. Externally added `lines` (with same-ID local re-homing; never resurrects local deletes).
//! 2. Externally added `shots` (with same-ID local re-homing; defers take binding to step 6).
//! 3. Shot-referencing chapter fields (`bgm_regions`, `bgm_dips`, `script`), untouched
//!    disk-side shot deletion cleanup, and `chapter.shot_ids` order merge.
//! 4. Externally added `takes` (with same-ID local re-homing scoped to owning shot).
//! 5. Externally added `repairs` (with same-ID collision re-homing & candidate union) +
//!    unsatisfied-take pruning.
//! 6. 3-way merge of shot fields, `shot.lines`, `shot.sheet_ids`, selections/approvals,
//!    and `first_frames`.
//! 7. 3-way merge of dialogue line fields + disk-side deletion cleanup for unreferenced
//!    untouched base lines.
//! 8. `chapter.bgm_candidates` and `selected_bgm_candidate_id`.

use std::collections::BTreeSet;
use vcue_model::{ProjectHistoryV4, ProjectV4, Shot, ShotLineRef};

pub(crate) fn merge_external_disk_history(
    disk_hist: &ProjectHistoryV4,
    history: &mut ProjectHistoryV4,
) {
    history.next_take_seq = history.next_take_seq.max(disk_hist.next_take_seq);
    history.next_repair_seq = history.next_repair_seq.max(disk_hist.next_repair_seq);
    history.next_asset_seq = history.next_asset_seq.max(disk_hist.next_asset_seq);
    for (k, v) in &disk_hist.seam_reviews {
        history
            .seam_reviews
            .entry(k.clone())
            .or_insert_with(|| v.clone());
    }
}

fn allocate_unique_merged_id<F: Fn(&str) -> bool>(prefix: &str, is_free: F) -> String {
    let mut seq = 1u64;
    loop {
        let cand = format!("{prefix}_m{seq:04}");
        if is_free(&cand) {
            return cand;
        }
        seq = seq.saturating_add(1);
    }
}

fn rename_local_line_id(project: &mut ProjectV4, old_id: &str, new_id: &str) {
    for l in &mut project.lines {
        if l.id == old_id {
            l.id = new_id.to_string();
        }
    }
    for s in &mut project.shots {
        for lr in &mut s.lines {
            if lr.line_id == old_id {
                lr.line_id = new_id.to_string();
            }
        }
    }
}

fn rename_local_shot_id(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    old_id: &str,
    new_id: &str,
) {
    for s in &mut project.shots {
        if s.id == old_id {
            s.id = new_id.to_string();
        }
    }
    for sid in &mut project.chapter.shot_ids {
        if sid == old_id {
            *sid = new_id.to_string();
        }
    }
    for entry in &mut project.chapter.script {
        if entry.shot_id.as_deref() == Some(old_id) {
            entry.shot_id = Some(new_id.to_string());
        }
    }
    for r in &mut project.chapter.bgm_regions {
        if r.start.shot_id == old_id {
            r.start.shot_id = new_id.to_string();
        }
        if r.end.shot_id == old_id {
            r.end.shot_id = new_id.to_string();
        }
    }
    for d in &mut project.chapter.bgm_dips {
        if d.start.shot_id == old_id {
            d.start.shot_id = new_id.to_string();
        }
        if d.end.shot_id == old_id {
            d.end.shot_id = new_id.to_string();
        }
    }
    for t in &mut project.takes {
        if t.shot_id == old_id {
            t.shot_id = new_id.to_string();
        }
    }
    if history.selected_shot_id.as_deref() == Some(old_id) {
        history.selected_shot_id = Some(new_id.to_string());
    }
}

fn rename_local_take_id(
    project: &mut ProjectV4,
    local_shot_id: &str,
    old_id: &str,
    new_id: &str,
) {
    for t in &mut project.takes {
        if t.id == old_id {
            t.id = new_id.to_string();
        }
        if t.parent_take_id.as_deref() == Some(old_id) {
            t.parent_take_id = Some(new_id.to_string());
        }
    }
    for s in &mut project.shots {
        if s.id != local_shot_id {
            continue;
        }
        if s.selected_take_id.as_deref() == Some(old_id) {
            s.selected_take_id = Some(new_id.to_string());
        }
        if s.approved_take_id.as_deref() == Some(old_id) {
            s.approved_take_id = Some(new_id.to_string());
        }
    }
    for r in &mut project.repairs {
        if r.base_take_id == old_id {
            r.base_take_id = new_id.to_string();
        }
        for cid in &mut r.candidate_take_ids {
            if cid == old_id {
                *cid = new_id.to_string();
            }
        }
        if r.chosen_take_id.as_deref() == Some(old_id) {
            r.chosen_take_id = Some(new_id.to_string());
        }
    }
}

fn rename_local_repair_id(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    old_id: &str,
    new_id: &str,
) {
    for r in &mut project.repairs {
        if r.id == old_id {
            r.id = new_id.to_string();
        }
    }
    for t in &mut project.takes {
        if t.repair_id.as_deref() == Some(old_id) {
            t.repair_id = Some(new_id.to_string());
        }
    }
    if history.active_repair_id.as_deref() == Some(old_id) {
        history.active_repair_id = Some(new_id.to_string());
    }
}

fn merge_field<T: PartialEq + Clone>(local: &mut T, base: Option<&T>, disk: &T) {
    if let Some(b) = base {
        if disk != b && local == b {
            *local = disk.clone();
        }
    }
}

fn insert_id_near_disk_neighbors(target: &mut Vec<String>, disk_ids: &[String], idx: usize) {
    let sid = &disk_ids[idx];
    for prev in disk_ids[..idx].iter().rev() {
        if let Some(pos) = target.iter().position(|x| x == prev) {
            target.insert(pos + 1, sid.clone());
            return;
        }
    }
    for next in &disk_ids[idx + 1..] {
        if let Some(pos) = target.iter().position(|x| x == next) {
            target.insert(pos, sid.clone());
            return;
        }
    }
    target.push(sid.clone());
}

fn merge_chapter_shot_ids(
    base_ids: Option<&Vec<String>>,
    disk_ids: &[String],
    orig_local_ids: &[String],
    project: &mut ProjectV4,
) {
    let valid_shots: BTreeSet<String> = project.shots.iter().map(|s| s.id.clone()).collect();
    let local_unchanged = base_ids.is_some_and(|b| b.as_slice() == orig_local_ids);
    let disk_changed = base_ids.is_none_or(|b| b.as_slice() != disk_ids);

    if local_unchanged && disk_changed {
        let mut merged = Vec::with_capacity(disk_ids.len().max(orig_local_ids.len()));
        let mut seen = BTreeSet::new();
        for sid in disk_ids {
            if valid_shots.contains(sid) && seen.insert(sid.clone()) {
                merged.push(sid.clone());
            }
        }
        for (idx, sid) in orig_local_ids.iter().enumerate() {
            if valid_shots.contains(sid) && seen.insert(sid.clone()) {
                insert_id_near_disk_neighbors(&mut merged, orig_local_ids, idx);
            }
        }
        project.chapter.shot_ids = merged;
        return;
    }

    let mut seen = BTreeSet::new();
    project
        .chapter
        .shot_ids
        .retain(|sid| valid_shots.contains(sid) && seen.insert(sid.clone()));

    for (idx, disk_sid) in disk_ids.iter().enumerate() {
        if !valid_shots.contains(disk_sid) || seen.contains(disk_sid) {
            continue;
        }
        if base_ids.is_some_and(|b| b.iter().any(|x| x == disk_sid)) {
            continue;
        }
        insert_id_near_disk_neighbors(&mut project.chapter.shot_ids, disk_ids, idx);
        seen.insert(disk_sid.clone());
    }
}

fn merge_shot_lines_3way(
    local: &mut Vec<ShotLineRef>,
    base: Option<&Vec<ShotLineRef>>,
    disk: &[ShotLineRef],
    valid_lines: &BTreeSet<String>,
) {
    match base {
        Some(b) if disk == b.as_slice() => {
            local.retain(|lr| valid_lines.contains(&lr.line_id));
        }
        Some(b) if local == b => {
            *local = disk
                .iter()
                .filter(|lr| valid_lines.contains(&lr.line_id))
                .cloned()
                .collect();
        }
        Some(b) => {
            local.retain(|lr| valid_lines.contains(&lr.line_id));
            for lr in disk {
                if valid_lines.contains(&lr.line_id)
                    && !b.iter().any(|x| x.line_id == lr.line_id)
                    && !local.iter().any(|x| x.line_id == lr.line_id)
                {
                    local.push(lr.clone());
                }
            }
        }
        None => {
            local.retain(|lr| valid_lines.contains(&lr.line_id));
            for lr in disk {
                if valid_lines.contains(&lr.line_id)
                    && !local.iter().any(|x| x.line_id == lr.line_id)
                {
                    local.push(lr.clone());
                }
            }
        }
    }
}

fn merge_shot_sheet_ids_3way(
    local: &mut Vec<String>,
    base: Option<&Vec<String>>,
    disk: &[String],
    valid_sheets: &BTreeSet<String>,
) {
    match base {
        Some(b) if disk == b.as_slice() => {
            local.retain(|sid| valid_sheets.contains(sid));
        }
        Some(b) if local == b => {
            *local = disk
                .iter()
                .filter(|sid| valid_sheets.contains(*sid))
                .cloned()
                .collect();
        }
        Some(b) => {
            local.retain(|sid| valid_sheets.contains(sid));
            for sid in disk {
                if valid_sheets.contains(sid)
                    && !b.iter().any(|x| x == sid)
                    && !local.iter().any(|x| x == sid)
                {
                    local.push(sid.clone());
                }
            }
        }
        None => {
            local.retain(|sid| valid_sheets.contains(sid));
            for sid in disk {
                if valid_sheets.contains(sid) && !local.iter().any(|x| x == sid) {
                    local.push(sid.clone());
                }
            }
        }
    }
}

fn remove_untouched_disk_deleted_shots(
    base: &ProjectV4,
    disk_proj: &ProjectV4,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
) {
    let mut to_remove_shots = BTreeSet::new();
    for s in &project.shots {
        if disk_proj.shot(&s.id).is_some() {
            continue;
        }
        let Some(base_s) = base.shot(&s.id) else {
            continue;
        };
        if s != base_s {
            continue;
        }
        let has_local_new_take = project
            .takes
            .iter()
            .any(|t| t.shot_id == s.id && base.take(&t.id).is_none());
        if has_local_new_take {
            continue;
        }
        let shot_take_ids: BTreeSet<&str> = project
            .takes
            .iter()
            .filter(|t| t.shot_id == s.id)
            .map(|t| t.id.as_str())
            .collect();
        let has_local_new_repair = project.repairs.iter().any(|r| {
            shot_take_ids.contains(r.base_take_id.as_str()) && base.repair(&r.id).is_none()
        });
        if has_local_new_repair {
            continue;
        }
        let ref_by_bgm = project
            .chapter
            .bgm_regions
            .iter()
            .any(|r| r.start.shot_id == s.id || r.end.shot_id == s.id)
            || project
                .chapter
                .bgm_dips
                .iter()
                .any(|d| d.start.shot_id == s.id || d.end.shot_id == s.id);
        if !ref_by_bgm {
            to_remove_shots.insert(s.id.clone());
        }
    }
    if to_remove_shots.is_empty() {
        return;
    }
    let removed_takes: BTreeSet<String> = project
        .takes
        .iter()
        .filter(|t| to_remove_shots.contains(&t.shot_id))
        .map(|t| t.id.clone())
        .collect();
    project.shots.retain(|s| !to_remove_shots.contains(&s.id));
    project
        .takes
        .retain(|t| !to_remove_shots.contains(&t.shot_id));
    project
        .repairs
        .retain(|r| !removed_takes.contains(&r.base_take_id));
    if history
        .selected_shot_id
        .as_deref()
        .is_some_and(|sid| to_remove_shots.contains(sid))
    {
        history.selected_shot_id = None;
    }
}

pub(crate) fn merge_external_disk_project(
    base_project: Option<&ProjectV4>,
    disk_proj: &ProjectV4,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
) {
    // 0. 3-way merge independent chapter fields, sheets, and sets when locally unchanged.
    merge_field(
        &mut project.chapter.title,
        base_project.map(|b| &b.chapter.title),
        &disk_proj.chapter.title,
    );
    merge_field(
        &mut project.chapter.bgm_mix,
        base_project.map(|b| &b.chapter.bgm_mix),
        &disk_proj.chapter.bgm_mix,
    );

    for disk_sh in &disk_proj.sheets {
        if let Some(local_sh) = project.sheets.iter_mut().find(|s| s.id == disk_sh.id) {
            let base_sh = base_project.and_then(|b| b.sheet(&disk_sh.id));
            merge_field(local_sh, base_sh, disk_sh);
        } else if !base_project.is_some_and(|b| b.sheet(&disk_sh.id).is_some()) {
            project.sheets.push(disk_sh.clone());
        }
    }
    for disk_set in &disk_proj.sets {
        if let Some(local_set) = project.sets.iter_mut().find(|s| s.id == disk_set.id) {
            let base_set = base_project.and_then(|b| b.sets.iter().find(|x| x.id == disk_set.id));
            merge_field(local_set, base_set, disk_set);
        } else if !base_project.is_some_and(|b| b.sets.iter().any(|x| x.id == disk_set.id)) {
            project.sets.push(disk_set.clone());
        }
    }

    // 1. Merge externally added dialogue lines BEFORE shots and shot.lines assignments.
    //    Explicitly deleted base lines stay deleted; same-ID independent creations re-home local.
    for disk_line in &disk_proj.lines {
        if base_project.is_some_and(|b| b.line(&disk_line.id).is_some()) {
            continue;
        }
        if let Some(local_existing) = project.line(&disk_line.id).cloned() {
            if local_existing == *disk_line {
                continue;
            }
            let fresh_id = allocate_unique_merged_id(&local_existing.id, |cand| {
                project.line(cand).is_none() && disk_proj.line(cand).is_none()
            });
            rename_local_line_id(project, &local_existing.id, &fresh_id);
        }
        project.lines.push(disk_line.clone());
    }

    // 2. Merge externally added shots BEFORE takes/repairs so takes on externally added shots
    //    are preserved. Re-home colliding local new shot IDs first.
    let orig_local_shot_ids = project.chapter.shot_ids.clone();
    let valid_lines: BTreeSet<String> = project.lines.iter().map(|l| l.id.clone()).collect();
    let valid_sheets: BTreeSet<String> = project.sheets.iter().map(|s| s.id.clone()).collect();
    for disk_shot in &disk_proj.shots {
        if base_project.is_some_and(|b| b.shot(&disk_shot.id).is_some()) {
            continue;
        }
        if let Some(local_existing) = project.shot(&disk_shot.id).cloned() {
            if local_existing == *disk_shot {
                continue;
            }
            let fresh_id = allocate_unique_merged_id(&local_existing.id, |cand| {
                project.shot(cand).is_none()
                    && disk_proj.shot(cand).is_none()
                    && !project.chapter.shot_ids.iter().any(|x| x == cand)
                    && !disk_proj.chapter.shot_ids.iter().any(|x| x == cand)
            });
            rename_local_shot_id(project, history, &local_existing.id, &fresh_id);
        }
        let mut new_shot = disk_shot.clone();
        new_shot.lines.retain(|lr| valid_lines.contains(&lr.line_id));
        new_shot.sheet_ids.retain(|sid| valid_sheets.contains(sid));
        // Defer selected/approved take binding until step 6 (after takes merge) to prevent
        // colliding local take re-homing from mutating the newly added disk shot.
        new_shot.selected_take_id = None;
        new_shot.approved_take_id = None;
        project.shots.push(new_shot);
    }

    // 3. 3-way merge shot-referencing chapter fields, honor untouched disk shot deletions,
    //    and merge chapter.shot_ids order.
    merge_field(
        &mut project.chapter.bgm_regions,
        base_project.map(|b| &b.chapter.bgm_regions),
        &disk_proj.chapter.bgm_regions,
    );
    merge_field(
        &mut project.chapter.bgm_dips,
        base_project.map(|b| &b.chapter.bgm_dips),
        &disk_proj.chapter.bgm_dips,
    );
    merge_field(
        &mut project.chapter.script,
        base_project.map(|b| &b.chapter.script),
        &disk_proj.chapter.script,
    );
    if let Some(base) = base_project {
        remove_untouched_disk_deleted_shots(base, disk_proj, project, history);
    }
    merge_chapter_shot_ids(
        base_project.map(|b| &b.chapter.shot_ids),
        &disk_proj.chapter.shot_ids,
        &orig_local_shot_ids,
        project,
    );
    let valid_shots: BTreeSet<String> = project.shots.iter().map(|s| s.id.clone()).collect();
    project
        .chapter
        .bgm_regions
        .retain(|r| valid_shots.contains(&r.start.shot_id) && valid_shots.contains(&r.end.shot_id));
    project
        .chapter
        .bgm_dips
        .retain(|d| valid_shots.contains(&d.start.shot_id) && valid_shots.contains(&d.end.shot_id));

    // 4. Preserve externally added takes; re-home colliding local new take_ids safely.
    let mut newly_added_takes: BTreeSet<String> = BTreeSet::new();
    for disk_take in &disk_proj.takes {
        if base_project.is_some_and(|b| b.take(&disk_take.id).is_some())
            || project.shot(&disk_take.shot_id).is_none()
        {
            continue;
        }
        if let Some(local_existing) = project.take(&disk_take.id).cloned() {
            if local_existing == *disk_take {
                continue;
            }
            let fresh_id = loop {
                let seq = history.allocate_take_seq(project);
                let cand = format!("{}_m{seq:04}", local_existing.id);
                if project.take(&cand).is_none() && disk_proj.take(&cand).is_none() {
                    break cand;
                }
            };
            rename_local_take_id(project, &local_existing.shot_id, &local_existing.id, &fresh_id);
        }
        if project.append_take(disk_take.clone()).is_ok() {
            newly_added_takes.insert(disk_take.id.clone());
        }
    }

    // 5. Preserve externally added repairs (and newly appended candidate_take_ids on repairs).
    for disk_rep in &disk_proj.repairs {
        if let Some(local_rep) = project.repair(&disk_rep.id).cloned() {
            let base_rep = base_project.and_then(|b| b.repair(&disk_rep.id));
            if base_rep.is_none()
                && (local_rep.base_take_id != disk_rep.base_take_id
                    || local_rep.defect != disk_rep.defect
                    || local_rep.before_frame != disk_rep.before_frame
                    || local_rep.after != disk_rep.after)
            {
                let fresh_id = allocate_unique_merged_id(&local_rep.id, |cand| {
                    project.repair(cand).is_none() && disk_proj.repair(cand).is_none()
                });
                rename_local_repair_id(project, history, &local_rep.id, &fresh_id);
            } else {
                let existing: BTreeSet<&str> =
                    local_rep.candidate_take_ids.iter().map(String::as_str).collect();
                let to_add: Vec<String> = disk_rep
                    .candidate_take_ids
                    .iter()
                    .filter(|cid| {
                        !existing.contains(cid.as_str())
                            && !base_rep
                                .is_some_and(|b| b.candidate_take_ids.iter().any(|x| x == *cid))
                            && project.take(cid).is_some()
                    })
                    .cloned()
                    .collect();
                let chosen_valid = disk_rep
                    .chosen_take_id
                    .as_deref()
                    .is_none_or(|cid| project.take(cid).is_some());
                if let Some(rep_mut) = project.repair_mut(&disk_rep.id) {
                    rep_mut.candidate_take_ids.extend(to_add);
                    merge_field(
                        &mut rep_mut.instruction,
                        base_rep.map(|b| &b.instruction),
                        &disk_rep.instruction,
                    );
                    if chosen_valid {
                        merge_field(
                            &mut rep_mut.chosen_take_id,
                            base_rep.map(|b| &b.chosen_take_id),
                            &disk_rep.chosen_take_id,
                        );
                    }
                }
                continue;
            }
        }
        if base_project.is_some_and(|b| b.repair(&disk_rep.id).is_some()) {
            continue;
        }
        let refs_ok = project.take(&disk_rep.base_take_id).is_some()
            && disk_rep
                .candidate_take_ids
                .iter()
                .all(|cid| project.take(cid).is_some())
            && disk_rep
                .chosen_take_id
                .as_deref()
                .is_none_or(|cid| project.take(cid).is_some());
        if refs_ok {
            project.repairs.push(disk_rep.clone());
        }
    }

    // Prune any newly appended take whose parent_take_id or repair_id is unsatisfied.
    if !newly_added_takes.is_empty() {
        let valid_takes: BTreeSet<String> = project.takes.iter().map(|t| t.id.clone()).collect();
        let valid_repairs: BTreeSet<String> =
            project.repairs.iter().map(|r| r.id.clone()).collect();
        project.takes.retain(|t| {
            !newly_added_takes.contains(&t.id)
                || (t
                    .parent_take_id
                    .as_deref()
                    .is_none_or(|p| valid_takes.contains(p))
                    && t
                        .repair_id
                        .as_deref()
                        .is_none_or(|r| valid_repairs.contains(r)))
        });
    }

    // 6. 3-way merge shot edits, lines/sheets assignments, selections/approvals, and first_frames.
    let take_shots: Vec<(String, String)> =
        project.takes.iter().map(|t| (t.id.clone(), t.shot_id.clone())).collect();
    let take_for_shot = |tid: &str, sid: &str| take_shots.iter().any(|(id, s)| id == tid && s == sid);
    for shot in &mut project.shots {
        let Some(disk_s) = disk_proj.shot(&shot.id) else { continue; };
        let base_s = base_project.and_then(|b| b.shot(&shot.id));
        merge_field(&mut shot.title, base_s.map(|b| &b.title), &disk_s.title);
        merge_field(&mut shot.direction, base_s.map(|b| &b.direction), &disk_s.direction);
        merge_field(&mut shot.duration_frames, base_s.map(|b| &b.duration_frames), &disk_s.duration_frames);
        merge_shot_lines_3way(&mut shot.lines, base_s.map(|b| &b.lines), &disk_s.lines, &valid_lines);
        merge_shot_sheet_ids_3way(&mut shot.sheet_ids, base_s.map(|b| &b.sheet_ids), &disk_s.sheet_ids, &valid_sheets);
        merge_field(&mut shot.quality_tier, base_s.map(|b| &b.quality_tier), &disk_s.quality_tier);
        merge_field(&mut shot.blocking, base_s.map(|b| &b.blocking), &disk_s.blocking);
        merge_field(&mut shot.no_first_frame, base_s.map(|b| &b.no_first_frame), &disk_s.no_first_frame);
        merge_field(&mut shot.part_label, base_s.map(|b| &b.part_label), &disk_s.part_label);
        merge_field(&mut shot.act_label, base_s.map(|b| &b.act_label), &disk_s.act_label);
        for disk_kf in &disk_s.first_frames {
            if shot.first_frame(&disk_kf.id).is_none()
                && !base_s.is_some_and(|b| b.first_frame(&disk_kf.id).is_some())
            {
                shot.first_frames.push(disk_kf.clone());
            }
        }
        merge_opt_id(&mut shot.selected_take_id, base_s.map(|b| &b.selected_take_id), &disk_s.selected_take_id, |tid| take_for_shot(tid, &shot.id));
        merge_opt_id(&mut shot.approved_take_id, base_s.map(|b| &b.approved_take_id), &disk_s.approved_take_id, |tid| take_for_shot(tid, &shot.id));
        merge_shot_first_frame_ids(shot, base_s, disk_s);
    }

    // 7. 3-way merge dialogue line text/speaker/metadata + audio + audio_text_sha256,
    //    and honor disk-side deletion of unreferenced, locally-unmodified base lines.
    for line in &mut project.lines {
        let Some(disk_l) = disk_proj.line(&line.id) else { continue; };
        let base_l = base_project.and_then(|b| b.line(&line.id));
        merge_field(&mut line.speaker, base_l.map(|b| &b.speaker), &disk_l.speaker);
        merge_field(&mut line.text, base_l.map(|b| &b.text), &disk_l.text);
        merge_field(&mut line.tts_text, base_l.map(|b| &b.tts_text), &disk_l.tts_text);
        merge_field(&mut line.voice_id, base_l.map(|b| &b.voice_id), &disk_l.voice_id);
        merge_field(&mut line.subtitle_only, base_l.map(|b| &b.subtitle_only), &disk_l.subtitle_only);
        let adopt_audio = match base_l {
            Some(b) => disk_l.audio != b.audio && line.audio == b.audio,
            None => line.audio.is_none() && disk_l.audio.is_some(),
        };
        if adopt_audio {
            line.audio = disk_l.audio.clone();
            line.audio_text_sha256 = disk_l.audio_text_sha256.clone();
        }
    }
    if let Some(base) = base_project {
        let referenced_lines: BTreeSet<String> = project
            .shots
            .iter()
            .flat_map(|s| s.lines.iter().map(|lr| lr.line_id.clone()))
            .collect();
        project.lines.retain(|l| {
            disk_proj.line(&l.id).is_some()
                || base.line(&l.id).is_none()
                || base.line(&l.id) != Some(l)
                || referenced_lines.contains(&l.id)
        });
    }

    // 8. Preserve externally added BGM candidates, 3-way merge labels, and merge selection.
    for disk_bgm in &disk_proj.chapter.bgm_candidates {
        if let Some(local_bgm) = project.chapter.bgm_candidates.iter_mut().find(|c| c.id == disk_bgm.id) {
            let base_bgm = base_project.and_then(|b| b.chapter.bgm_candidate(&disk_bgm.id));
            merge_field(&mut local_bgm.label, base_bgm.map(|b| &b.label), &disk_bgm.label);
        } else if !base_project.is_some_and(|b| b.chapter.bgm_candidate(&disk_bgm.id).is_some()) {
            project.chapter.bgm_candidates.push(disk_bgm.clone());
        }
    }
    let bgm_ids: BTreeSet<String> = project.chapter.bgm_candidates.iter().map(|c| c.id.clone()).collect();
    merge_opt_id(&mut project.chapter.selected_bgm_candidate_id, base_project.map(|b| &b.chapter.selected_bgm_candidate_id), &disk_proj.chapter.selected_bgm_candidate_id, |cid| bgm_ids.contains(cid));
}

fn merge_opt_id<F: Fn(&str) -> bool>(
    local: &mut Option<String>,
    base: Option<&Option<String>>,
    disk: &Option<String>,
    valid: F,
) {
    let adopt = match base {
        Some(b) => disk != b && local == b,
        None => local.is_none() && disk.is_some(),
    };
    if adopt && disk.as_deref().is_none_or(&valid) {
        *local = disk.clone();
    }
}

fn merge_shot_first_frame_ids(shot: &mut Shot, base_s: Option<&Shot>, disk_s: &Shot) {
    let kf_ids: BTreeSet<String> = shot.first_frames.iter().map(|k| k.id.clone()).collect();
    merge_opt_id(&mut shot.selected_first_frame_id, base_s.map(|b| &b.selected_first_frame_id), &disk_s.selected_first_frame_id, |kid| kf_ids.contains(kid));
    merge_opt_id(&mut shot.approved_first_frame_id, base_s.map(|b| &b.approved_first_frame_id), &disk_s.approved_first_frame_id, |kid| kf_ids.contains(kid));
}
