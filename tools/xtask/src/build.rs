//! Fast/release builds, atomic binary installation, packaging, and deploy checks.

use crate::check::workspace_version;
use crate::{sha256, toml};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

pub const FAST_BUILD_BUDGET_S: f64 = 10.0;

#[derive(Debug, Clone)]
pub struct BuildOutcome {
    pub profile: String,
    pub binary_path: PathBuf,
    pub binary_bytes: u64,
    pub wall_s: f64,
    pub wall_ms: u128,
    pub budget_s: Option<f64>,
    pub budget_passed: Option<bool>,
    pub installed_to: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct BuildFastArgs {
    pub install: bool,
    pub install_path: Option<PathBuf>,
    pub strict_budget: bool,
}

#[derive(Debug, Clone)]
pub struct DeployCheckItem {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct DeployCheckReport {
    pub items: Vec<DeployCheckItem>,
    pub wall_s: f64,
    pub wall_ms: u128,
    pub passed: bool,
}

pub fn cargo_target_dir(root: &Path) -> PathBuf {
    if let Ok(td) = std::env::var("CARGO_TARGET_DIR") {
        if !td.trim().is_empty() {
            return PathBuf::from(td);
        }
    }
    root.join("target")
}

pub fn locate_vcue_bin_for_profile(root: &Path, profile_dir: &str) -> PathBuf {
    let bin_name = format!("vcue{}", std::env::consts::EXE_SUFFIX);
    cargo_target_dir(root).join(profile_dir).join(bin_name)
}

pub fn default_install_path() -> Result<PathBuf, String> {
    let home = std::env::var("HOME")
        .map_err(|_| "HOME environment variable is not set; pass --install <path>".to_string())?;
    let bin_name = format!("vcue{}", std::env::consts::EXE_SUFFIX);
    Ok(PathBuf::from(home).join("bin").join(bin_name))
}

pub fn parse_build_fast_args(args: &[String]) -> Result<BuildFastArgs, String> {
    let mut install = false;
    let mut install_path: Option<PathBuf> = None;
    let mut strict_budget = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--install" => {
                install = true;
                if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    install_path = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                } else {
                    i += 1;
                }
            }
            "--strict-budget" => {
                strict_budget = true;
                i += 1;
            }
            other => return Err(format!("unknown build-fast flag: {other}")),
        }
    }
    Ok(BuildFastArgs {
        install,
        install_path,
        strict_budget,
    })
}

