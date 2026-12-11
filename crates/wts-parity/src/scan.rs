//! Source scanner: what one citation is worth.
//!
//! - Implemented: the cite sits in a `///` doc comment attached to an item (fn, struct, enum, const, static, impl,
//!   trait, type, union, macro), outside test code, in a module not marked `allow(dead_code)`. Module headers
//!   (`//!`), `mod` lines, plain `//` comments, strings and field or variant docs credit nothing.
//! - Tested: the cite sits in a `#[test]` fn (or the comment block right above it) that is not `#[ignore]` and
//!   runs an assert (directly, or through a same-file helper fn that asserts) before any `return`. A test that
//!   returns early when the install is missing tests nothing in a clean checkout. One test credits at most
//!   [`TEST_ID_CAP`] ids.
//! - Never: a line (or the rest of its comment block from that line on) saying STUB, OPEN, Open, TODO, not built,
//!   left out, or `RUN <id>`; cfg(test) helpers and fixtures; integration-test helper code.
//! - Wired: an implemented item whose name occurs in non-test code other than its own definition line (identifier
//!   index over every scanned file; `use`, `mod` and `impl` header lines do not count).

use crate::{Item, Spec, context_cites, find_cites};
use std::collections::{BTreeMap, HashMap};

/// Most rule ids one test fn credits as tested.
pub const TEST_ID_CAP: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum St {
    Code,
    Block(u32),
    Str,
    Raw(usize),
}

/// Strip literals and comments from one line. Returns the code bytes (literals and comments replaced by nothing)
/// and the byte offset of a `//` comment when the line has one. `st` carries block comments and strings across lines.
fn split_line(line: &str, st: &mut St) -> (String, Option<usize>) {
    let b = line.as_bytes();
    let mut o: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match *st {
            St::Block(n) => {
                if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                    *st = if n > 1 { St::Block(n - 1) } else { St::Code };
                    i += 2;
                } else if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                    *st = St::Block(n + 1);
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            St::Str => {
                if b[i] == b'\\' {
                    i += 2;
                } else {
                    if b[i] == b'"' {
                        *st = St::Code;
                    }
                    i += 1;
                }
                continue;
            }
            St::Raw(h) => {
                if b[i] == b'"'
                    && b.len() >= i + 1 + h
                    && b[i + 1..i + 1 + h].iter().all(|c| *c == b'#')
                {
                    *st = St::Code;
                    i += 1 + h;
                } else {
                    i += 1;
                }
                continue;
            }
            St::Code => {}
        }
        let c = b[i];
        let prev_ident = i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        match c {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                return (String::from_utf8_lossy(&o).into_owned(), Some(i));
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                *st = St::Block(1);
                i += 2;
            }
            b'r' if !prev_ident && matches!(b.get(i + 1), Some(b'"') | Some(b'#')) => {
                let h = b[i + 1..].iter().take_while(|c| **c == b'#').count();
                if b.get(i + 1 + h) == Some(&b'"') {
                    *st = St::Raw(h);
                    i += 2 + h;
                } else {
                    o.push(c);
                    i += 1;
                }
            }
            b'"' => {
                *st = St::Str;
                i += 1;
            }
            b'\'' => {
                let n = match b.get(i + 1) {
                    Some(b'\\') => b[i + 2..].iter().position(|c| *c == b'\'').map(|p| p + 3),
                    Some(&x) => {
                        let len = if x < 0x80 {
                            1
                        } else if x >= 0xF0 {
                            4
                        } else if x >= 0xE0 {
                            3
                        } else {
                            2
                        };
                        (b.get(i + 1 + len) == Some(&b'\'')).then_some(len + 2)
                    }
                    None => None,
                };
                match n {
                    Some(n) => i += n,
                    None => {
                        o.push(c);
                        i += 1;
                    }
                }
            }
            _ => {
                o.push(c);
                i += 1;
            }
        }
    }
    (String::from_utf8_lossy(&o).into_owned(), None)
}

/// One fn of a file: lines are 0-based.
#[derive(Clone, Debug, Default)]
pub struct FnSpan {
    pub name: String,
    /// First line of the attribute and comment block above the fn.
    pub head: usize,
    pub line: usize,
    pub end: usize,
    pub is_test: bool,
    pub ignored: bool,
    pub should_panic: bool,
    pub first_assert: Option<usize>,
    pub first_return: Option<usize>,
    pub calls: Vec<String>,
}

/// What [`analyze`] knows about one file.
pub struct FileInfo {
    pub lines: Vec<String>,
    pub code: Vec<String>,
    pub comment_at: Vec<Option<usize>>,
    /// Line is test code (test file, cfg(test) item, or test fn).
    pub test_line: Vec<bool>,
    pub fns: Vec<FnSpan>,
    /// The file carries `#![allow(dead_code)]` (or the caller marked it dead through its `mod` line).
    pub dead: bool,
}

