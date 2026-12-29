//! Canonical build identity shared across native GUI window titles, top-bar badges,
//! Local Web Studio, and `vcue --version` (modeled on Lico's `ident.rs`).

/// Workspace crate version (`CARGO_PKG_VERSION`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Git commit baked at build time (`<short-hex>`, `<short-hex>-dirty`, or `unknown`).
pub const BUILT_COMMIT: &str = env!("VCUE_BUILT_COMMIT");

/// Returns `true` if the binary was built with uncommitted source changes.
pub fn is_dirty() -> bool {
    BUILT_COMMIT.ends_with("-dirty")
}

/// Returns `"dirty"` when built with uncommitted changes, `"final"` when matching a clean commit,
/// or `"unknown"` when git metadata was unavailable.
pub fn build_state_tag() -> &'static str {
    if BUILT_COMMIT == "unknown" {
        "unknown"
    } else if is_dirty() {
        "dirty"
    } else {
        "final"
    }
}

/// Formats the native desktop window title with version, commit, and `final`/`dirty` marker.
pub fn window_title() -> String {
    format_window_title(VERSION, BUILT_COMMIT)
}

/// Formats the compact top-bar brand badge (`VCUE 0.0.2 (abc1234 final)` or `...-dirty`).
pub fn top_bar_badge(is_demo: bool, demo_tag: &str) -> String {
    let base = format_badge(VERSION, BUILT_COMMIT);
    if is_demo {
        format!("{base} {demo_tag}")
    } else {
        base
    }
}

/// Formats `vcue --version` output.
pub fn cli_version_line() -> String {
    format_cli_version(VERSION, BUILT_COMMIT)
}

fn format_window_title(version: &str, commit: &str) -> String {
    if commit == "unknown" {
        format!("VCUE {version} (commit unknown) - Visual Chapter Studio")
    } else if commit.ends_with("-dirty") {
        format!("VCUE {version} (commit {commit}) - Visual Chapter Studio")
    } else {
        format!("VCUE {version} (commit {commit}, final) - Visual Chapter Studio")
    }
}

fn format_badge(version: &str, commit: &str) -> String {
    if commit == "unknown" {
        format!("VCUE {version}")
    } else if commit.ends_with("-dirty") {
        format!("VCUE {version} ({commit})")
    } else {
        format!("VCUE {version} ({commit} final)")
    }
}

fn format_cli_version(version: &str, commit: &str) -> String {
    if commit == "unknown" {
        format!("vcue {version} (commit unknown)")
    } else if commit.ends_with("-dirty") {
        format!("vcue {version} (commit {commit})")
    } else {
        format!("vcue {version} (commit {commit}, final)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_and_cli_show_final_for_clean_commit_and_dirty_for_uncommitted() {
        assert_eq!(
            format_window_title("0.0.2", "6130a52"),
            "VCUE 0.0.2 (commit 6130a52, final) - Visual Chapter Studio"
        );
        assert_eq!(
            format_window_title("0.0.2", "6130a52-dirty"),
            "VCUE 0.0.2 (commit 6130a52-dirty) - Visual Chapter Studio"
        );
        assert_eq!(
            format_cli_version("0.0.2", "6130a52"),
            "vcue 0.0.2 (commit 6130a52, final)"
        );
        assert_eq!(
            format_cli_version("0.0.2", "6130a52-dirty"),
            "vcue 0.0.2 (commit 6130a52-dirty)"
        );
        assert_eq!(format_badge("0.0.2", "6130a52"), "VCUE 0.0.2 (6130a52 final)");
        assert_eq!(
            format_badge("0.0.2", "6130a52-dirty"),
            "VCUE 0.0.2 (6130a52-dirty)"
        );
    }

    #[test]
    fn baked_commit_is_hex_with_optional_dirty_or_unknown() {
        let hex = BUILT_COMMIT.strip_suffix("-dirty").unwrap_or(BUILT_COMMIT);
        assert!(
            BUILT_COMMIT == "unknown"
                || (hex.len() >= 7 && hex.bytes().all(|b| b.is_ascii_hexdigit())),
            "unexpected BUILT_COMMIT: {BUILT_COMMIT}"
        );
    }
}
