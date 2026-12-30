//! Component content & pub-surface hashing, RECEIPT.json verification, and isolated test runner.

use crate::check::{discover_components, Component};
use crate::{sha256, surface, toml};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentHash {
    pub name: String,
    pub content_hash: String,
    pub surface_hash: String,
    pub files: Vec<(String, String)>,
    pub deps: Vec<(String, String)>,
    pub lock: String,
    pub toolchain: String,
}

#[derive(Debug, Clone, Default)]
pub struct RunResult {
    pub passed: u64,
    pub failed: u64,
    pub ignored: u64,
    pub wall_s: f64,
    pub peak_mib: f64,
}

pub fn rustc_toolchain() -> String {
    Command::new("rustc")
        .arg("--version")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "rustc-unknown".to_string())
}

#[derive(Debug, Default)]
pub struct LockIndex {
    by_name: BTreeMap<String, Vec<(String, String, Vec<String>)>>,
}

impl LockIndex {
    pub fn load(root: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(root.join("Cargo.lock")) else {
            return Self::default();
        };
        let Ok(v) = toml::parse(&text) else {
            return Self::default();
        };
        let mut by_name: BTreeMap<String, Vec<(String, String, Vec<String>)>> = BTreeMap::new();
        if let Some(pkgs) = v["package"].as_array() {
            for p in pkgs {
                let name = p["name"].as_str().unwrap_or("").to_string();
                let ver = p["version"].as_str().unwrap_or("").to_string();
                let csum = p["checksum"].as_str().unwrap_or("").to_string();
                let deps = p["dependencies"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str())
                            .map(|s| s.split(' ').next().unwrap_or("").to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                by_name.entry(name).or_default().push((ver, csum, deps));
            }
        }
        Self { by_name }
    }

    pub fn digest(&self, crates: &[String]) -> String {
        let mut seen = BTreeSet::new();
        let mut todo = crates.to_vec();
        let mut lines = BTreeSet::new();
        while let Some(name) = todo.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            if let Some(entries) = self.by_name.get(&name) {
                for (ver, csum, deps) in entries {
                    lines.insert(format!("{name} {ver} {csum}"));
                    for d in deps {
                        todo.push(d.clone());
                    }
                }
            }
        }
        if lines.is_empty() {
            return String::new();
        }
        sha256::hex(lines.into_iter().collect::<Vec<_>>().join("\n").as_bytes())
    }
}

fn walk_component_files(dir: &Path, base: &Path, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if name == "target" || name.starts_with('.') {
                continue;
            }
            walk_component_files(&p, base, out);
        } else if name != "RECEIPT.json" {
            let rel = p
                .strip_prefix(base)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
}

/// Compute `content_hash` and `surface_hash` for a component.
///
/// Key contract-isolation rule:
/// - `surface_hash` hashes `Cargo.toml`, `SPEC.md`, `pub` surfaces of `src/**/*.rs`, and dependency `surface_hash`es.
/// - `content_hash` hashes ALL files in the component plus dependency **`surface_hash`es** (NOT dependency `content_hash`es!).
///
/// Therefore, editing a private implementation inside dependency `A` changes `A.content_hash`, keeps `A.surface_hash`
/// identical, and keeps dependent `B.content_hash` identical so `B` is skipped by `cargo xtask test --stale`!
pub fn hash_component(root: &Path, name: &str, toolchain: &str) -> Result<ComponentHash, String> {
    let all = discover_components(root)?;
    let lock = LockIndex::load(root);
    let mut cache = BTreeMap::new();
    hash_in(&all, &lock, name, toolchain, &mut Vec::new(), &mut cache)
}

pub fn hash_all_components(
    root: &Path,
    toolchain: &str,
) -> Result<(Vec<Component>, BTreeMap<String, ComponentHash>), String> {
    let all = discover_components(root)?;
    let lock = LockIndex::load(root);
    let mut cache = BTreeMap::new();
    for c in &all {
        hash_in(&all, &lock, &c.name, toolchain, &mut Vec::new(), &mut cache)?;
    }
    Ok((all, cache))
}

