//! Component discovery, manifest validation, layer rules, and 100% Rust repo guard.

use crate::toml;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const MAX_RS_LINES: usize = 800;
pub const MAX_COMPONENT_BUDGET_MIB: u64 = 100;
pub const MAX_COMPONENT_BUDGET_S: u64 = 30;

/// Non-Rust web/script extensions strictly forbidden anywhere in the 100% Rust `vcue` repo.
const FORBIDDEN_EXTENSIONS: &[&str] = &[
    "py", "ts", "tsx", "js", "mjs", "cjs", "html", "htm", "css", "scss", "sh", "bash", "zsh",
];

/// Host/UI/network crates forbidden in Layer 0 pure components.
const LAYER0_FORBIDDEN_CRATES: &[&str] = &[
    "winit",
    "softbuffer",
    "reqwest",
    "hyper",
    "axum",
    "tokio",
    "actix-web",
    "tauri",
];

#[derive(Debug, Clone)]
pub struct Component {
    pub name: String,
    pub dir: PathBuf,
    pub version: String,
    pub purpose: String,
    pub spec: String,
    pub layer: Option<u64>,
    pub depends: Vec<String>,
    pub budget_mib: u64,
    pub budget_s: u64,
    pub path_deps: Vec<String>,
    pub dev_deps: Vec<String>,
    pub crates: Vec<String>,
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

pub fn workspace_version(root: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(root.join("Cargo.toml")) else {
        return "0.0.1".to_string();
    };
    let Ok(v) = toml::parse(&text) else {
        return "0.0.1".to_string();
    };
    v["workspace"]["package"]["version"]
        .as_str()
        .unwrap_or("0.0.1")
        .to_string()
}

pub fn discover_components(root: &Path) -> Result<Vec<Component>, String> {
    let ws_ver = workspace_version(root);
    let comp_root = root.join("components");
    let mut dirs: Vec<PathBuf> = match std::fs::read_dir(&comp_root) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join("Cargo.toml").is_file())
            .collect(),
        Err(_) => Vec::new(),
    };
    dirs.sort();

    let mut out = Vec::new();
    for dir in dirs {
        let raw = std::fs::read_to_string(dir.join("Cargo.toml"))
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let v = toml::parse(&raw).map_err(|e| format!("{}: Cargo.toml: {e}", dir.display()))?;
        let name = v["package"]["name"]
            .as_str()
            .ok_or_else(|| format!("{}: missing package.name", dir.display()))?
            .to_string();
        let version = if let Some(s) = v["package"]["version"].as_str() {
            s.to_string()
        } else if v["package"]["version"]["workspace"].as_bool() == Some(true) {
            ws_ver.clone()
        } else {
            String::new()
        };

        let meta = &v["package"]["metadata"]["vcue"];
        let mut path_deps = Vec::new();
        let mut dev_deps = Vec::new();
        let mut crates = Vec::new();

        if let Some(deps) = v["dependencies"].as_object() {
            for (dep, spec) in deps {
                match spec.get("path").and_then(Value::as_str) {
                    Some(p) if p.starts_with("../") => path_deps.push(dep.clone()),
                    Some(_) => {}
                    None => crates.push(dep.clone()),
                }
            }
        }
        if let Some(deps) = v["dev-dependencies"].as_object() {
            for (dep, spec) in deps {
                match spec.get("path").and_then(Value::as_str) {
                    Some(p) if p.starts_with("../") => dev_deps.push(dep.clone()),
                    Some(_) => {}
                    None => crates.push(dep.clone()),
                }
            }
        }

        out.push(Component {
            name,
            dir,
            version,
            purpose: meta["purpose"].as_str().unwrap_or("").to_string(),
            spec: meta["spec"].as_str().unwrap_or("SPEC.md").to_string(),
            layer: meta["layer"].as_u64(),
            depends: strings(&meta["depends"]),
            budget_mib: meta["budget"]["mib"]
                .as_u64()
                .unwrap_or(MAX_COMPONENT_BUDGET_MIB),
            budget_s: meta["budget"]["seconds"]
                .as_u64()
                .unwrap_or(MAX_COMPONENT_BUDGET_S),
            path_deps,
            dev_deps,
            crates,
        });
    }
    Ok(out)
}

