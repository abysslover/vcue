//! Folder-navigable built-in file & folder browser (Script / Markdown Plan / Project Folder /
//! Episode Folder / Voice WAV / Video MP4 / Candidate MP4 / Keyframe PNG) and native IME text
//! input actions (`ActiveLineText`, `RepairInstruction`, `ShotTitle`, `ShotPrompt`,
//! `LineSpeaker`, `CharacterName`).

use crate::state::WorkbenchState;
use crate::workspace::{
    analyze_line_wav_streaming, build_line_audio_cache, run_line_prefilter_cache,
    scan_candidate_videos,
};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use vcue_core::{
    add_shot_to_project, assign_line_to_shot, parse_markdown_chapter_plan,
    update_line_text_safely,
};
use vcue_gui_primitives::controls::FilePickerKind;
use vcue_model::{
    sha256_bytes, sha256_file, FileRef, Line, ProjectHistoryV4, QualityTier, Take, TakeOrigin,
};
use vcue_splice::{find_ffmpeg_bin, probe_video_info};

#[derive(Clone, Debug)]
pub struct FilePickerState {
    pub kind: FilePickerKind,
    pub current_dir: PathBuf,
    pub dirs: Vec<PathBuf>,
    pub entries: Vec<PathBuf>,
    pub scroll: usize,
}

impl FilePickerState {
    pub fn title_key(&self) -> &'static str {
        match self.kind {
            FilePickerKind::Script => "picker.title.script",
            FilePickerKind::PlanMarkdown => "picker.title.plan",
            FilePickerKind::ProjectFolder => "picker.title.project_folder",
            FilePickerKind::EpisodeFolder => "picker.title.episode_folder",
            FilePickerKind::VoiceWav => "picker.title.voice",
            FilePickerKind::VideoMp4 => "picker.title.video",
            FilePickerKind::CandidateMp4 => "picker.title.candidate",
            FilePickerKind::KeyframePng => "picker.title.keyframe",
            FilePickerKind::ShotFirstFrame => "picker.title.shot_first_frame",
            FilePickerKind::BlockingKeyframe => "picker.title.blocking_kf",
            FilePickerKind::BlockingClipMp4 => "picker.title.blocking_clip",
            FilePickerKind::ObjectRefPng => "picker.title.object_ref",
        }
    }

    pub fn is_folder_mode(&self) -> bool {
        matches!(
            self.kind,
            FilePickerKind::ProjectFolder | FilePickerKind::EpisodeFolder
        )
    }
}

fn extensions_for(kind: FilePickerKind) -> &'static [&'static str] {
    match kind {
        FilePickerKind::Script => &["txt", "md"],
        FilePickerKind::PlanMarkdown => &["md"],
        FilePickerKind::VoiceWav => &["wav"],
        FilePickerKind::VideoMp4 | FilePickerKind::CandidateMp4 | FilePickerKind::BlockingClipMp4 => &["mp4"],
        FilePickerKind::KeyframePng => &["png"],
        FilePickerKind::ShotFirstFrame | FilePickerKind::ObjectRefPng => &["png", "jpg", "jpeg", "webp"],
        FilePickerKind::BlockingKeyframe => &["png", "jpg", "jpeg"],
        FilePickerKind::ProjectFolder | FilePickerKind::EpisodeFolder => &[],
    }
}

fn scan_dir_matching(dir: &Path, exts: &[&str], out: &mut BTreeSet<PathBuf>) {
    if exts.is_empty() {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(ext) = p.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if exts.iter().any(|x| ext.eq_ignore_ascii_case(x)) {
            out.insert(p);
        }
    }
}

pub(crate) fn scan_subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let hidden = p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with('.'));
        if !hidden {
            dirs.push(p);
        }
    }
    dirs.sort();
    dirs
}

fn is_under_sheets_dir(workspace_dir: &Path, abs: &Path) -> bool {
    let rel = abs
        .strip_prefix(workspace_dir)
        .map(|r| r.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| abs.to_string_lossy().replace('\\', "/"));
    rel.starts_with("sheets/") || rel.contains("/sheets/")
}

