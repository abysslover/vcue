use std::path::{Path, PathBuf};
use vcue_xtask::{budget, build, check, receipt, report, surface, test_runner};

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
        "[package]\nname = \"vcue-beta\"\nversion = \"0.0.2\"\nedition = \"2021\"\n[dependencies]\nvcue-alpha = { path = \"../alpha\" }\n[package.metadata.vcue]\npurpose = \"Layer 1 beta\"\nspec = \"SPEC.md\"\nlayer = 1\ndepends = [\"vcue-alpha\"]\nbudget = { mib = 100, seconds = 15 }\n",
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
fn contract_test_runner_parses_all_modes_and_detects_tiered_fast_e2e() {
    let sv = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();

    // 1. CLI parsing: default (--all), --stale --record, --fast, --e2e, --full, mutual-exclusion guards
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

    let e2e = test_runner::parse_test_args(&sv(&["--e2e", "vcue-core"])).expect("e2e");
    assert_eq!(e2e.mode, test_runner::TestMode::E2e);
    assert_eq!(e2e.target_name.as_deref(), Some("vcue-core"));

    let full = test_runner::parse_test_args(&sv(&["--full"])).expect("full");
    assert_eq!(full.mode, test_runner::TestMode::Full);

    assert!(test_runner::parse_test_args(&sv(&["--fast", "--record"])).is_err());
    assert!(test_runner::parse_test_args(&sv(&["--e2e", "--record"])).is_err());
    assert!(test_runner::parse_test_args(&sv(&["--full", "--record"])).is_err());
    assert!(test_runner::parse_test_args(&sv(&["--fast", "--stale"])).is_err());
    assert!(test_runner::parse_test_args(&sv(&["--fast", "--e2e"])).is_err());
    assert!(test_runner::parse_test_args(&sv(&["--unknown"])).is_err());

    // 2. Dynamic tiered detection:
    //    - Crate WITH `tests/fast.rs` + `tests/e2e.rs` selects ONLY `fast` for --fast and `e2e` for --e2e.
    //    - Component crate WITHOUT `tests/fast.rs` selects non-E2E tests and excludes `*_e2e` / `e2e_*`.
    let ws = make_temp_ws("tiered_select");
    write_file(
        &ws.join("Cargo.toml"),
        "[workspace]\nmembers = [\"components/alpha\", \"src/vcue-core\"]\n[workspace.package]\nversion = \"0.0.57\"\nedition = \"2021\"\n",
    );
    write_file(
        &ws.join("components/alpha/Cargo.toml"),
        "[package]\nname = \"vcue-alpha\"\nversion = \"0.0.1\"\nedition = \"2021\"\n",
    );
    write_file(&ws.join("components/alpha/src/lib.rs"), "");
    write_file(&ws.join("components/alpha/tests/contract.rs"), "");
    write_file(&ws.join("components/alpha/tests/e2e_ffmpeg.rs"), "");
    write_file(&ws.join("components/alpha/tests/synth_media_e2e.rs"), "");
    write_file(&ws.join("components/alpha/tests/common/mod.rs"), "");

    write_file(
        &ws.join("src/vcue-core/Cargo.toml"),
        "[package]\nname = \"vcue-core\"\nversion.workspace = true\nedition = \"2021\"\n",
    );
    write_file(&ws.join("src/vcue-core/src/lib.rs"), "");
    write_file(&ws.join("src/vcue-core/tests/fast.rs"), "");
    write_file(&ws.join("src/vcue-core/tests/e2e.rs"), "");

    let plans = test_runner::discover_fast_plan(&ws, None).expect("discover fast plan");
    assert_eq!(plans.len(), 2);

    let alpha = plans.iter().find(|p| p.name == "vcue-alpha").unwrap();
    assert!(!alpha.has_fast_tier);
    assert!(!alpha.has_e2e_tier);
    assert_eq!(alpha.integration_tests, vec!["contract"]);
    assert_eq!(alpha.excluded_tests, vec!["e2e_ffmpeg", "synth_media_e2e"]);

    let core = plans.iter().find(|p| p.name == "vcue-core").unwrap();
    assert!(core.has_fast_tier);
    assert!(core.has_e2e_tier);
    assert_eq!(core.integration_tests, vec!["fast"]);
    assert_eq!(core.excluded_tests, vec!["e2e"]);

    let e2e_pkgs = test_runner::discover_e2e_packages(&ws, None).expect("discover e2e");
    assert_eq!(e2e_pkgs, vec!["vcue-core"]);

    assert!(test_runner::discover_fast_plan(&ws, Some("no-such-pkg")).is_err());

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn contract_report_dashboard_tracks_versions_receipts_tests_tiers_and_warnings() {
    let ws = make_temp_ws("report");
    write_file(
        &ws.join("Cargo.toml"),
        "[workspace]\nmembers = [\"components/alpha\", \"src/vcue-app\", \"tools/xtask\"]\n[workspace.package]\nversion = \"0.0.57\"\nedition = \"2021\"\n",
    );
    // Component with independent version, 1 inline test, 2 external tests, FRESH receipt
    write_file(
        &ws.join("components/alpha/Cargo.toml"),
        "[package]\nname = \"vcue-alpha\"\nversion = \"0.0.3\"\nedition = \"2021\"\n[package.metadata.vcue]\npurpose = \"alpha\"\nspec = \"SPEC.md\"\nlayer = 0\ndepends = []\nbudget = { mib = 100, seconds = 15 }\n",
    );
    write_file(&ws.join("components/alpha/SPEC.md"), "# Alpha\n");
    write_file(
        &ws.join("components/alpha/src/lib.rs"),
        "pub fn ok() -> bool { true }\n// #[test] comment ignored\nconst S: &str = \"#[test]\";\n#[cfg(test)]\nmod t {\n    #[test]\n    fn inline_one() {}\n}\n",
    );
    write_file(
        &ws.join("components/alpha/tests/contract.rs"),
        "#[test]\nfn ext_one() {}\n#[tokio::test]\nasync fn ext_two() {}\n",
    );

    // Product with workspace version, fast+e2e tiers + nested sub-modules under tests/fast/ & tests/e2e/
    // plus 9 extra top-level binaries (total 11 top-level BINS > 10 threshold, NOT counting nested files!)
    write_file(
        &ws.join("src/vcue-app/Cargo.toml"),
        "[package]\nname = \"vcue-app\"\nversion.workspace = true\nedition = \"2021\"\n",
    );
    write_file(&ws.join("src/vcue-app/src/main.rs"), "fn main() {}\n");
    write_file(&ws.join("src/vcue-app/tests/fast.rs"), "mod fast;\n");
    write_file(
        &ws.join("src/vcue-app/tests/fast/sub_a.rs"),
        "fn helper<'a>(s: &'a str) -> Option<&'a str> { let _ = (b'\"', '\\'', '\\u{0022}'); s.split('\"').next() }\n#[test]\nfn fast_after_char_quote() { let _ = helper(\"a\"); }\n",
    );
    write_file(&ws.join("src/vcue-app/tests/e2e.rs"), "mod e2e;\n");
    write_file(
        &ws.join("src/vcue-app/tests/e2e/sub_b.rs"),
        "#[test]\nfn e2e_nested_one() {}\n#[test]\nfn e2e_nested_two() {}\n",
    );
    for i in 0..9 {
        write_file(
            &ws.join(format!("src/vcue-app/tests/extra_{i}.rs")),
            "#[test]\nfn t() {}\n",
        );
    }

    // Tool with workspace version
    write_file(
        &ws.join("tools/xtask/Cargo.toml"),
        "[package]\nname = \"vcue-xtask\"\nversion.workspace = true\nedition = \"2021\"\n",
    );
    write_file(&ws.join("tools/xtask/src/main.rs"), "fn main() {}\n");

    // Seal FRESH receipt for components/alpha using the live rustc toolchain
    let tc = receipt::rustc_toolchain();
    let (comps, hashes) = receipt::hash_all_components(&ws, &tc).expect("hash");
    let alpha_comp = comps.iter().find(|c| c.name == "vcue-alpha").unwrap();
    receipt::write_receipt(
        alpha_comp,
        &hashes["vcue-alpha"],
        &receipt::RunResult {
            passed: 3,
            failed: 0,
            ignored: 0,
            wall_s: 0.1,
            peak_mib: 4.0,
        },
    )
    .expect("write receipt");

    let rep = report::build_workspace_report(&ws).expect("build report");
    assert_eq!(rep.workspace_version, "0.0.57");
    assert_eq!(rep.members.len(), 3);

    let m_alpha = rep.members.iter().find(|m| m.name == "vcue-alpha").unwrap();
    assert_eq!(m_alpha.category, report::MemberCategory::Component);
    assert_eq!(m_alpha.version, "0.0.3");
    assert_eq!(m_alpha.inheritance, report::VersionInheritance::Independent);
    assert_eq!(m_alpha.receipt_status, report::ReceiptStatus::Fresh);
    assert_eq!(m_alpha.inline_test_count, 1);
    assert_eq!(m_alpha.external_test_count, 2);
    assert_eq!(m_alpha.integration_binary_count, 1);

    let m_app = rep.members.iter().find(|m| m.name == "vcue-app").unwrap();
    assert_eq!(m_app.category, report::MemberCategory::Product);
    assert_eq!(m_app.version, "0.0.57");
    assert_eq!(m_app.inheritance, report::VersionInheritance::Workspace);
    assert_eq!(m_app.receipt_status, report::ReceiptStatus::None);
    assert!(m_app.has_fast_tier);
    assert!(m_app.has_e2e_tier);
    // 1 in tests/fast/sub_a.rs (after split('"')), 2 in tests/e2e/sub_b.rs, 9 in extra_0..8.rs
    assert_eq!(m_app.external_test_count, 12);
    // Top-level tests/*.rs ONLY (fast.rs, e2e.rs, extra_0..8.rs) — nested sub_a.rs/sub_b.rs excluded
    assert_eq!(m_app.integration_binary_count, 11);

    // Direct regression check for char/byte-char quote literals & lifetimes
    let tricky = "fn f<'a>(x: &'static str, y: &'a str) -> bool {\n    let _ = (x.split('\"').next(), b'\"', '\\'', y.find('\"'));\n    true\n}\n#[test]\nfn t1() {}\n#[test]\nfn t2() {}\n";
    assert_eq!(report::count_test_attributes(tricky), 2);

    let m_tool = rep.members.iter().find(|m| m.name == "vcue-xtask").unwrap();
    assert_eq!(m_tool.category, report::MemberCategory::Tool);
    assert_eq!(m_tool.inheritance, report::VersionInheritance::Workspace);

    assert_eq!(rep.totals.receipt_fresh, 1);
    assert_eq!(rep.totals.crates_with_fast_tier, 1);
    assert_eq!(rep.totals.crates_with_e2e_tier, 1);
    assert!(
        rep.warnings
            .iter()
            .any(|w| w.contains("vcue-app") && w.contains("11 integration test binaries")),
        "expected >10 integration binaries warning, got: {:?}",
        rep.warnings
    );

    let json_val = rep.to_json();
    assert_eq!(json_val["schema"].as_str(), Some("vcue.report/v1"));
    assert_eq!(json_val["members"].as_array().map(Vec::len), Some(3));
    let table = rep.format_table();
    assert!(table.contains("vcue-alpha"));
    assert!(table.contains("fast+e2e"));
    assert!(!table.contains('\u{00B7}'));

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn contract_build_and_deploy_check_helpers() {
    let sv = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();

    // 1. build-fast arg parsing
    let a = build::parse_build_fast_args(&sv(&[])).expect("empty");
    assert!(!a.install);
    assert!(!a.strict_budget);

    let b = build::parse_build_fast_args(&sv(&["--install", "--strict-budget"])).expect("install");
    assert!(b.install);
    assert!(b.install_path.is_none());
    assert!(b.strict_budget);

    let c = build::parse_build_fast_args(&sv(&["--install", "custom_bin"])).expect("custom");
    assert!(c.install);
    assert_eq!(c.install_path, Some(PathBuf::from("custom_bin")));
    assert!(build::parse_build_fast_args(&sv(&["--bad"])).is_err());

    // 2. Atomic binary install replaces destination cleanly
    let ws = make_temp_ws("build_helpers");
    let src = ws.join("src_bin");
    let dest = ws.join("bin/vcue");
    write_file(&src, "new-binary-bytes");
    write_file(&dest, "old-binary-bytes");
    build::atomic_install_binary(&src, &dest).expect("atomic install");
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new-binary-bytes");

    // 3. scan_local_paths detects forbidden local paths in Cargo.toml / build.rs
    write_file(
        &ws.join("Cargo.toml"),
        "[package]\nname = \"clean\"\nversion = \"0.0.1\"\n",
    );
    assert!(build::scan_local_paths(&ws).is_empty());

    let bad_path = format!("path = \"{}foo/bar\"\n", concat!("/", "data/"));
    write_file(&ws.join("build.rs"), &bad_path);
    let violations = build::scan_local_paths(&ws);
    assert_eq!(violations.len(), 1);
    assert!(violations[0].contains("build.rs:1"));

    // 4. rust-toolchain.toml check
    assert!(!build::check_rust_toolchain(&ws).passed);
    write_file(
        &ws.join("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"1.85.0\"\ncomponents = [\"clippy\", \"rustfmt\"]\n",
    );
    assert!(build::check_rust_toolchain(&ws).passed);

    // 5. binary --version check (use rustc as a known binary with --version)
    if let Ok(out) = std::process::Command::new("which").arg("rustc").output() {
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !p.is_empty() {
            let item = build::check_binary_version(Path::new(&p), Some("rustc"));
            assert!(item.passed, "expected rustc --version pass: {}", item.detail);
        }
    }

    let _ = std::fs::remove_dir_all(&ws);
}
