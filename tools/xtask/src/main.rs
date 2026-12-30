use std::path::{Path, PathBuf};
use vcue_xtask::{budget, build, check, receipt, report, test_runner};

fn workspace_root() -> PathBuf {
    // When run via `cargo xtask`, CARGO_MANIFEST_DIR is `<root>/tools/xtask`
    if let Ok(dir) = std::env::var("CARGO_MANIFEST_DIR") {
        let p = PathBuf::from(dir);
        if let Some(root) = p.parent().and_then(Path::parent) {
            if root.join("Cargo.toml").is_file() {
                return root.to_path_buf();
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn print_usage() {
    eprintln!("vcue-xtask (100% pure Rust Lico-aligned workspace governance)");
    eprintln!("Usage:");
    eprintln!("  cargo xtask check");
    eprintln!("  cargo xtask report [--json]");
    eprintln!("  cargo xtask hash <component>");
    eprintln!("  cargo xtask test [--stale|--all|--fast|--e2e|--full] [--record] [<target>]");
    eprintln!("  cargo xtask test-contract");
    eprintln!("  cargo xtask build-fast [--install [<path>]] [--strict-budget]");
    eprintln!("  cargo xtask build-release");
    eprintln!("  cargo xtask package [--out <dir>] [--skip-build]");
    eprintln!("  cargo xtask deploy-check [--bin <path>] [--allow-dirty]");
    eprintln!("  cargo xtask budget [--bin <path>] [--max-mib <N>] [--probe-arg <arg>]");
}

fn cmd_check(root: &Path) -> i32 {
    let problems = check::run_check(root);
    if problems.is_empty() {
        let comps = check::discover_components(root).unwrap_or_default();
        println!(
            "xtask check: OK ({} components verified, 100% Rust, <=800 lines, 0 U+00B7)",
            comps.len()
        );
        0
    } else {
        eprintln!("xtask check: FAILED ({} issue(s)):", problems.len());
        for p in &problems {
            eprintln!("  - {p}");
        }
        1
    }
}

fn cmd_report(root: &Path, args: &[String]) -> i32 {
    let mut as_json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => as_json = true,
            other => {
                eprintln!("unknown report flag: {other}");
                return 2;
            }
        }
    }
    match report::build_workspace_report(root) {
        Ok(rep) => {
            if as_json {
                println!("{}", serde_json::to_string_pretty(&rep.to_json()).unwrap());
            } else {
                print!("{}", rep.format_table());
            }
            0
        }
        Err(e) => {
            eprintln!("xtask report error: {e}");
            1
        }
    }
}

fn cmd_hash(root: &Path, args: &[String]) -> i32 {
    let Some(name) = args.first() else {
        eprintln!("usage: cargo xtask hash <component>");
        return 2;
    };
    let tc = receipt::rustc_toolchain();
    match receipt::hash_component(root, name, &tc) {
        Ok(h) => {
            let out = serde_json::json!({
                "component": h.name,
                "content_hash": h.content_hash,
                "surface_hash": h.surface_hash,
                "files": h.files.len(),
                "dependencies": h.deps,
                "toolchain": h.toolchain,
            });
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
            0
        }
        Err(e) => {
            eprintln!("xtask hash error: {e}");
            1
        }
    }
}

fn cmd_test(root: &Path, args: &[String]) -> i32 {
    let parsed = match test_runner::parse_test_args(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("xtask test argument error: {e}");
            return 2;
        }
    };

    match parsed.mode {
        test_runner::TestMode::Fast => {
            match test_runner::run_fast_suite(root, parsed.target_name.as_deref()) {
                Ok(sum) => {
                    println!(
                        "xtask test --fast summary: packages={}, passed={}, ignored={}, excluded_suites={}, elapsed={:.2}s ({}ms)",
                        sum.packages, sum.passed, sum.ignored, sum.excluded_suites, sum.wall_s, sum.wall_ms
                    );
                    0
                }
                Err(e) => {
                    eprintln!("xtask test --fast FAILED:\n{e}");
                    1
                }
            }
        }
        test_runner::TestMode::E2e => {
            match test_runner::run_e2e_suite(root, parsed.target_name.as_deref()) {
                Ok(sum) => {
                    println!(
                        "xtask test --e2e summary: packages={}, passed={}, ignored={}, elapsed={:.2}s ({}ms)",
                        sum.packages, sum.passed, sum.ignored, sum.wall_s, sum.wall_ms
                    );
                    0
                }
                Err(e) => {
                    eprintln!("xtask test --e2e FAILED:\n{e}");
                    1
                }
            }
        }
        test_runner::TestMode::Full => {
            match test_runner::run_full_suite(root, parsed.target_name.as_deref()) {
                Ok(sum) => {
                    println!(
                        "xtask test --full summary: passed={}, ignored={}, elapsed={:.2}s ({}ms)",
                        sum.passed, sum.ignored, sum.wall_s, sum.wall_ms
                    );
                    0
                }
                Err(e) => {
                    eprintln!("xtask test --full FAILED:\n{e}");
                    1
                }
            }
        }
        test_runner::TestMode::Stale => test_runner::run_component_suite(
            root,
            true,
            parsed.record,
            parsed.target_name.as_deref(),
        ),
        test_runner::TestMode::All => test_runner::run_component_suite(
            root,
            false,
            parsed.record,
            parsed.target_name.as_deref(),
        ),
    }
}

fn cmd_test_contract(root: &Path) -> i32 {
    match test_runner::run_contract_suite(root) {
        Ok(sum) => {
            println!(
                "xtask test-contract summary: packages={}, passed={}, ignored={}, elapsed={:.2}s ({}ms)",
                sum.packages, sum.passed, sum.ignored, sum.wall_s, sum.wall_ms
            );
            0
        }
        Err(e) => {
            eprintln!("xtask test-contract FAILED:\n{e}");
            1
        }
    }
}

fn cmd_build_fast(root: &Path, args: &[String]) -> i32 {
    let parsed = match build::parse_build_fast_args(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("xtask build-fast argument error: {e}");
            return 2;
        }
    };
    match build::run_build_fast(root, &parsed) {
        Ok(out) => {
            let budget_status = match (out.budget_s, out.budget_passed) {
                (Some(b), Some(true)) => format!("PASS <= {b:.1}s budget"),
                (Some(b), Some(false)) => format!("FAIL > {b:.1}s budget"),
                _ => "n/a".to_string(),
            };
            println!(
                "xtask build-fast: profile={}, elapsed={:.2}s ({}ms) [{}], size={:.2} MiB ({} B), bin={}",
                out.profile,
                out.wall_s,
                out.wall_ms,
                budget_status,
                build::format_mib(out.binary_bytes),
                out.binary_bytes,
                out.binary_path.display()
            );
            if let Some(dest) = &out.installed_to {
                println!(
                    "xtask build-fast: INSTALLED {} -> {} (atomic)",
                    out.binary_path.display(),
                    dest.display()
                );
            }
            if parsed.strict_budget && out.budget_passed == Some(false) {
                eprintln!(
                    "xtask build-fast: FAILED strict budget ({:.2}s > {:.1}s)",
                    out.wall_s,
                    build::FAST_BUILD_BUDGET_S
                );
                1
            } else {
                0
            }
        }
        Err(e) => {
            eprintln!("xtask build-fast error: {e}");
            1
        }
    }
}