fn idents(code: &str) -> impl Iterator<Item = (usize, &str)> {
    let b = code.as_bytes();
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < b.len() {
            if b[i].is_ascii_alphabetic() || b[i] == b'_' {
                let s = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                if s == 0 || !b[s - 1].is_ascii_digit() {
                    return Some((s, &code[s..i]));
                }
            } else {
                i += 1;
            }
        }
        None
    })
}

/// Line and column-free end of the block opened by the first `{` at or after `from` (0-based line). `None` when a
/// `;` comes first (declaration without body).
fn block_end(code: &[String], from: usize) -> Option<(usize, usize)> {
    let mut depth = 0i32;
    let mut open = None;
    for (ln, l) in code.iter().enumerate().skip(from) {
        for c in l.bytes() {
            match c {
                b'{' => {
                    if open.is_none() {
                        open = Some(ln);
                    }
                    depth += 1;
                }
                b'}' if open.is_some() => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((open.unwrap(), ln));
                    }
                }
                b';' if open.is_none() => return None,
                _ => {}
            }
        }
    }
    open.map(|o| (o, code.len().saturating_sub(1)))
}

fn is_attr(t: &str) -> bool {
    t.starts_with("#[") || t.starts_with("#![")
}

/// Start of the attribute / comment block directly above line `ln` (no blank line, no code line between).
fn head_of(lines: &[String], ln: usize) -> usize {
    let mut h = ln;
    while h > 0 {
        let t = lines[h - 1].trim_start();
        if t.starts_with("//") || is_attr(t) {
            h -= 1;
        } else {
            break;
        }
    }
    h
}

fn has_word(code: &str, w: &str) -> bool {
    idents(code).any(|(_, x)| x == w)
}

fn is_assert(code: &str) -> bool {
    idents(code).any(|(s, x)| {
        (x.contains("assert") || x == "panic" || x == "unreachable")
            && code[s + x.len()..].starts_with('!')
    })
}

/// Parse a file's structure: comments, test code, fns.
pub fn analyze(text: &str, path_is_test: bool) -> FileInfo {
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut st = St::Code;
    let (mut code, mut comment_at) = (Vec::new(), Vec::new());
    for l in &lines {
        let (c, at) = split_line(l, &mut st);
        code.push(c);
        comment_at.push(at);
    }
    let n = lines.len();
    let mut test_line = vec![path_is_test; n];
    let mut dead = false;
    // cfg(test) items and file-level attributes
    for (ln, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        if t.starts_with("#![cfg(test)]") {
            test_line.iter_mut().for_each(|x| *x = true);
        }
        if t.starts_with("#![allow(") && t.contains("dead_code") {
            dead = true;
        }
        if t.starts_with("#[cfg(test)]") || t.starts_with("#[cfg(all(test") {
            let mut j = ln + 1;
            while j < n
                && (is_attr(lines[j].trim_start()) || lines[j].trim_start().starts_with("//"))
            {
                j += 1;
            }
            let end = block_end(&code, j)
                .map(|e| e.1)
                .unwrap_or(j.min(n.saturating_sub(1)));
            for x in test_line.iter_mut().take(end + 1).skip(ln) {
                *x = true;
            }
        }
    }
    // fns
    let mut fns = Vec::new();
    for ln in 0..n {
        let c = &code[ln];
        let mut it = idents(c);
        let mut name = None;
        while let Some((_, w)) = it.next() {
            if w == "fn" {
                name = it.next().map(|(_, x)| x.to_string());
                break;
            }
        }
        let Some(name) = name else { continue };
        let Some((open, end)) = block_end(&code, ln) else {
            continue;
        };
        let head = head_of(&lines, ln);
        let attrs: Vec<&str> = lines[head..ln]
            .iter()
            .map(|l| l.trim_start())
            .filter(|t| is_attr(t))
            .collect();
        let is_test = attrs.iter().any(|a| {
            a.starts_with("#[test]")
                || a.contains("::test]")
                || a.contains("::test(")
                || a.starts_with("#[rstest")
        });
        let mut f = FnSpan {
            name,
            head,
            line: ln,
            end,
            is_test,
            ignored: attrs.iter().any(|a| a.starts_with("#[ignore")),
            should_panic: attrs.iter().any(|a| a.starts_with("#[should_panic")),
            ..Default::default()
        };
        for (j, cl) in code.iter().enumerate().take(end + 1).skip(open) {
            let body = if j == open {
                &cl[cl.find('{').unwrap_or(0)..]
            } else {
                cl.as_str()
            };
            if f.first_assert.is_none() && is_assert(body) {
                f.first_assert = Some(j);
            }
            if f.first_return.is_none() && has_word(body, "return") {
                f.first_return = Some(j);
            }
            for (s, w) in idents(body) {
                if body[s + w.len()..].starts_with('(') {
                    f.calls.push(w.to_string());
                }
            }
        }
        if is_test {
            for x in test_line.iter_mut().take(end + 1).skip(head) {
                *x = true;
            }
        }
        fns.push(f);
    }
    FileInfo {
        lines,
        code,
        comment_at,
        test_line,
        fns,
        dead,
    }
}

