//! `wts-parity --gaps SPEC`: per rule of one spec, what is left to do and where to look.
//! Status: `uncited` (no source cites the rule), `cited-not-tested` (cited outside tests only), `not-wired` (tested, but
//! no cited item has a non-test caller), `open-stub` (the rule is
//! tagged `[open`). Candidates: source files ranked by hits of the rule's key tokens (identifiers, numbers, long words)
//! from its spec lines, weighted by how rare the token is across the files (an inverted index built in one pass).

use crate::{Counts, parse_rule_defs};
use std::collections::{BTreeMap, HashMap, HashSet};

/// One rule of a spec with what the ranking needs.
#[derive(Clone, Debug, PartialEq)]
pub struct RuleInfo {
    pub key: String,
    pub tag: String,
    pub title: String,
    pub terms: Vec<String>,
}

/// Tokens of a text: lowercase runs of `[a-z0-9_.]`, numbers normalized (`600.0` and `600.` read `600`), plus the
/// `_` parts (4 or more letters) of identifiers.
pub fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for run in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.')) {
        let run = run.trim_matches('.');
        if run.len() < 3 {
            continue;
        }
        let low = run.to_ascii_lowercase();
        if low.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
            let n = if low.contains('.') {
                low.trim_end_matches('0').trim_end_matches('.').to_string()
            } else {
                low
            };
            if n.len() >= 3 {
                out.push(n);
            }
            continue;
        }
        if low.contains('.') {
            for p in low.split('.') {
                if p.len() >= 4 {
                    out.push(p.to_string());
                }
            }
            continue;
        }
        if low.contains('_') {
            for p in low.split('_') {
                if p.len() >= 4 && !p.bytes().any(|c| c.is_ascii_digit()) {
                    out.push(p.to_string());
                }
            }
            out.push(low);
        } else if low.len() >= 6 || low.bytes().any(|c| c.is_ascii_digit()) && low.len() >= 3 {
            out.push(low);
        }
    }
    out
}

/// Tags found in `lines`: `code`, `data`, `measured`, `open`, in order, joined with `+`.
fn tag_of(lines: &[&str]) -> String {
    let mut found: Vec<&str> = Vec::new();
    for l in lines {
        let mut rest = *l;
        while let Some(i) = rest.find('[') {
            rest = &rest[i + 1..];
            for t in ["code", "data", "measured", "open"] {
                if rest.starts_with(t) && !found.contains(&t) {
                    found.push(t);
                }
            }
        }
    }
    if found.contains(&"open") {
        "open".into()
    } else if found.is_empty() {
        "-".into()
    } else {
        found.join("+")
    }
}

fn title_of(line: &str) -> String {
    let t = line.trim().trim_start_matches(['#', '|', '-', '*', ' ']);
    let cells: Vec<&str> = t
        .split('|')
        .map(|c| c.trim().trim_matches(['*', '`']).trim())
        .collect();
    let mut s = if line.trim_start().starts_with('|') && cells.len() > 1 && !cells[1].is_empty() {
        cells[1].to_string()
    } else {
        cells[0].to_string()
    };
    for t in ["[code]", "[data]", "[measured]", "[open]"] {
        s = s.replace(t, "");
    }
    let s = s.trim_matches(['+', ' ']).to_string();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > 70 {
        format!("{}...", s.chars().take(67).collect::<String>())
    } else {
        s
    }
}

/// Rules of a spec text, first definition of each key, in spec order.
pub fn rule_infos(text: &str, bullets: &[&str]) -> Vec<RuleInfo> {
    let lines: Vec<&str> = text.lines().collect();
    let defs = parse_rule_defs(text, bullets);
    let starts: HashSet<usize> = defs.iter().map(|d| d.1).collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (key, ln) in &defs {
        if !seen.insert(key.clone()) {
            continue;
        }
        let mut end = *ln + 1;
        while end < lines.len()
            && end < ln + 13
            && !starts.contains(&end)
            && !lines[end].starts_with('#')
        {
            end += 1;
        }
        let body = &lines[*ln..end];
        let tag = tag_of(&body[..body.len().min(7)]);
        let mut terms: Vec<String> = Vec::new();
        for t in tokens(&body.join(" ")) {
            if !terms.contains(&t) {
                terms.push(t);
            }
        }
        terms.truncate(30);
        out.push(RuleInfo {
            key: key.clone(),
            tag,
            title: title_of(lines[*ln]),
            terms,
        });
    }
    out
}

/// `*` matches any run of characters (including `/`); everything else is literal.
pub fn glob_match(pat: &str, s: &str) -> bool {
    let p: Vec<&str> = pat.split('*').collect();
    if p.len() == 1 {
        return pat == s;
    }
    let Some(mut rest) = s.strip_prefix(p[0]) else {
        return false;
    };
    for mid in &p[1..p.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    rest.ends_with(p[p.len() - 1])
}

/// Inverted index over source files: token to (file index, count).
#[derive(Default)]
pub struct Index {
    pub files: Vec<String>,
    post: HashMap<String, Vec<(u32, u32)>>,
}

impl Index {
    pub fn add(&mut self, name: &str, text: &str) {
        let id = self.files.len() as u32;
        self.files.push(name.to_string());
        let mut c: HashMap<String, u32> = HashMap::new();
        for t in tokens(text) {
            *c.entry(t).or_default() += 1;
        }
        for (t, n) in c {
            self.post.entry(t).or_default().push((id, n));
        }
    }

    /// Top `n` files (matching `glob` when given) with their score for `terms`.
    pub fn top(&self, terms: &[String], glob: Option<&str>, n: usize) -> Vec<(String, u32)> {
        let total = self.files.len().max(1) as f64;
        let mut score: HashMap<u32, f64> = HashMap::new();
        let mut hits: HashMap<u32, u32> = HashMap::new();
        for t in terms {
            let Some(p) = self.post.get(t) else { continue };
            let w = (total / p.len() as f64).ln() + 0.1;
            for (f, c) in p {
                if glob.is_some_and(|g| !glob_match(g, &self.files[*f as usize])) {
                    continue;
                }
                *score.entry(*f).or_default() += w * (*c).min(5) as f64;
                *hits.entry(*f).or_default() += c;
            }
        }
        let mut v: Vec<(u32, f64)> = score.into_iter().collect();
        v.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap().then(a.0.cmp(&b.0)));
        v.into_iter()
            .take(n)
            .map(|(f, _)| (self.files[f as usize].clone(), hits[&f]))
            .collect()
    }
}

