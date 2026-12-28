//! Test mode parsing, fast-gate target selection, and workspace test execution for `cargo xtask test`.

use crate::{receipt, toml};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// Slow external-tool (ffmpeg/Blender/Chrome), full-GUI-audit, and heavy end-to-end integration
/// test targets excluded by `cargo xtask test --fast`.
pub const FAST_EXCLUDED_TESTS: &[&str] = &[
    "animatic_2d_e2e",
    "audit_r3",
    "audit_r4",
    "audit_r5",
    "audit_r6",
    "blender_cli_e2e",
    "e2e_ffmpeg",
    "genesis9_ux_e2e",
    "proxy_and_span_e2e",
    "synth_media_e2e",
    "v4_blocking_ops_test",
    "v4_e2e_workflow",
    "v4_full_pipeline_e2e",
    "v4_r3_core_audit",
    "v4_r4_core_audit",
    "v4_r5_core_audit",
    "v4_r6_core_audit",
    "web_api_e2e",
    "workbench",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestMode {
    All,
    Stale,
    Fast,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestCommandArgs {
    pub mode: TestMode,
    pub record: bool,
    pub target_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FastPackagePlan {
    pub name: String,
    pub dir: PathBuf,
    pub has_lib: bool,
    pub has_bin: bool,
    pub integration_tests: Vec<String>,
    pub excluded_tests: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct FastRunSummary {
    pub packages: usize,
    pub passed: u64,
    pub failed: u64,
    pub ignored: u64,
    pub excluded_suites: usize,
    pub wall_s: f64,
}

pub fn is_fast_excluded_test(test_name: &str) -> bool {
    FAST_EXCLUDED_TESTS.contains(&test_name)
}

/// Parse CLI arguments for `cargo xtask test [--all|--stale|--fast] [--record] [<component>]`.
pub fn parse_test_args(args: &[String]) -> Result<TestCommandArgs, String> {
    let mut mode = TestMode::All;
    let mut saw_stale = false;
    let mut saw_fast = false;
    let mut saw_all = false;
    let mut record = false;
    let mut target_name: Option<String> = None;

    for arg in args {
        match arg.as_str() {
            "--stale" => {
                saw_stale = true;
                mode = TestMode::Stale;
            }
            "--all" => {
                saw_all = true;
                mode = TestMode::All;
            }
            "--fast" => {
                saw_fast = true;
                mode = TestMode::Fast;
            }
            "--record" => record = true,
            s if s.starts_with('-') => return Err(format!("unknown flag: {s}")),
            name => {
                if target_name.is_some() {
                    return Err(format!("unexpected extra target argument: {name}"));
                }
                target_name = Some(name.to_string());
            }
        }
    }

    if saw_fast && (saw_stale || saw_all) {
        return Err("--fast cannot be combined with --stale or --all".to_string());
    }
    if saw_fast && record {
        return Err(
            "--fast cannot be combined with --record (receipts require a full component test run)"
                .to_string(),
        );
    }

    Ok(TestCommandArgs {
        mode,
        record,
        target_name,
    })
}

fn discover_integration_tests(pkg_dir: &Path) -> (Vec<String>, Vec<String>) {
    let tests_dir = pkg_dir.join("tests");
    let Ok(rd) = std::fs::read_dir(&tests_dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut names: Vec<String> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("rs"))
        .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(str::to_string))
        .collect();
    names.sort();

    let mut included = Vec::new();
    let mut excluded = Vec::new();
    for name in names {
        if is_fast_excluded_test(&name) {
            excluded.push(name);
        } else {
            included.push(name);
        }
    }
    (included, excluded)
}

fn has_bin_target(pkg_dir: &Path, manifest: &serde_json::Value) -> bool {
    if pkg_dir.join("src").join("main.rs").is_file() {
        return true;
    }
    if manifest["bin"].as_array().is_some_and(|a| !a.is_empty()) {
        return true;
    }
    if let Ok(rd) = std::fs::read_dir(pkg_dir.join("src").join("bin")) {
        if rd
            .flatten()
            .any(|e| e.path().extension().and_then(|s| s.to_str()) == Some("rs"))
        {
            return true;
        }
    }
    false
}

/// Discover all workspace packages and partition integration tests for `cargo xtask test --fast`.
pub fn discover_fast_plan(
    root: &Path,
    target_filter: Option<&str>,
) -> Result<Vec<FastPackagePlan>, String> {
    let root_raw = std::fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|e| format!("failed to read root Cargo.toml: {e}"))?;
    let root_toml = toml::parse(&root_raw)
        .map_err(|e| format!("failed to parse root Cargo.toml: {e}"))?;

    let members = root_toml["workspace"]["members"]
        .as_array()
        .ok_or_else(|| "root Cargo.toml missing [workspace].members".to_string())?;

    let mut plans = Vec::new();
    for member in members {
        let Some(rel) = member.as_str() else {
            continue;
        };
        let pkg_dir = root.join(rel);
        let manifest_path = pkg_dir.join("Cargo.toml");
        if !manifest_path.is_file() {
            continue;
        }
        let raw = std::fs::read_to_string(&manifest_path)
            .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
        let parsed = toml::parse(&raw)
            .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
        let Some(name) = parsed["package"]["name"].as_str().map(str::to_string) else {
            continue;
        };

        let has_lib =
            pkg_dir.join("src").join("lib.rs").is_file() || parsed["lib"].is_object();
        let has_bin = has_bin_target(&pkg_dir, &parsed);
        let (integration_tests, excluded_tests) = discover_integration_tests(&pkg_dir);

        plans.push(FastPackagePlan {
            name,
            dir: pkg_dir,
            has_lib,
            has_bin,
            integration_tests,
            excluded_tests,
        });
    }

    if let Some(filter) = target_filter {
        plans.retain(|p| p.name == filter);
        if plans.is_empty() {
            return Err(format!("no matching workspace package found for '{filter}'"));
        }
    }

    Ok(plans)
}

fn run_cargo_test_step(root: &Path, args: &[String], label: &str) -> Result<(u64, u64, u64), String> {
    let started = Instant::now();
    let out = Command::new("cargo")
        .arg("test")
        .arg("--manifest-path")
        .arg(root.join("Cargo.toml"))
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|e| format!("{label}: failed to spawn cargo test: {e}"))?;

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let (passed, failed, ignored) = receipt::parse_test_counts(&stdout);
    let elapsed = started.elapsed().as_secs_f64();

    if !out.status.success() {
        return Err(format!(
            "{label} FAILED ({elapsed:.2}s):\n{stdout}\n{stderr}"
        ));
    }

    println!("FAST {label} ... ok ({passed} passed, {ignored} ignored, {elapsed:.2}s)");
    Ok((passed, failed, ignored))
}

/// Execute the fast pure-Rust unit, contract, and security test suite across workspace crates.
pub fn run_fast_suite(root: &Path, target_filter: Option<&str>) -> Result<FastRunSummary, String> {
    let started = Instant::now();
    let plans = discover_fast_plan(root, target_filter)?;
    let excluded_suites: usize = plans.iter().map(|p| p.excluded_tests.len()).sum();

    let mut summary = FastRunSummary {
        packages: plans.len(),
        excluded_suites,
        ..FastRunSummary::default()
    };

    // 1. Run unit tests (--lib --bins) across all selected workspace crates in one Cargo pass.
    if let Some(filter) = target_filter {
        let p = &plans[0];
        if p.has_lib || p.has_bin {
            let mut args = vec!["-p".to_string(), filter.to_string()];
            if p.has_lib {
                args.push("--lib".to_string());
            }
            if p.has_bin {
                args.push("--bins".to_string());
            }
            let (pass, fail, ign) =
                run_cargo_test_step(root, &args, &format!("{filter} unit tests"))?;
            summary.passed += pass;
            summary.failed += fail;
            summary.ignored += ign;
        }
    } else {
        let args = vec![
            "--workspace".to_string(),
            "--lib".to_string(),
            "--bins".to_string(),
        ];
        let (pass, fail, ign) =
            run_cargo_test_step(root, &args, "workspace unit tests (--lib --bins)")?;
        summary.passed += pass;
        summary.failed += fail;
        summary.ignored += ign;
    }

    // 2. Run filtered fast integration/contract/security suites per package.
    for plan in &plans {
        if plan.integration_tests.is_empty() {
            continue;
        }
        let mut args = vec!["-p".to_string(), plan.name.clone()];
        for test_name in &plan.integration_tests {
            args.push("--test".to_string());
            args.push(test_name.clone());
        }
        let label = format!("{} [{}]", plan.name, plan.integration_tests.join(", "));
        let (pass, fail, ign) = run_cargo_test_step(root, &args, &label)?;
        summary.passed += pass;
        summary.failed += fail;
        summary.ignored += ign;
    }

    summary.wall_s = started.elapsed().as_secs_f64();
    Ok(summary)
}

/// Execute the full or stale-only component receipt test loop (`--all` / `--stale`).
pub fn run_component_suite(
    root: &Path,
    only_stale: bool,
    record: bool,
    target_name: Option<&str>,
) -> i32 {
    let tc = receipt::rustc_toolchain();
    let (all, hashes) = match receipt::hash_all_components(root, &tc) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("xtask test discovery error: {e}");
            return 1;
        }
    };

    let selected: Vec<_> = if let Some(name) = target_name {
        all.into_iter().filter(|c| c.name == name).collect()
    } else {
        all
    };
    if selected.is_empty() {
        eprintln!("no matching component found");
        return 1;
    }

    let mut tested = 0usize;
    let mut skipped = 0usize;
    let mut failures = 0usize;

    for c in &selected {
        let h = &hashes[&c.name];
        if only_stale && receipt::check_receipt_stale(c, h).is_none() {
            println!(
                "SKIP {} (fresh receipt, surface={})",
                c.name,
                &h.surface_hash[..12]
            );
            skipped += 1;
            continue;
        }
        print!("TEST {} ... ", c.name);
        match receipt::run_component_tests(root, c) {
            Ok(run) => {
                println!(
                    "ok ({} passed, {:.2}s, {:.1} MiB)",
                    run.passed, run.wall_s, run.peak_mib
                );
                tested += 1;
                if record {
                    if let Err(e) = receipt::write_receipt(c, h, &run) {
                        eprintln!("  receipt write error: {e}");
                        failures += 1;
                    }
                }
            }
            Err(e) => {
                println!("FAILED");
                eprintln!("  {e}");
                failures += 1;
            }
        }
    }

    println!("xtask test summary: tested={tested}, skipped={skipped}, failed={failures}");
    if failures == 0 {
        0
    } else {
        1
    }
}
