//! Lico-perspective workspace dashboard (`cargo xtask report [--json]`).
//!
//! Pure-Rust transparency report covering workspace members, version inheritance,
//! `RECEIPT.json` freshness, unit/external test counts, integration harness binary counts,
//! `fast`/`e2e` tier presence, and health warnings.

use crate::check::{discover_components, workspace_version, MAX_RS_LINES};
use crate::{receipt, toml};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const MAX_INTEGRATION_BINARIES_WARN: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberCategory {
    Component,
    Product,
    Tool,
    Other,
}

impl MemberCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Component => "component",
            Self::Product => "product",
            Self::Tool => "tool",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionInheritance {
    Workspace,
    Independent,
}

impl VersionInheritance {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Independent => "independent",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptStatus {
    Fresh,
    Stale,
    None,
}

impl ReceiptStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "FRESH",
            Self::Stale => "STALE",
            Self::None => "NONE",
        }
    }
}

#[derive(Debug, Clone)]
pub struct OversizedFile {
    pub rel_path: String,
    pub lines: usize,
}

#[derive(Debug, Clone)]
pub struct MemberReport {
    pub name: String,
    pub rel_path: String,
    pub category: MemberCategory,
    pub version: String,
    pub inheritance: VersionInheritance,
    pub receipt_status: ReceiptStatus,
    pub receipt_reasons: Vec<String>,
    pub inline_test_count: usize,
    pub external_test_count: usize,
    pub integration_binary_count: usize,
    pub has_fast_tier: bool,
    pub has_e2e_tier: bool,
    pub max_rs_lines: usize,
    pub oversized_files: Vec<OversizedFile>,
}

impl MemberReport {
    pub fn tiers_label(&self) -> &'static str {
        match (self.has_fast_tier, self.has_e2e_tier) {
            (true, true) => "fast+e2e",
            (true, false) => "fast",
            (false, true) => "e2e",
            (false, false) => "-",
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "path": self.rel_path,
            "category": self.category.as_str(),
            "version": self.version,
            "version_inheritance": self.inheritance.as_str(),
            "receipt_status": self.receipt_status.as_str(),
            "receipt_reasons": self.receipt_reasons,
            "inline_test_count": self.inline_test_count,
            "external_test_count": self.external_test_count,
            "integration_binary_count": self.integration_binary_count,
            "has_fast_tier": self.has_fast_tier,
            "has_e2e_tier": self.has_e2e_tier,
            "max_rs_lines": self.max_rs_lines,
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct WorkspaceReportTotals {
    pub member_count: usize,
    pub component_count: usize,
    pub product_count: usize,
    pub tool_count: usize,
    pub receipt_fresh: usize,
    pub receipt_stale: usize,
    pub receipt_none: usize,
    pub inline_tests: usize,
    pub external_tests: usize,
    pub total_tests: usize,
    pub integration_binaries: usize,
    pub crates_with_fast_tier: usize,
    pub crates_with_e2e_tier: usize,
}

#[derive(Debug, Clone)]
pub struct WorkspaceReport {
    pub workspace_version: String,
    pub members: Vec<MemberReport>,
    pub totals: WorkspaceReportTotals,
    pub warnings: Vec<String>,
}

impl WorkspaceReport {
    pub fn to_json(&self) -> Value {
        json!({
            "schema": "vcue.report/v1",
            "workspace_version": self.workspace_version,
            "members": self.members.iter().map(MemberReport::to_json).collect::<Vec<_>>(),
            "totals": {
                "members": self.totals.member_count,
                "components": self.totals.component_count,
                "products": self.totals.product_count,
                "tools": self.totals.tool_count,
                "receipt_fresh": self.totals.receipt_fresh,
                "receipt_stale": self.totals.receipt_stale,
                "receipt_none": self.totals.receipt_none,
                "inline_tests": self.totals.inline_tests,
                "external_tests": self.totals.external_tests,
                "total_tests": self.totals.total_tests,
                "integration_binaries": self.totals.integration_binaries,
                "crates_with_fast_tier": self.totals.crates_with_fast_tier,
                "crates_with_e2e_tier": self.totals.crates_with_e2e_tier,
            },
            "warnings": self.warnings,
        })
    }

    pub fn format_table(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "VCUE Lico Workspace Report (workspace v{})\n",
            self.workspace_version
        ));
        out.push_str(&format!(
            "{:<22} {:<9} {:<8} {:<11} {:<7} {:>9} {:>10} {:>4} {:<8}\n",
            "MEMBER", "CATEGORY", "VERSION", "INHERIT", "RECEIPT", "UNIT(src)", "EXT(tests)", "BINS", "TIERS"
        ));
        out.push_str(&"-".repeat(97));
        out.push('\n');

        for m in &self.members {
            out.push_str(&format!(
                "{:<22} {:<9} {:<8} {:<11} {:<7} {:>9} {:>10} {:>4} {:<8}\n",
                m.name,
                m.category.as_str(),
                m.version,
                m.inheritance.as_str(),
                m.receipt_status.as_str(),
                m.inline_test_count,
                m.external_test_count,
                m.integration_binary_count,
                m.tiers_label(),
            ));
        }

        out.push_str(&"-".repeat(97));
        out.push('\n');
        out.push_str(&format!(
            "TOTALS: members={} (components={}, products={}, tools={}) | receipts: {} FRESH, {} STALE, {} NONE\n",
            self.totals.member_count,
            self.totals.component_count,
            self.totals.product_count,
            self.totals.tool_count,
            self.totals.receipt_fresh,
            self.totals.receipt_stale,
            self.totals.receipt_none,
        ));
        out.push_str(&format!(
            "TESTS:  total={} (unit={}, external={}) | integration_binaries={} | tiers: fast={}, e2e={}\n",
            self.totals.total_tests,
            self.totals.inline_tests,
            self.totals.external_tests,
            self.totals.integration_binaries,
            self.totals.crates_with_fast_tier,
            self.totals.crates_with_e2e_tier,
        ));

        if self.warnings.is_empty() {
            out.push_str("HEALTH: OK (0 warnings)\n");
        } else {
            out.push_str(&format!("HEALTH WARNINGS ({}):\n", self.warnings.len()));
            for w in &self.warnings {
                out.push_str(&format!("  [WARN] {w}\n"));
            }
        }
        out
    }
}