/// Output lines, one per gap rule, in spec order.
pub fn report(
    name: &str,
    rules: &[RuleInfo],
    counts: &Counts,
    idx: &Index,
    settled_only: bool,
    glob: Option<&str>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut by: BTreeMap<&str, usize> = BTreeMap::new();
    for r in rules {
        let status = if r.tag == "open" {
            "open-stub"
        } else if !counts.implemented.contains(&r.key) && !counts.tested.contains(&r.key) {
            "uncited"
        } else if !counts.tested.contains(&r.key) {
            "cited-not-tested"
        } else if !counts.wired.contains(&r.key) {
            "not-wired"
        } else {
            continue;
        };
        if settled_only && r.tag == "open" {
            continue;
        }
        *by.entry(status).or_default() += 1;
        let files: Vec<String> = idx
            .top(&r.terms, glob, 3)
            .into_iter()
            .map(|(f, n)| format!("{f}({n})"))
            .collect();
        out.push(format!(
            "{:<8} {:<16} {:<18} {} -> {}",
            r.key,
            status,
            r.tag,
            r.title,
            if files.is_empty() {
                "-".into()
            } else {
                files.join(" ")
            }
        ));
    }
    let sum: Vec<String> = by.iter().map(|(k, v)| format!("{v} {k}")).collect();
    out.insert(
        0,
        format!(
            "{name}: {} rules, gaps: {}",
            rules.len(),
            if sum.is_empty() {
                "none".into()
            } else {
                sum.join(", ")
            }
        ),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = "# Fixture\n\n### 2.1 Zones [code]\nThe spawn_min distance is 80 and remove_max is 800.\n\n### 2.2 Lanes [open] C-P1-3\nlane width unknown\n\n## Rows\n| R3 | Despawn timer [data] |\n| R4 | Tolerance [measured] |\n";

    #[test]
    fn rules_get_tag_title_terms() {
        let r = rule_infos(SPEC, &[]);
        let k: Vec<&str> = r.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(k, ["2.1", "2.2", "R3", "R4"]);
        assert_eq!(r[0].tag, "code");
        assert_eq!(r[0].title, "2.1 Zones");
        assert!(
            r[0].terms.contains(&"spawn_min".to_string())
                && r[0].terms.contains(&"800".to_string())
        );
        assert_eq!(r[1].tag, "open");
        assert_eq!(
            (r[2].tag.as_str(), r[2].title.as_str()),
            ("data", "Despawn timer")
        );
        assert_eq!(r[3].tag, "measured");
    }

    #[test]
    fn ranks_files_by_rare_tokens_and_glob() {
        let mut ix = Index::default();
        ix.add(
            "crates/a/src/zones.rs",
            "const SPAWN_MIN: f32 = 80.0; const REMOVE_MAX: f32 = 800.0; spawn_min spawn_min",
        );
        ix.add("crates/b/src/other.rs", "fn spawn() {} // 800 things");
        ix.add("crates/b/src/none.rs", "nothing here at all");
        let t = vec!["spawn_min".to_string(), "800".to_string()];
        let top = ix.top(&t, None, 3);
        assert_eq!(top[0].0, "crates/a/src/zones.rs");
        assert_eq!(top.len(), 2);
        let lane = ix.top(&t, Some("crates/b/*"), 3);
        assert_eq!(lane.len(), 1);
        assert_eq!(lane[0].0, "crates/b/src/other.rs");
    }

    #[test]
    fn status_and_settled_filter() {
        let rules = rule_infos(SPEC, &[]);
        let mut c = Counts::default();
        c.implemented.insert("2.1".into());
        c.implemented.insert("R3".into());
        c.tested.insert("R3".into());
        let mut nw = c.clone();
        nw.wired.clear();
        c.wired.insert("R3".into());
        let lines = report("fx", &rules, &nw, &Index::default(), false, None);
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("R3") && l.contains("not-wired")),
            "{lines:?}"
        );
        let ix = Index::default();
        let all = report("fx", &rules, &c, &ix, false, None);
        assert_eq!(all.len(), 4, "{all:?}");
        assert!(
            all[0].contains("1 cited-not-tested")
                && all[0].contains("1 open-stub")
                && all[0].contains("1 uncited")
        );
        assert!(all[1].starts_with("2.1") && all[1].contains("cited-not-tested"));
        assert!(all[2].contains("open-stub"));
        assert!(all[3].starts_with("R4") && all[3].contains("uncited"));
        let s = report("fx", &rules, &c, &ix, true, None);
        assert_eq!(s.len(), 3);
        assert!(!s.iter().any(|l| l.contains("open-stub")));
    }

    #[test]
    fn glob() {
        assert!(glob_match(
            "crates/wts-traffic*/*",
            "crates/wts-traffic-real/src/a.rs"
        ));
        assert!(!glob_match("crates/wts-ui/*", "crates/wts-app/src/a.rs"));
        assert!(glob_match("*.rs", "x/y.rs"));
    }
}
