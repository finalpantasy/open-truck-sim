//! Parity scoreboard core: rule IDs of a COMPLETE spec, citations in Rust sources, counts.
//! Output carries spec file names, rule IDs and counts only.
//!
//! Rule ID grammar (what the specs use): a table row whose first cell is `LETTERS-NN` / `LETTERSNN` (`DJ-01`,
//! `B-12`, `A01`, optional `-LETTERS` middle like `B-R6`), or a numbered heading, with an optional lane or part
//! letter: `### [A 2.1]`, `### 3.5`, `## 4. Title`. Headings under an `# A:` or `# ... part B:` title with no letter
//! of their own take that part letter. Keys drop dashes: `DJ-01` is `DJ1` (leading zeros dropped; `E R6` is `E6`), `[A 2.1]` is `A 2.1`.
//!
//! Citation grammar: `<stem>-complete` (optional `.md`) then a list of items, each `ID` or `ID-ID` range,
//! separated by `,` `;` `/` `and` (a bare number needs a comma or `and` before it; a spaced item needs a letter prefix).

pub mod gaps;
pub mod scan;

pub use scan::{CallIndex, Cite, FileInfo, Kind, TEST_ID_CAP, analyze, scan};

use std::collections::{BTreeMap, BTreeSet};

/// One parsed reference: `prefix` letters (dashes dropped), `sep` (`""` or `" "`), number text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub prefix: String,
    pub sep: &'static str,
    pub num: String,
}

impl Item {
    pub fn key(&self) -> String {
        let zeros_ok = self.sep.is_empty()
            && !self.prefix.is_empty()
            && self.num.bytes().all(|c| c.is_ascii_digit());
        let num = if zeros_ok {
            self.num.trim_start_matches('0')
        } else {
            self.num.as_str()
        };
        let num = if num.is_empty() { "0" } else { num };
        let sep = if self.prefix.is_empty() {
            ""
        } else if num.contains('.') {
            " "
        } else {
            self.sep
        };
        format!("{}{}{}", self.prefix, sep, num)
    }
}

/// A parsed spec: file stem and its rule keys.
#[derive(Clone, Debug)]
pub struct Spec {
    pub name: String,
    pub rules: BTreeSet<String>,
}

/// `Some(true)` when the first Status line says COMPLETE, `Some(false)` for INCOMPLETE, None when absent.
pub fn spec_status(text: &str) -> Option<bool> {
    for line in text.lines().take(60) {
        let t = line.trim_start_matches(['-', '*', '|', ' ']);
        if let Some(rest) = t.strip_prefix("Status") {
            let rest = rest.trim_start_matches([':', '*', '|', ' ']);
            if rest.starts_with("INCOMPLETE") {
                return Some(false);
            }
            if rest.starts_with("COMPLETE") {
                return Some(true);
            }
        }
    }
    None
}

fn is_alnum(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// Parse one item at the start of `s`. Returns the item and bytes consumed.
fn parse_item(s: &str) -> Option<(Item, usize)> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut prefix = String::new();
    let mut sep = "";
    // optional letter prefix: LETTERS{1,4} or LETTERS-LETTERS, then '-' or ' ' or nothing
    let l1 = b.iter().take_while(|c| c.is_ascii_uppercase()).count();
    if l1 > 0 {
        if l1 > 4 {
            return None;
        }
        let mut j = l1;
        prefix.push_str(&s[..l1]);
        if b.get(j) == Some(&b'-') {
            let l2 = b[j + 1..]
                .iter()
                .take_while(|c| c.is_ascii_uppercase())
                .count();
            if (1..=3).contains(&l2) && b.get(j + 1 + l2).is_some_and(|c| c.is_ascii_digit()) {
                prefix.push_str(&s[j + 1..j + 1 + l2]);
                j += 1 + l2;
            } else if b.get(j + 1).is_some_and(|c| c.is_ascii_digit()) {
                j += 1;
            } else {
                return None;
            }
        } else if b.get(j) == Some(&b' ') {
            sep = " ";
            j += 1;
        }
        if sep == " " && b.get(j).is_some_and(|c| c.is_ascii_uppercase()) {
            // lane letter then a row prefix: `E R6`
            let l = b[j..].iter().take_while(|c| c.is_ascii_uppercase()).count();
            if l <= 2 && b.get(j + l).is_some_and(|c| c.is_ascii_digit()) {
                // `E R6` is row 6 of lane E, the table id `E-06`
                sep = "";
                j += l;
            }
        }
        if !b.get(j).is_some_and(|c| c.is_ascii_digit()) {
            return None;
        }
        i = j;
    }
    let (num, used) = parse_number(&s[i..])?;
    Some((Item { prefix, sep, num }, i + used))
}