pub(crate) fn scan_picker_files(workspace_dir: &Path, kind: FilePickerKind) -> Vec<PathBuf> {
    let exts = extensions_for(kind);
    if exts.is_empty() {
        return Vec::new();
    }
    let mut ws_found = BTreeSet::new();
    let subdirs: &[&str] = match kind {
        FilePickerKind::Script | FilePickerKind::PlanMarkdown => &["", "scripts", "docs", "inbox"],
        FilePickerKind::VoiceWav => &["audio", "media/audio", "inbox", ""],
        FilePickerKind::VideoMp4 => &["media", "media/takes", "takes", "inbox", ""],
        FilePickerKind::CandidateMp4 => &["media/candidates", "candidates", "inbox", "media"],
        FilePickerKind::KeyframePng | FilePickerKind::ShotFirstFrame => {
            &["keyframes", "keyframes/mock", "media/candidates", "media/keyframes", "inbox"]
        }
        FilePickerKind::BlockingKeyframe => {
            &["blocking/keyframes", "keyframes", "media/keyframes", "inbox", ""]
        }
        FilePickerKind::BlockingClipMp4 => {
            &["blocking/animatic", "media", "inbox", ""]
        }
        FilePickerKind::ObjectRefPng => {
            &["assets/objects", "objects", "keyframes", "inbox", ""]
        }
        FilePickerKind::ProjectFolder | FilePickerKind::EpisodeFolder => &[],
    };
    for sub in subdirs {
        let target = if sub.is_empty() {
            workspace_dir.to_path_buf()
        } else {
            workspace_dir.join(sub)
        };
        scan_dir_matching(&target, exts, &mut ws_found);
    }
    let mut parent_found = BTreeSet::new();
    if let Some(parent) = workspace_dir.parent() {
        scan_dir_matching(parent, exts, &mut parent_found);
    }
    if kind == FilePickerKind::KeyframePng {
        ws_found.retain(|p| !is_under_sheets_dir(workspace_dir, p));
        parent_found.retain(|p| !is_under_sheets_dir(workspace_dir, p));
    }
    let mut out: Vec<PathBuf> = ws_found.iter().cloned().collect();
    let remaining = 48usize.saturating_sub(out.len());
    out.extend(
        parent_found
            .into_iter()
            .filter(|p| !ws_found.contains(p))
            .take(remaining),
    );
    out
}

fn scan_single_dir_files(workspace_dir: &Path, dir: &Path, kind: FilePickerKind) -> Vec<PathBuf> {
    let exts = extensions_for(kind);
    if exts.is_empty() {
        return Vec::new();
    }
    let mut found = BTreeSet::new();
    scan_dir_matching(dir, exts, &mut found);
    if kind == FilePickerKind::KeyframePng {
        found.retain(|p| !is_under_sheets_dir(workspace_dir, p));
    }
    found.into_iter().collect()
}

/// Validate an explicitly user-selected keyframe PNG on disk.
/// P1-4: NEVER auto-discovers any PNG from `keyframes/`, `keyframes/mock/`, `media/candidates/`,
/// or `sheets/`; requires explicit user selection.
pub(crate) fn validate_explicit_keyframe_png(
    workspace_dir: &Path,
    selected: Option<&Path>,
) -> Option<(PathBuf, String)> {
    let p = selected?;
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace_dir.join(p)
    };
    if !abs.is_file() || is_under_sheets_dir(workspace_dir, &abs) {
        return None;
    }
    let rel = abs
        .strip_prefix(workspace_dir)
        .map(|r| r.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| abs.to_string_lossy().into_owned());
    Some((abs, rel))
}

fn parse_script_line(raw: &str) -> Option<(Option<String>, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((spk, body)) = rest.split_once(']') {
            let speaker = spk.trim();
            let text = body.trim();
            if !speaker.is_empty() && !text.is_empty() {
                return Some((Some(speaker.to_string()), text.to_string()));
            }
        }
    }
    for sep in [':', '：'] {
        if let Some((left, right)) = trimmed.split_once(sep) {
            let speaker = left.trim();
            let text = right.trim();
            if !speaker.is_empty() && speaker.chars().count() <= 24 && !text.is_empty() {
                return Some((Some(speaker.to_string()), text.to_string()));
            }
        }
    }
    Some((None, trimmed.to_string()))
}