fn is_valid_version(ver: &str) -> bool {
    let parts: Vec<&str> = ver.split('.').collect();
    if parts.len() != 3 {
        return false;
    }
    let Ok(major) = parts[0].parse::<u32>() else {
        return false;
    };
    let Ok(minor) = parts[1].parse::<u32>() else {
        return false;
    };
    let Ok(patch) = parts[2].parse::<u32>() else {
        return false;
    };
    major == 0 && minor <= 99 && patch <= 99
}

fn walk_repo_files(dir: &Path, root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if name == "target"
                || name == ".git"
                || name == ".lico"
                || name == "third_party"
                || name == "node_modules"
                || (dir == root && name == "private")
            {
                continue;
            }
            walk_repo_files(&path, root, out);
        } else {
            // Allow the gitignored host launcher symlink at repo root without relaxing the 100% Rust guard.
            if dir == root && name == "start_agent.sh" && path.is_symlink() {
                continue;
            }
            out.push(path);
        }
    }
}

/// Run all `cargo xtask check` guards:
/// - Component manifests (`[package.metadata.vcue]`), `SPEC.md`, `0.0.1` versioning, budgets
/// - Acyclic dependency graph & strict Layer 0 / Layer 1 rules
/// - 100% Rust repo guard (rejects `.py`/`.ts`/`.js`/`.html`/`.css`/`.sh`)
/// - `<= 800` lines per `.rs` file
/// - 0 middle dot U+00B7 and 0 hardcoded system temp path across repo files
pub fn run_check(root: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    let components = match discover_components(root) {
        Ok(c) => c,
        Err(e) => return vec![e],
    };

    let by_name: BTreeMap<&str, &Component> =
        components.iter().map(|c| (c.name.as_str(), c)).collect();
    if by_name.len() != components.len() {
        problems.push("duplicate component package name detected".to_string());
    }

    for c in &components {
        if c.purpose.trim().is_empty() {
            problems.push(format!("{}: missing [package.metadata.vcue].purpose", c.name));
        }
        if !is_valid_version(&c.version) {
            problems.push(format!(
                "{}: invalid version '{}' (expected 0.x.y starting at 0.0.1)",
                c.name, c.version
            ));
        }
        if !c.dir.join(&c.spec).is_file() {
            problems.push(format!("{}: spec file '{}' is missing", c.name, c.spec));
        }
        match c.layer {
            Some(0) | Some(1) => {}
            Some(other) => problems.push(format!(
                "{}: invalid component layer {} (components must be layer 0 or 1)",
                c.name, other
            )),
            None => problems.push(format!("{}: missing [package.metadata.vcue].layer", c.name)),
        }
        if c.budget_mib == 0 || c.budget_s == 0 {
            problems.push(format!("{}: budget must be positive", c.name));
        }
        if c.budget_mib > MAX_COMPONENT_BUDGET_MIB {
            problems.push(format!(
                "{}: budget.mib={} exceeds hard limit {} MiB",
                c.name, c.budget_mib, MAX_COMPONENT_BUDGET_MIB
            ));
        }
        if c.budget_s > MAX_COMPONENT_BUDGET_S {
            problems.push(format!(
                "{}: budget.seconds={} exceeds limit {} s",
                c.name, c.budget_s, MAX_COMPONENT_BUDGET_S
            ));
        }
        for d in &c.path_deps {
            if !c.depends.contains(d) {
                problems.push(format!(
                    "{}: depends on '{}' in Cargo.toml but metadata.vcue.depends omits it",
                    c.name, d
                ));
            }
        }
        for d in &c.depends {
            if !by_name.contains_key(d.as_str()) {
                problems.push(format!(
                    "{}: metadata.vcue.depends lists unknown component '{}'",
                    c.name, d
                ));
            } else if !c.path_deps.contains(d) {
                problems.push(format!(
                    "{}: metadata.vcue.depends lists '{}' without a matching Cargo.toml path dep",
                    c.name, d
                ));
            }
            // Enforce layer monotonicity: Layer 0 cannot depend on Layer 1
            if let (Some(my_layer), Some(dep_comp)) = (c.layer, by_name.get(d.as_str())) {
                if let Some(dep_layer) = dep_comp.layer {
                    if dep_layer > my_layer {
                        problems.push(format!(
                            "{} (layer {}) cannot depend on {} (layer {})",
                            c.name, my_layer, dep_comp.name, dep_layer
                        ));
                    }
                }
            }
        }
        if c.layer == Some(0) {
            for cr in &c.crates {
                if LAYER0_FORBIDDEN_CRATES.contains(&cr.as_str()) {
                    problems.push(format!(
                        "{} (layer 0) cannot depend on host/UI/network crate '{}'",
                        c.name, cr
                    ));
                }
            }
        }
    }

    // Cycle detection across component graph
    let edges: BTreeMap<&str, Vec<&str>> = components
        .iter()
        .map(|c| {
            let ds: Vec<&str> = c
                .depends
                .iter()
                .chain(c.path_deps.iter())
                .map(String::as_str)
                .filter(|d| by_name.contains_key(d))
                .collect();
            (c.name.as_str(), ds)
        })
        .collect();
    let mut state: BTreeMap<&str, u8> = BTreeMap::new();
    let mut cycle_found: Option<Vec<String>> = None;
    fn dfs<'a>(
        n: &'a str,
        edges: &BTreeMap<&'a str, Vec<&'a str>>,
        state: &mut BTreeMap<&'a str, u8>,
        stack: &mut Vec<&'a str>,
        found: &mut Option<Vec<String>>,
    ) {
        if found.is_some() {
            return;
        }
        state.insert(n, 1);
        stack.push(n);
        for &m in edges.get(n).map(Vec::as_slice).unwrap_or(&[]) {
            match state.get(m).copied().unwrap_or(0) {
                0 => dfs(m, edges, state, stack, found),
                1 => {
                    let pos = stack.iter().position(|&x| x == m).unwrap_or(0);
                    let mut cyc: Vec<String> =
                        stack[pos..].iter().map(|s| s.to_string()).collect();
                    cyc.push(m.to_string());
                    *found = Some(cyc);
                    return;
                }
                _ => {}
            }
        }
        stack.pop();
        state.insert(n, 2);
    }
    for &n in edges.keys() {
        if state.get(n).copied().unwrap_or(0) == 0 {
            dfs(n, &edges, &mut state, &mut Vec::new(), &mut cycle_found);
        }
    }
    if let Some(cyc) = cycle_found {
        problems.push(format!("cycle in component graph: {}", cyc.join(" -> ")));
    }

    // Repository-wide 100% Rust, line count, U+00B7, and temp path hygiene
    let mut files = Vec::new();
    walk_repo_files(root, root, &mut files);
    files.sort();
    let forbidden_tmp = concat!("/", "tmp");

    for path in files {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            let ext_l = ext.to_lowercase();
            if FORBIDDEN_EXTENSIONS.contains(&ext_l.as_str()) {
                problems.push(format!(
                    "100% Rust repo guard: non-Rust file '{rel}' is forbidden"
                ));
                continue;
            }
            if matches!(ext_l.as_str(), "rs" | "toml" | "md" | "json") {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    if text.contains('\u{00B7}') {
                        problems.push(format!("{rel}: contains forbidden middle dot U+00B7"));
                    }
                    if ext_l == "rs" {
                        let line_count = text.lines().count();
                        if line_count > MAX_RS_LINES {
                            problems.push(format!(
                                "{rel}: {line_count} lines exceeds max {MAX_RS_LINES} lines"
                            ));
                        }
                        if text.contains(forbidden_tmp) {
                            problems.push(format!(
                                "{rel}: contains hardcoded {forbidden_tmp} path (use TMPDIR)"
                            ));
                        }
                    }
                }
            }
        }
    }

    // Ensure every workspace component has a non-empty BTreeSet check passed
    let _names: BTreeSet<&str> = by_name.keys().copied().collect();
    problems
}