/// `digits ('.' digits)* [a-z]?` where the optional letter ends the token.
fn parse_number(s: &str) -> Option<(String, usize)> {
    let b = s.as_bytes();
    let mut i = b.iter().take_while(|c| c.is_ascii_digit()).count();
    if i == 0 {
        return None;
    }
    while b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
        i += 1 + b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
    }
    if b.get(i).is_some_and(|c| c.is_ascii_lowercase())
        && !b.get(i + 1).is_some_and(|c| is_alnum(*c))
    {
        i += 1;
    } else if b.get(i).is_some_and(|c| is_alnum(*c)) {
        return None;
    }
    Some((s[..i].to_string(), i))
}

/// Expand `a-b` into keys. Same prefix and same leading components with a plain numeric last component expand
/// to every value between (zero padding of the first end kept, at most 200); anything else gives both ends.
pub fn expand_range(a: &Item, b: &Item) -> Vec<Item> {
    let split = |n: &str| -> (String, String) {
        match n.rfind('.') {
            Some(p) => (n[..=p].to_string(), n[p + 1..].to_string()),
            None => (String::new(), n.to_string()),
        }
    };
    let (ha, ta) = split(&a.num);
    let (hb, tb) = split(&b.num);
    let both = vec![a.clone(), b.clone()];
    if a.prefix != b.prefix
        || ha != hb
        || !ta.bytes().all(|c| c.is_ascii_digit())
        || !tb.bytes().all(|c| c.is_ascii_digit())
    {
        return both;
    }
    let (Ok(x), Ok(y)) = (ta.parse::<u32>(), tb.parse::<u32>()) else {
        return both;
    };
    if x > y || y - x > 200 {
        return both;
    }
    (x..=y)
        .map(|v| Item {
            prefix: a.prefix.clone(),
            sep: a.sep,
            num: format!("{ha}{v:0w$}", w = ta.len()),
        })
        .collect()
}

/// Parse the reference list that follows a spec name. Returns every expanded item, and whether any item parsed.
pub fn parse_refs(s: &str) -> Vec<Item> {
    let s = s.strip_prefix(".md").unwrap_or(s);
    let s = s.trim_start_matches(['`', '"', ' ', ':']);
    let s = ["sections ", "section ", "rule "]
        .iter()
        .find_map(|w| s.strip_prefix(w))
        .unwrap_or(s);
    let rule_word =
        s.len() > 7 && s.as_bytes()[0].is_ascii_uppercase() && s[1..].starts_with(" rule ");
    let owned;
    let s = if rule_word {
        owned = format!("{}{}", &s[..1], &s[7..]);
        owned.as_str()
    } else {
        s
    };
    let mut rest = s.trim_start_matches([' ', '\u{a7}', '(']);
    let mut out: Vec<Item> = Vec::new();
    let mut first = true;
    loop {
        let Some((it, n)) = parse_item(rest) else {
            break;
        };
        if !first && it.prefix.is_empty() && !out.is_empty() {
            // bare number items are only reached through a comma or "and" (checked by the caller loop below)
        }
        first = false;
        rest = &rest[n..];
        let mut range_end = None;
        for sepr in ["-", "\u{2013}", "..", " to "] {
            if let Some(r) = rest.strip_prefix(sepr)
                && let Some((mut it2, n2)) = parse_item(r)
            {
                if it2.prefix.is_empty() {
                    it2.prefix = it.prefix.clone();
                    it2.sep = it.sep;
                }
                range_end = Some((it2, sepr.len() + n2));
                break;
            }
        }
        match range_end {
            Some((it2, n2)) => {
                out.extend(expand_range(&it, &it2));
                rest = &rest[n2..];
            }
            None => out.push(it),
        }
        // next separator
        let mut r = rest;
        let mut strong = false;
        loop {
            if let Some(x) = r
                .strip_prefix(',')
                .or_else(|| r.strip_prefix(';'))
                .or_else(|| r.strip_prefix('/'))
            {
                r = x;
                strong = true;
            } else if let Some(x) = r.strip_prefix(" and ").or_else(|| r.strip_prefix(" & ")) {
                r = x;
                strong = true;
            } else if let Some(x) = r.strip_prefix(' ') {
                r = x;
            } else {
                break;
            }
        }
        match parse_item(r) {
            Some((nx, _)) if strong || !nx.prefix.is_empty() => rest = r,
            _ => break,
        }
    }
    out
}

/// Rule keys of one spec text (grammar in the module doc).
pub fn parse_rules(text: &str) -> BTreeSet<String> {
    parse_rules_with(text, &[])
}