fn copy_into_subdir_if_external(
    workspace_dir: &Path,
    history: &mut ProjectHistoryV4,
    src: &Path,
    subdir: &str,
) -> Result<(PathBuf, String), String> {
    let canon_ws = fs::canonicalize(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());
    let canon_src = fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    if canon_src.starts_with(&canon_ws) {
        let rel = canon_src
            .strip_prefix(&canon_ws)
            .map_err(|e| format!("Path conversion failed: {e}"))?
            .to_string_lossy()
            .replace('\\', "/");
        return Ok((workspace_dir.join(&rel), rel));
    }
    let fname = src
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "Invalid file name".to_string())?;
    let dest_dir = workspace_dir.join(subdir);
    fs::create_dir_all(&dest_dir).map_err(|e| format!("Failed to create folder: {e}"))?;
    let dest = dest_dir.join(fname);
    if dest.exists() {
        let src_sha = sha256_file(src).map_err(|e| format!("Source file hash failed: {e}"))?;
        if sha256_file(&dest).ok().as_deref() == Some(src_sha.as_str()) {
            let rel = format!("{subdir}/{fname}");
            return Ok((dest, rel));
        }
        let stem = src
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("import");
        let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("");
        let (unique_dest, unique_name) = loop {
            let seq = history.allocate_asset_seq();
            let cand_name = if ext.is_empty() {
                format!("{stem}_imp_{seq:04}")
            } else {
                format!("{stem}_imp_{seq:04}.{ext}")
            };
            let cand_path = dest_dir.join(&cand_name);
            if !cand_path.exists() {
                break (cand_path, cand_name);
            }
        };
        fs::copy(src, &unique_dest).map_err(|e| format!("File copy failed: {e}"))?;
        let rel = format!("{subdir}/{unique_name}");
        return Ok((unique_dest, rel));
    }
    fs::copy(src, &dest).map_err(|e| format!("File copy failed: {e}"))?;
    let rel = format!("{subdir}/{fname}");
    Ok((dest, rel))
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn looks_like_structured_md_plan(raw: &str) -> bool {
    raw.lines().any(|l| {
        let t = l.trim();
        t.starts_with("## ") || t.starts_with("### ACT") || t.starts_with("### Scene")
    })
}

fn remembered_dir_if_exists(opt: Option<&str>) -> Option<PathBuf> {
    let raw = opt?.trim();
    if raw.is_empty() {
        return None;
    }
    let p = PathBuf::from(raw);
    p.is_dir().then_some(p)
}

fn remembered_plan_dir(last_dir: Option<&str>, last_path: Option<&str>) -> Option<PathBuf> {
    if let Some(d) = remembered_dir_if_exists(last_dir) {
        return Some(d);
    }
    let raw = last_path?.trim();
    if raw.is_empty() {
        return None;
    }
    let parent = Path::new(raw).parent()?;
    parent.is_dir().then(|| parent.to_path_buf())
}

impl WorkbenchState {
    pub(crate) fn action_open_file_picker(&mut self, kind: FilePickerKind) {
        let remembered = match kind {
            FilePickerKind::PlanMarkdown => remembered_plan_dir(
                self.prefs.last_plan_dir.as_deref(),
                self.prefs.last_plan_path.as_deref(),
            ),
            FilePickerKind::Script if self.missing_project => remembered_plan_dir(
                self.prefs.last_plan_dir.as_deref(),
                self.prefs.last_plan_path.as_deref(),
            ),
            FilePickerKind::ProjectFolder | FilePickerKind::EpisodeFolder => {
                remembered_dir_if_exists(self.prefs.last_project_dir.as_deref())
            }
            FilePickerKind::VoiceWav | FilePickerKind::VideoMp4 | FilePickerKind::CandidateMp4
            | FilePickerKind::KeyframePng | FilePickerKind::ShotFirstFrame | FilePickerKind::BlockingKeyframe
            | FilePickerKind::BlockingClipMp4 | FilePickerKind::ObjectRefPng => {
                remembered_dir_if_exists(self.prefs.last_media_dir.as_deref())
            }
            FilePickerKind::Script => None,
        };
        let current_dir = remembered.unwrap_or_else(|| self.workspace_dir.clone());
        let dirs = scan_subdirs(&current_dir);
        let entries = if current_dir == self.workspace_dir {
            scan_picker_files(&self.workspace_dir, kind)
        } else {
            scan_single_dir_files(&self.workspace_dir, &current_dir, kind)
        };
        let d_s = dirs.len().to_string();
        let f_s = entries.len().to_string();
        self.async_ui.startup_workers.ext_picker.cancel();
        self.file_picker = Some(FilePickerState { kind, current_dir, dirs, entries, scroll: 0 });
        self.status_line = self.i18n.tf("status.picker_opened", &[("dirs", &d_s), ("files", &f_s)]);
    }