fn classify_category(rel: &str) -> MemberCategory {
    if rel.starts_with("components/") {
        MemberCategory::Component
    } else if rel.starts_with("src/") {
        MemberCategory::Product
    } else if rel.starts_with("tools/") {
        MemberCategory::Tool
    } else {
        MemberCategory::Other
    }
}

fn walk_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if name == "target" || name.starts_with('.') {
                continue;
            }
            walk_rs_files(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// Count Rust test attributes (`#[test]` or `#[...::test]` / `#[...::test(...)]`)
/// while ignoring comments and string/raw-string literals.
pub fn count_test_attributes(source: &str) -> usize {
    let stripped = strip_comments_and_strings(source);
    let bytes = stripped.as_bytes();
    let mut count = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'#' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'[' {
                if let Some(close) = find_matching_bracket(&bytes[j..]) {
                    let inner = stripped[j + 1..j + close].trim();
                    if is_test_attribute_inner(inner) {
                        count += 1;
                    }
                    i = j + close + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    count
}

fn find_matching_bracket(slice: &[u8]) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, &b) in slice.iter().enumerate() {
        match b {
            b'[' => depth += 1,
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn is_test_attribute_inner(inner: &str) -> bool {
    let head = inner.split('(').next().unwrap_or("").trim();
    if head.is_empty() {
        return false;
    }
    let compact: String = head.chars().filter(|c| !c.is_whitespace()).collect();
    if compact == "test" {
        return true;
    }
    if let Some(prefix) = compact.strip_suffix("::test") {
        return !prefix.is_empty()
            && prefix
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':');
    }
    false
}

fn strip_comments_and_strings(src: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    let mut block_depth = 0usize;

    while i < len {
        if block_depth > 0 {
            if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                block_depth += 1;
                i += 2;
            } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                block_depth -= 1;
                i += 2;
            } else {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            continue;
        }
        // Line comment
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            block_depth = 1;
            i += 2;
            continue;
        }
        // Raw string literal: r#"..."#, br#"..."#, cr#"..."#
        let is_raw_prefix = (bytes[i] == b'r'
            || ((bytes[i] == b'b' || bytes[i] == b'c') && i + 1 < len && bytes[i + 1] == b'r'))
            && (i == 0 || !is_ident_char(bytes[i - 1]));
        if is_raw_prefix {
            let r_start = if bytes[i] == b'r' { i } else { i + 1 };
            let mut j = r_start + 1;
            while j < len && bytes[j] == b'#' {
                j += 1;
            }
            if j < len && bytes[j] == b'"' {
                let hashes = j - (r_start + 1);
                i = j + 1;
                while i < len {
                    if bytes[i] == b'"' {
                        let mut k = 0usize;
                        while k < hashes && i + 1 + k < len && bytes[i + 1 + k] == b'#' {
                            k += 1;
                        }
                        if k == hashes {
                            i += 1 + hashes;
                            break;
                        }
                    }
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
                continue;
            }
        }
        // Byte-char literal `b'...'` or char literal `'...'` (without misclassifying lifetimes `'a` / `'static`)
        let char_quote_pos = if bytes[i] == b'\'' {
            Some(i)
        } else if bytes[i] == b'b'
            && i + 1 < len
            && bytes[i + 1] == b'\''
            && (i == 0 || !is_ident_char(bytes[i - 1]))
        {
            Some(i + 1)
        } else {
            None
        };
        if let Some(q) = char_quote_pos {
            if let Some(after_char_lit) = consume_char_literal(src, q) {
                i = after_char_lit;
                continue;
            }
        }
        // Normal string literal (also catches b"..." and c"..." at the opening quote)
        if bytes[i] == b'"' {
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(len);
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            continue;
        }
        // Preserve ASCII char or copy UTF-8 character intact
        if let Some(ch) = src[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// If `src[quote_idx..]` begins a valid Rust char literal (`'c'`, `'\''`, `'\"'`, `'\x7f'`, `'\u{...}'`),
/// returns the byte index immediately after the closing `'`. Returns `None` for lifetimes (`'a`, `'static`).
fn consume_char_literal(src: &str, quote_idx: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut j = quote_idx + 1;
    if j >= len {
        return None;
    }
    if bytes[j] == b'\\' {
        j += 1;
        if j >= len {
            return None;
        }
        // Skip the escaped char/sequence (`\n`, `\'`, `\"`, `\xNN`, `\u{...}`) up to closing `'`
        let limit = (quote_idx + 16).min(len);
        j += 1;
        while j < limit {
            if bytes[j] == b'\'' {
                return Some(j + 1);
            }
            if bytes[j] == b'\n' || bytes[j] == b'\r' {
                return None;
            }
            j += 1;
        }
        return None;
    }
    let ch = src[j..].chars().next()?;
    if ch == '\'' || ch == '\n' || ch == '\r' {
        return None;
    }
    let next = j + ch.len_utf8();
    if next < len && bytes[next] == b'\'' {
        Some(next + 1)
    } else {
        None
    }
}

fn scan_dir_tests_and_loc(
    root: &Path,
    dir: &Path,
    max_lines: &mut usize,
    oversized: &mut Vec<OversizedFile>,
) -> usize {
    let mut files = Vec::new();
    walk_rs_files(dir, &mut files);
    files.sort();
    let mut total_tests = 0usize;
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let lines = text.lines().count();
        if lines > *max_lines {
            *max_lines = lines;
        }
        if lines > MAX_RS_LINES {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            oversized.push(OversizedFile {
                rel_path: rel,
                lines,
            });
        }
        total_tests += count_test_attributes(&text);
    }
    total_tests
}

fn inspect_integration_binaries(pkg_dir: &Path) -> (usize, bool, bool) {
    let tests_dir = pkg_dir.join("tests");
    let Ok(rd) = std::fs::read_dir(&tests_dir) else {
        return (0, false, false);
    };
    let mut count = 0usize;
    let mut has_fast = false;
    let mut has_e2e = false;
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("rs") {
            count += 1;
            match path.file_stem().and_then(|s| s.to_str()) {
                Some("fast") => has_fast = true,
                Some("e2e") => has_e2e = true,
                _ => {}
            }
        }
    }
    (count, has_fast, has_e2e)
}

/// Build the full Lico-perspective workspace report from `Cargo.toml` and member manifests.
pub fn build_workspace_report(root: &Path) -> Result<WorkspaceReport, String> {
    let ws_ver = workspace_version(root);
    let root_raw = std::fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|e| format!("failed to read root Cargo.toml: {e}"))?;
    let root_toml = toml::parse(&root_raw)
        .map_err(|e| format!("failed to parse root Cargo.toml: {e}"))?;

    let member_paths: Vec<String> = root_toml["workspace"]["members"]
        .as_array()
        .ok_or_else(|| "root Cargo.toml missing [workspace].members".to_string())?
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();

    let tc = receipt::rustc_toolchain();
    let (components, comp_hashes) = receipt::hash_all_components(root, &tc).unwrap_or_else(|_| {
        let comps = discover_components(root).unwrap_or_default();
        (comps, BTreeMap::new())
    });
    let comp_by_name: BTreeMap<String, &crate::check::Component> =
        components.iter().map(|c| (c.name.clone(), c)).collect();

    let mut members = Vec::new();
    let mut totals = WorkspaceReportTotals::default();
    let mut warnings = Vec::new();

    for rel in &member_paths {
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

        let (version, inheritance) =
            if parsed["package"]["version"]["workspace"].as_bool() == Some(true) {
                (ws_ver.clone(), VersionInheritance::Workspace)
            } else if let Some(s) = parsed["package"]["version"].as_str() {
                (s.to_string(), VersionInheritance::Independent)
            } else {
                ("0.0.0".to_string(), VersionInheritance::Independent)
            };

        let category = classify_category(rel);
        let (receipt_status, receipt_reasons) = if let Some(comp) = comp_by_name.get(&name) {
            if !comp.dir.join("RECEIPT.json").is_file() {
                (
                    ReceiptStatus::None,
                    vec![format!("{}: no RECEIPT.json", comp.name)],
                )
            } else if let Some(h) = comp_hashes.get(&name) {
                match receipt::check_receipt_stale(comp, h) {
                    None => (ReceiptStatus::Fresh, Vec::new()),
                    Some(reasons) => (ReceiptStatus::Stale, reasons),
                }
            } else {
                (
                    ReceiptStatus::Stale,
                    vec![format!("{}: unable to compute component hash", comp.name)],
                )
            }
        } else {
            (ReceiptStatus::None, Vec::new())
        };

        let mut max_rs_lines = 0usize;
        let mut oversized_files = Vec::new();
        let inline_test_count =
            scan_dir_tests_and_loc(root, &pkg_dir.join("src"), &mut max_rs_lines, &mut oversized_files);
        let external_test_count = scan_dir_tests_and_loc(
            root,
            &pkg_dir.join("tests"),
            &mut max_rs_lines,
            &mut oversized_files,
        );
        let (integration_binary_count, has_fast_tier, has_e2e_tier) =
            inspect_integration_binaries(&pkg_dir);

        // Totals
        totals.member_count += 1;
        match category {
            MemberCategory::Component => {
                totals.component_count += 1;
                match receipt_status {
                    ReceiptStatus::Fresh => totals.receipt_fresh += 1,
                    ReceiptStatus::Stale => totals.receipt_stale += 1,
                    ReceiptStatus::None => totals.receipt_none += 1,
                }
            }
            MemberCategory::Product => totals.product_count += 1,
            MemberCategory::Tool => totals.tool_count += 1,
            MemberCategory::Other => {}
        }
        totals.inline_tests += inline_test_count;
        totals.external_tests += external_test_count;
        totals.total_tests += inline_test_count + external_test_count;
        totals.integration_binaries += integration_binary_count;
        if has_fast_tier {
            totals.crates_with_fast_tier += 1;
        }
        if has_e2e_tier {
            totals.crates_with_e2e_tier += 1;
        }

        // Health warnings
        if integration_binary_count > MAX_INTEGRATION_BINARIES_WARN {
            warnings.push(format!(
                "crate '{name}' has {integration_binary_count} integration test binaries (> {MAX_INTEGRATION_BINARIES_WARN} threshold; consolidate into tests/fast.rs + tests/e2e.rs)"
            ));
        }
        if category == MemberCategory::Component && receipt_status != ReceiptStatus::Fresh {
            let detail = if receipt_reasons.is_empty() {
                "missing or outdated".to_string()
            } else {
                receipt_reasons.join("; ")
            };
            warnings.push(format!(
                "component '{name}' receipt is {} ({detail})",
                receipt_status.as_str()
            ));
        }
        for ov in &oversized_files {
            warnings.push(format!(
                "file '{}' has {} LOC (> {MAX_RS_LINES} limit)",
                ov.rel_path, ov.lines
            ));
        }

        members.push(MemberReport {
            name,
            rel_path: rel.clone(),
            category,
            version,
            inheritance,
            receipt_status,
            receipt_reasons,
            inline_test_count,
            external_test_count,
            integration_binary_count,
            has_fast_tier,
            has_e2e_tier,
            max_rs_lines,
            oversized_files,
        });
    }

    Ok(WorkspaceReport {
        workspace_version: ws_ver,
        members,
        totals,
        warnings,
    })
}