/// Atomically install `src` to `dest` via sibling temp file + `std::fs::rename`
/// (POSIX atomic replace without `ETXTBSY` on a running binary).
pub fn atomic_install_binary(src: &Path, dest: &Path) -> Result<(), String> {
    if !src.is_file() {
        return Err(format!("source binary not found: {}", src.display()));
    }
    let parent = dest
        .parent()
        .ok_or_else(|| format!("install destination has no parent: {}", dest.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create install dir {}: {e}", parent.display()))?;

    let file_name = dest
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("vcue");
    let staging = parent.join(format!(".{file_name}.new.{}", std::process::id()));

    std::fs::copy(src, &staging).map_err(|e| {
        let _ = std::fs::remove_file(&staging);
        format!("failed copying {} -> {}: {e}", src.display(), staging.display())
    })?;

    if let Err(e) = std::fs::rename(&staging, dest) {
        let _ = std::fs::remove_file(&staging);
        return Err(format!(
            "failed atomic rename {} -> {}: {e}",
            staging.display(),
            dest.display()
        ));
    }
    Ok(())
}

fn run_cargo_build(
    root: &Path,
    profile_args: &[&str],
    profile_dir: &str,
    profile_label: &str,
    budget_s: Option<f64>,
) -> Result<BuildOutcome, String> {
    let started = Instant::now();
    let status = Command::new("cargo")
        .arg("build")
        .arg("--manifest-path")
        .arg(root.join("Cargo.toml"))
        .args(profile_args)
        .arg("--locked")
        .arg("-p")
        .arg("vcue")
        .current_dir(root)
        .status()
        .map_err(|e| format!("failed to spawn cargo build ({profile_label}): {e}"))?;

    let elapsed = started.elapsed();
    let wall_s = elapsed.as_secs_f64();
    let wall_ms = elapsed.as_millis();

    if !status.success() {
        return Err(format!(
            "cargo build ({profile_label}) FAILED with status {:?} after {:.2}s ({wall_ms}ms)",
            status.code(),
            wall_s
        ));
    }

    let binary_path = locate_vcue_bin_for_profile(root, profile_dir);
    let binary_bytes = std::fs::metadata(&binary_path)
        .map(|m| m.len())
        .map_err(|e| format!("built binary missing at {}: {e}", binary_path.display()))?;
    let budget_passed = budget_s.map(|b| wall_s <= b);

    Ok(BuildOutcome {
        profile: profile_label.to_string(),
        binary_path,
        binary_bytes,
        wall_s,
        wall_ms,
        budget_s,
        budget_passed,
        installed_to: None,
    })
}

pub fn run_build_fast(root: &Path, args: &BuildFastArgs) -> Result<BuildOutcome, String> {
    let mut outcome = run_cargo_build(
        root,
        &["--profile", "release-fast"],
        "release-fast",
        "release-fast",
        Some(FAST_BUILD_BUDGET_S),
    )?;
    if args.install {
        let dest = match &args.install_path {
            Some(p) => p.clone(),
            None => default_install_path()?,
        };
        atomic_install_binary(&outcome.binary_path, &dest)?;
        outcome.installed_to = Some(dest);
    }
    Ok(outcome)
}

pub fn run_build_release(root: &Path) -> Result<BuildOutcome, String> {
    run_cargo_build(root, &["--release"], "release", "release", None)
}

pub fn format_mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

pub fn run_package(root: &Path, out_dir: Option<&Path>, skip_build: bool) -> Result<PathBuf, String> {
    let started = Instant::now();
    let bin_path = locate_vcue_bin_for_profile(root, "release");
    if !skip_build || !bin_path.is_file() {
        let built = run_build_release(root)?;
        println!(
            "xtask package: built release binary {:.2} MiB ({} B) in {:.2}s ({}ms)",
            format_mib(built.binary_bytes),
            built.binary_bytes,
            built.wall_s,
            built.wall_ms
        );
    }
    let bytes = std::fs::read(&bin_path)
        .map_err(|e| format!("failed reading release binary {}: {e}", bin_path.display()))?;
    let digest = sha256::hex(&bytes);
    let version = workspace_version(root);

    let dist_dir = out_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| cargo_target_dir(root).join("dist"));
    std::fs::create_dir_all(&dist_dir)
        .map_err(|e| format!("failed creating package dir {}: {e}", dist_dir.display()))?;

    let artifact_name = format!(
        "vcue-{}-{}-{}{}",
        version,
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::consts::EXE_SUFFIX
    );
    let artifact_path = dist_dir.join(&artifact_name);
    atomic_install_binary(&bin_path, &artifact_path)?;

    let sha_line = format!("{digest}  {artifact_name}\n");
    std::fs::write(dist_dir.join("SHA256SUMS.txt"), sha_line)
        .map_err(|e| format!("failed writing SHA256SUMS.txt: {e}"))?;

    let manifest = json!({
        "schema": "vcue.package/v1",
        "version": version,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "artifact": artifact_name,
        "binary_bytes": bytes.len(),
        "sha256": digest,
    });
    std::fs::write(
        dist_dir.join("package-manifest.json"),
        serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())? + "\n",
    )
    .map_err(|e| format!("failed writing package-manifest.json: {e}"))?;

    let elapsed = started.elapsed();
    println!(
        "xtask package: OK artifact={} size={:.2} MiB ({} B) sha256={} elapsed={:.2}s ({}ms)",
        artifact_path.display(),
        format_mib(bytes.len() as u64),
        bytes.len(),
        &digest[..16],
        elapsed.as_secs_f64(),
        elapsed.as_millis()
    );
    Ok(artifact_path)
}