    fn navigate_picker_to(&mut self, target_dir: PathBuf, workspace_mode: bool) {
        let Some(ref mut fp) = self.file_picker else {
            return;
        };
        if !target_dir.is_dir() {
            return;
        }
        fp.current_dir = target_dir.clone();
        fp.dirs = scan_subdirs(&target_dir);
        fp.entries = if workspace_mode {
            scan_picker_files(&self.workspace_dir, fp.kind)
        } else {
            scan_single_dir_files(&self.workspace_dir, &target_dir, fp.kind)
        };
        fp.scroll = 0;
        let d_s = fp.dirs.len().to_string();
        let f_s = fp.entries.len().to_string();
        self.status_line = self
            .i18n
            .tf("status.picker_opened", &[("dirs", &d_s), ("files", &f_s)]);
    }

    pub(crate) fn action_browse_picker_dir(&mut self, idx: usize) {
        if let Some(target) = self.file_picker.as_ref().and_then(|fp| fp.dirs.get(idx).cloned()) {
            self.navigate_picker_to(target, false);
        }
    }

    pub(crate) fn action_browse_picker_parent(&mut self) {
        if let Some(parent) = self
            .file_picker
            .as_ref()
            .and_then(|fp| fp.current_dir.parent().map(Path::to_path_buf))
        {
            self.navigate_picker_to(parent, false);
        }
    }

    pub(crate) fn action_browse_picker_home(&mut self) {
        if let Some(home) = user_home_dir() {
            self.navigate_picker_to(home, false);
        }
    }

    pub(crate) fn action_browse_picker_workspace(&mut self) {
        let ws = self.workspace_dir.clone();
        self.navigate_picker_to(ws, true);
    }

    pub(crate) fn action_scroll_picker(&mut self, delta: i32) {
        if let Some(ref mut fp) = self.file_picker {
            let max_sc = (fp.dirs.len() + fp.entries.len()).saturating_sub(1);
            fp.scroll = (fp.scroll as isize + delta as isize).clamp(0, max_sc as isize) as usize;
        }
    }

    pub(crate) fn action_confirm_picker_folder(&mut self) {
        let Some((kind, dir)) = self.file_picker.take().map(|fp| (fp.kind, fp.current_dir)) else {
            return;
        };
        self.async_ui.startup_workers.ext_picker.cancel();
        match kind {
            FilePickerKind::ProjectFolder => self.reload_workspace_dir(&dir),
            FilePickerKind::EpisodeFolder => self.import_episode_folder(&dir),
            _ => {}
        }
    }

    pub(crate) fn action_pick_browser_file(&mut self, idx: usize) {
        let Some((kind, path)) = self.file_picker.as_ref().and_then(|fp| {
            fp.entries.get(idx).map(|p| (fp.kind, p.clone()))
        }) else {
            self.status_line = "Selected file not found".to_string();
            return;
        };
        self.file_picker = None;
        self.async_ui.startup_workers.ext_picker.cancel();
        self.import_selected_path(kind, &path);
    }