impl FileInfo {
    /// A fn asserts before any early `return`.
    fn fn_asserts(f: &FnSpan) -> bool {
        match (f.first_assert, f.first_return) {
            (Some(a), Some(r)) => a < r,
            (Some(_), None) => true,
            _ => false,
        }
    }

    /// The test fn really checks something whenever it runs.
    pub fn test_checks(&self, f: &FnSpan) -> bool {
        if f.ignored {
            return false;
        }
        if f.should_panic || Self::fn_asserts(f) {
            return true;
        }
        if f.first_assert.is_some() {
            return false; // an assert, but behind an early return
        }
        // no assert of its own: a same-file helper that asserts, called before any return
        let ret = f.first_return.unwrap_or(usize::MAX);
        (f.line..=f.end.min(ret)).any(|j| {
            idents(&self.code[j]).any(|(s, w)| {
                self.code[j][s + w.len()..].starts_with('(')
                    && self
                        .fns
                        .iter()
                        .any(|h| h.name == w && !h.is_test && Self::fn_asserts(h))
            })
        })
    }

    /// Innermost test fn whose span (with its head block) holds `ln`.
    fn test_at(&self, ln: usize) -> Option<usize> {
        self.fns
            .iter()
            .enumerate()
            .filter(|(_, f)| f.is_test && f.head <= ln && ln <= f.end)
            .max_by_key(|(_, f)| f.head)
            .map(|(i, _)| i)
    }

    /// The item a `///` doc line at `ln` documents: `Ok((name, item line))`, or `Err(reason)`.
    pub fn doc_item(&self, ln: usize) -> Result<(String, usize), &'static str> {
        let mut j = ln;
        let mut dead_attr = false;
        while j < self.lines.len() {
            let t = self.lines[j].trim_start();
            if t.starts_with("//") {
                j += 1;
            } else if is_attr(t) {
                if t.contains("dead_code") {
                    dead_attr = true;
                }
                j += 1;
            } else {
                break;
            }
        }
        if j >= self.lines.len() {
            return Err("not-item");
        }
        if dead_attr {
            return Err("dead-code");
        }
        item_of(&self.code[j]).map(|n| (n, j)).ok_or("not-item")
    }
}