fn hash_in(
    all: &[Component],
    lock: &LockIndex,
    name: &str,
    toolchain: &str,
    stack: &mut Vec<String>,
    cache: &mut BTreeMap<String, ComponentHash>,
) -> Result<ComponentHash, String> {
    if let Some(h) = cache.get(name) {
        return Ok(h.clone());
    }
    if stack.iter().any(|s| s == name) {
        return Err(format!("cycle: {} -> {name}", stack.join(" -> ")));
    }
    let c = all
        .iter()
        .find(|x| x.name == name)
        .ok_or_else(|| format!("unknown component '{name}'"))?;
    stack.push(name.to_string());

    let mut rel_files = Vec::new();
    walk_component_files(&c.dir, &c.dir, &mut rel_files);
    rel_files.sort();

    let mut files = Vec::with_capacity(rel_files.len());
    let mut surface_entries = Vec::new();
    for rel in &rel_files {
        let bytes =
            std::fs::read(c.dir.join(rel)).map_err(|e| format!("{}: {rel}: {e}", c.name))?;
        let raw_h = sha256::hex(&bytes);
        files.push((rel.clone(), raw_h.clone()));

        if rel == "Cargo.toml" || rel == &c.spec {
            surface_entries.push((rel.clone(), raw_h));
        } else if rel.starts_with("src/") && rel.ends_with(".rs") {
            let text = String::from_utf8_lossy(&bytes);
            surface_entries.push((rel.clone(), surface::pub_surface_digest(&text)));
        }
    }

    let mut dep_names = c.depends.clone();
    dep_names.sort();
    let mut deps = Vec::new();
    for d in &dep_names {
        let dh = hash_in(all, lock, d, toolchain, stack, cache)?;
        deps.push((d.clone(), dh.surface_hash));
    }
    let mut dev_names: Vec<&String> = c
        .dev_deps
        .iter()
        .filter(|d| !c.depends.contains(d) && all.iter().any(|a| &a.name == *d))
        .collect();
    dev_names.sort();
    for d in dev_names {
        let dh = hash_in(all, lock, d, toolchain, stack, cache)?;
        deps.push((format!("{d} (dev)"), dh.surface_hash));
    }
    stack.pop();

    let lock_digest = lock.digest(&c.crates);
    let mut tail = String::from("dependencies\n");
    for (d, sh) in &deps {
        tail.push_str(&format!("{d} {sh}\n"));
    }
    tail.push_str(&format!("lock\n{lock_digest}\ntoolchain\n{toolchain}\n"));

    let mut content_buf = String::from("files\n");
    for (p, h) in &files {
        content_buf.push_str(&format!("{p} {h}\n"));
    }
    content_buf.push_str(&tail);

    let mut surface_buf = String::from("surface\n");
    for (p, h) in &surface_entries {
        surface_buf.push_str(&format!("{p} {h}\n"));
    }
    surface_buf.push_str(&tail);

    let result = ComponentHash {
        name: c.name.clone(),
        content_hash: sha256::hex(content_buf.as_bytes()),
        surface_hash: sha256::hex(surface_buf.as_bytes()),
        files,
        deps,
        lock: lock_digest,
        toolchain: toolchain.to_string(),
    };
    cache.insert(name.to_string(), result.clone());
    Ok(result)
}

/// Check if a component's `RECEIPT.json` is stale relative to `now`.
/// Returns `Ok(None)` when fresh, or `Ok(Some(reasons))` when stale.
pub fn check_receipt_stale(c: &Component, now: &ComponentHash) -> Option<Vec<String>> {
    let receipt_path = c.dir.join("RECEIPT.json");
    let Ok(raw) = std::fs::read_to_string(&receipt_path) else {
        return Some(vec![format!("{}: no RECEIPT.json", c.name)]);
    };
    let Ok(r) = serde_json::from_str::<Value>(&raw) else {
        return Some(vec![format!("{}: unreadable RECEIPT.json", c.name)]);
    };

    let mut reasons = Vec::new();
    if r["content_hash"].as_str() != Some(now.content_hash.as_str()) {
        reasons.push(format!("{}: content_hash changed", c.name));
    }
    if r["surface_hash"].as_str() != Some(now.surface_hash.as_str()) {
        reasons.push(format!("{}: surface_hash changed", c.name));
    }
    if r["result"]["failed"].as_u64().unwrap_or(1) > 0 {
        reasons.push(format!("{}: recorded receipt has failures", c.name));
    }
    if reasons.is_empty() {
        None
    } else {
        Some(reasons)
    }
}

