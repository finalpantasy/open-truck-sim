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
/// Specs not listed here count tables and numbered headings only.
pub fn bullet_prefixes(spec: &str) -> &'static [&'static str] {
    match spec {
        "cameras-complete" => &["ICL", "ICD", "ICP", "ICM", "ICR", "ICH", "HL", "AC"],
        "cameras-mirrors-complete" => &["CM", "R"],
        "damage-complete" => &["DC", "DMG"],
        "new-game-options-complete" => &["NGO", "NGOD", "NGOF", "NGOR", "NGOP", "NGOS", "NGOA"],
        "sky-weather-complete" => &["SW"],
        "sound-complete" => &["SC", "MS", "VL"],
        "tolls-enforcement-complete" => &["TER", "TGR", "FINE", "O", "T", "F", "G", "B", "M"],
        "truck-physics-complete" => &["TP", "IS"],
        "save-format-complete" => &["SFC"],
        "vegetation-complete" => &["R", "V", "VEGC"],
        "desktop-jobs-complete" => &["R"],
        "roads-complete" => &["R", "O"],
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

/// Rule keys with the 0-based line that defines each (a range row yields several keys on one line).
pub fn parse_rule_defs(text: &str, bullets: &[&str]) -> Vec<(String, usize)> {
    let mut rules = Vec::new();
    let mut part = String::new();
    for (ln, line) in text.lines().enumerate() {
        if let Some(h) = line.strip_prefix('#') {
            let level = 1 + h.bytes().take_while(|c| *c == b'#').count();
            let h = h.trim_start_matches('#').trim_start();
            if level == 1
                && let Some(p) = part_letter(h)
            {
                part = p;
            }
            let h = h.strip_prefix('[').unwrap_or(h);
            let (own, body) = match parse_item(h) {
                Some((it, n)) => (it, &h[n..]),
                None => continue,
            };
            let ok_end = body.is_empty() || body.starts_with([']', '.', ':', ' ', ')']);
            if !ok_end {
                continue;
            }
            let mut it = own;
            if it.prefix.is_empty() && !part.is_empty() {
                it.prefix = part.clone();
                it.sep = " ";
            }
            rules.push((it.key(), ln));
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
    rules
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

/// One citation of a spec on one source line.
#[derive(Clone, Debug)]
pub struct Cite {
    pub spec: String,
    pub items: Vec<Item>,
    pub line: usize,
    pub tested: bool,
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

/// Replace string and char literals and comments by spaces so brace counting sees code only.
fn code_only(line: &str, in_block: &mut bool) -> String {
    let b: Vec<char> = line.chars().collect();
    let mut o = String::new();
    let mut i = 0;
    while i < b.len() {
        if *in_block {
            if b[i] == '*' && b.get(i + 1) == Some(&'/') {
                *in_block = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        match b[i] {
            '/' if b.get(i + 1) == Some(&'/') => break,
            '/' if b.get(i + 1) == Some(&'*') => {
                *in_block = true;
                i += 2;
            }
            '"' => {
                i += 1;
                while i < b.len() && b[i] != '"' {
                    i += if b[i] == '\\' { 2 } else { 1 };
                }
                i += 1;
            }
            '\'' => {
                if b.get(i + 2) == Some(&'\'') {
                    i += 3;
                } else if b.get(i + 1) == Some(&'\\') {
                    let e = b[i + 2..]
                        .iter()
                        .position(|c| *c == '\'')
                        .map(|p| i + 3 + p);
                    i = e.unwrap_or(i + 1);
                } else {
                    o.push('\'');
                    i += 1;
                }
            }
            c => {
                o.push(c);
                i += 1;
            }
        }
    }
    o
}

fn is_test_attr(t: &str) -> bool {
    t.starts_with("#[test]")
        || t.starts_with("#[cfg(test)]")
        || t.starts_with("#[cfg(all(test")
        || t.contains("::test]")
}

/// Citations in one source file. `path_is_test`: file under `tests/` or named `tests.rs` / `*_tests.rs`.
/// A citation counts as tested inside a `#[test]` fn or `#[cfg(test)]` item, or in the comment block right above one.
pub fn scan_source(text: &str, path_is_test: bool, specs: &[String]) -> Vec<Cite> {
    scan_source_ctx(text, path_is_test, specs, &BTreeMap::new())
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

/// [`scan_source`] plus file-context citations: `ctx` holds the specs this file names (empty: none).
pub fn scan_source_ctx(
    text: &str,
    path_is_test: bool,
    specs: &[String],
    ctx: &BTreeMap<String, Spec>,
) -> Vec<Cite> {
    let mut cites: Vec<Cite> = Vec::new();
    let mut depth: i32 = 0;
    let mut region: Option<i32> = None;
    let mut pending = false;
    let mut block: Vec<usize> = Vec::new();
    let mut in_block = false;
    for (ln, line) in text.lines().enumerate() {
        let t = line.trim_start();
        let is_comment = t.starts_with("//");
        let is_attr = t.starts_with("#[") || t.starts_with("#![");
        let mut tested_here = path_is_test || region.is_some() || pending;
        if is_attr && is_test_attr(t) {
            pending = true;
            tested_here = true;
            for &i in &block {
                cites[i].tested = true;
            }
        }
        let code = if is_comment {
            String::new()
        } else {
            code_only(line, &mut in_block)
        };
        if !is_comment && !is_attr && !code.trim().is_empty() {
            block.clear();
        } else if t.is_empty() {
            block.clear();
        }
        if !is_attr {
            for c in code.chars() {
                match c {
                    '{' => {
                        if pending && region.is_none() {
                            region = Some(depth);
                            pending = false;
                            tested_here = true;
                        }
                        depth += 1;
                    }
                    '}' => {
                        depth -= 1;
                        if region == Some(depth) {
                            region = None;
                        }
                    }
                    ';' if pending && region.is_none() && depth >= 0 => pending = false,
                    _ => {}
                }
            }
        }
        let mut found = find_cites(line, specs);
        if !ctx.is_empty()
            && let Some(at) = line.find("//")
        {
            found.extend(context_cites(&line[at..], ctx));
        }
        for (spec, items) in found {
            cites.push(Cite {
                spec,
                items,
                line: ln + 1,
                tested: tested_here,
            });
            if is_comment {
                block.push(cites.len() - 1);
            }
        }
    }
    cites
}

/// Counts for one spec.
#[derive(Clone, Debug, Default)]
pub struct Counts {
    pub rules: usize,
    pub implemented: BTreeSet<String>,
    pub tested: BTreeSet<String>,
}

/// A citation that credited nothing: `no-id` (spec named, no item parsed), `unknown` (item not a rule of the
/// spec), `ambiguous` (bare number matching several parts).
#[derive(Clone, Debug)]
pub struct Unresolved {
    pub file: String,
    pub line: usize,
    pub spec: String,
    pub why: &'static str,
}

/// Credit `cites` (one file) against `specs`.
pub fn credit(
    file: &str,
    cites: &[Cite],
    specs: &BTreeMap<String, Spec>,
    counts: &mut BTreeMap<String, Counts>,
    bad: &mut Vec<Unresolved>,
) {
    for c in cites {
        let Some(sp) = specs.get(&c.spec) else {
            continue;
        };
        if c.items.is_empty() {
            bad.push(Unresolved {
                file: file.into(),
                line: c.line,
                spec: c.spec.clone(),
                why: "no-id",
            });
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
                credited = true;
                let e = counts.entry(c.spec.clone()).or_default();
                if c.tested {
                    e.tested.insert(k)
                } else {
                    e.implemented.insert(k)
                };
            }
        }
        if !credited {
            bad.push(Unresolved {
                file: file.into(),
                line: c.line,
                spec: c.spec.clone(),
                why,
            });
        }
    }
}

/// Baseline file: `spec\timplemented\ttested` per line.
pub fn parse_baseline(text: &str) -> BTreeMap<String, (usize, usize)> {
    let mut m = BTreeMap::new();
    for l in text.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() == 3
            && let (Ok(a), Ok(b)) = (f[1].parse(), f[2].parse())
        {
            m.insert(f[0].to_string(), (a, b));
        }
    }
    m
}

/// Every drop against the baseline, one line each.
pub fn drops(
    base: &BTreeMap<String, (usize, usize)>,
    now: &BTreeMap<String, (usize, usize)>,
) -> Vec<String> {
    let mut v = Vec::new();
    for (k, (bi, bt)) in base {
        let (ni, nt) = now.get(k).copied().unwrap_or((0, 0));
        if ni < *bi {
            v.push(format!("{k}: implemented {bi} -> {ni}"));
        }
        if nt < *bt {
            v.push(format!("{k}: tested {bt} -> {nt}"));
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
    fn bare_ids_credit_by_file_context() {
        let mk = |n: &str, r: &[&str]| {
            (
                n.to_string(),
                Spec {
                    name: n.into(),
                    rules: r.iter().map(|s| s.to_string()).collect(),
                },
            )
        };
        let m: BTreeMap<String, Spec> = [
            mk("vegetation-complete", &["R19", "R20", "R30", "R31", "MS1"]),
            mk("sound-complete", &["MS1", "MS2"]),
        ]
        .into_iter()
        .collect();
        let src = "//! vegetation-complete\n// R19, R20 and R30-31; MS-1 is shared, MS-2 is sound; ZZ9\n\n#[test]\nfn t() {\n    // R30\n}\n";
        let names: Vec<String> = m.keys().cloned().collect();
        let cites = scan_source_ctx(src, false, &names, &m);
        let (mut counts, mut bad) = (BTreeMap::new(), Vec::new());
        credit("f.rs", &cites, &m, &mut counts, &mut bad);
        let v = &counts["vegetation-complete"];
        assert_eq!(
            v.implemented.iter().cloned().collect::<Vec<_>>(),
            ["R19", "R20", "R30", "R31"]
        );
        assert_eq!(v.tested.iter().cloned().collect::<Vec<_>>(), ["R30"]);
        assert_eq!(
            counts["sound-complete"]
                .implemented
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            ["MS2"]
        );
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
        for k in ["DJ1", "QJ7", "A1", "BR6", "A 2.1", "3", "3.5", "4.8b"] {
            assert!(r.contains(k), "missing {k}: {r:?}");
        }
        assert_eq!(r.len(), 8, "{r:?}");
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
    fn scanner_splits_test_and_implementation() {
        let src = "/// gps-complete.md 3.5 rule\nfn a() {\n    let _ = \"}\"; // gps-complete.md 4\n}\n\n\
                   #[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n        // gps-complete.md 5\n    }\n}\n\
                   // gps-complete.md 6\n#[test]\nfn above() {}\nfn after() {} // gps-complete.md 7\n";
        let c = scan_source(src, false, &specs());
        let flag = |n: &str| c.iter().find(|x| x.items[0].num == n).unwrap().tested;
        assert!(!flag("3.5") && !flag("4"), "implementation cites");
        assert!(flag("5"), "inside test mod");
        assert!(flag("6"), "comment block above a #[test] fn");
        assert!(!flag("7"), "after the test region closed");
        assert!(
            scan_source("// gps-complete 1", true, &specs())[0].tested,
            "tests/ file"
        );
    }

    #[test]
    fn name_boundary_and_other_specs() {
        assert!(find_cites("see gps.md 3.4 and xgps-complete 3", &specs()).is_empty());
        assert_eq!(find_cites("(gps-complete.md 15.1)", &specs()).len(), 1);
    }

    #[test]
    fn credit_and_baseline() {
        let mut m = BTreeMap::new();
        m.insert(
            "gps-complete".to_string(),
            Spec {
                name: "gps-complete".into(),
                rules: ["3.5", "A 4.3", "B 4.3", "9"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
            },
        );
        let src = "// gps-complete 3.5, 9\n// gps-complete 4.3\n// gps-complete 77\n// gps-complete nothing\n\n#[test]\nfn t() { // gps-complete 9\n}\n";
        let cites = scan_source(src, false, &specs());
        let (mut counts, mut bad) = (BTreeMap::new(), Vec::new());
        credit("f.rs", &cites, &m, &mut counts, &mut bad);
        let c = &counts["gps-complete"];
        assert_eq!((c.implemented.len(), c.tested.len()), (2, 1));
        let whys: Vec<_> = bad.iter().map(|b| b.why).collect();
        assert_eq!(whys, ["ambiguous", "unknown", "no-id"]);
        let base = parse_baseline("a\t5\t2\nb\t1\t1\n");
        let now = parse_baseline("a\t5\t1\n");
        assert_eq!(
            drops(&base, &now),
            [
                "a: tested 2 -> 1",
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
