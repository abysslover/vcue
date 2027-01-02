//! CLI handler for `vcue objects list|add|add-ref|request|lock|link-shot`.

use crate::cmd_helpers::parse_bool_flag;
use crate::commands::{CommandOutcome, DispatchOptions};
use crate::v4_objects::{
    add_object, add_object_in_project, add_object_ref_image, create_object_gen_request,
    default_object_profile, default_object_resolution, link_object_shot, toggle_object_lock,
    AddObjectInput, ObjectGenRequestInput, ObjectRefInput, OBJECT_GEN_PROVIDERS,
};
use crate::v4_workflow::load_v4_workspace;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use vcue_model::ObjectCategory;

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(|v| match v {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() { None } else { Some(t.to_string()) }
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn resolve_object_id(args: &Value) -> Result<String, String> {
    opt_str(args, "id")
        .or_else(|| opt_str(args, "object"))
        .ok_or_else(|| "missing required flag --id <object_id> (or --object <object_id>)".to_string())
}

fn resolve_subaction(args: &Value) -> String {
    if let Some(a) = opt_str(args, "action") {
        return a.to_ascii_lowercase().replace('_', "-");
    }
    if args.get("add").is_some() {
        return "add".to_string();
    }
    if args.get("add_ref").is_some() {
        return "add-ref".to_string();
    }
    if args.get("request").is_some() {
        return "request".to_string();
    }
    if args.get("lock").is_some() {
        return "lock".to_string();
    }
    if args.get("link_shot").is_some() {
        return "link-shot".to_string();
    }
    "list".to_string()
}

pub(crate) fn cmd_objects(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let sub = resolve_subaction(args);
    match sub.as_str() {
        "list" => cmd_objects_list(root, args, opts),
        "add" => cmd_objects_add(root, args, opts),
        "add-ref" => cmd_objects_add_ref(root, args, opts),
        "request" => cmd_objects_request(root, args, opts),
        "lock" => cmd_objects_lock(root, args, opts),
        "link-shot" => cmd_objects_link_shot(root, args, opts),
        other => CommandOutcome::err(
            "objects",
            2,
            opts.dry_run,
            format!("unknown objects action '{other}' (expected list|add|add-ref|request|lock|link-shot)"),
        ),
    }
}

fn cmd_objects_list(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let (project, _) = match load_v4_workspace(root) {
        Ok(loaded) => loaded,
        Err(e) => return CommandOutcome::err("objects", 1, opts.dry_run, e),
    };
    let cat_filter = opt_str(args, "category").map(|c| ObjectCategory::from_str_lossy(&c));
    let items: Vec<_> = project
        .objects
        .iter()
        .filter(|o| cat_filter.is_none_or(|c| o.category == c))
        .collect();
    let mut lines = vec![format!("vcue objects ({}):", items.len())];
    for o in &items {
        lines.push(format!(
            "  {} [{}] '{}' | locked={} refs={} shots={} reqs={}",
            o.id,
            o.category.as_str(),
            o.name,
            o.locked,
            o.reference_images.len(),
            o.shot_ids.len(),
            o.requests.len()
        ));
    }
    CommandOutcome::ok(
        "objects",
        opts.dry_run,
        json!({
            "status": "ok",
            "action": "list",
            "count": items.len(),
            "objects": items,
        }),
        lines.join("\n"),
    )
}

fn parse_variants(args: &Value) -> Vec<String> {
    opt_str(args, "state")
        .or_else(|| opt_str(args, "variants"))
        .map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn cmd_objects_add(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let Some(name) = opt_str(args, "name") else {
        return CommandOutcome::err("objects", 2, opts.dry_run, "missing required flag --name <text>");
    };
    let category = opt_str(args, "category")
        .map(|s| ObjectCategory::from_str_lossy(&s))
        .unwrap_or(ObjectCategory::Prop);
    let description = opt_str(args, "description")
        .or_else(|| opt_str(args, "desc"))
        .or_else(|| opt_str(args, "notes"))
        .unwrap_or_default();
    let prompt = opt_str(args, "prompt").unwrap_or_default();
    let shot_ids = opt_str(args, "shot")
        .map(|s| s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(str::to_string).collect())
        .unwrap_or_default();
    let input = AddObjectInput {
        id: opt_str(args, "id"),
        name,
        category,
        description,
        prompt,
        state_variants: parse_variants(args),
        linked_set_id: opt_str(args, "set"),
        shot_ids,
    };

    if opts.dry_run {
        let (mut project, _) = match load_v4_workspace(root) {
            Ok(loaded) => loaded,
            Err(e) => return CommandOutcome::err("objects", 1, true, e),
        };
        return match add_object_in_project(&mut project, &input) {
            Ok(asset) => CommandOutcome::ok(
                "objects",
                true,
                json!({ "status": "dry_run", "action": "add", "object": asset }),
                format!(
                    "objects add (dry-run): {} [{}] '{}'",
                    asset.id,
                    asset.category.as_str(),
                    asset.name
                ),
            ),
            Err(e) => CommandOutcome::err("objects", 1, true, e),
        };
    }

    match add_object(root, &input) {
        Ok((asset, undo_depth)) => CommandOutcome::ok(
            "objects",
            false,
            json!({
                "status": "ok",
                "action": "add",
                "object": asset,
                "undo_depth": undo_depth,
            }),
            format!(
                "objects add: {} [{}] '{}' | undo_depth={}",
                asset.id,
                asset.category.as_str(),
                asset.name,
                undo_depth
            ),
        ),
        Err(e) => CommandOutcome::err("objects", 1, false, e),
    }
}

fn cmd_objects_add_ref(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let object_id = match resolve_object_id(args) {
        Ok(id) => id,
        Err(e) => return CommandOutcome::err("objects", 2, opts.dry_run, e),
    };
    let Some(label) = opt_str(args, "label") else {
        return CommandOutcome::err("objects", 2, opts.dry_run, "missing required flag --label <text>");
    };
    let Some(image_raw) = opt_str(args, "image") else {
        return CommandOutcome::err("objects", 2, opts.dry_run, "missing required flag --image <path>");
    };
    let replace = match parse_bool_flag(args, "replace", "--replace") {
        Ok(b) => b,
        Err(e) => return CommandOutcome::err("objects", 2, opts.dry_run, e),
    };
    let p = Path::new(&image_raw);
    let image = if p.is_absolute() || p.is_file() {
        p.to_path_buf()
    } else {
        root.join(p)
    };
    let input = ObjectRefInput {
        object_id: object_id.clone(),
        id: opt_str(args, "ref_id"),
        label,
        image,
        notes: opt_str(args, "notes").unwrap_or_default(),
        replace,
    };

    if opts.dry_run {
        return CommandOutcome::ok(
            "objects",
            true,
            json!({
                "status": "dry_run",
                "action": "add-ref",
                "object_id": input.object_id,
                "label": input.label,
                "image": input.image.display().to_string(),
                "replace": input.replace,
            }),
            format!(
                "objects add-ref (dry-run): {} <- '{}' ({})",
                input.object_id,
                input.label,
                input.image.display()
            ),
        );
    }

    match add_object_ref_image(root, &input) {
        Ok((ref_img, undo_depth)) => CommandOutcome::ok(
            "objects",
            false,
            json!({
                "status": "ok",
                "action": "add-ref",
                "object_id": object_id,
                "ref": ref_img,
                "undo_depth": undo_depth,
            }),
            format!(
                "objects add-ref: {} <- {} ('{}') -> {} (sha256={}) | undo_depth={}",
                object_id,
                ref_img.id,
                ref_img.label,
                ref_img.path,
                &ref_img.sha256[..ref_img.sha256.len().min(12)],
                undo_depth
            ),
        ),
        Err(e) => CommandOutcome::err("objects", 1, false, e),
    }
}

fn cmd_objects_request(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let object_id = match resolve_object_id(args) {
        Ok(id) => id,
        Err(e) => return CommandOutcome::err("objects", 2, opts.dry_run, e),
    };
    let provider_opt = opt_str(args, "provider");
    if let Some(ref p) = provider_opt {
        if !OBJECT_GEN_PROVIDERS.contains(&p.to_ascii_lowercase().as_str()) {
            return CommandOutcome::err(
                "objects",
                2,
                opts.dry_run,
                format!(
                    "unsupported --provider '{p}' (expected: {})",
                    OBJECT_GEN_PROVIDERS.join(", ")
                ),
            );
        }
    }
    let input = ObjectGenRequestInput {
        object_id: object_id.clone(),
        provider: provider_opt.clone(),
        profile: opt_str(args, "profile"),
        prompt: opt_str(args, "prompt"),
        resolution: opt_str(args, "resolution"),
        lico_session: opt_str(args, "lico_session"),
        notes: opt_str(args, "notes").unwrap_or_default(),
    };

    if opts.dry_run {
        let eff_provider = provider_opt.unwrap_or_else(|| "p-image-oss".to_string());
        let eff_profile = input
            .profile
            .clone()
            .unwrap_or_else(|| default_object_profile(&eff_provider).to_string());
        let eff_res = input
            .resolution
            .clone()
            .unwrap_or_else(|| default_object_resolution(&eff_provider).to_string());
        return CommandOutcome::ok(
            "objects",
            true,
            json!({
                "status": "dry_run",
                "action": "request",
                "object_id": object_id,
                "provider": eff_provider,
                "profile": eff_profile,
                "resolution": eff_res,
            }),
            format!(
                "objects request (dry-run): {} provider={} profile={} res={}",
                object_id, eff_provider, eff_profile, eff_res
            ),
        );
    }

    match create_object_gen_request(root, &input) {
        Ok((req, job_abs, undo_depth)) => {
            let job_disp = PathBuf::from(&job_abs).display().to_string();
            CommandOutcome::ok(
                "objects",
                false,
                json!({
                    "status": "ok",
                    "action": "request",
                    "object_id": object_id,
                    "request": req,
                    "job_abs_path": job_disp,
                    "undo_depth": undo_depth,
                }),
                format!(
                    "objects request: {} -> {} [{}] provider={} profile={} job={} | undo_depth={}",
                    object_id,
                    req.id,
                    req.status.as_str(),
                    req.provider,
                    req.profile,
                    req.job_path.as_deref().unwrap_or(""),
                    undo_depth
                ),
            )
        }
        Err(e) => CommandOutcome::err("objects", 1, false, e),
    }
}

fn cmd_objects_lock(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let object_id = match resolve_object_id(args) {
        Ok(id) => id,
        Err(e) => return CommandOutcome::err("objects", 2, opts.dry_run, e),
    };
    let unlock = match parse_bool_flag(args, "unlock", "--unlock") {
        Ok(b) => b,
        Err(e) => return CommandOutcome::err("objects", 2, opts.dry_run, e),
    };
    let explicit_locked = if unlock {
        Some(false)
    } else if args.get("locked").is_some() {
        match parse_bool_flag(args, "locked", "--locked") {
            Ok(b) => Some(b),
            Err(e) => return CommandOutcome::err("objects", 2, opts.dry_run, e),
        }
    } else {
        None
    };

    if opts.dry_run {
        return CommandOutcome::ok(
            "objects",
            true,
            json!({
                "status": "dry_run",
                "action": "lock",
                "object_id": object_id,
                "explicit_locked": explicit_locked,
            }),
            format!(
                "objects lock (dry-run): {} locked={:?}",
                object_id, explicit_locked
            ),
        );
    }

    match toggle_object_lock(root, &object_id, explicit_locked) {
        Ok((locked, undo_depth)) => CommandOutcome::ok(
            "objects",
            false,
            json!({
                "status": "ok",
                "action": "lock",
                "object_id": object_id,
                "locked": locked,
                "undo_depth": undo_depth,
            }),
            format!("objects lock: {} locked={} | undo_depth={}", object_id, locked, undo_depth),
        ),
        Err(e) => CommandOutcome::err("objects", 1, false, e),
    }
}

fn cmd_objects_link_shot(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let object_id = match resolve_object_id(args) {
        Ok(id) => id,
        Err(e) => return CommandOutcome::err("objects", 2, opts.dry_run, e),
    };
    let Some(shot_id) = opt_str(args, "shot") else {
        return CommandOutcome::err("objects", 2, opts.dry_run, "missing required flag --shot <shot_id>");
    };
    let unlink = match parse_bool_flag(args, "unlink", "--unlink") {
        Ok(b) => b,
        Err(e) => return CommandOutcome::err("objects", 2, opts.dry_run, e),
    };

    if opts.dry_run {
        return CommandOutcome::ok(
            "objects",
            true,
            json!({
                "status": "dry_run",
                "action": "link-shot",
                "object_id": object_id,
                "shot_id": shot_id,
                "unlink": unlink,
            }),
            format!(
                "objects link-shot (dry-run): {} {} {}",
                object_id,
                if unlink { "<-" } else { "->" },
                shot_id
            ),
        );
    }

    match link_object_shot(root, &object_id, &shot_id, unlink) {
        Ok((linked, shot_ids, undo_depth)) => CommandOutcome::ok(
            "objects",
            false,
            json!({
                "status": "ok",
                "action": "link-shot",
                "object_id": object_id,
                "shot_id": shot_id,
                "linked": linked,
                "shot_ids": shot_ids,
                "undo_depth": undo_depth,
            }),
            format!(
                "objects link-shot: {} {} {} | shots={} | undo_depth={}",
                object_id,
                if linked { "linked" } else { "unlinked" },
                shot_id,
                shot_ids.len(),
                undo_depth
            ),
        ),
        Err(e) => CommandOutcome::err("objects", 1, false, e),
    }
}