/// Scan all workspace `Cargo.toml` and `build.rs` files for forbidden local absolute paths
/// (data, ssd2, home, Users, or system temp root prefixes) per `CODING_SPEC.md` §6.
pub fn scan_local_paths(root: &Path) -> Vec<String> {
    let forbidden_prefixes: &[&str] = &[
        concat!("/", "data/"),
        concat!("/", "ssd2/"),
        concat!("/", "home/"),
        concat!("/", "Users/"),
        concat!("/", "tmp/"),
    ];
    let mut violations = Vec::new();
    let mut files = Vec::new();
    walk_manifest_and_build_files(root, root, &mut files);
    files.sort();

    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        for (idx, line) in text.lines().enumerate() {
            for &prefix in forbidden_prefixes {
                if line.contains(prefix) {
                    violations.push(format!(
                        "{rel}:{}: forbidden local absolute path '{prefix}'",
                        idx + 1
                    ));
                }
            }
        }
    }
    violations
}

fn walk_manifest_and_build_files(dir: &Path, root: &Path, out: &mut Vec<PathBuf>) {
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
            walk_manifest_and_build_files(&path, root, out);
        } else if name == "Cargo.toml" || name == "build.rs" {
            out.push(path);
        }
    }
}

pub fn check_rust_toolchain(root: &Path) -> DeployCheckItem {
    let tc_path = root.join("rust-toolchain.toml");
    if !tc_path.is_file() {
        return DeployCheckItem {
            name: "rust-toolchain.toml".to_string(),
            passed: false,
            detail: "missing rust-toolchain.toml at workspace root".to_string(),
        };
    }
    match std::fs::read_to_string(&tc_path)
        .map_err(|e| e.to_string())
        .and_then(|raw| toml::parse(&raw))
    {
        Ok(parsed) => {
            if let Some(ch) = parsed["toolchain"]["channel"].as_str() {
                DeployCheckItem {
                    name: "rust-toolchain.toml".to_string(),
                    passed: !ch.trim().is_empty(),
                    detail: format!("pinned channel='{ch}'"),
                }
            } else {
                DeployCheckItem {
                    name: "rust-toolchain.toml".to_string(),
                    passed: false,
                    detail: "rust-toolchain.toml missing [toolchain].channel".to_string(),
                }
            }
        }
        Err(e) => DeployCheckItem {
            name: "rust-toolchain.toml".to_string(),
            passed: false,
            detail: format!("invalid rust-toolchain.toml: {e}"),
        },
    }
}