fn cmd_build_release(root: &Path) -> i32 {
    match build::run_build_release(root) {
        Ok(out) => {
            println!(
                "xtask build-release: profile={}, elapsed={:.2}s ({}ms), size={:.2} MiB ({} B), bin={}",
                out.profile,
                out.wall_s,
                out.wall_ms,
                build::format_mib(out.binary_bytes),
                out.binary_bytes,
                out.binary_path.display()
            );
            0
        }
        Err(e) => {
            eprintln!("xtask build-release error: {e}");
            1
        }
    }
}

fn cmd_package(root: &Path, args: &[String]) -> i32 {
    let mut out_dir: Option<PathBuf> = None;
    let mut skip_build = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--out" if i + 1 < args.len() => {
                out_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--skip-build" => {
                skip_build = true;
                i += 1;
            }
            other => {
                eprintln!("unknown package flag: {other}");
                return 2;
            }
        }
    }
    match build::run_package(root, out_dir.as_deref(), skip_build) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("xtask package error: {e}");
            1
        }
    }
}

fn cmd_deploy_check(root: &Path, args: &[String]) -> i32 {
    let mut bin_path: Option<PathBuf> = None;
    let mut allow_dirty = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--bin" if i + 1 < args.len() => {
                bin_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--allow-dirty" => {
                allow_dirty = true;
                i += 1;
            }
            other => {
                eprintln!("unknown deploy-check flag: {other}");
                return 2;
            }
        }
    }
    let rep = build::run_deploy_check(root, bin_path.as_deref(), allow_dirty);
    for item in &rep.items {
        let tag = if item.passed { "PASS" } else { "FAIL" };
        println!("  [{tag}] {:<20} {}", item.name, item.detail);
    }
    println!(
        "xtask deploy-check: {} (elapsed={:.2}s / {}ms)",
        if rep.passed { "OK" } else { "FAILED" },
        rep.wall_s,
        rep.wall_ms
    );
    if rep.passed {
        0
    } else {
        1
    }
}

fn cmd_budget(root: &Path, args: &[String]) -> i32 {
    let mut bin_path = budget::locate_release_vcue_bin(root);
    let mut max_mib = budget::DEFAULT_MAX_RSS_MIB;
    let mut probe_args: Vec<&str> = vec!["--version"];
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--bin" if i + 1 < args.len() => {
                bin_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--max-mib" if i + 1 < args.len() => {
                if let Ok(v) = args[i + 1].parse::<f64>() {
                    max_mib = v;
                }
                i += 2;
            }
            "--probe-arg" if i + 1 < args.len() => {
                probe_args = vec![args[i + 1].as_str()];
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }

    match budget::measure_binary_budget(&bin_path, &probe_args, max_mib) {
        Ok(rep) => {
            println!("{}", serde_json::to_string_pretty(&rep.to_json()).unwrap());
            if rep.passed {
                0
            } else {
                eprintln!(
                    "budget FAILED: peak RSS {:.2} MiB > {:.2} MiB ceiling",
                    rep.peak_rss_mib, rep.max_rss_mib
                );
                1
            }
        }
        Err(e) => {
            eprintln!("xtask budget error: {e}");
            1
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print_usage();
        std::process::exit(2);
    };
    let root = workspace_root();
    let code = match cmd {
        "check" => cmd_check(&root),
        "report" => cmd_report(&root, &args[1..]),
        "hash" => cmd_hash(&root, &args[1..]),
        "test" => cmd_test(&root, &args[1..]),
        "test-contract" => cmd_test_contract(&root),
        "build-fast" => cmd_build_fast(&root, &args[1..]),
        "build-release" => cmd_build_release(&root),
        "package" => cmd_package(&root, &args[1..]),
        "deploy-check" => cmd_deploy_check(&root, &args[1..]),
        "budget" => cmd_budget(&root, &args[1..]),
        "-h" | "--help" | "help" => {
            print_usage();
            0
        }
        other => {
            eprintln!("unknown xtask command: {other}");
            print_usage();
            2
        }
    };
    std::process::exit(code);
}