    pub(crate) fn action_launch_external_file_picker(&mut self) {
        let Some(fp) = self.file_picker.as_ref() else {
            return;
        };
        let kind = fp.kind;
        let is_folder = fp.is_folder_mode();
        let start_dir = fp.current_dir.to_string_lossy().into_owned();
        if self.v0.async_io_enabled {
            self.start_async_external_picker(kind, is_folder, start_dir);
            return;
        }
        let zenity_flag = if kind == FilePickerKind::PlanMarkdown {
            if let Some(lp) = self
                .prefs
                .last_plan_path
                .as_deref()
                .filter(|p| Path::new(p).is_file())
            {
                format!("--filename={lp}")
            } else if start_dir.ends_with('/') {
                format!("--filename={start_dir}")
            } else {
                format!("--filename={start_dir}/")
            }
        } else if start_dir.ends_with('/') {
            format!("--filename={start_dir}")
        } else {
            format!("--filename={start_dir}/")
        };
        let out = if fp.is_folder_mode() {
            Command::new("zenity")
                .args(["--file-selection", "--directory", "--title", "VCUE Select Folder", &zenity_flag])
                .output()
                .or_else(|_| Command::new("kdialog").args(["--getexistingdirectory", &start_dir]).output())
        } else {
            let filter_glob = match kind {
                FilePickerKind::Script => "*.txt *.md",
                FilePickerKind::PlanMarkdown => "*.md",
                FilePickerKind::VoiceWav => "*.wav",
                FilePickerKind::VideoMp4
                | FilePickerKind::CandidateMp4
                | FilePickerKind::BlockingClipMp4 => "*.mp4",
                FilePickerKind::KeyframePng => "*.png",
                FilePickerKind::ShotFirstFrame | FilePickerKind::ObjectRefPng => {
                    "*.png *.jpg *.jpeg *.webp"
                }
                FilePickerKind::BlockingKeyframe => "*.png *.jpg *.jpeg",
                FilePickerKind::ProjectFolder | FilePickerKind::EpisodeFolder => "*",
            };
            Command::new("zenity")
                .args(["--file-selection", "--title", "VCUE Select File", &zenity_flag, "--file-filter", filter_glob])
                .output()
                .or_else(|_| Command::new("kdialog").args(["--getopenfilename", &start_dir, filter_glob]).output())
        };
        match out {
            Ok(o) if o.status.success() => {
                let raw = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if raw.is_empty() {
                    self.status_line = "External file selection cancelled".to_string();
                    return;
                }
                self.file_picker = None;
                let chosen = PathBuf::from(&raw);
                match kind {
                    FilePickerKind::ProjectFolder => self.reload_workspace_dir(&chosen),
                    FilePickerKind::EpisodeFolder => self.import_episode_folder(&chosen),
                    _ => self.import_selected_path(kind, &chosen),
                }
            }
            _ => {
                self.status_line =
                    "System dialog (zenity/kdialog) unavailable - use the built-in browser"
                        .to_string();
            }
        }
    }

    pub(crate) fn import_selected_path(&mut self, kind: FilePickerKind, src: &Path) {
        if kind == FilePickerKind::PlanMarkdown {
            self.import_markdown_plan_file(src);
            return;
        }
        if !src.is_file() {
            self.status_line = format!("File not found: {}", src.display());
            return;
        }
        if self.is_demo {
            self.status_line =
                "[Demo] Open or create a real workspace to import files".to_string();
            return;
        }
        match kind {
            FilePickerKind::Script => self.import_script_file(src),
            FilePickerKind::VoiceWav => self.import_voice_wav_file(src),
            FilePickerKind::VideoMp4 => self.import_video_mp4_file(src),
            FilePickerKind::CandidateMp4 => self.import_candidate_mp4_file(src),
            FilePickerKind::KeyframePng => self.import_keyframe_png_file(src),
            FilePickerKind::ShotFirstFrame => self.import_shot_first_frame_file(src),
            FilePickerKind::BlockingKeyframe => self.import_blocking_keyframe_file(src),
            FilePickerKind::BlockingClipMp4 => self.import_blocking_clip_file(src),
            FilePickerKind::ObjectRefPng => self.import_object_ref_image_file(src),
            FilePickerKind::PlanMarkdown => self.import_markdown_plan_file(src),
            FilePickerKind::ProjectFolder => self.reload_workspace_dir(src),
            FilePickerKind::EpisodeFolder => self.import_episode_folder(src),
        }
    }

