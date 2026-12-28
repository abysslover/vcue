use std::path::{Path, PathBuf};
use vcue_xtask::{budget, check, receipt, test_runner};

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
    eprintln!("vcue-xtask (100% pure Rust component governance)");
    eprintln!("Usage:");
    eprintln!("  cargo xtask check");
    eprintln!("  cargo xtask hash <component>");
    eprintln!("  cargo xtask test [--stale|--all|--fast] [--record] [<component>]");
    eprintln!("  cargo xtask budget [--bin <path>] [--max-mib <N>]");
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
                        "xtask test --fast summary: packages={}, passed={}, ignored={}, excluded_suites={}, elapsed={:.2}s",
                        sum.packages, sum.passed, sum.ignored, sum.excluded_suites, sum.wall_s
                    );
                    0
                }
                Err(e) => {
                    eprintln!("xtask test --fast FAILED:\n{e}");
                    1
                }
            }
        }
        test_runner::TestMode::Stale => {
            test_runner::run_component_suite(root, true, parsed.record, parsed.target_name.as_deref())
        }
        test_runner::TestMode::All => {
            test_runner::run_component_suite(root, false, parsed.record, parsed.target_name.as_deref())
        }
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
        "hash" => cmd_hash(&root, &args[1..]),
        "test" => cmd_test(&root, &args[1..]),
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