/// Per-spec rule id families that are defined in bullets (`- **TP-12** ...`) and not only in tables and headings.
/// Specs not listed here count tables and numbered headings only. Open-check families (SW, CM, TE-R, TG-R, VEG-C,
/// SFC, NGO-n, roads O) are checks to run, not rules, and stay out.
pub fn bullet_prefixes(spec: &str) -> &'static [&'static str] {
    match spec {
        "cameras-complete" => &["ICL", "ICD", "ICP", "ICM", "ICR", "ICH", "HL", "AC"],
        "cameras-mirrors-complete" => &["R"],
        "damage-complete" => &["DC", "DMG"],
        "new-game-options-complete" => &["NGOD", "NGOF", "NGOR", "NGOP", "NGOS", "NGOA"],
        "sky-weather-complete" => &["T", "C", "S", "K", "W", "R", "F", "E"],
        "sound-complete" => &["SC", "MS", "VL"],
        "tolls-enforcement-complete" => &["FINE", "O", "T", "F", "G", "B", "M"],
        "truck-physics-complete" => &["TP", "IS"],
        "vegetation-complete" => &["R", "V"],
        "desktop-jobs-complete" => &["R"],
        "roads-complete" => &["R"],
        _ => &[],
    }
}

/// Same as [`parse_rules`] plus bullet-defined ids whose prefix is in `bullets`.
pub fn parse_rules_with(text: &str, bullets: &[&str]) -> BTreeSet<String> {
    parse_rule_defs(text, bullets)
        .into_iter()
        .map(|(k, _)| k)
        .collect()
}

/// Headings whose whole section holds checks, coverage, acceptance numbers or open items, not rules.
const SKIP_SECTIONS: &[&str] = &[
    "open check",
    "checks queued",
    "queued check",
    "game check",
    "game-check",
    "checks (queued",
    "open item",
    "open list",
    "open rules",
    "open questions",
    "not determined",
    "acceptance",
    "changes our code",
    "corrections to",
    "supersedes",
    "worked example",
];

/// Words that make a numbered heading a log or bookkeeping heading, not a rule (its content still counts).
const NOT_RULE_HEADINGS: &[&str] = &[
    "pass", "coverage", "status", "sources", "source", "oracle", "round", "summary", "reader",
    "log", "history", "changes", "checks",
];

fn heading_words(h: &str) -> Vec<String> {
    h.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Rule keys with the 0-based line that defines each (a range row yields several keys on one line).
/// Rule rows only: sections in [`SKIP_SECTIONS`] are left out whole, headings in [`NOT_RULE_HEADINGS`] and parent
/// headings (a heading whose section defines other rules) are not rules themselves.
pub fn parse_rule_defs(text: &str, bullets: &[&str]) -> Vec<(String, usize)> {
    let mut rules: Vec<(String, usize)> = Vec::new();
    let mut part = String::new();
    let mut skip: Option<usize> = None;
    // open headings: level, index of its rule in `rules`, rules.len() right after it
    let mut stack: Vec<(usize, Option<usize>, usize)> = Vec::new();
    let mut parents: Vec<usize> = Vec::new();
    for (ln, line) in text.lines().enumerate() {
        if let Some(h) = line.strip_prefix('#') {
            let level = 1 + h.bytes().take_while(|c| *c == b'#').count();
            let h = h.trim_start_matches('#').trim_start();
            while stack.last().is_some_and(|s| s.0 >= level) {
                let (_, idx, at) = stack.pop().unwrap();
                if let Some(i) = idx
                    && rules.len() > at
                {
                    parents.push(i);
                }
            }
            if skip.is_some_and(|s| level <= s) {
                skip = None;
            }
            if skip.is_some() {
                continue;
            }
            if level == 1
                && let Some(p) = part_letter(h)
            {
                part = p;
            }
            let tagged = ["[code]", "[data]", "[measured]", "`[code]`"]
                .iter()
                .any(|t| h.contains(t));
            let low = h
                .trim_start_matches('[')
                .split(['(', '['])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !tagged && SKIP_SECTIONS.iter().any(|w| low.contains(w)) {
                skip = Some(level);
                continue;
            }
            let h = h.strip_prefix('[').unwrap_or(h);
            let (own, body) = match parse_item(h) {
                Some((it, n)) => (it, &h[n..]),
                None => {
                    stack.push((level, None, rules.len()));
                    continue;
                }
            };
            let ok_end = body.is_empty() || body.starts_with([']', '.', ':', ' ', ')']);
            let words = if tagged {
                Vec::new()
            } else {
                heading_words(body.split(['(', '[']).next().unwrap_or(""))
            };
            if !ok_end
                || words
                    .iter()
                    .any(|w| NOT_RULE_HEADINGS.contains(&w.as_str()))
            {
                stack.push((level, None, rules.len()));
                continue;
            }
            let mut it = own;
            if it.prefix.is_empty() && !part.is_empty() {
                it.prefix = part.clone();
                it.sep = " ";
            }
            rules.push((it.key(), ln));
            stack.push((level, Some(rules.len() - 1), rules.len()));
        } else if skip.is_some() {
            continue;
        } else if let Some(row) = line.strip_prefix('|') {
            let cell = row
                .split('|')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(['*', '`'])
                .trim();
            if let Some((it, n)) = parse_item(cell)
                && n == cell.len()
                && !it.prefix.is_empty()
                && it.sep.is_empty()
            {
                rules.push((it.key(), ln));
            } else if !cell.contains("..")
                && !cell.contains([',', ' '])
                && cell.contains(['-', '\u{2013}'])
                && cell
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-.,\xe2\x80\x93 ".contains(&c))
            {
                // a row naming a range of rules: `R1.1-R1.5`
                for it in parse_refs(cell) {
                    if !it.prefix.is_empty() {
                        rules.push((it.key(), ln));
                    }
                }
            }
        } else if let Some(it) =
            bullet_rule(line).filter(|it| bullets.contains(&it.prefix.as_str()))
        {
            rules.push((it.key(), ln));
        }
    }
    while let Some((_, idx, at)) = stack.pop() {
        if let Some(i) = idx
            && rules.len() > at
        {
            parents.push(i);
        }
    }
    rules
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !parents.contains(i))
        .map(|(_, r)| r)
        .collect()
}

