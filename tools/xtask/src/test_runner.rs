//! Tiered test mode parsing, dynamic `fast`/`e2e` target discovery, parallel receipt-driven
//! component execution, and contract/full workspace test runners for `cargo xtask test`.

use crate::{check, receipt, toml};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestMode {
    All,
    Stale,
    Fast,
    E2e,
    Full,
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
    pub has_fast_tier: bool,
    pub has_e2e_tier: bool,
    pub integration_tests: Vec<String>,
    pub excluded_tests: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SuiteRunSummary {
    pub packages: usize,
    pub passed: u64,
    pub failed: u64,
    pub ignored: u64,
    pub excluded_suites: usize,
    pub wall_s: f64,
    pub wall_ms: u128,
}

/// Dynamic naming-convention check for legacy/component E2E test binaries when a crate
/// has not yet been consolidated into `tests/fast.rs` + `tests/e2e.rs`.
pub fn is_e2e_test_name(test_name: &str) -> bool {
    test_name == "e2e" || test_name.ends_with("_e2e") || test_name.starts_with("e2e_")
}

/// Parse CLI arguments for `cargo xtask test [--all|--stale|--fast|--e2e|--full] [--record] [<target>]`.
pub fn parse_test_args(args: &[String]) -> Result<TestCommandArgs, String> {
    let mut mode = TestMode::All;
    let mut mode_flags = 0usize;
    let mut record = false;
    let mut target_name: Option<String> = None;

    for arg in args {
        match arg.as_str() {
            "--stale" => {
                mode_flags += 1;
                mode = TestMode::Stale;
            }
            "--all" => {
                mode_flags += 1;
                mode = TestMode::All;
            }
            "--fast" => {
                mode_flags += 1;
                mode = TestMode::Fast;
            }
            "--e2e" => {
                mode_flags += 1;
                mode = TestMode::E2e;
            }
            "--full" => {
                mode_flags += 1;
                mode = TestMode::Full;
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

    if mode_flags > 1 {
        return Err(
            "only one test mode flag (--all, --stale, --fast, --e2e, --full) may be specified"
                .to_string(),
        );
    }
    if record && !matches!(mode, TestMode::All | TestMode::Stale) {
        return Err(
            "--record is only valid with --stale or --all (receipts require full component test runs)"
                .to_string(),
        );
    }

    Ok(TestCommandArgs {
        mode,
        record,
        target_name,
    })
}

/// Discover integration tests in `<pkg>/tests/*.rs` using dynamic tiered detection:
/// - If `tests/fast.rs` exists: select `["fast"]` and exclude all other top-level harnesses (e.g. `e2e`).
/// - Otherwise (components / small crates): select all non-E2E integration harnesses and exclude `e2e` / `*_e2e` / `e2e_*`.
fn discover_tiered_integration_tests(pkg_dir: &Path) -> (bool, bool, Vec<String>, Vec<String>) {
    let tests_dir = pkg_dir.join("tests");
    let Ok(rd) = std::fs::read_dir(&tests_dir) else {
        return (false, false, Vec::new(), Vec::new());
    };
    let mut names: Vec<String> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("rs"))
        .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(str::to_string))
        .collect();
    names.sort();

    let has_fast_tier = names.iter().any(|n| n == "fast");
    let has_e2e_tier = names.iter().any(|n| n == "e2e");

    let mut included = Vec::new();
    let mut excluded = Vec::new();
    if has_fast_tier {
        for name in names {
            if name == "fast" {
                included.push(name);
            } else {
                excluded.push(name);
            }
        }
    } else {
        for name in names {
            if is_e2e_test_name(&name) {
                excluded.push(name);
            } else {
                included.push(name);
            }
        }
    }
    (has_fast_tier, has_e2e_tier, included, excluded)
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

/// Discover all workspace packages and dynamically plan tiered test targets (`fast` vs `e2e`).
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
        let (has_fast_tier, has_e2e_tier, integration_tests, excluded_tests) =
            discover_tiered_integration_tests(&pkg_dir);

        plans.push(FastPackagePlan {
            name,
            dir: pkg_dir,
            has_lib,
            has_bin,
            has_fast_tier,
            has_e2e_tier,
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

/// Discover all workspace packages that expose a consolidated `tests/e2e.rs` harness.
pub fn discover_e2e_packages(
    root: &Path,
    target_filter: Option<&str>,
) -> Result<Vec<String>, String> {
    let plans = discover_fast_plan(root, target_filter)?;
    Ok(plans
        .into_iter()
        .filter(|p| p.has_e2e_tier)
        .map(|p| p.name)
        .collect())
}

fn run_cargo_test_step(
    root: &Path,
    tag: &str,
    args: &[String],
    label: &str,
) -> Result<(u64, u64, u64, f64, u128), String> {
    let started = Instant::now();
    let mut cmd = Command::new("cargo");
    cmd.arg("test")
        .arg("--manifest-path")
        .arg(root.join("Cargo.toml"));
    if root.join("Cargo.lock").is_file() {
        cmd.arg("--locked");
    }
    let out = cmd
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|e| format!("{label}: failed to spawn cargo test: {e}"))?;

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let (passed, failed, ignored) = receipt::parse_test_counts(&stdout);
    let elapsed = started.elapsed();
    let wall_s = elapsed.as_secs_f64();
    let wall_ms = elapsed.as_millis();

    if !out.status.success() {
        return Err(format!(
            "{label} FAILED ({wall_s:.2}s / {wall_ms}ms):\n{stdout}\n{stderr}"
        ));
    }

    println!("{tag} {label} ... ok ({passed} passed, {ignored} ignored, {wall_s:.2}s / {wall_ms}ms)");
    Ok((passed, failed, ignored, wall_s, wall_ms))
}

/// Execute `cargo xtask test --fast`: dynamically runs `--lib`/`--bins`, batched `--test fast`
/// for tiered crates, and non-E2E integration tests for components and small crates.
pub fn run_fast_suite(root: &Path, target_filter: Option<&str>) -> Result<SuiteRunSummary, String> {
    let started = Instant::now();
    let plans = discover_fast_plan(root, target_filter)?;
    let excluded_suites: usize = plans.iter().map(|p| p.excluded_tests.len()).sum();

    let mut summary = SuiteRunSummary {
        packages: plans.len(),
        excluded_suites,
        ..SuiteRunSummary::default()
    };

    // 1. Unit tests (--lib --bins) in one Cargo pass.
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
            let (pass, fail, ign, _, _) =
                run_cargo_test_step(root, "FAST", &args, &format!("{filter} unit tests"))?;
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
        let (pass, fail, ign, _, _) =
            run_cargo_test_step(root, "FAST", &args, "workspace unit tests (--lib --bins)")?;
        summary.passed += pass;
        summary.failed += fail;
        summary.ignored += ign;
    }

    // 2. Batch all crates that have consolidated `tests/fast.rs` into ONE `--test fast` invocation.
    let tiered_fast: Vec<&FastPackagePlan> = plans.iter().filter(|p| p.has_fast_tier).collect();
    if !tiered_fast.is_empty() {
        let mut args = Vec::new();
        let mut names = Vec::new();
        for p in &tiered_fast {
            args.push("-p".to_string());
            args.push(p.name.clone());
            names.push(p.name.as_str());
        }
        args.push("--test".to_string());
        args.push("fast".to_string());
        let label = format!("tiered --test fast [{}]", names.join(", "));
        let (pass, fail, ign, _, _) = run_cargo_test_step(root, "FAST", &args, &label)?;
        summary.passed += pass;
        summary.failed += fail;
        summary.ignored += ign;
    }

    // 3. Batch non-tiered crates whose integration tests have ZERO excluded tests into ONE `--test *` pass
    //    (`--test *` runs integration `tests/*.rs` only, avoiding duplicate `--lib`/`--bins` unit test runs).
    let clean_non_tiered: Vec<&FastPackagePlan> = plans
        .iter()
        .filter(|p| !p.has_fast_tier && !p.integration_tests.is_empty() && p.excluded_tests.is_empty())
        .collect();
    if !clean_non_tiered.is_empty() {
        let mut args = Vec::new();
        let mut names = Vec::new();
        for p in &clean_non_tiered {
            args.push("-p".to_string());
            args.push(p.name.clone());
            names.push(p.name.as_str());
        }
        args.push("--test".to_string());
        args.push("*".to_string());
        let label = format!("component/crate integration [{}]", names.join(", "));
        let (pass, fail, ign, _, _) = run_cargo_test_step(root, "FAST", &args, &label)?;
        summary.passed += pass;
        summary.failed += fail;
        summary.ignored += ign;
    }

    // 4. Remaining mixed crates (without `tests/fast.rs` but with some excluded E2E files):
    //    group by identical included-test sets to minimize Cargo lock acquisitions.
    let mut mixed_groups: BTreeMap<Vec<String>, Vec<&str>> = BTreeMap::new();
    for p in plans
        .iter()
        .filter(|p| !p.has_fast_tier && !p.integration_tests.is_empty() && !p.excluded_tests.is_empty())
    {
        mixed_groups
            .entry(p.integration_tests.clone())
            .or_default()
            .push(p.name.as_str());
    }
    for (test_names, pkg_names) in mixed_groups {
        let mut args = Vec::new();
        for pkg in &pkg_names {
            args.push("-p".to_string());
            args.push((*pkg).to_string());
        }
        for t in &test_names {
            args.push("--test".to_string());
            args.push(t.clone());
        }
        let label = format!("{} [{}]", pkg_names.join(", "), test_names.join(", "));
        let (pass, fail, ign, _, _) = run_cargo_test_step(root, "FAST", &args, &label)?;
        summary.passed += pass;
        summary.failed += fail;
        summary.ignored += ign;
    }

    let elapsed = started.elapsed();
    summary.wall_s = elapsed.as_secs_f64();
    summary.wall_ms = elapsed.as_millis();
    Ok(summary)
}

/// Execute `cargo xtask test --e2e`: runs `--test e2e` for all crates that have `tests/e2e.rs`.
pub fn run_e2e_suite(root: &Path, target_filter: Option<&str>) -> Result<SuiteRunSummary, String> {
    let started = Instant::now();
    let e2e_pkgs = discover_e2e_packages(root, target_filter)?;
    let mut summary = SuiteRunSummary {
        packages: e2e_pkgs.len(),
        ..SuiteRunSummary::default()
    };

    if e2e_pkgs.is_empty() {
        let elapsed = started.elapsed();
        summary.wall_s = elapsed.as_secs_f64();
        summary.wall_ms = elapsed.as_millis();
        println!(
            "E2E no crates with tests/e2e.rs found ({:.2}s / {}ms)",
            summary.wall_s, summary.wall_ms
        );
        return Ok(summary);
    }

    let mut args = Vec::new();
    for pkg in &e2e_pkgs {
        args.push("-p".to_string());
        args.push(pkg.clone());
    }
    args.push("--test".to_string());
    args.push("e2e".to_string());
    let label = format!("tiered --test e2e [{}]", e2e_pkgs.join(", "));
    let (pass, fail, ign, _, _) = run_cargo_test_step(root, "E2E", &args, &label)?;
    summary.passed += pass;
    summary.failed += fail;
    summary.ignored += ign;

    let elapsed = started.elapsed();
    summary.wall_s = elapsed.as_secs_f64();
    summary.wall_ms = elapsed.as_millis();
    Ok(summary)
}

/// Execute `cargo xtask test --full`: full `cargo test --workspace --locked` (or `-p <target>`).
pub fn run_full_suite(root: &Path, target_filter: Option<&str>) -> Result<SuiteRunSummary, String> {
    let started = Instant::now();
    let mut args = Vec::new();
    let label = if let Some(pkg) = target_filter {
        args.push("-p".to_string());
        args.push(pkg.to_string());
        format!("full suite ({pkg})")
    } else {
        args.push("--workspace".to_string());
        "full workspace suite (--workspace --locked)".to_string()
    };

    let (pass, fail, ign, _, _) = run_cargo_test_step(root, "FULL", &args, &label)?;
    let elapsed = started.elapsed();
    Ok(SuiteRunSummary {
        packages: if target_filter.is_some() { 1 } else { 0 },
        passed: pass,
        failed: fail,
        ignored: ign,
        excluded_suites: 0,
        wall_s: elapsed.as_secs_f64(),
        wall_ms: elapsed.as_millis(),
    })
}

/// Execute `cargo xtask test-contract`: all `components/*` tests + `vcue-core --lib`
/// (including `vcue-gui-primitives` contract tests).
pub fn run_contract_suite(root: &Path) -> Result<SuiteRunSummary, String> {
    let started = Instant::now();
    let comps = check::discover_components(root)?;
    let mut summary = SuiteRunSummary {
        packages: comps.len() + 1,
        ..SuiteRunSummary::default()
    };

    if !comps.is_empty() {
        let mut args = Vec::new();
        let mut names = Vec::new();
        for c in &comps {
            args.push("-p".to_string());
            args.push(c.name.clone());
            names.push(c.name.as_str());
        }
        let label = format!("components contract suite [{}]", names.join(", "));
        let (pass, fail, ign, _, _) = run_cargo_test_step(root, "CONTRACT", &args, &label)?;
        summary.passed += pass;
        summary.failed += fail;
        summary.ignored += ign;
    }

    if root.join("src/vcue-core/Cargo.toml").is_file() {
        let args = vec!["-p".to_string(), "vcue-core".to_string(), "--lib".to_string()];
        let (pass, fail, ign, _, _) =
            run_cargo_test_step(root, "CONTRACT", &args, "vcue-core --lib")?;
        summary.passed += pass;
        summary.failed += fail;
        summary.ignored += ign;
    }

    let elapsed = started.elapsed();
    summary.wall_s = elapsed.as_secs_f64();
    summary.wall_ms = elapsed.as_millis();
    Ok(summary)
}

/// Execute the full or stale-only component receipt test loop (`--all` / `--stale`),
/// compiling all selected stale components in a SINGLE Cargo invocation and executing
/// test binaries in parallel with bounded concurrency.
pub fn run_component_suite(
    root: &Path,
    only_stale: bool,
    record: bool,
    target_name: Option<&str>,
) -> i32 {
    let total_started = Instant::now();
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

    let mut to_run: Vec<&check::Component> = Vec::new();
    let mut skipped = 0usize;

    for c in &selected {
        let h = &hashes[&c.name];
        if only_stale && receipt::check_receipt_stale(c, h).is_none() {
            println!(
                "SKIP {} (fresh receipt, surface={})",
                c.name,
                &h.surface_hash[..12]
            );
            skipped += 1;
        } else {
            to_run.push(c);
        }
    }

    let mut tested = 0usize;
    let mut failures = 0usize;

    if !to_run.is_empty() {
        let compile_started = Instant::now();
        let compiled = match receipt::compile_components_tests_batch(root, &to_run) {
            Ok(map) => map,
            Err(e) => {
                eprintln!("xtask test compile FAILED:\n{e}");
                return 1;
            }
        };
        let compile_elapsed = compile_started.elapsed();
        println!(
            "COMPILE {} component(s) in parallel ... ok ({:.2}s / {}ms)",
            to_run.len(),
            compile_elapsed.as_secs_f64(),
            compile_elapsed.as_millis()
        );

        let worker_count = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(to_run.len())
            .clamp(1, 8);
        let next_idx = AtomicUsize::new(0);
        let results: Mutex<Vec<Option<Result<receipt::RunResult, String>>>> =
            Mutex::new((0..to_run.len()).map(|_| None).collect());

        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| loop {
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= to_run.len() {
                        break;
                    }
                    let c = to_run[idx];
                    let exes = compiled.get(&c.name).map(Vec::as_slice).unwrap_or(&[]);
                    let res = receipt::run_compiled_component_tests(root, c, exes);
                    if let Ok(mut guard) = results.lock() {
                        guard[idx] = Some(res);
                    }
                });
            }
        });

        let final_results = results.into_inner().unwrap_or_default();
        for (c, res_opt) in to_run.iter().zip(final_results) {
            let h = &hashes[&c.name];
            match res_opt.unwrap_or_else(|| Err("worker did not report result".to_string())) {
                Ok(run) => {
                    let wall_ms = (run.wall_s * 1000.0).round() as u128;
                    println!(
                        "TEST {} ... ok ({} passed, {:.2}s / {}ms, {:.1} MiB)",
                        c.name, run.passed, run.wall_s, wall_ms, run.peak_mib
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
                    println!("TEST {} ... FAILED", c.name);
                    eprintln!("  {e}");
                    failures += 1;
                }
            }
        }
    }

    let total_elapsed = total_started.elapsed();
    println!(
        "xtask test summary: tested={tested}, skipped={skipped}, failed={failures}, elapsed={:.2}s ({}ms)",
        total_elapsed.as_secs_f64(),
        total_elapsed.as_millis()
    );
    if failures == 0 {
        0
    } else {
        1
    }
}
