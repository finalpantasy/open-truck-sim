//! Checks on the reverse-engineering specs, which live outside the repo (`docs/reverse-engineering.md`).
//! `just spec-lint` runs [`lint`] over every spec; the land gate asks [`status_line`] whether a spec
//! is COMPLETE before it merges an implementation.
//!
//! Rules:
//! - `header`: Status, Coverage, Open checks and Acceptance stand above the first `##` section.
//! - `inferred`: no `[inferred]`, "guess" or "assume", except on a line that marks the case off-path.
//! - `untagged`: in a rules or worked-example section, a line or bullet with a number names its
//!   source: `[code]`, `[data]` or `[measured]`.
//! - `address`: nothing from the executable: image addresses, decompiler labels, byte patterns, RVAs,
//!   or offsets into its objects. File-format offsets and map item ids are behavior and pass.

use crate::{Violation, check_addresses, v, words};

/// Lines above the first `##` section or `---` rule.
fn header(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.lines().enumerate().take_while(|(i, l)| !(l.starts_with("## ") || (*i > 0 && l.trim_end() == "---")))
}

/// The value of header field `name`, whether written `Name: x`, `- **Name:** x` or `| Name | x |`.
fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let l = line.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '*' | '|' | '>' | '#'));
    let head = l.get(..name.len())?;
    if !head.eq_ignore_ascii_case(name) {
        return None;
    }
    let rest = &l[name.len()..];
    // "Acceptance numbers (our build must hit these):" is still the field.
    let at = rest.find([':', '|'])?;
    (at <= 48).then(|| rest[at + 1..].trim_start_matches(|c: char| c.is_whitespace() || c == '*'))
}

/// The header's status line (1-based number, text) and whether it says COMPLETE. `None`: no status line.
/// Only the first word after `Status:` counts: a reopened spec reads `INCOMPLETE ... Before that: COMPLETE`.
pub fn status_line(text: &str) -> Option<(usize, &str, bool)> {
    header(text).find_map(|(i, line)| {
        let value = field(line, "Status")?;
        let word: String = value.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
        Some((i + 1, line, word == "COMPLETE"))
    })
}

fn check_header(path: &str, text: &str) -> Vec<Violation> {
    let has = |names: &[&str]| header(text).any(|(_, l)| names.iter().any(|n| field(l, n).is_some()));
    let missing: Vec<&str> = [
        ("Status", &["Status"][..]),
        ("Coverage", &["Coverage"]),
        ("Open checks", &["Open checks", "Open items", "Open runtime checks"]),
        ("Acceptance", &["Acceptance"]),
    ]
    .into_iter()
    .filter(|(_, names)| !has(names))
    .map(|(label, _)| label)
    .collect();
    if missing.is_empty() {
        Vec::new()
    } else {
        vec![v("header", path, 1, format!("header above the first section lacks: {}", missing.join(", ")))]
    }
}

fn check_inferred(path: &str, text: &str) -> Vec<Violation> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let l = line.to_ascii_lowercase();
        if l.contains("off-path") || l.contains("off path") {
            continue;
        }
        let hit = if l.contains("[inferred") {
            Some("[inferred]")
        } else {
            words(&l).map(|w| w.trim_matches(['.', '-', '_'])).find_map(|w| match w {
                "guess" | "guesses" | "guessed" | "guessing" => Some("guess"),
                "assume" | "assumes" | "assumed" | "assuming" | "assumption" | "assumptions" => Some("assume"),
                _ => None,
            })
        };
        if let Some(h) = hit {
            out.push(v("inferred", path, i + 1, format!("`{h}`: read it in code or measure it, or mark the case off-path on this line")));
        }
    }
    out
}

fn tagged(l: &str) -> bool {
    l.split('[').skip(1).filter_map(|s| s.split_once(']')).any(|(inside, _)| {
        inside.split(|c: char| !c.is_ascii_alphabetic()).any(|w| matches!(w.to_ascii_lowercase().as_str(), "code" | "data" | "measured"))
    })
}

/// Words after which a number is a reference, not a quantity.
const REF_WORDS: [&str; 26] = [
    "section", "sections", "step", "steps", "part", "parts", "row", "rows", "check", "checks", "table", "run", "runs",
    "item", "items", "question", "questions", "round", "case", "example", "version", "ats", "see", "note", "rule", "pass",
];