/// `A: Job offers` or `Economy part B: taking a job` on a level-1 heading.
fn part_letter(h: &str) -> Option<String> {
    let b = h.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_uppercase() && (b[1] == b':' || b[1] == b'.') {
        return Some(h[..1].to_string());
    }
    let p = h.find("part ")?;
    let r = &h[p + 5..];
    let rb = r.as_bytes();
    if !rb.is_empty() && rb[0].is_ascii_uppercase() && rb.get(1) == Some(&b':') {
        return Some(r[..1].to_string());
    }
    None
}

/// Find every `<spec>` citation in `line`. `specs` are file stems such as `firstjob-complete`.
pub fn find_cites(line: &str, specs: &[String]) -> Vec<(String, Vec<Item>)> {
    let mut out = Vec::new();
    for sp in specs {
        let mut from = 0;
        while let Some(p) = line[from..].find(sp.as_str()) {
            let at = from + p;
            from = at + sp.len();
            let before_ok = at == 0
                || !{
                    let c = line.as_bytes()[at - 1];
                    is_alnum(c) || c == b'-' || c == b'_'
                };
            if before_ok {
                out.push((sp.clone(), parse_refs(&line[from..])));
            }
        }
    }
    out
}

/// Bare rule ids in a comment (`R19`, `MS-1..MS-11`, `VL-3`) of a file that names the spec elsewhere (file context).
/// An item counts for the one context spec that defines it; ids no context spec (or several) defines are ignored.
pub fn context_cites(comment: &str, ctx: &BTreeMap<String, Spec>) -> Vec<(String, Vec<Item>)> {
    let mut out = Vec::new();
    let b = comment.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let word_start = b[i].is_ascii_uppercase()
            && (i == 0 || !(is_alnum(b[i - 1]) || b"-_.".contains(&b[i - 1])));
        if !word_start {
            i += 1;
            continue;
        }
        for it in parse_refs(&comment[i..])
            .into_iter()
            .filter(|it| !it.prefix.is_empty())
        {
            let key = it.key();
            let hits: Vec<&String> = ctx
                .iter()
                .filter(|(_, sp)| sp.rules.contains(&key))
                .map(|(k, _)| k)
                .collect();
            if hits.len() == 1 {
                out.push((hits[0].clone(), vec![it]));
            }
        }
        while i < b.len() && !b[i].is_ascii_whitespace() {
            i += 1;
        }
    }
    out
}

/// Counts for one spec. `wired` is the part of `implemented` whose cited item has a non-test caller.
#[derive(Clone, Debug, Default)]
pub struct Counts {
    pub rules: usize,
    pub implemented: BTreeSet<String>,
    pub tested: BTreeSet<String>,
    pub wired: BTreeSet<String>,
    /// Implemented sites: key, item name, file, wired.
    pub sites: Vec<(String, String, String, bool)>,
}

/// A citation that credited nothing: `no-id` (spec named, no item parsed), `unknown` (item not a rule of the
/// spec), `ambiguous` (bare number matching several parts), `capped` (a test past [`TEST_ID_CAP`] ids), or a
/// [`Kind::Skip`] reason (`open`, `not-doc`, `not-item`, `dead-code`, `test-helper`, `test-no-assert`).
#[derive(Clone, Debug)]
pub struct Unresolved {
    pub file: String,
    pub line: usize,
    pub spec: String,
    pub why: &'static str,
}