pub fn write_receipt(c: &Component, h: &ComponentHash, run: &RunResult) -> Result<(), String> {
    let receipt = json!({
        "schema": "vcue.receipt/v1",
        "component": c.name,
        "version": c.version,
        "layer": c.layer,
        "content_hash": h.content_hash,
        "surface_hash": h.surface_hash,
        "inputs": {
            "files": h.files.iter().map(|(p, d)| json!([p, d])).collect::<Vec<_>>(),
            "dependencies": h.deps.iter().map(|(n, d)| json!({"name": n, "surface_hash": d})).collect::<Vec<_>>(),
            "lock": h.lock,
            "toolchain": h.toolchain,
        },
        "result": {
            "passed": run.passed,
            "failed": run.failed,
            "ignored": run.ignored,
        },
        "cost": {
            "wall_s": (run.wall_s * 100.0).round() / 100.0,
            "peak_mib": (run.peak_mib * 10.0).round() / 10.0,
            "budget": {
                "mib": c.budget_mib,
                "seconds": c.budget_s,
            }
        },
        "tool": format!("vcue-xtask {}", env!("CARGO_PKG_VERSION")),
    });
    let text = serde_json::to_string_pretty(&receipt).map_err(|e| e.to_string())? + "\n";
    std::fs::write(c.dir.join("RECEIPT.json"), text).map_err(|e| format!("{}: {e}", c.name))
}

fn read_proc_tree_rss_bytes(root_pid: u32) -> u64 {
    let page = 4096u64;
    let Ok(rd) = std::fs::read_dir("/proc") else {
        return 0;
    };
    let mut rss = BTreeMap::new();
    let mut kids: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for entry in rd.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some(after) = stat.rfind(')').map(|i| &stat[i + 1..]) else {
            continue;
        };
        let ppid = after
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let bytes = std::fs::read_to_string(format!("/proc/{pid}/statm"))
            .ok()
            .and_then(|s| s.split_whitespace().nth(1).and_then(|f| f.parse::<u64>().ok()))
            .unwrap_or(0)
            * page;
        rss.insert(pid, bytes);
        kids.entry(ppid).or_default().push(pid);
    }
    let mut visited = BTreeSet::new();
    let mut stack = vec![root_pid];
    let mut total = 0u64;
    while let Some(p) = stack.pop() {
        if !visited.insert(p) {
            continue;
        }
        if let Some(&b) = rss.get(&p) {
            total += b;
        }
        if let Some(ch) = kids.get(&p) {
            stack.extend(ch.iter().copied());
        }
    }
    total
}