/// Whether the line holds a quantity: not a section or step reference, an identifier, a date or a list number.
fn has_number(line: &str) -> bool {
    let mut l = line.trim_start();
    // List marker "12." or "3)".
    let digits = l.len() - l.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits > 0 && (l[digits..].starts_with(". ") || l[digits..].starts_with(") ")) {
        l = &l[digits + 2..];
    }
    // A table row's own number.
    if let Some(rest) = l.strip_prefix('|')
        && let Some((cell, after)) = rest.split_once('|')
        && cell.trim().chars().all(|c| c.is_ascii_digit())
    {
        l = after;
    }
    // Paths in code spans carry run and file numbers.
    let clean: String = l.split('`').enumerate().map(|(i, s)| if i % 2 == 1 && s.contains(['/', '\\']) { " " } else { s }).collect();
    let mut in_ref = false;
    for tok in clean.split_whitespace() {
        let t = tok.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        let low = t.to_ascii_lowercase();
        if REF_WORDS.contains(&low.as_str()) || low.ends_with(".md") {
            in_ref = true;
            continue;
        }
        let digit_first = t.starts_with(|c: char| c.is_ascii_digit());
        if in_ref && (digit_first || matches!(low.as_str(), "and" | "to" | "or" | "")) {
            continue;
        }
        in_ref = false;
        let b = tok.as_bytes();
        let quantity = (0..b.len()).any(|k| {
            if !b[k].is_ascii_digit() {
                return false;
            }
            // Inside an identifier (A54, C-P1-3, v2, section.4) or the tail of a longer number.
            if k > 0 && (b[k - 1].is_ascii_alphanumeric() || matches!(b[k - 1], b'_' | b'#')) {
                return false;
            }
            if k > 1 && matches!(b[k - 1], b'-' | b'.') && b[k - 2].is_ascii_alphanumeric() {
                return false;
            }
            let rest = &tok[k..];
            let n = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let after = &rest[n..];
            let ordinal = ["st", "nd", "rd", "th", "D"].iter().any(|s| after.strip_prefix(s).is_some_and(|a| !a.starts_with(|c: char| c.is_ascii_alphabetic())));
            // Dates: 2026-12-08, 12-08.
            let date = (n == 4 && rest.starts_with("20") && after.starts_with('-')) || rest.starts_with("12-0");
            !ordinal && !date
        });
        if quantity {
            return true;
        }
    }
    false
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.len() - line.trim_start_matches('#').len();
    (level > 0 && line[level..].starts_with(' ')).then(|| (level, &line[level..]))
}

fn list_item(line: &str) -> Option<usize> {
    let t = line.trim_start();
    let indent = line.len() - t.len();
    let digits = t.len() - t.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let numbered = digits > 0 && (t[digits..].starts_with(". ") || t[digits..].starts_with(") "));
    (numbered || t.starts_with("- ") || t.starts_with("* ") || t.starts_with("+ ")).then_some(indent)
}

#[derive(Default)]
struct Block {
    /// Holds at least one line.
    used: bool,
    first_number: Option<usize>,
    tagged: bool,
    /// Indent of a list item, for its sub-bullets.
    indent: Option<usize>,
}