/// Credit `cites` (one file, id `file_id` in `calls`) against `specs`.
pub fn credit(
    file_id: u32,
    file: &str,
    cites: &[Cite],
    specs: &BTreeMap<String, Spec>,
    calls: &CallIndex,
    counts: &mut BTreeMap<String, Counts>,
    bad: &mut Vec<Unresolved>,
) {
    let mut per_test: BTreeMap<usize, BTreeSet<(String, String)>> = BTreeMap::new();
    for c in cites {
        let Some(sp) = specs.get(&c.spec) else {
            continue;
        };
        let mut push = |why| {
            bad.push(Unresolved {
                file: file.into(),
                line: c.line,
                spec: c.spec.clone(),
                why,
            })
        };
        if c.items.is_empty() {
            push("no-id");
            continue;
        }
        if let Kind::Skip(why) = c.kind {
            push(why);
            continue;
        }
        let mut credited = false;
        let mut why = "unknown";
        for it in &c.items {
            let key = it.key();
            let hit: Vec<String> = if sp.rules.contains(&key) {
                vec![key]
            } else if it.prefix.is_empty() {
                let suffix = format!(" {}", it.num);
                let m: Vec<String> = sp
                    .rules
                    .iter()
                    .filter(|r| r.ends_with(&suffix) && r.len() == 1 + suffix.len())
                    .cloned()
                    .collect();
                if m.len() > 1 {
                    why = "ambiguous";
                    Vec::new()
                } else {
                    m
                }
            } else {
                Vec::new()
            };
            for k in hit {
                let e = counts.entry(c.spec.clone()).or_default();
                match &c.kind {
                    Kind::Test { test } => {
                        let seen = per_test.entry(*test).or_default();
                        let id = (c.spec.clone(), k.clone());
                        if seen.len() >= TEST_ID_CAP && !seen.contains(&id) {
                            why = "capped";
                            continue;
                        }
                        seen.insert(id);
                        e.tested.insert(k);
                    }
                    Kind::Impl { item, item_line } => {
                        let w = calls.wired(item, file_id, *item_line);
                        e.sites.push((k.clone(), item.clone(), file.to_string(), w));
                        if w {
                            e.wired.insert(k.clone());
                        }
                        e.implemented.insert(k);
                    }
                    Kind::Skip(_) => {}
                }
                credited = true;
            }
        }
        if !credited {
            push(why);
        }
    }
}

/// One baseline row: implemented, tested, wired.
pub type Row = (usize, usize, usize);

/// Baseline file: `spec\timplemented\ttested\twired` per line (a 3-column line reads wired 0).
pub fn parse_baseline(text: &str) -> BTreeMap<String, Row> {
    let mut m = BTreeMap::new();
    for l in text.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        if (f.len() == 3 || f.len() == 4)
            && let (Ok(a), Ok(b)) = (f[1].parse(), f[2].parse())
        {
            let w = f.get(3).and_then(|x| x.parse().ok()).unwrap_or(0);
            m.insert(f[0].to_string(), (a, b, w));
        }
    }
    m
}

