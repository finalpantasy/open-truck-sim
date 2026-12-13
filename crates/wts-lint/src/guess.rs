//! `no-guess-marker`: Rust source under `crates/` (not tests) must not carry a word that says a value
//! was inferred, guessed, assumed, eyeballed or stood in for. Owner 2026-12-13: an unread value leaves
//! the feature off (inert or an explicit skip), never a plausible number.
//!
//! Today's hits are listed in `crates/wts-lint/no-guess-baseline.txt` (one `path:trimmed line` row per
//! hit, so rows survive line shifts). The baseline only shrinks: a hit with no row fails; a row with no
//! hit passes and prints a reminder to delete it. A file named like a stand-in (`standin.rs`) counts as
//! one hit of its own (row text `<file name>`).

use crate::{v, Violation};

pub const BASELINE: &str = "crates/wts-lint/no-guess-baseline.txt";

const MARKERS: [&str; 9] = [
    "inferred", "guess", "stand-in", "standin", "stand_in", "assum", "eyeballed", "tuned to", "placeholder value",
];

/// One hit: path, 1-based line (0 for the file name), trimmed text.
pub type Hit = (String, usize, String);

fn is_marker_line(lower: &str) -> bool {
    // `standing` and `MaybeUninit::assume_init` are plain words, not markers.
    let lower = &lower.replace("standing", "").replace("assume_init", "");
    MARKERS.iter().any(|m| lower.contains(m))
        || lower.contains("looks right")
        || (lower.contains("approximat") && lower.contains("used as"))
}

fn is_test_path(path: &str) -> bool {
    path.split('/').any(|c| c == "tests" || c == "benches") || path.ends_with("/tests.rs")
}

/// Hits in one file. Skips wts-lint (its patterns), tests dirs and everything after a column-0 `#[cfg(test)]`.
pub fn scan(path: &str, text: &str) -> Vec<Hit> {
    if !path.starts_with("crates/") || !path.ends_with(".rs") || path.starts_with("crates/wts-lint/") || is_test_path(path) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if ["standin", "stand_in", "stand-in"].iter().any(|m| name.contains(m)) {
        out.push((path.to_string(), 0, format!("<file {name}>")));
    }
    for (i, line) in text.lines().enumerate() {
        if line.starts_with("#[cfg(test)]") {
            break;
        }
        if is_marker_line(&line.to_ascii_lowercase()) {
            out.push((path.to_string(), i + 1, line.trim().to_string()));
        }
    }
    out
}

fn key(path: &str, text: &str) -> String {
    format!("{path}:{text}")
}

/// Rows of a baseline text (blank lines and `#` comments skipped).
fn rows(baseline: &str) -> Vec<&str> {
    baseline.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')).collect()
}

/// Baseline text for these hits (sorted).
pub fn render_baseline(hits: &[Hit]) -> String {
    let mut k: Vec<String> = hits.iter().map(|(p, _, t)| key(p, t)).collect();
    k.sort();
    let mut s = String::from("# no-guess baseline (wts-lint guess.rs): one row per existing marker, path:trimmed line. Only delete rows; never add one.\n");
    for r in k {
        s.push_str(&r);
        s.push('\n');
    }
    s
}

/// Hits with no baseline row (each row covers one hit; repeated text needs repeated rows), and rows with no hit.
pub fn compare(hits: &[Hit], baseline: &str) -> (Vec<Violation>, Vec<String>) {
    let mut left: Vec<Option<&str>> = rows(baseline).into_iter().map(Some).collect();
    let mut bad = Vec::new();
    for (p, line, t) in hits {
        let k = key(p, t);
        match left.iter_mut().find(|r| **r == Some(k.as_str())) {
            Some(slot) => *slot = None,
            None => bad.push(v(
                "no-guess-marker",
                p,
                *line,
                "guess marker (inferred/guess/stand-in/assumed/eyeballed/tuned to/placeholder value/looks right): read the value from game code, data or a measurement, or leave the feature off (inert or an explicit skip). The baseline never grows.",
            )),
        }
    }
    let stale = left.into_iter().flatten().map(str::to_string).collect();
    (bad, stale)
}

#[cfg(test)]
mod tests {
    use super::*;
    const P: &str = "crates/x/src/a.rs";

    fn run(text: &str, baseline: &str) -> (usize, usize) {
        let (b, s) = compare(&scan(P, text), baseline);
        (b.len(), s.len())
    }

    #[test]
    fn a_new_marker_fails() {
        assert_eq!(run("let a = 1; // INFERRED from the table\n", "").0, 1);
        assert_eq!(run("// a stand-in width\n", "").0, 1);
        assert_eq!(run("// tuned to match\n", "").0, 1);
        assert_eq!(run("// the approximation is used as the rule\n", "").0, 1);
    }

    #[test]
    fn a_baseline_marker_passes_even_when_its_line_moves() {
        let base = format!("# c\n{P}:// INFERRED here\n");
        assert_eq!(run("// INFERRED here\n", &base), (0, 0));
        assert_eq!(run("fn f() {}\n\n\n    // INFERRED here\n", &base), (0, 0));
    }

    #[test]
    fn a_baseline_row_covers_one_hit_only() {
        let base = format!("{P}:// INFERRED here\n");
        assert_eq!(run("// INFERRED here\n// INFERRED here\n", &base), (1, 0));
    }

    #[test]
    fn plain_words_are_not_markers() {
        assert_eq!(run("let s = standing(p); x.assume_init();\n", "").0, 0);
    }

    #[test]
    fn a_removed_marker_passes_and_reports_the_stale_row() {
        let base = format!("{P}:// INFERRED here\n");
        assert_eq!(run("fn f() {}\n", &base), (0, 1));
    }

    #[test]
    fn tests_lint_and_other_files_are_skipped() {
        assert!(scan(P, "fn f() {}\n#[cfg(test)]\nmod t { // guess\n}\n").is_empty());
        assert!(scan("crates/x/tests/a.rs", "// guess\n").is_empty());
        assert!(scan("crates/wts-lint/src/a.rs", "// guess\n").is_empty());
        assert!(scan("docs/a.md", "guess\n").is_empty());
    }

    #[test]
    fn a_standin_file_name_is_a_hit_of_its_own() {
        let h = scan("crates/x/src/standin.rs", "fn f() {}\n");
        assert_eq!(h.len(), 1);
        assert_eq!(compare(&h, "").0.len(), 1);
        assert_eq!(compare(&h, &render_baseline(&h)).0.len(), 0);
    }
}
