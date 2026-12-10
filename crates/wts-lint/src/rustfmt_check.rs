//! `rustfmt-syntax`: `rustfmt --check` over the changed Rust files, so a stray `}` fails in seconds,
//! before a worker spends a queue slot on a test run.
//!
//! Syntax errors (rustfmt cannot parse the file) are violations and fail the lint. Format
//! differences are only reported as a warning: main itself is not rustfmt-clean (no rustfmt.toml;
//! the style is wider than the defaults), so failing on them would fail every branch.

use std::path::Path;
use std::process::Command;

use crate::{Violation, v};

/// Edition passed to rustfmt; keep equal to `[workspace.package] edition` in Cargo.toml.
pub const EDITION: &str = "2024";

/// What rustfmt said: parse errors (violations) and the files with format differences.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FmtReport {
    pub syntax: Vec<Violation>,
    pub diff_files: Vec<String>,
}

fn clean_path(p: &str, root: &str) -> String {
    let p = p.trim().trim_start_matches(r"\\?\").replace('\\', "/");
    let root = root.trim_start_matches(r"\\?\").replace('\\', "/");
    let rel = p.strip_prefix(root.trim_end_matches('/')).unwrap_or(&p);
    rel.trim_start_matches('/').to_string()
}

/// Parses the text of `rustfmt --check --color never`. `root` is stripped from paths.
pub fn parse_rustfmt(output: &str, root: &str) -> FmtReport {
    let mut rep = FmtReport::default();
    let mut lines = output.lines().peekable();
    while let Some(l) = lines.next() {
        if let Some(msg) = l.strip_prefix("error: ") {
            // A parse error is followed by ` --> path:line:col`; errors without one are ignored.
            if let Some(loc) = lines.peek().and_then(|n| n.trim_start().strip_prefix("--> ")) {
                let mut parts = loc.rsplitn(3, ':');
                let _col = parts.next();
                let line = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
                let path = clean_path(parts.next().unwrap_or(loc), root);
                rep.syntax.push(v("rustfmt-syntax", &path, line, format!("rustfmt cannot parse: {msg}")));
            }
        } else if let Some(rest) = l.strip_prefix("Diff in ") {
            let path = rest.strip_suffix(':').unwrap_or(rest);
            let path = path.rsplit_once(':').map(|(a, _)| a).unwrap_or(path);
            let path = clean_path(path, root);
            if !rep.diff_files.contains(&path) {
                rep.diff_files.push(path);
            }
        }
    }
    rep
}

/// Runs rustfmt once over `files` (paths relative to `root`).
pub fn run_rustfmt(root: &str, files: &[String]) -> Result<FmtReport, String> {
    if files.is_empty() {
        return Ok(FmtReport::default());
    }
    let out = Command::new("rustfmt")
        .current_dir(root)
        .args(["--check", "--color", "never", "--edition", EDITION])
        .args(files)
        .output()
        .map_err(|e| format!("running rustfmt: {e}"))?;
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    Ok(parse_rustfmt(&text, root))
}

fn git_lines(root: &str, args: &[&str]) -> Option<Vec<String>> {
    let out = Command::new("git").arg("-C").arg(root).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).collect())
}

/// The `*.rs` files that differ from main (committed on this branch, uncommitted, untracked) and
/// still exist; every tracked `*.rs` file when `all` is set or main cannot be found.
pub fn rust_files(root: &str, all: bool) -> Vec<String> {
    let changed = if all {
        None
    } else {
        (|| {
            let mut v = git_lines(root, &["diff", "--name-only", "main...HEAD"])?;
            v.extend(git_lines(root, &["diff", "--name-only", "HEAD"])?);
            v.extend(git_lines(root, &["ls-files", "--others", "--exclude-standard"])?);
            Some(v)
        })()
    };
    let list = changed.or_else(|| git_lines(root, &["ls-files"])).unwrap_or_default();
    let mut files: Vec<String> = Vec::new();
    for f in list {
        if f.ends_with(".rs") && Path::new(root).join(&f).is_file() && !files.contains(&f) {
            files.push(f);
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_syntax_error_and_diff() {
        let out = "error: unexpected closing delimiter: `}`\n --> \\\\?\\C:\\r\\crates\\a\\src\\bad.rs:3:1\n  |\n3 | }\n\nDiff in \\\\?\\C:\\r\\crates\\a\\src\\fmt.rs:1:\n-x\n+y\nDiff in \\\\?\\C:\\r\\crates\\a\\src\\fmt.rs:9:\n";
        let rep = parse_rustfmt(out, "C:/r");
        assert_eq!(rep.syntax.len(), 1);
        assert_eq!(
            rep.syntax[0].to_string(),
            "crates/a/src/bad.rs:3: [rustfmt-syntax] rustfmt cannot parse: unexpected closing delimiter: `}`"
        );
        assert_eq!(rep.diff_files, ["crates/a/src/fmt.rs"]);
    }

    #[test]
    fn stray_brace_fails_through_real_rustfmt() {
        let dir = std::env::temp_dir().join(format!("wts-lint-fmt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bad.rs"), "fn main() {\n}\n}\n").unwrap();
        std::fs::write(dir.join("ok.rs"), "fn main() {}\n").unwrap();
        let root = dir.to_string_lossy().into_owned();
        let bad = run_rustfmt(&root, &["bad.rs".to_string()]).unwrap();
        let ok = run_rustfmt(&root, &["ok.rs".to_string()]).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(bad.syntax.len(), 1, "{bad:?}");
        assert_eq!((bad.syntax[0].path.as_str(), bad.syntax[0].line), ("bad.rs", 3));
        assert_eq!(ok, FmtReport::default());
    }
}