/// Every drop against the baseline, one line each.
pub fn drops(base: &BTreeMap<String, Row>, now: &BTreeMap<String, Row>) -> Vec<String> {
    let mut v = Vec::new();
    for (k, (bi, bt, bw)) in base {
        let (ni, nt, nw) = now.get(k).copied().unwrap_or((0, 0, 0));
        if ni < *bi {
            v.push(format!("{k}: implemented {bi} -> {ni}"));
        }
        if nt < *bt {
            v.push(format!("{k}: tested {bt} -> {nt}"));
        }
        if nw < *bw {
            v.push(format!("{k}: wired {bw} -> {nw}"));
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bullet_ids_only_for_listed_prefixes() {
        let text = "- **TP-12** a rule\n- **ZZ-3** not listed\nR25. plain line\n";
        assert!(parse_rules(text).is_empty());
        let r = parse_rules_with(text, &["TP", "R"]);
        assert!(r.contains("TP12") && r.contains("R25") && !r.contains("ZZ3"));
    }

    #[test]
    fn range_row_and_dotted_ids_match_citations() {
        let r = parse_rules("| R1.1-R1.3 | topic |\n### DC-02 Title\n");
        assert!(r.contains("R 1.2") && r.contains("DC2"));
        let c = parse_refs(" R1.2 and DC-02");
        assert!(c.iter().any(|i| i.key() == "R 1.2") && c.iter().any(|i| i.key() == "DC2"));
    }

    #[test]
    fn e_rule_n_and_colon_after_name() {
        assert_eq!(parse_refs("E rule 2)")[0].key(), "E2");
        assert_eq!(parse_refs("`: NGO-F1/F2")[0].key(), "NGOF1");
    }

    fn keys(s: &str) -> Vec<String> {
        parse_refs(s).iter().map(Item::key).collect()
    }

    #[test]
    fn status_first_line_wins() {
        assert_eq!(
            spec_status("# t\nStatus: COMPLETE (x)\nStatus: INCOMPLETE"),
            Some(true)
        );
        assert_eq!(spec_status("- **Status: COMPLETE.**"), Some(true));
        assert_eq!(spec_status("| Status | INCOMPLETE: 3 open |"), Some(false));
        assert_eq!(spec_status("no status here"), None);
    }

    #[test]
    fn rules_from_table_rows_and_headings() {
        let t = "# Title\n| ID | what |\n| DJ-01 | a |\n| QJ-07 | b |\n| A01 | c |\n| B-R6 | d |\n| 12 | e |\n| row | f |\n\
                 ### [A 2.1] Order\n## 3. Units\n### 3.5 Snap\n### 4.8b Thing\n## Plain heading\n";
        let r = parse_rules(t);
        for k in ["DJ1", "QJ7", "A1", "BR6", "A 2.1", "3.5", "4.8b"] {
            assert!(r.contains(k), "missing {k}: {r:?}");
        }
        assert_eq!(r.len(), 7, "{r:?} (3 is the parent of 3.5)");
    }

    #[test]
    fn headings_take_the_part_letter() {
        let t = "# A: Job offers\n## 4. Slots\n### 4.3 Fill\n# Economy part B: taking a job\n### 4.3 Other\n### [C 2.1] own\n";
        let r = parse_rules(t);
        assert!(
            r.contains("A 4.3") && r.contains("B 4.3") && r.contains("C 2.1"),
            "{r:?}"
        );
        assert!(!r.contains("4.3"));
    }

    #[test]
    fn refs_lists_and_ranges() {
        assert_eq!(
            keys(".md 3.5, 9, 9.2, 9.3b, 9.3c"),
            ["3.5", "9", "9.2", "9.3b", "9.3c"]
        );
        assert_eq!(keys(" C 2.8 step 3"), ["C 2.8"]);
        assert_eq!(keys(" R18-R22: text"), ["R18", "R19", "R20", "R21", "R22"]);
        assert_eq!(keys(".md DJ-01-DJ-03)"), ["DJ1", "DJ2", "DJ3"]);
        assert_eq!(keys(" A 2.1-2.2"), ["A 2.1", "A 2.2"]);
        assert_eq!(keys(".md 2-3)"), ["2", "3"]);
        assert_eq!(keys(" 6.1 R11: x"), ["6.1", "R11"]);
        assert_eq!(keys(" says nothing"), Vec::<String>::new());
        assert_eq!(keys(" 6.1 steps"), ["6.1"]);
    }

    #[test]
    fn range_expansion_edges() {
        let a = parse_item("DJ-01").unwrap().0;
        let b = parse_item("DJ-04").unwrap().0;
        assert_eq!(expand_range(&a, &b).len(), 4);
        assert_eq!(
            expand_range(&b, &a).len(),
            2,
            "backwards range keeps both ends"
        );
        let c = parse_item("3.5").unwrap().0;
        let d = parse_item("4.1").unwrap().0;
        assert_eq!(
            expand_range(&c, &d).len(),
            2,
            "different heads keep both ends"
        );
        assert_eq!(
            expand_range(&parse_item("5.1").unwrap().0, &parse_item("5.3").unwrap().0).len(),
            3
        );
    }

    fn specs() -> Vec<String> {
        vec!["gps-complete".to_string()]
    }

    #[test]
    fn name_boundary_and_other_specs() {
        assert!(find_cites("see gps.md 3.4 and xgps-complete 3", &specs()).is_empty());
        assert_eq!(find_cites("(gps-complete.md 15.1)", &specs()).len(), 1);
    }

    fn spec_map(rules: &[(&str, &[&str])]) -> BTreeMap<String, Spec> {
        rules
            .iter()
            .map(|(n, r)| {
                (
                    n.to_string(),
                    Spec {
                        name: n.to_string(),
                        rules: r.iter().map(|s| s.to_string()).collect(),
                    },
                )
            })
            .collect()
    }

    /// Scan files (path, text) and credit them; returns counts and the uncredited reasons.
    fn run(
        files: &[(&str, &str)],
        m: &BTreeMap<String, Spec>,
    ) -> (BTreeMap<String, Counts>, Vec<Unresolved>) {
        let names: Vec<String> = m.keys().cloned().collect();
        let mut calls = CallIndex::default();
        let infos: Vec<FileInfo> = files
            .iter()
            .enumerate()
            .map(|(i, (p, t))| {
                let fi = analyze(t, p.contains("/tests/"));
                calls.add(i as u32, &fi);
                fi
            })
            .collect();
        let (mut counts, mut bad) = (BTreeMap::new(), Vec::new());
        for (i, ((p, t), fi)) in files.iter().zip(&infos).enumerate() {
            let ctx: BTreeMap<String, Spec> = m
                .iter()
                .filter(|(k, _)| t.contains(k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let cites = scan(fi, &names, &ctx);
            credit(i as u32, p, &cites, m, &calls, &mut counts, &mut bad);
        }
        (counts, bad)
    }

    fn set(c: &BTreeSet<String>) -> Vec<&str> {
        c.iter().map(String::as_str).collect()
    }

    fn gps() -> BTreeMap<String, Spec> {
        spec_map(&[(
            "gps-complete",
            &["3.5", "4", "5", "6", "7", "8", "9", "10", "11"],
        )])
    }

    #[test]
    fn stub_open_and_run_lines_credit_nothing() {
        let src = "/// gps-complete 3.5 STUB until the reader pass\nfn a() {}\n\
                   /// Open and not built: gps-complete 4\nfn b() {}\n\
                   /// OPEN: RUN SW-1 decides gps-complete 5\nfn c() {}\n\
                   /// Stays a guess for now:\n/// TODO wire it\n/// gps-complete 6\nfn d() {}\n\
                   /// gps-complete 7 (left out of this round)\nfn e() {}\n\
                   /// gps-complete 8\nfn f() {}\n";
        assert!(scan::is_negated("RUN TE-R5 decides") && !scan::is_negated("run the step"));
        let (c, bad) = run(&[("a.rs", src)], &gps());
        assert_eq!(set(&c["gps-complete"].implemented), ["8"]);
        assert_eq!(bad.iter().filter(|b| b.why == "open").count(), 5);
    }

    #[test]
    fn rule_list_is_rule_rows_only() {
        let t = "# Spec\n## 0.1 Acceptance numbers\n| A01 | worked |\n### 0.2 nested acceptance row\n\
                 ## 4. HUD\n### 4.1 Clock\n### 4.2 Mass\n## 8 Speed\n### 11.1 Pass 2026-12-10 night\n\
                 ## 9. Open checks (queued)\n| CM-1 | log slot 0 |\n### 9.1 inside open checks\n\
                 ## 10. Sun (T)\n- **T1** Clock hours\n- **T2** Day\n## 12. Worked examples\n| R1 | a.rs |\n## 13 Last\n## 14 Acceptance and piece count [code]\n";
        let r = parse_rules_with(t, &["T"]);
        let v: Vec<&str> = r.iter().map(String::as_str).collect();
        assert_eq!(v, ["13", "14", "4.1", "4.2", "8", "T1", "T2"]);
        let r = parse_rules_with(t, bullet_prefixes("sky-weather-complete"));
        assert!(r.contains("T1") && !r.contains("10"), "{r:?}");
        assert!(
            bullet_prefixes("cameras-mirrors-complete")
                .iter()
                .all(|p| *p != "CM")
        );
    }

    #[test]
    fn tested_needs_an_assert_that_always_runs() {
        let src = "fn check(x: u32) { assert_eq!(x, 5); }\nfn guarded() { let Some(_d) = None::<u8> else { return }; assert!(true); }\n\
                   #[cfg(test)]\nmod tests {\n    use super::*;\n    // gps-complete 9: fixture helper\n    fn fixture() -> u32 { 5 }\n\
                   \x20   #[test]\n    fn direct() {\n        // gps-complete 3.5\n        assert_eq!(fixture(), 5);\n    }\n\
                   \x20   // gps-complete 4 above the test\n    #[test]\n    fn helper() {\n        check(5);\n    }\n\
                   \x20   #[test]\n    fn install_only() {\n        // gps-complete 5\n        if std::env::var(\"X\").is_err() {\n            return;\n        }\n        assert!(true);\n    }\n\
                   \x20   #[test]\n    fn guarded_helper() {\n        // gps-complete 6\n        guarded();\n    }\n\
                   \x20   #[test]\n    #[ignore]\n    fn ignored() {\n        // gps-complete 7\n        assert!(true);\n    }\n\
                   \x20   #[test]\n    fn no_assert() {\n        // gps-complete 8\n        let _ = fixture();\n    }\n}\n";
        let (c, bad) = run(&[("a.rs", src)], &gps());
        assert_eq!(set(&c["gps-complete"].tested), ["3.5", "4"]);
        let why = |l: usize| bad.iter().find(|b| b.line == l).map(|b| b.why);
        assert_eq!(why(6), Some("test-helper"));
        assert_eq!(why(20), Some("test-no-assert"), "{bad:?}");
        assert_eq!(why(28), Some("test-no-assert"));
        assert_eq!(why(34), Some("test-no-assert"), "ignored");
        assert_eq!(why(39), Some("test-no-assert"));
    }

    #[test]
    fn one_test_credits_at_most_the_cap() {
        let src = "#[test]\nfn t() {\n    // gps-complete 4, 5, 6, 7, 8\n    // gps-complete 9\n    assert!(true);\n}\n";
        let (c, bad) = run(&[("crates/x/tests/t.rs", src)], &gps());
        assert_eq!(c["gps-complete"].tested.len(), TEST_ID_CAP);
        assert_eq!(set(&c["gps-complete"].tested), ["4", "5"]);
        assert!(bad.iter().any(|b| b.why == "capped" && b.line == 4));
    }

    #[test]
    fn only_item_docs_count_as_implemented() {
        let src = "//! gps-complete 3.5 module header\n/// gps-complete 4\npub mod sub;\n\
                   /// gps-complete 5\n#[derive(Debug)]\npub(crate) struct S {\n    /// gps-complete 6\n    pub x: f32,\n}\n\
                   fn g() {\n    let _ = 1; // gps-complete 7\n    let _s = \"gps-complete 8\";\n}\n\
                   /// gps-complete 9\n#[allow(dead_code)]\nfn h() {}\n/// gps-complete 10\nimpl<T: Copy> Into<u8> for S {}\n";
        let (c, bad) = run(&[("a.rs", src)], &gps());
        assert_eq!(set(&c["gps-complete"].implemented), ["10", "5"]);
        let why = |l: usize| bad.iter().find(|b| b.line == l).map(|b| b.why);
        assert_eq!(
            [why(1), why(2), why(7), why(11), why(12), why(14)],
            [
                Some("not-doc"),
                Some("not-item"),
                Some("not-item"),
                Some("not-doc"),
                None,
                Some("dead-code")
            ]
        );
        let (c, _) = run(
            &[(
                "b.rs",
                "#![allow(dead_code)]\n/// gps-complete 4\nfn a() {}\n",
            )],
            &gps(),
        );
        assert!(!c.contains_key("gps-complete"));
        assert_eq!(scan::item_of("pub const fn foo() {"), Some("foo".into()));
        assert_eq!(
            scan::item_of("impl<'a> Trait for Bar<'a> {"),
            Some("Bar".into())
        );
    }

    #[test]
    fn bare_ids_only_with_the_spec_named_on_the_line() {
        let m = spec_map(&[
            ("vegetation-complete", &["R19", "R20", "R30", "R31", "MS1"]),
            ("sound-complete", &["MS1", "MS2"]),
            ("truck-dealer-complete", &["R5"]),
        ]);
        let src = "//! vegetation-complete and truck-dealer-complete live here\n\
                   /// R19 and R30-31 (vegetation-complete); MS-1 is shared, MS-2 is sound; ZZ9\nfn a() {}\n\
                   /// R20 alone\nfn b() {}\n/// economy D-R5 bank rule\nfn c() {}\n";
        let (c, _) = run(&[("f.rs", src)], &m);
        assert_eq!(
            set(&c["vegetation-complete"].implemented),
            ["MS1", "R19", "R30", "R31"]
        );
        assert!(!c.contains_key("sound-complete") && !c.contains_key("truck-dealer-complete"));
    }

    #[test]
    fn wired_needs_a_non_test_caller() {
        let lib = "/// gps-complete 4\npub fn used() {}\n/// gps-complete 5\npub fn test_only() {}\n\
                   /// gps-complete 6\npub fn self_only() { self_only() }\n";
        let app = "use lib::used;\nfn main() { used(); }\n#[cfg(test)]\nmod tests {\n    fn t() { super::test_only(); }\n}\n";
        let (c, _) = run(
            &[("crates/l/src/lib.rs", lib), ("crates/a/src/main.rs", app)],
            &gps(),
        );
        let g = &c["gps-complete"];
        assert_eq!(set(&g.implemented), ["4", "5", "6"]);
        assert_eq!(set(&g.wired), ["4"]);
    }

    #[test]
    fn literals_do_not_break_brace_counting() {
        let src = "fn a() {\n    let s = r#\"{ \"quoted\" }}\"#;\n    let m = \"multi\n    }} line\";\n    let c = '{';\n}\n\
                   #[test]\nfn t() {\n    // gps-complete 4\n    assert!(true);\n}\n";
        let fi = analyze(src, false);
        assert_eq!(fi.fns[0].end, 5);
        let (c, _) = run(&[("a.rs", src)], &gps());
        assert_eq!(set(&c["gps-complete"].tested), ["4"]);
    }

    #[test]
    fn baseline_reads_three_or_four_columns() {
        let base = parse_baseline("a\t5\t2\t3\nb\t1\t1\n");
        assert_eq!(base["b"], (1, 1, 0));
        let now = parse_baseline("a\t5\t1\t2\n");
        assert_eq!(
            drops(&base, &now),
            [
                "a: tested 2 -> 1",
                "a: wired 3 -> 2",
                "b: implemented 1 -> 0",
                "b: tested 1 -> 0"
            ]
        );
    }
}

/// A rule defined at the start of a bullet, numbered item or plain line: `- **TP-12** text`, `TP-12: text`.
fn bullet_rule(line: &str) -> Option<Item> {
    let mut t = line.trim_start();
    loop {
        let n = t.len();
        t = t.trim_start_matches(['-', '*', '`', '[', ' ']);
        let d = t.bytes().take_while(|c| c.is_ascii_digit()).count();
        if d > 0 && t[d..].starts_with(". ") {
            t = &t[d + 2..];
        }
        if t.len() == n {
            break;
        }
    }
    let (it, n) = parse_item(t)?;
    if it.prefix.is_empty() || !it.sep.is_empty() {
        return None;
    }
    let body = &t[n..];
    if body.is_empty()
        || body.starts_with([
            ' ', ':', '.', ')', ']', '`', '*', '|', '\u{2014}', '\u{2013}',
        ])
    {
        Some(it)
    } else {
        None
    }
}
