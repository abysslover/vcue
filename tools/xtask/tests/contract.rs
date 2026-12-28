use std::path::{Path, PathBuf};
use vcue_xtask::{budget, check, receipt, surface, test_runner};

fn make_temp_ws(tag: &str) -> PathBuf {
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join(format!("vcue_xtask_test_{}_{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp workspace");
    dir
}

fn write_file(path: &Path, content: &str) {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).expect("mkdir");
    }
    std::fs::write(path, content).expect("write file");
}

fn seed_two_component_workspace(root: &Path) {
    write_file(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"components/alpha\", \"components/beta\"]\n[workspace.package]\nversion = \"0.0.1\"\nedition = \"2021\"\n",
    );
    write_file(
        &root.join("components/alpha/Cargo.toml"),
        "[package]\nname = \"vcue-alpha\"\nversion.workspace = true\nedition = \"2021\"\n[package.metadata.vcue]\npurpose = \"Layer 0 alpha\"\nspec = \"SPEC.md\"\nlayer = 0\ndepends = []\nbudget = { mib = 100, seconds = 15 }\n",
    );
    write_file(&root.join("components/alpha/SPEC.md"), "# Alpha\n");
    write_file(
        &root.join("components/alpha/src/lib.rs"),
        "pub fn compute(x: i32) -> i32 {\n    let local = x + 1;\n    local * 2\n}\n",
    );

    write_file(
        &root.join("components/beta/Cargo.toml"),
        "[package]\nname = \"vcue-beta\"\nversion.workspace = true\nedition = \"2021\"\n[dependencies]\nvcue-alpha = { path = \"../alpha\" }\n[package.metadata.vcue]\npurpose = \"Layer 1 beta\"\nspec = \"SPEC.md\"\nlayer = 1\ndepends = [\"vcue-alpha\"]\nbudget = { mib = 100, seconds = 15 }\n",
    );
    write_file(&root.join("components/beta/SPEC.md"), "# Beta\n");
    write_file(
        &root.join("components/beta/src/lib.rs"),
        "pub fn wrap(x: i32) -> i32 {\n    vcue_alpha::compute(x)\n}\n",
    );
}

