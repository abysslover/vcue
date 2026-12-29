//! Bakes the git commit and clean/dirty status into `VCUE_BUILT_COMMIT` for window titles,
//! top-bar badges, and `vcue --version` (matching Lico's `LICO_BUILT_COMMIT` discipline).

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    println!("cargo:rerun-if-env-changed=VCUE_COMMIT");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");

    if let Some(root) = repo_root(&manifest_dir) {
        watch_git_state(&root);
        for rel in ["Cargo.toml", "Cargo.lock", "locales"] {
            let p = root.join(rel);
            if p.exists() {
                println!("cargo:rerun-if-changed={}", p.display());
            }
        }
        for group in ["src", "components"] {
            let gdir = root.join(group);
            if let Ok(entries) = std::fs::read_dir(&gdir) {
                let mut dirs: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect();
                dirs.sort();
                for d in dirs {
                    let m = d.join("Cargo.toml");
                    if m.is_file() {
                        println!("cargo:rerun-if-changed={}", m.display());
                    }
                    let s = d.join("src");
                    if s.is_dir() {
                        println!("cargo:rerun-if-changed={}", s.display());
                    }
                }
            }
        }
    }

    let given = std::env::var("VCUE_COMMIT").unwrap_or_default();
    let commit = parse_commit_override(&given)
        .or_else(|| from_checkout(&manifest_dir))
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=VCUE_BUILT_COMMIT={commit}");
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn repo_root(dir: &Path) -> Option<PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"])
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn watch_git_state(root: &Path) {
    let Some(git_dir) = git(root, &["rev-parse", "--git-dir"]).map(|g| {
        let p = PathBuf::from(&g);
        if p.is_absolute() {
            p
        } else {
            root.join(p)
        }
    }) else {
        return;
    };
    let head = git_dir.join("HEAD");
    if head.is_file() {
        println!("cargo:rerun-if-changed={}", head.display());
        if let Ok(content) = std::fs::read_to_string(&head) {
            if let Some(ref_path) = content.trim().strip_prefix("ref: ") {
                let target = git_dir.join(ref_path.trim());
                if target.is_file() {
                    println!("cargo:rerun-if-changed={}", target.display());
                }
            }
        }
    }
    let idx = git_dir.join("index");
    if idx.is_file() {
        println!("cargo:rerun-if-changed={}", idx.display());
    }
}

fn parse_commit_override(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (hex, dirty) = match trimmed.strip_suffix("-dirty") {
        Some(h) => (h, true),
        None => (trimmed, false),
    };
    if (7..=40).contains(&hex.len()) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let low = hex.to_ascii_lowercase();
        Some(if dirty { format!("{low}-dirty") } else { low })
    } else {
        None
    }
}

fn from_checkout(dir: &Path) -> Option<String> {
    let short = git(dir, &["rev-parse", "--short=7", "HEAD"])?;
    if short.is_empty() {
        return None;
    }
    let status = git(
        dir,
        &[
            "status",
            "--porcelain",
            "--untracked-files=no",
            "--",
            "Cargo.toml",
            "Cargo.lock",
            "src",
            "components",
            "locales",
        ],
    )
    .unwrap_or_default();
    if status.is_empty() {
        Some(short)
    } else {
        Some(format!("{short}-dirty"))
    }
}