    fn import_script_file(&mut self, src: &Path) {
        let Ok(raw) = fs::read_to_string(src) else {
            self.status_line = format!("Failed to read script: {}", src.display());
            return;
        };
        let is_md = src
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"));
        if is_md && looks_like_structured_md_plan(&raw) {
            let fps = self.project.chapter.fps.max(1);
            if let Ok(parsed) = parse_markdown_chapter_plan(&raw, fps) {
                if self.missing_project || parsed.shots.len() > 1 || !parsed.characters.is_empty() {
                    self.import_markdown_plan_file(src);
                    return;
                }
            }
        }

        let parsed: Vec<(Option<String>, String)> =
            raw.lines().filter_map(parse_script_line).collect();
        if parsed.is_empty() {
            self.status_line = "Script file is empty".to_string();
            return;
        }
        self.history.push_undo(
            format!("Import script ({} lines)", parsed.len()),
            self.project.clone(),
        );
        let default_voice = self
            .project
            .lines
            .first()
            .map(|l| l.voice_id.clone())
            .unwrap_or_else(|| "vc_narrator_ko".to_string());

        let had_no_shots = self.project.shots.is_empty();
        let mut created_line_ids = Vec::new();
        let mut cleared_tts_count = 0usize;
        if parsed.len() == 1 && self.selected_line < self.project.lines.len() {
            let (spk, text) = &parsed[0];
            if let Some(l) = self.project.lines.get_mut(self.selected_line) {
                let had_tts = l.tts_text.is_some();
                if update_line_text_safely(l, text.clone()) && had_tts {
                    cleared_tts_count += 1;
                }
                if let Some(s) = spk {
                    l.speaker = s.clone();
                }
            }
        } else {
            for (idx, (spk, text)) in parsed.iter().enumerate() {
                if let Some(existing) = self.project.lines.get_mut(idx) {
                    let had_tts = existing.tts_text.is_some();
                    if update_line_text_safely(existing, text.clone()) && had_tts {
                        cleared_tts_count += 1;
                    }
                    if let Some(s) = spk {
                        existing.speaker = s.clone();
                    }
                    created_line_ids.push(existing.id.clone());
                } else {
                    let lid = loop {
                        let seq = self.history.allocate_asset_seq();
                        let cand = format!("line_import_{seq:04}");
                        if self.project.line(&cand).is_none() {
                            break cand;
                        }
                    };
                    self.project.lines.push(Line {
                        id: lid.clone(),
                        speaker: spk.clone().unwrap_or_else(|| "Narrator".to_string()),
                        text: text.clone(),
                        tts_text: None,
                        voice_id: default_voice.clone(),
                        audio: None,
                        audio_text_sha256: None,
                        subtitle_only: false,
                    });
                    created_line_ids.push(lid);
                }
            }
            self.selected_line = 0;
        }

        if had_no_shots && !created_line_ids.is_empty() {
            let fps = self.project.chapter.fps.max(1);
            let dur = (fps * 3 * created_line_ids.len() as u32).max(fps * 15);
            let shot_idx = add_shot_to_project(
                &mut self.project,
                &mut self.history,
                "Shot 1",
                dur,
                QualityTier::Standard,
                "",
            );
            if let Some(sid) = self.project.chapter.shot_ids.get(shot_idx).cloned() {
                for (i, lid) in created_line_ids.iter().enumerate() {
                    let off = (i as u32 * fps * 2).min(dur.saturating_sub(1));
                    let _ = assign_line_to_shot(&mut self.project, &sid, lid, off);
                }
            }
        }

        if is_md {
            let kept = crate::v4_project_actions::preserve_path_verbatim(src);
            self.history.source_plan_path = Some(kept.to_string_lossy().into_owned());
            self.record_recent_plan(&kept);
        }
        self.note_non_text_mutation();
        self.line_audio_cache = build_line_audio_cache(&self.workspace_dir, &self.project);
        self.dirty = true;
        let _ = self.persist_workspace();
        self.refresh_change_impact_async();
        let tts_note = if cleared_tts_count > 0 { " (tts_text cleared)" } else { "" };
        self.status_line = format!("Imported {} script line(s): {}{tts_note}", parsed.len(), src.display());
    }

    fn import_voice_wav_file(&mut self, src: &Path) {
        let Some(line) = self.project.lines.get(self.selected_line).cloned() else {
            self.status_line = "No dialogue line selected for voice WAV".to_string();
            return;
        };
        let (abs, rel) = match copy_into_subdir_if_external(&self.workspace_dir, &mut self.history, src, "audio") {
            Ok(v) => v,
            Err(e) => { self.status_line = e; return; }
        };
        let fref = match FileRef::from_file(&abs, rel.clone()) {
            Ok(f) => f,
            Err(e) => { self.status_line = format!("Failed to hash voice WAV: {e}"); return; }
        };
        self.history.push_undo(format!("Import voice: {}", line.id), self.project.clone());
        if let Some(l) = self.project.lines.get_mut(self.selected_line) {
            l.audio = Some(fref);
            l.audio_text_sha256 = Some(sha256_bytes(l.text.as_bytes()));
        }
        if let Some(preview) = analyze_line_wav_streaming(&abs) {
            self.line_audio_cache.insert(line.id.clone(), preview);
        } else {
            self.line_audio_cache = build_line_audio_cache(&self.workspace_dir, &self.project);
        }
        self.note_non_text_mutation();
        self.prefilter_cache = run_line_prefilter_cache(&self.workspace_dir, &self.project);
        self.refresh_shot_audio_player();
        self.record_external_media_dir(src);
        self.dirty = true;
        let _ = self.persist_workspace();
        self.refresh_change_impact_async();
        self.status_line = format!("Attached voice WAV to '{}': {rel}", line.id);
    }

