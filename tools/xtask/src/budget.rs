//! Binary size and <= 100 MiB core Peak RSS budget verification (`cargo xtask budget`).

use crate::receipt::run_and_measure;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DEFAULT_MAX_RSS_MIB: f64 = 100.0;
pub const DEFAULT_WARN_RSS_MIB: f64 = 80.0;

#[derive(Debug, Clone)]
pub struct BudgetReport {
    pub binary_path: PathBuf,
    pub binary_bytes: u64,
    pub peak_rss_mib: f64,
    pub max_rss_mib: f64,
    pub wall_s: f64,
    pub passed: bool,
    pub warning: bool,
}

impl BudgetReport {
    pub fn to_json(&self) -> Value {
        json!({
            "schema": "vcue.budget/v1",
            "binary_path": self.binary_path.display().to_string(),
            "binary_bytes": self.binary_bytes,
            "binary_mib": (self.binary_bytes as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0,
            "peak_rss_mib": (self.peak_rss_mib * 100.0).round() / 100.0,
            "max_rss_mib": self.max_rss_mib,
            "wall_s": (self.wall_s * 1000.0).round() / 1000.0,
            "warning": self.warning,
            "passed": self.passed,
        })
    }
}

pub fn locate_release_vcue_bin(root: &Path) -> PathBuf {
    if let Ok(td) = std::env::var("CARGO_TARGET_DIR") {
        if !td.trim().is_empty() {
            return PathBuf::from(td).join("release").join("vcue");
        }
    }
    root.join("target").join("release").join("vcue")
}

/// Parse Peak RSS (in MiB) from `/usr/bin/time -v` stderr ("Maximum resident set size (kbytes): N").
pub fn parse_time_v_max_rss_mib(stderr: &str) -> Option<f64> {
    for line in stderr.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Maximum resident set size (kbytes):") {
            if let Ok(kb) = rest.trim().parse::<u64>() {
                return Some(kb as f64 / 1024.0);
            }
        }
    }
    None
}

/// Measure stripped binary size and Peak RSS of an executable invocation against `max_rss_mib`.
pub fn measure_binary_budget(
    bin_path: &Path,
    args: &[&str],
    max_rss_mib: f64,
) -> Result<BudgetReport, String> {
    if !bin_path.is_file() {
        return Err(format!("binary not found: {}", bin_path.display()));
    }
    let meta = std::fs::metadata(bin_path)
        .map_err(|e| format!("metadata failed for {}: {e}", bin_path.display()))?;
    let binary_bytes = meta.len();

    let (peak_rss_mib, wall_s) = if Path::new("/usr/bin/time").is_file() {
        let mut cmd = Command::new("/usr/bin/time");
        cmd.arg("-v").arg(bin_path).args(args);
        let (out, wall_s, sampled_mib) = run_and_measure(&mut cmd)?;
        if !out.status.success() {
            return Err(format!(
                "budget probe exited with status {:?}: {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        let rss_mib = parse_time_v_max_rss_mib(&stderr)
            .unwrap_or(sampled_mib)
            .max(sampled_mib);
        (rss_mib, wall_s)
    } else {
        let mut cmd = Command::new(bin_path);
        cmd.args(args);
        let (out, wall_s, sampled_mib) = run_and_measure(&mut cmd)?;
        if !out.status.success() {
            return Err(format!(
                "budget probe exited with status {:?}: {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        (sampled_mib, wall_s)
    };

    let passed = peak_rss_mib <= max_rss_mib;
    let warning = peak_rss_mib >= DEFAULT_WARN_RSS_MIB;

    Ok(BudgetReport {
        binary_path: bin_path.to_path_buf(),
        binary_bytes,
        peak_rss_mib,
        max_rss_mib,
        wall_s,
        passed,
        warning,
    })
}