/// Measure peak RSS (MiB) of a spawned child process and its descendants.
pub fn run_and_measure(cmd: &mut Command) -> Result<(std::process::Output, f64, f64), String> {
    let started = Instant::now();
    let child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn command: {e}"))?;
    let pid = child.id();
    let done = Arc::new(AtomicBool::new(false));
    let peak = Arc::new(AtomicU64::new(read_proc_tree_rss_bytes(pid)));
    let done_bg = done.clone();
    let peak_bg = peak.clone();
    let sampler = std::thread::spawn(move || {
        while !done_bg.load(Ordering::Relaxed) {
            let cur = read_proc_tree_rss_bytes(pid);
            peak_bg.fetch_max(cur, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let output = child
        .wait_with_output()
        .map_err(|e| format!("failed waiting for process: {e}"))?;
    done.store(true, Ordering::Relaxed);
    let _ = sampler.join();
    let wall_s = started.elapsed().as_secs_f64();
    let peak_mib = peak.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0);
    Ok((output, wall_s, peak_mib))
}

pub fn parse_test_counts(stdout: &str) -> (u64, u64, u64) {
    let (mut passed, mut failed, mut ignored) = (0u64, 0u64, 0u64);
    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("test result:") {
            continue;
        }
        for part in trimmed.split(';') {
            let toks: Vec<&str> = part.split_whitespace().collect();
            if toks.len() >= 2 {
                if let Ok(n) = toks[toks.len() - 2].parse::<u64>() {
                    match toks[toks.len() - 1] {
                        "passed" => passed += n,
                        "failed" => failed += n,
                        "ignored" => ignored += n,
                        _ => {}
                    }
                }
            }
        }
    }
    (passed, failed, ignored)
}

/// Compile test binaries for one or more components in a single Cargo invocation
/// (eliminating Cargo lock contention and enabling parallel compilation across stale components).
pub fn compile_components_tests_batch(
    root: &Path,
    components: &[&Component],
) -> Result<BTreeMap<String, Vec<String>>, String> {
    if components.is_empty() {
        return Ok(BTreeMap::new());
    }
    let manifest = root.join("Cargo.toml");
    let mut cmd = Command::new("cargo");
    cmd.arg("test").arg("--manifest-path").arg(&manifest);
    if root.join("Cargo.lock").is_file() {
        cmd.arg("--locked");
    }
    for c in components {
        cmd.arg("-p").arg(&c.name);
    }
    cmd.arg("--no-run")
        .arg("--message-format=json")
        .current_dir(root);

    let build_out = cmd
        .output()
        .map_err(|e| format!("cargo test --no-run failed: {e}"))?;
    if !build_out.status.success() {
        return Err(format!(
            "component test compile failed:\n{}",
            String::from_utf8_lossy(&build_out.stderr)
        ));
    }

    let mut manifest_to_name: BTreeMap<std::path::PathBuf, String> = BTreeMap::new();
    let mut by_component: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for c in components {
        let m = c.dir.join("Cargo.toml");
        let canon = std::fs::canonicalize(&m).unwrap_or(m);
        manifest_to_name.insert(canon, c.name.clone());
        by_component.insert(c.name.clone(), Vec::new());
    }

    for line in String::from_utf8_lossy(&build_out.stdout).lines() {
        let Ok(msg) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if msg["reason"].as_str() != Some("compiler-artifact")
            || msg["profile"]["test"].as_bool() != Some(true)
        {
            continue;
        }
        let Some(exe) = msg["executable"].as_str() else {
            continue;
        };
        let matched = msg["manifest_path"]
            .as_str()
            .and_then(|mp| {
                let p = Path::new(mp);
                let canon = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
                manifest_to_name.get(&canon).cloned()
            })
            .or_else(|| {
                let pkg_id = msg["package_id"].as_str().unwrap_or("");
                components
                    .iter()
                    .find(|c| {
                        pkg_id.contains(&format!("#{}@", c.name))
                            || pkg_id.starts_with(&format!("{} ", c.name))
                    })
                    .map(|c| c.name.clone())
            });
        if let Some(comp_name) = matched {
            by_component
                .entry(comp_name)
                .or_default()
                .push(exe.to_string());
        }
    }

    Ok(by_component)
}

/// Execute pre-compiled test binaries for a single component, measuring peak RSS and wall time
/// against the component's declared budget.
pub fn run_compiled_component_tests(
    root: &Path,
    c: &Component,
    executables: &[String],
) -> Result<RunResult, String> {
    let mut run = RunResult::default();
    for exe in executables {
        let mut cmd = Command::new(exe);
        cmd.current_dir(root);
        let (out, wall_s, peak_mib) = run_and_measure(&mut cmd)?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let (p, f, ig) = parse_test_counts(&stdout);
        run.passed += p;
        run.failed += f;
        run.ignored += ig;
        run.wall_s += wall_s;
        if peak_mib > run.peak_mib {
            run.peak_mib = peak_mib;
        }
        if !out.status.success() {
            return Err(format!(
                "{}: test binary '{}' failed:\n{}\n{}",
                c.name,
                exe,
                stdout,
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }

    if run.peak_mib > c.budget_mib as f64 {
        return Err(format!(
            "{}: peak RSS {:.2} MiB exceeds budget {} MiB",
            c.name, run.peak_mib, c.budget_mib
        ));
    }
    if run.wall_s > c.budget_s as f64 {
        return Err(format!(
            "{}: wall time {:.2}s exceeds budget {}s",
            c.name, run.wall_s, c.budget_s
        ));
    }
    Ok(run)
}

/// Compile tests separately (so compiler RSS is excluded), then execute each test binary
/// measuring peak RSS and wall time against component budget.
pub fn run_component_tests(root: &Path, c: &Component) -> Result<RunResult, String> {
    let compiled = compile_components_tests_batch(root, &[c])?;
    let executables = compiled.get(&c.name).map(Vec::as_slice).unwrap_or(&[]);
    run_compiled_component_tests(root, c, executables)
}