    fn import_video_mp4_file(&mut self, src: &Path) {
        let Some(shot) = self.current_shot().cloned() else {
            self.status_line = "No shot selected for video MP4".to_string();
            return;
        };
        let (abs, rel) = match copy_into_subdir_if_external(&self.workspace_dir, &mut self.history, src, "media/takes") {
            Ok(v) => v,
            Err(e) => { self.status_line = e; return; }
        };
        let fref = match FileRef::from_file(&abs, rel.clone()) {
            Ok(f) => f,
            Err(e) => { self.status_line = format!("Failed to hash video MP4: {e}"); return; }
        };
        let probed_frames = find_ffmpeg_bin()
            .ok()
            .and_then(|ff| probe_video_info(&ff, &abs).ok())
            .map(|info| info.frame_count)
            .filter(|&n| n > 0)
            .unwrap_or(shot.duration_frames.max(1));

        let take_id = loop {
            let seq = self.history.allocate_take_seq(&self.project);
            let cand = format!("{}_import_{seq:04}", shot.id);
            if self.project.take(&cand).is_none() {
                break cand;
            }
        };
        self.history.push_undo(format!("Import video: {take_id}"), self.project.clone());
        let take = Take {
            id: take_id.clone(),
            shot_id: shot.id.clone(),
            origin: TakeOrigin::Imported,
            video: fref,
            in_frame: 0,
            frame_count: probed_frames,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: Some(shot.quality_tier),
            first_frame_sha256: shot.current_first_frame_sha256(),
        };
        if let Err(e) = self.project.append_take(take) {
            self.status_line = format!("Failed to register take: {e}");
            return;
        }
        if let Some(s) = self.project.shot_mut(&shot.id) {
            s.selected_take_id = Some(take_id.clone());
            s.duration_frames = probed_frames;
        }
        self.history.tag_last_undo_created_media(&self.project);
        self.note_non_text_mutation();
        self.playhead_frame = self.playhead_frame.min(probed_frames.saturating_sub(1));
        self.compare_take_id = Some(take_id);
        self.refresh_tier_summary();
        self.record_external_media_dir(src);
        self.dirty = true;
        let _ = self.persist_workspace();
        self.refresh_change_impact_async();
        self.ensure_proxy_frame_sync(self.playhead_frame);
        self.status_line = format!("Imported video for '{}': {rel} ({probed_frames}f)", shot.title);
    }

    fn import_candidate_mp4_file(&mut self, src: &Path) {
        let (abs, rel) = match copy_into_subdir_if_external(&self.workspace_dir, &mut self.history, src, "media/candidates") {
            Ok(v) => v,
            Err(e) => { self.status_line = e; return; }
        };
        self.persist_history_only();
        self.record_external_media_dir(src);
        self.candidate_files = scan_candidate_videos(&self.workspace_dir);
        if let Some(idx) = self.candidate_files.iter().position(|p| *p == abs || p.ends_with(&rel)) {
            self.action_import_candidate(idx);
        } else {
            self.status_line = format!("Added candidate file: {rel}");
        }
    }

    fn import_keyframe_png_file(&mut self, src: &Path) {
        if is_under_sheets_dir(&self.workspace_dir, src) {
            self.status_line = "Character sheet images cannot be used as repair keyframes; select a separate PNG".to_string();
            return;
        }
        let (abs, rel) = match copy_into_subdir_if_external(&self.workspace_dir, &mut self.history, src, "keyframes") {
            Ok(v) => v,
            Err(e) => { self.status_line = e; return; }
        };
        if let Err(e) = FileRef::from_file(&abs, rel.clone()) {
            self.status_line = format!("Keyframe validation failed: {e}");
            return;
        }
        self.persist_history_only();
        self.record_external_media_dir(src);
        self.selected_keyframe_path = Some(abs);
        self.status_line = format!("Selected keyframe: {rel}");
    }
}