#[test]
fn contract_check_enforces_100_percent_rust_layers_and_hygiene() {
    let ws = make_temp_ws("check");
    seed_two_component_workspace(&ws);

    // Clean workspace passes
    assert!(check::run_check(&ws).is_empty());

    // 1. Forbidden non-Rust file (.py) rejected
    let py_file = ws.join("helper.py");
    write_file(&py_file, "print('nope')\n");
    let probs = check::run_check(&ws);
    assert!(probs.iter().any(|p| p.contains("100% Rust repo guard")));
    let _ = std::fs::remove_file(&py_file);

    // 2. Middle dot U+00B7 rejected
    write_file(
        &ws.join("components/alpha/SPEC.md"),
        "# Alpha\nForbidden \u{00B7} dot\n",
    );
    let probs = check::run_check(&ws);
    assert!(probs.iter().any(|p| p.contains("U+00B7")));
    write_file(&ws.join("components/alpha/SPEC.md"), "# Alpha\n");

    // 3. > 800 lines .rs file rejected
    let big = (0..805).map(|i| format!("// line {i}\n")).collect::<String>();
    let big_path = ws.join("components/alpha/src/extra.rs");
    write_file(&big_path, &big);
    let probs = check::run_check(&ws);
    assert!(probs.iter().any(|p| p.contains("exceeds max 800 lines")));
    let _ = std::fs::remove_file(&big_path);

    // 4. Layer 0 depending on Layer 1 rejected
    write_file(
        &ws.join("components/alpha/Cargo.toml"),
        "[package]\nname = \"vcue-alpha\"\nversion.workspace = true\nedition = \"2021\"\n[dependencies]\nvcue-beta = { path = \"../beta\" }\n[package.metadata.vcue]\npurpose = \"Layer 0 alpha\"\nspec = \"SPEC.md\"\nlayer = 0\ndepends = [\"vcue-beta\"]\nbudget = { mib = 100, seconds = 15 }\n",
    );
    let probs = check::run_check(&ws);
    assert!(probs.iter().any(|p| p.contains("layer 0") && p.contains("layer 1")));

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn contract_surface_hash_skips_dependent_when_only_internals_change() {
    let ws = make_temp_ws("surface");
    seed_two_component_workspace(&ws);

    let (comps, h1) = receipt::hash_all_components(&ws, "rustc-test").expect("hash1");
    let beta = comps.iter().find(|c| c.name == "vcue-beta").unwrap();
    receipt::write_receipt(
        beta,
        &h1["vcue-beta"],
        &receipt::RunResult {
            passed: 1,
            failed: 0,
            ignored: 0,
            wall_s: 0.05,
            peak_mib: 5.0,
        },
    )
    .expect("write beta receipt");

    // Edit ONLY internal body of `vcue-alpha::compute` (pub surface unchanged!)
    write_file(
        &ws.join("components/alpha/src/lib.rs"),
        "fn helper(v: i32) -> i32 { v + 1 }\npub fn compute(x: i32) -> i32 {\n    helper(x) * 2\n}\n",
    );
    let (_, h2) = receipt::hash_all_components(&ws, "rustc-test").expect("hash2");
    assert_ne!(h1["vcue-alpha"].content_hash, h2["vcue-alpha"].content_hash);
    assert_eq!(h1["vcue-alpha"].surface_hash, h2["vcue-alpha"].surface_hash);
    // Dependent beta's content_hash stays IDENTICAL and its receipt remains FRESH!
    assert_eq!(h1["vcue-beta"].content_hash, h2["vcue-beta"].content_hash);
    assert!(receipt::check_receipt_stale(beta, &h2["vcue-beta"]).is_none());

    // Now change `pub fn compute` signature -> surface_hash changes -> beta becomes STALE!
    write_file(
        &ws.join("components/alpha/src/lib.rs"),
        "pub fn compute(x: i64) -> i64 {\n    (x + 1) * 2\n}\n",
    );
    let (_, h3) = receipt::hash_all_components(&ws, "rustc-test").expect("hash3");
    assert_ne!(h1["vcue-alpha"].surface_hash, h3["vcue-alpha"].surface_hash);
    assert_ne!(h1["vcue-beta"].content_hash, h3["vcue-beta"].content_hash);
    assert!(receipt::check_receipt_stale(beta, &h3["vcue-beta"]).is_some());

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn contract_surface_extractor_ignores_cfg_test_and_comments() {
    let a = "pub struct S { pub x: i32 }\npub fn f(a: i32) -> i32 { a + 1 }\n";
    let b = "// comment\npub struct S { pub x: i32 }\npub fn f(a: i32) -> i32 { a * 999 }\n#[cfg(test)]\nmod tests { #[test] fn t() {} }\n";
    assert_eq!(surface::pub_surface_digest(a), surface::pub_surface_digest(b));
}

#[test]
fn contract_budget_measures_small_binary_under_100_mib() {
    let exe = std::env::current_exe().expect("current test exe");
    let rep = budget::measure_binary_budget(&exe, &["--list"], 100.0).expect("measure budget");
    assert!(rep.binary_bytes > 0);
    assert!(rep.peak_rss_mib <= 100.0);
    assert!(rep.passed);
}

#[test]
fn contract_test_runner_parses_fast_stale_all_and_selects_fast_suites() {
    let sv = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();

    // 1. CLI parsing: default (--all), --stale --record, --fast, and mutual-exclusion guards
    let def = test_runner::parse_test_args(&sv(&[])).expect("default");
    assert_eq!(def.mode, test_runner::TestMode::All);
    assert!(!def.record);
    assert!(def.target_name.is_none());

    let stale = test_runner::parse_test_args(&sv(&["--stale", "--record", "vcue-job"]))
        .expect("stale record");
    assert_eq!(stale.mode, test_runner::TestMode::Stale);
    assert!(stale.record);
    assert_eq!(stale.target_name.as_deref(), Some("vcue-job"));

    let fast = test_runner::parse_test_args(&sv(&["--fast"])).expect("fast");
    assert_eq!(fast.mode, test_runner::TestMode::Fast);
    assert!(!fast.record);
    assert!(fast.target_name.is_none());

    let fast_pkg = test_runner::parse_test_args(&sv(&["--fast", "vcue-model"])).expect("fast pkg");
    assert_eq!(fast_pkg.mode, test_runner::TestMode::Fast);
    assert_eq!(fast_pkg.target_name.as_deref(), Some("vcue-model"));

    assert!(test_runner::parse_test_args(&sv(&["--fast", "--record"])).is_err());
    assert!(test_runner::parse_test_args(&sv(&["--fast", "--stale"])).is_err());
    assert!(test_runner::parse_test_args(&sv(&["--fast", "--all"])).is_err());
    assert!(test_runner::parse_test_args(&sv(&["--unknown"])).is_err());

    // 2. Fast suite selection excludes slow ffmpeg/Blender/GUI-audit suites & keeps pure-Rust tests
    let ws = make_temp_ws("fast_select");
    seed_two_component_workspace(&ws);
    write_file(&ws.join("components/alpha/tests/contract.rs"), "");
    write_file(&ws.join("components/alpha/tests/audit_r3.rs"), "");
    write_file(&ws.join("components/alpha/tests/synth_media_e2e.rs"), "");
    write_file(&ws.join("components/alpha/tests/blender_cli_e2e.rs"), "");
    write_file(&ws.join("components/beta/tests/tiers_and_models.rs"), "");
    write_file(&ws.join("components/beta/tests/web_api_e2e.rs"), "");
    write_file(&ws.join("components/beta/tests/v4_full_pipeline_e2e.rs"), "");
    write_file(&ws.join("components/beta/tests/common/mod.rs"), "");

    let plans = test_runner::discover_fast_plan(&ws, None).expect("discover fast plan");
    assert_eq!(plans.len(), 2);

    let alpha = plans.iter().find(|p| p.name == "vcue-alpha").unwrap();
    assert!(alpha.has_lib);
    assert!(!alpha.has_bin);
    assert_eq!(alpha.integration_tests, vec!["contract"]);
    assert_eq!(
        alpha.excluded_tests,
        vec!["audit_r3", "blender_cli_e2e", "synth_media_e2e"]
    );

    let beta = plans.iter().find(|p| p.name == "vcue-beta").unwrap();
    assert_eq!(beta.integration_tests, vec!["tiers_and_models"]);
    assert_eq!(
        beta.excluded_tests,
        vec!["v4_full_pipeline_e2e", "web_api_e2e"]
    );

    let filtered = test_runner::discover_fast_plan(&ws, Some("vcue-beta")).expect("filtered");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].name, "vcue-beta");
    assert!(test_runner::discover_fast_plan(&ws, Some("no-such-pkg")).is_err());

    // Verify all required slow suites are excluded
    for slow in [
        "audit_r3",
        "audit_r4",
        "audit_r5",
        "audit_r6",
        "genesis9_ux_e2e",
        "synth_media_e2e",
        "proxy_and_span_e2e",
        "animatic_2d_e2e",
        "blender_cli_e2e",
        "web_api_e2e",
        "v4_full_pipeline_e2e",
    ] {
        assert!(
            test_runner::is_fast_excluded_test(slow),
            "expected '{slow}' to be excluded in --fast"
        );
    }

    let _ = std::fs::remove_dir_all(&ws);
}
