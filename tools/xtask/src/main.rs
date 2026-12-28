use std::path::{Path, PathBuf};
use vcue_xtask::{budget, check, receipt};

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
    eprintln!("  cargo xtask test [--stale|--all] [--record] [<component>]");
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
    let mut only_stale = false;
    let mut record = false;
    let mut target_name: Option<String> = None;

    for arg in args {
        match arg.as_str() {
            "--stale" => only_stale = true,
            "--all" => only_stale = false,
            "--record" => record = true,
            s if s.starts_with('-') => {
                eprintln!("unknown flag: {s}");
                return 2;
            }
            name => target_name = Some(name.to_string()),
        }
    }

    let tc = receipt::rustc_toolchain();
    let (all, hashes) = match receipt::hash_all_components(root, &tc) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("xtask test discovery error: {e}");
            return 1;
        }
    };

    let selected: Vec<_> = if let Some(ref name) = target_name {
        all.into_iter().filter(|c| &c.name == name).collect()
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
        if only_stale {
            if receipt::check_receipt_stale(c, h).is_none() {
                println!("SKIP {} (fresh receipt, surface={})", c.name, &h.surface_hash[..12]);
                skipped += 1;
                continue;
            }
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
