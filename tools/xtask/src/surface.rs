//! Pure-Rust public (`pub`) surface extractor for `surface_hash`.
//!
//! Captures public declarations (`pub struct`, `pub enum`, `pub trait`, `pub type`,
//! `pub const`, `pub static`, `pub mod`, `pub use`, and `pub fn` signatures without
//! function bodies) while ignoring comments, `#[cfg(test)]` blocks, private helpers,
//! and function bodies. Thus internal edits preserve `surface_hash` so dependents
//! do not cascade re-tests.

use crate::sha256;

/// Strip `//` and `/* ... */` comments (preserving strings and newlines).
fn strip_comments(src: &str) -> String {
    let chars: Vec<char> = src.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    while i < n {
        let c = chars[i];
        if c == '/' && i + 1 < n && chars[i + 1] == '/' {
            i += 2;
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < n && chars[i + 1] == '*' {
            let mut depth = 1usize;
            i += 2;
            while i < n && depth > 0 {
                if i + 1 < n && chars[i] == '/' && chars[i + 1] == '*' {
                    depth += 1;
                    i += 2;
                } else if i + 1 < n && chars[i] == '*' && chars[i + 1] == '/' {
                    depth -= 1;
                    i += 2;
                } else {
                    if chars[i] == '\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            continue;
        }
        if c == '"' {
            out.push(c);
            i += 1;
            while i < n {
                let sc = chars[i];
                out.push(sc);
                i += 1;
                if sc == '\\' && i < n {
                    out.push(chars[i]);
                    i += 1;
                } else if sc == '"' {
                    break;
                }
            }
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Remove `#[cfg(test)]` modules/items so unit test changes do not affect `surface_hash`.
fn strip_cfg_test(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    let bytes = src.as_bytes();
    while i < src.len() {
        if let Some(rel) = src[i..].find("#[cfg(test)]") {
            let pos = i + rel;
            out.push_str(&src[i..pos]);
            let rest = &src[pos..];
            let Some(brace_rel) = rest.find('{') else {
                break;
            };
            let mut j = pos + brace_rel;
            let mut depth = 0i32;
            while j < bytes.len() {
                match bytes[j] {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            j += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            i = j;
        } else {
            out.push_str(&src[i..]);
            break;
        }
    }
    out
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn brace_delta(line: &str) -> i32 {
    let mut delta = 0i32;
    let mut in_str = false;
    let mut prev_esc = false;
    for c in line.chars() {
        if in_str {
            if c == '\\' && !prev_esc {
                prev_esc = true;
            } else if c == '"' && !prev_esc {
                in_str = false;
            } else {
                prev_esc = false;
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '{' => delta += 1,
            '}' => delta -= 1,
            _ => {}
        }
    }
    delta
}

fn is_pub_start(trimmed: &str) -> bool {
    trimmed == "pub"
        || trimmed.starts_with("pub ")
        || trimmed.starts_with("pub(")
}

fn is_fn_header(trimmed: &str) -> bool {
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    for (idx, tok) in tokens.iter().enumerate() {
        if *tok == "fn" || tok.starts_with("fn<") || tok.starts_with("fn(") {
            // Ensure this is a function declaration, not a field/type mention like `Box<dyn Fn>`
            let before = &tokens[..idx];
            let ok = before.iter().all(|t| {
                *t == "pub"
                    || t.starts_with("pub(")
                    || *t == "async"
                    || *t == "const"
                    || *t == "unsafe"
                    || *t == "extern"
                    || t.starts_with('"')
            });
            if ok {
                return true;
            }
        }
    }
    false
}

/// Extract normalized public API surface lines from a Rust source file.
pub fn extract_pub_surface(src: &str) -> Vec<String> {
    let clean = strip_cfg_test(&strip_comments(src));
    let mut surface = Vec::new();
    let mut depth = 0i32;
    let mut skip_body_until_depth: Option<i32> = None;
    let mut capture_type_until_depth: Option<i32> = None;
    let mut pending_pub_sig = String::new();
    let mut current_impl_header: Option<(String, i32)> = None;

    for raw_line in clean.lines() {
        let trimmed = raw_line.trim();
        let line_delta = brace_delta(trimmed);
        let depth_before = depth;
        depth += line_delta;

        if trimmed.is_empty() {
            if let Some(target) = skip_body_until_depth {
                if depth <= target {
                    skip_body_until_depth = None;
                }
            }
            continue;
        }

        // Inside a skipped function body: wait until the function's closing brace
        if let Some(target) = skip_body_until_depth {
            if depth <= target {
                skip_body_until_depth = None;
            }
            continue;
        }

        // Inside a captured `pub struct` / `pub enum` / `pub trait` block
        if let Some(target) = capture_type_until_depth {
            if depth <= target {
                surface.push("}".to_string());
                capture_type_until_depth = None;
            } else if is_fn_header(trimmed) {
                let sig = trimmed.split('{').next().unwrap_or(trimmed);
                surface.push(collapse_ws(sig));
                if trimmed.contains('{') && depth > depth_before {
                    skip_body_until_depth = Some(depth_before);
                }
            } else {
                surface.push(collapse_ws(trimmed));
            }
            continue;
        }

        // Track enclosing `impl ...` blocks so `pub fn` methods keep their receiver type
        if let Some((_, impl_depth)) = &current_impl_header {
            if depth <= *impl_depth {
                current_impl_header = None;
            }
        }
        if depth_before == 0 && (trimmed.starts_with("impl ") || trimmed.starts_with("impl<")) {
            let hdr = trimmed.split('{').next().unwrap_or(trimmed);
            if depth > depth_before {
                current_impl_header = Some((collapse_ws(hdr), depth_before));
            }
            continue;
        }

        // Continuing a multi-line `pub fn` / `pub const` / `pub use` signature
        if !pending_pub_sig.is_empty() {
            let before_brace = trimmed.split('{').next().unwrap_or(trimmed);
            pending_pub_sig.push(' ');
            pending_pub_sig.push_str(before_brace.trim());
            if trimmed.contains('{') || trimmed.ends_with(';') {
                let sig = collapse_ws(&pending_pub_sig);
                pending_pub_sig.clear();
                if let Some((ref hdr, _)) = current_impl_header {
                    surface.push(format!("{hdr} :: {sig}"));
                } else {
                    surface.push(sig);
                }
                if trimmed.contains('{') && depth > depth_before {
                    skip_body_until_depth = Some(depth_before);
                }
            }
            continue;
        }

        // Private `fn` declaration: skip its body completely
        if is_fn_header(trimmed) && !is_pub_start(trimmed) {
            if trimmed.contains('{') && depth > depth_before {
                skip_body_until_depth = Some(depth_before);
            }
            continue;
        }

        // Public items at top-level or inside `impl`
        if is_pub_start(trimmed) {
            if is_fn_header(trimmed) {
                let before_brace = trimmed.split('{').next().unwrap_or(trimmed);
                if trimmed.contains('{') || trimmed.ends_with(';') {
                    let sig = collapse_ws(before_brace);
                    if let Some((ref hdr, _)) = current_impl_header {
                        surface.push(format!("{hdr} :: {sig}"));
                    } else {
                        surface.push(sig);
                    }
                    if trimmed.contains('{') && depth > depth_before {
                        skip_body_until_depth = Some(depth_before);
                    }
                } else {
                    pending_pub_sig = before_brace.to_string();
                }
            } else if trimmed.contains("struct ")
                || trimmed.contains("enum ")
                || trimmed.contains("trait ")
            {
                surface.push(collapse_ws(trimmed));
                if trimmed.contains('{') && depth > depth_before {
                    capture_type_until_depth = Some(depth_before);
                }
            } else if trimmed.ends_with(';') {
                surface.push(collapse_ws(trimmed));
            } else if trimmed.contains('{') && depth > depth_before {
                surface.push(collapse_ws(trimmed));
                capture_type_until_depth = Some(depth_before);
            } else {
                pending_pub_sig = trimmed.to_string();
            }
        }
    }

    surface
}

/// Deterministic SHA-256 digest of a Rust file's public API surface.
pub fn pub_surface_digest(src: &str) -> String {
    let lines = extract_pub_surface(src);
    let payload = format!("vcue-pub-surface-v1\n{}", lines.join("\n"));
    sha256::hex(payload.as_bytes())
}