pub fn check_git_clean(root: &Path, allow_dirty: bool) -> DeployCheckItem {
    match Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(root)
        .output()
    {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let dirty_lines: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();
            if dirty_lines.is_empty() {
                DeployCheckItem {
                    name: "git-clean".to_string(),
                    passed: true,
                    detail: "working tree clean".to_string(),
                }
            } else if allow_dirty {
                DeployCheckItem {
                    name: "git-clean".to_string(),
                    passed: true,
                    detail: format!("{} dirty entry(ies) allowed via --allow-dirty", dirty_lines.len()),
                }
            } else {
                DeployCheckItem {
                    name: "git-clean".to_string(),
                    passed: false,
                    detail: format!("{} uncommitted change(s) in git status", dirty_lines.len()),
                }
            }
        }
        Ok(out) => DeployCheckItem {
            name: "git-clean".to_string(),
            passed: false,
            detail: format!(
                "git status failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        },
        Err(e) => DeployCheckItem {
            name: "git-clean".to_string(),
            passed: false,
            detail: format!("failed to run git status: {e}"),
        },
    }
}

pub fn check_cargo_lock(root: &Path) -> DeployCheckItem {
    let lock_path = root.join("Cargo.lock");
    if !lock_path.is_file() {
        return DeployCheckItem {
            name: "cargo-lock".to_string(),
            passed: false,
            detail: "missing Cargo.lock at workspace root".to_string(),
        };
    }
    match Command::new("cargo")
        .args(["metadata", "--locked", "--no-deps", "--format-version", "1"])
        .arg("--manifest-path")
        .arg(root.join("Cargo.toml"))
        .current_dir(root)
        .output()
    {
        Ok(out) if out.status.success() => DeployCheckItem {
            name: "cargo-lock".to_string(),
            passed: true,
            detail: "Cargo.lock verified with --locked".to_string(),
        },
        Ok(out) => DeployCheckItem {
            name: "cargo-lock".to_string(),
            passed: false,
            detail: format!(
                "cargo metadata --locked failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        },
        Err(e) => DeployCheckItem {
            name: "cargo-lock".to_string(),
            passed: false,
            detail: format!("failed to run cargo metadata --locked: {e}"),
        },
    }
}

pub fn check_binary_version(bin_path: &Path, expected_version: Option<&str>) -> DeployCheckItem {
    if !bin_path.is_file() {
        return DeployCheckItem {
            name: "binary-version".to_string(),
            passed: false,
            detail: format!("binary not found at {}", bin_path.display()),
        };
    }
    match Command::new(bin_path).arg("--version").output() {
        Ok(out) if out.status.success() => {
            let ver_text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if ver_text.is_empty() {
                DeployCheckItem {
                    name: "binary-version".to_string(),
                    passed: false,
                    detail: format!("{} --version returned empty output", bin_path.display()),
                }
            } else if let Some(exp) = expected_version {
                if ver_text.contains(exp) {
                    DeployCheckItem {
                        name: "binary-version".to_string(),
                        passed: true,
                        detail: format!("{} -> '{ver_text}'", bin_path.display()),
                    }
                } else {
                    DeployCheckItem {
                        name: "binary-version".to_string(),
                        passed: false,
                        detail: format!(
                            "{} -> '{ver_text}' does not match workspace version '{exp}'",
                            bin_path.display()
                        ),
                    }
                }
            } else {
                DeployCheckItem {
                    name: "binary-version".to_string(),
                    passed: true,
                    detail: format!("{} -> '{ver_text}'", bin_path.display()),
                }
            }
        }
        Ok(out) => DeployCheckItem {
            name: "binary-version".to_string(),
            passed: false,
            detail: format!(
                "{} --version exited {:?}: {}",
                bin_path.display(),
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        },
        Err(e) => DeployCheckItem {
            name: "binary-version".to_string(),
            passed: false,
            detail: format!("failed to run {} --version: {e}", bin_path.display()),
        },
    }
}

pub fn run_deploy_check(
    root: &Path,
    explicit_bin: Option<&Path>,
    allow_dirty: bool,
) -> DeployCheckReport {
    let started = Instant::now();
    let ws_ver = workspace_version(root);

    let local_violations = scan_local_paths(root);
    let local_item = if local_violations.is_empty() {
        DeployCheckItem {
            name: "no-local-paths".to_string(),
            passed: true,
            detail: "0 local absolute paths in Cargo.toml / build.rs".to_string(),
        }
    } else {
        DeployCheckItem {
            name: "no-local-paths".to_string(),
            passed: false,
            detail: local_violations.join("; "),
        }
    };

    let bin_candidate = if let Some(b) = explicit_bin {
        b.to_path_buf()
    } else {
        let rel = locate_vcue_bin_for_profile(root, "release");
        if rel.is_file() {
            rel
        } else {
            locate_vcue_bin_for_profile(root, "release-fast")
        }
    };

    let items = vec![
        check_git_clean(root, allow_dirty),
        check_rust_toolchain(root),
        check_cargo_lock(root),
        local_item,
        check_binary_version(&bin_candidate, Some(&ws_ver)),
    ];

    let elapsed = started.elapsed();
    let passed = items.iter().all(|i| i.passed);
    DeployCheckReport {
        items,
        wall_s: elapsed.as_secs_f64(),
        wall_ms: elapsed.as_millis(),
        passed,
    }
}