/// `untagged`: one finding for each line, bullet, table row or paragraph with a number and no source tag.
fn check_untagged(path: &str, text: &str) -> Vec<Violation> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut rules_level = 0usize;
    let mut heading_tagged = false;
    let mut block = Block::default();
    // Indents of the tagged bullets the current bullet sits under.
    let mut parents: Vec<usize> = Vec::new();
    let mut fence = false;
    let mut last_tagged = false;
    let flush = |block: &mut Block, out: &mut Vec<Violation>, parents: &mut Vec<usize>, under: bool, last: &mut bool| {
        let b = std::mem::take(block);
        if !b.used && b.first_number.is_none() {
            return;
        }
        let inherited = b.indent.is_some_and(|i| {
            parents.retain(|p| *p < i);
            !parents.is_empty()
        });
        if let Some(n) = b.first_number
            && !b.tagged
            && !inherited
        {
            let hint = if under { " (its heading is tagged; the tag belongs on the line)" } else { "" };
            out.push(v("untagged", path, n, format!("number without [code], [data] or [measured]{hint}")));
        }
        if let Some(i) = b.indent {
            if b.tagged {
                parents.push(i);
            }
        } else {
            parents.clear();
        }
        *last = b.tagged;
    };
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.starts_with("```") {
            if fence {
                fence = false;
                flush(&mut block, &mut out, &mut parents, heading_tagged, &mut last_tagged);
            } else {
                flush(&mut block, &mut out, &mut parents, heading_tagged, &mut last_tagged);
                fence = true;
                // A formula block takes the tag of the line that introduces it.
                block.tagged = last_tagged;
                block.used = true;
            }
            continue;
        }
        if !fence {
            if let Some((level, title)) = heading(line) {
                flush(&mut block, &mut out, &mut parents, heading_tagged, &mut last_tagged);
                let low = title.to_ascii_lowercase();
                let wanted = words(&low).any(|w| matches!(w, "rule" | "rules")) || low.contains("worked ");
                if wanted && (rules_level == 0 || level <= rules_level) {
                    rules_level = level;
                    heading_tagged = tagged(title);
                } else if !wanted && level <= rules_level {
                    rules_level = 0;
                } else if rules_level != 0 {
                    heading_tagged = tagged(title);
                }
                parents.clear();
                continue;
            }
            if t.is_empty() {
                // A blank line ends the block; `last_tagged` still names it for a fence that follows.
                flush(&mut block, &mut out, &mut parents, heading_tagged, &mut last_tagged);
                continue;
            }
            let table = t.starts_with('|');
            if table || list_item(line).is_some() {
                flush(&mut block, &mut out, &mut parents, heading_tagged, &mut last_tagged);
                block.indent = list_item(line);
            }
            if table {
                let separator = |s: &str| s.trim().starts_with('|') && s.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '));
                let is_header = lines.get(i + 1).is_some_and(|n| separator(n));
                if !separator(line) && !is_header && rules_level != 0 && has_number(line) && !tagged(line) {
                    flush(&mut block, &mut out, &mut parents, heading_tagged, &mut last_tagged);
                    block.first_number = Some(i + 1);
                    flush(&mut block, &mut out, &mut parents, heading_tagged, &mut last_tagged);
                }
                continue;
            }
        }
        block.used = true;
        block.tagged |= tagged(line);
        if rules_level != 0 && block.first_number.is_none() && has_number(line) {
            block.first_number = Some(i + 1);
        }
    }
    flush(&mut block, &mut out, &mut parents, heading_tagged, &mut last_tagged);
    out
}

fn hex_run(s: &str, min: usize) -> bool {
    s.len() >= min && s.bytes().all(|c| c.is_ascii_hexdigit())
}

/// Words that put a `+0x..` offset inside the executable rather than inside a game file.
const CODE_WORDS: [&str; 12] = [
    "function", "functions", "vtable", "vfunc", "virtual", "method", "object", "struct", "setter", "getter",
    "register", "executable",
];

/// Game files whose own layout a spec may give by offset.
const FILE_KINDS: [&str; 5] = ["pmg", "ppd", "pmd", "tobj", "mbd"];

fn executable_trace(line: &str, context: &str) -> Option<&'static str> {
    for w in words(line) {
        let w = w.trim_matches(['.', '-']);
        if ["FUN_", "DAT_", "LAB_", "PTR_", "sub_", "loc_"].iter().any(|p| w.strip_prefix(p).is_some_and(|h| hex_run(h, 6))) {
            return Some("decompiler label");
        }
        if w.eq_ignore_ascii_case("rva") {
            return Some("RVA");
        }
        if w.len() == 9 && w.starts_with("140") && hex_run(w, 9) && w.bytes().any(|c| c.is_ascii_alphabetic()) {
            return Some("image address");
        }
        if w.strip_prefix("0x").is_some_and(|h| h.to_ascii_lowercase().starts_with("7ff") && hex_run(h, 11)) {
            return Some("module address");
        }
    }
    // Byte patterns: "48 8B 05 ?? ??" or "\x48\x8B\x05".
    let (mut run, mut digits, mut letters) = (0, 0, 0);
    // Only blanks separate the bytes of a pattern: "B2, B4, B6, B7" are labels.
    for tok in line.split(|c: char| c.is_whitespace() || c == '`') {
        if tok.is_empty() {
            continue;
        }
        if tok == "??" || (tok.len() == 2 && hex_run(tok, 2)) {
            run += 1;
            digits += usize::from(tok.bytes().any(|c| c.is_ascii_digit()));
            letters += usize::from(tok == "??" || tok.bytes().any(|c| c.is_ascii_uppercase() || (b'a'..=b'f').contains(&c)));
            if run >= 4 && digits >= 1 && letters >= 1 {
                return Some("byte pattern");
            }
        } else {
            (run, digits, letters) = (0, 0, 0);
        }
    }
    if line.matches("\\x").count() >= 4 {
        return Some("byte pattern");
    }
    let low = line.to_ascii_lowercase();
    if low.contains(".exe+") || low.contains(".exe +0x") {
        return Some("offset into the executable");
    }
    let file_layout = words(context).any(|w| FILE_KINDS.contains(&w.trim_matches(['.', '-'])));
    if low.contains("+0x") && !file_layout && words(context).any(|w| CODE_WORDS.contains(&w.trim_matches(['.', '-']))) {
        return Some("offset into an executable object");
    }
    None
}