/// Name of the item declared on `code` (one line of code), if it is an item other than `mod`.
pub fn item_of(code: &str) -> Option<String> {
    let mut t = code.trim_start();
    loop {
        let n = t.len();
        if let Some(r) = t.strip_prefix("pub(") {
            t = r.split_once(')').map(|x| x.1).unwrap_or(r).trim_start();
        }
        if t.starts_with("const fn ") {
            t = &t[6..];
        }
        for w in ["pub ", "async ", "unsafe ", "default ", "extern "] {
            if let Some(r) = t.strip_prefix(w) {
                t = r.trim_start();
            }
        }
        if t.len() == n {
            break;
        }
    }
    let mut it = idents(t);
    let (_, kw) = it.next()?;
    match kw {
        "fn" | "struct" | "enum" | "const" | "static" | "trait" | "type" | "union" => {
            let mut nx = it.next()?.1;
            if kw == "static" && nx == "mut" {
                nx = it.next()?.1;
            }
            Some(nx.to_string())
        }
        "macro_rules" => {
            let r = t.split_once('!')?.1;
            idents(r).next().map(|x| x.1.to_string())
        }
        "impl" => {
            let mut r = t.trim_start_matches("impl").trim_start();
            if r.starts_with('<') {
                let mut d = 0;
                let mut cut = r.len();
                for (i, c) in r.char_indices() {
                    match c {
                        '<' => d += 1,
                        '>' => {
                            d -= 1;
                            if d == 0 {
                                cut = i + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                r = &r[cut..];
            }
            let r = r.split_once(" for ").map(|x| x.1).unwrap_or(r);
            let r = r
                .split(['<', '{', ' ', '('])
                .find(|s| !s.is_empty())
                .unwrap_or("");
            idents(r).last().map(|x| x.1.to_string())
        }
        _ => None,
    }
}

/// Words and phrases that mark a cite as open or a stub.
pub fn is_negated(comment: &str) -> bool {
    for (s, w) in idents(comment) {
        if matches!(
            w,
            "STUB" | "Stub" | "stub" | "stubs" | "OPEN" | "Open" | "TODO" | "FIXME" | "unbuilt"
        ) {
            return true;
        }
        if w == "RUN"
            && comment[s + 3..].starts_with(' ')
            && comment[s + 4..].starts_with(|c: char| c.is_ascii_uppercase())
        {
            return true;
        }
    }
    let low = comment.to_ascii_lowercase();
    [
        "not built",
        "not yet built",
        "left out",
        "not implemented",
        "still open",
        "stays open",
        "is open",
        "open:",
    ]
    .iter()
    .any(|p| low.contains(p))
}

/// What one citation is worth.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Doc comment on an item: the item name and its 0-based line.
    Impl { item: String, item_line: usize },
    /// Inside test fn number `test` of this file, which checks something.
    Test { test: usize },
    /// Credits nothing, with the reason.
    Skip(&'static str),
}

/// One citation of a spec on one source line.
#[derive(Clone, Debug)]
pub struct Cite {
    pub spec: String,
    pub items: Vec<Item>,
    /// 1-based line.
    pub line: usize,
    pub kind: Kind,
}

/// Citations in one analyzed file. `ctx`: the specs this file names; a bare id credits a ctx spec only when that
/// spec's name is on the same line.
pub fn scan(fi: &FileInfo, specs: &[String], ctx: &BTreeMap<String, Spec>) -> Vec<Cite> {
    let mut out = Vec::new();
    let mut negated_block = false;
    for (ln, line) in fi.lines.iter().enumerate() {
        let Some(at) = fi.comment_at[ln] else {
            negated_block = false;
            continue;
        };
        let comment = &line[at..];
        let whole = line.trim_start().starts_with("//");
        if !whole {
            negated_block = false;
        }
        if is_negated(comment) {
            negated_block = whole;
            let found = find_cites(comment, specs);
            for (spec, items) in found {
                out.push(Cite {
                    spec,
                    items,
                    line: ln + 1,
                    kind: Kind::Skip("open"),
                });
            }
            continue;
        }
        let mut found = find_cites(comment, specs);
        let here: BTreeMap<String, Spec> = ctx
            .iter()
            .filter(|(k, _)| comment.contains(k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if !here.is_empty() {
            found.extend(context_cites(comment, &here));
        }
        if found.is_empty() {
            continue;
        }
        let kind = if negated_block {
            Kind::Skip("open")
        } else if let Some(t) = fi.test_at(ln) {
            if fi.test_checks(&fi.fns[t]) {
                Kind::Test { test: t }
            } else {
                Kind::Skip("test-no-assert")
            }
        } else if fi.test_line[ln] {
            Kind::Skip("test-helper")
        } else if !line.trim_start().starts_with("///") || line.trim_start().starts_with("////") {
            Kind::Skip("not-doc")
        } else if fi.dead {
            Kind::Skip("dead-code")
        } else {
            match fi.doc_item(ln) {
                Ok((item, item_line)) => Kind::Impl { item, item_line },
                Err(why) => Kind::Skip(why),
            }
        };
        for (spec, items) in found {
            out.push(Cite {
                spec,
                items,
                line: ln + 1,
                kind: kind.clone(),
            });
        }
    }
    out
}

/// Identifier occurrences in non-test code: name to (file id, 0-based line).
#[derive(Default)]
pub struct CallIndex {
    pub uses: HashMap<String, Vec<(u32, u32)>>,
}

impl CallIndex {
    pub fn add(&mut self, file: u32, fi: &FileInfo) {
        if fi.dead {
            return;
        }
        for (ln, c) in fi.code.iter().enumerate() {
            if fi.test_line[ln] {
                continue;
            }
            let t = c.trim_start();
            let t = match t.strip_prefix("pub(") {
                Some(r) => r.split_once(')').map(|x| x.1).unwrap_or(r).trim_start(),
                None => t.strip_prefix("pub ").unwrap_or(t),
            };
            if t.starts_with("use ") || t.starts_with("mod ") || t.starts_with("impl") {
                continue;
            }
            for (_, w) in idents(c) {
                self.uses
                    .entry(w.to_string())
                    .or_default()
                    .push((file, ln as u32));
            }
        }
    }

    /// `name` occurs in non-test code anywhere but its definition line.
    pub fn wired(&self, name: &str, file: u32, def_line: usize) -> bool {
        self.uses
            .get(name)
            .is_some_and(|v| v.iter().any(|&(f, l)| f != file || l as usize != def_line))
    }
}