fn check_executable(path: &str, text: &str) -> Vec<Violation> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = check_addresses(path, text);
    for o in &mut out {
        o.rule = "address";
        o.message = "image address or decompiler label: specs carry behavior only".to_string();
    }
    for (i, line) in lines.iter().enumerate() {
        if out.iter().any(|o| o.line == i + 1) {
            continue;
        }
        // Prose is wrapped: the word that names the object may be on a neighboring line.
        let context = lines[i.saturating_sub(1)..lines.len().min(i + 2)].join(" ").to_ascii_lowercase();
        if let Some(what) = executable_trace(line, &context) {
            out.push(v("address", path, i + 1, format!("{what}: specs carry behavior only")));
        }
    }
    out
}

/// Every spec rule on one spec, in line order.
pub fn lint(path: &str, text: &str) -> Vec<Violation> {
    let mut out = check_header(path, text);
    out.extend(check_inferred(path, text));
    out.extend(check_untagged(path, text));
    out.extend(check_executable(path, text));
    out.sort_by_key(|o| o.line);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(rule: &str, text: &str) -> Vec<usize> {
        lint("s.md", text).into_iter().filter(|o| o.rule == rule).map(|o| o.line).collect()
    }

    #[test]
    fn status_reads_the_first_word_of_the_header_line() {
        for yes in ["- **Status: COMPLETE (2026-12-08).**", "| Status | COMPLETE |", "Status: COMPLETE", "- **Status:** COMPLETE"] {
            assert!(status_line(yes).unwrap().2, "{yes}");
        }
        for no in ["- **Status: INCOMPLETE (reopened). Before that: COMPLETE**", "| Status | INCOMPLETE: 3 |", "Status: NOT COMPLETE"] {
            assert!(!status_line(no).unwrap().2, "{no}");
        }
        assert!(status_line("# t\n\n## 1. Part\nStatus: COMPLETE\n").is_none());
    }

    #[test]
    fn header_needs_all_four_fields() {
        let good = "# t\n- Status: COMPLETE\n- **Coverage:** 3/3\n- **Open checks:** none\n- **Acceptance numbers (ours):**\n";
        assert!(found("header", good).is_empty());
        assert_eq!(found("header", "# t\nStatus: COMPLETE\n## Acceptance numbers\n"), [1]);
    }

    #[test]
    fn inferred_words_unless_off_path() {
        assert_eq!(found("inferred", "x [inferred]\nwe assume it\na guess\n"), [1, 2, 3]);
        assert!(found("inferred", "[inferred] off-path: trailer outside any yard\n").is_empty());
    }

    #[test]
    fn numbers_need_a_tag_in_rules_and_examples() {
        let t = "## 2. Rules\n- speed 3.0 m/s [code]\n- limit\n  of 40 km [data]\n- bare 12 s\n## 3. Other\n- 5 s\n## 4. Worked examples\n| a | b |\n|---|---|\n| x | 7 |\n| y | 8 [measured] |\n";
        assert_eq!(found("untagged", t), [5, 11]);
        let refs = "## Rules\n- see sections 2, 4 and 7 of gps.md 3.4, C-P1-3, A54, 2026-12-08, the 2nd pass\n";
        assert!(found("untagged", refs).is_empty());
        assert!(found("untagged", "## Rules\n- Table [code]:\n  - first 4 s\n").is_empty());
        assert!(found("untagged", "## Rules\nThe formula [code]:\n\n```\nd = 3 * v\n```\n").is_empty());
    }

    #[test]
    fn executable_traces_are_flagged_and_data_ids_are_not() {
        let bad = "at 0x140123456\nFUN_1401a2b3c\nRVA of it\nbytes 48 8B 05 ?? ?? C3\nthe setter writes +0x1c\namtrucks.exe+0x44\n1401a2b3c\n";
        assert_eq!(found("address", bad), [1, 2, 3, 4, 5, 6, 7]);
        let ok = "node 0x4A2B00F1C3D20001, item 5368709121, flags 0x20020, seed 0x9908B0DF\ncurve +0x80 in the .ppd\ngroups 11-15 17 18 20\n";
        assert!(found("address", ok).is_empty());
    }
}
