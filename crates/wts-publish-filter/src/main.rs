//! `wts-publish-filter <src-ref> <dst-ref> <patterns-file> <strip-file>`
//!
//! Rewrites every commit reachable from `src-ref`: when the root-tree entry `justfile` has a blob
//! with a line matching any ERE in the patterns file, that blob is replaced by the output of the
//! strip script (only `s/literal/literal/[g]` lines are supported; anything else is an error).
//! Everything else in each commit is copied byte for byte, so the result equals
//! `git filter-branch --index-filter` hash for hash. The pattern and strip files are never printed.
use flate2::{write::ZlibEncoder, Compression};
use regex::bytes::Regex;
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

type R<T> = Result<T, String>;

fn git_out(args: &[&str]) -> R<Vec<u8>> {
    let o = Command::new("git").args(args).output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!("git {:?} failed", args));
    }
    Ok(o.stdout)
}

struct Cat {
    child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
}
impl Cat {
    fn new() -> R<Cat> {
        let mut child = Command::new("git")
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let stdin = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Ok(Cat { child, stdin, out })
    }
    fn get(&mut self, hex: &str) -> R<Vec<u8>> {
        writeln!(self.stdin, "{hex}").map_err(|e| e.to_string())?;
        self.stdin.flush().map_err(|e| e.to_string())?;
        let mut head = String::new();
        self.out.read_line(&mut head).map_err(|e| e.to_string())?;
        let f: Vec<&str> = head.split_whitespace().collect();
        if f.len() != 3 {
            return Err(format!("object {hex} missing: {head}"));
        }
        let n: usize = f[2].parse().map_err(|_| "bad size".to_string())?;
        let mut buf = vec![0u8; n + 1];
        self.out.read_exact(&mut buf).map_err(|e| e.to_string())?;
        buf.pop();
        Ok(buf)
    }
}

struct Store {
    objdir: PathBuf,
}
impl Store {
    /// Writes a loose object (skipped when it already exists) and returns its hex id.
    fn put(&self, kind: &str, data: &[u8]) -> R<String> {
        let mut full = format!("{kind} {}\0", data.len()).into_bytes();
        full.extend_from_slice(data);
        let hex: String = Sha1::digest(&full).iter().map(|b| format!("{b:02x}")).collect();
        let dir = self.objdir.join(&hex[..2]);
        let path = dir.join(&hex[2..]);
        if path.exists() {
            return Ok(hex);
        }
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut z = ZlibEncoder::new(Vec::new(), Compression::fast());
        z.write_all(&full).map_err(|e| e.to_string())?;
        let bytes = z.finish().map_err(|e| e.to_string())?;
        let tmp = dir.join(format!("tmp_{}_{}", std::process::id(), &hex[2..]));
        std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        Ok(hex)
    }
}

/// Translates a POSIX ERE (grep -E) to the regex crate: inside a bracket expression a backslash is
/// a literal character in POSIX, so it is doubled.
fn ere_to_rust(p: &str) -> String {
    let c: Vec<char> = p.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] == '\\' && i + 1 < c.len() {
            out.push(c[i]);
            out.push(c[i + 1]);
            i += 2;
        } else if c[i] == '[' {
            out.push('[');
            i += 1;
            if i < c.len() && c[i] == '^' {
                out.push('^');
                i += 1;
            }
            if i < c.len() && c[i] == ']' {
                out.push_str("\\]");
                i += 1;
            }
            while i < c.len() && c[i] != ']' {
                if c[i] == '[' && i + 1 < c.len() && matches!(c[i + 1], ':' | '.' | '=') {
                    let close = [c[i + 1], ']'];
                    out.push('[');
                    out.push(c[i + 1]);
                    i += 2;
                    while i < c.len() && !(c[i] == close[0] && i + 1 < c.len() && c[i + 1] == ']') {
                        out.push(c[i]);
                        i += 1;
                    }
                    out.push(close[0]);
                    out.push(']');
                    i += 2;
                    continue;
                }
                if c[i] == '\\' {
                    out.push_str("\\\\");
                } else if c[i] == '[' {
                    out.push_str("\\[");
                } else {
                    out.push(c[i]);
                }
                i += 1;
            }
            out.push(']');
            i += 1;
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    out
}

struct Sub {
    from: Vec<u8>,
    to: Vec<u8>,
    global: bool,
}

fn parse_strip(text: &str) -> R<Vec<Sub>> {
    let mut subs = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let bad = || format!("pii-strip line {}: unsupported sed form", n + 1);
        let b = line.as_bytes();
        if b.len() < 4 || b[0] != b's' {
            return Err(bad());
        }
        let d = b[1];
        if d.is_ascii_alphanumeric() || d == b'\\' || d == b'&' {
            return Err(bad());
        }
        let parts: Vec<&[u8]> = b[2..].split(|x| *x == d).collect();
        if parts.len() != 3 {
            return Err(bad());
        }
        let (from, to, flags) = (parts[0], parts[1], parts[2]);
        // The regex part must be literal text: BRE metacharacters are rejected (| + ? ( ) { } are
        // literal in a BRE, so they are fine).
        if from.is_empty() || from.iter().any(|x| matches!(x, b'\\' | b'.' | b'*' | b'[' | b']' | b'^' | b'$')) {
            return Err(bad());
        }
        if to.iter().any(|x| matches!(x, b'\\' | b'&')) {
            return Err(bad());
        }
        let global = match flags {
            b"" => false,
            b"g" => true,
            _ => return Err(bad()),
        };
        subs.push(Sub { from: from.to_vec(), to: to.to_vec(), global });
    }
    if subs.is_empty() {
        return Err("pii-strip is empty".into());
    }
    Ok(subs)
}

fn find(h: &[u8], n: &[u8], from: usize) -> Option<usize> {
    if from > h.len() || h.len() - from < n.len() {
        return None;
    }
    h[from..].windows(n.len()).position(|w| w == n).map(|p| p + from)
}

/// sed applied to a whole blob: per line, in script order; a missing final newline stays missing.
fn sed(subs: &[Sub], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut lines = data.split(|b| *b == b'\n').peekable();
    while let Some(l) = lines.next() {
        let last = lines.peek().is_none();
        if last && l.is_empty() {
            break;
        }
        let mut cur = l.to_vec();
        for s in subs {
            let mut res = Vec::with_capacity(cur.len());
            let mut pos = 0;
            while let Some(p) = find(&cur, &s.from, pos) {
                res.extend_from_slice(&cur[pos..p]);
                res.extend_from_slice(&s.to);
                pos = p + s.from.len();
                if !s.global {
                    break;
                }
            }
            res.extend_from_slice(&cur[pos..]);
            cur = res;
        }
        out.extend_from_slice(&cur);
        if !last {
            out.push(b'\n');
        }
    }
    out
}

fn hex_to_raw(h: &str) -> Vec<u8> {
    (0..h.len() / 2).map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap()).collect()
}
fn raw_to_hex(r: &[u8]) -> String {
    r.iter().map(|b| format!("{b:02x}")).collect()
}

fn run() -> R<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 5 {
        return Err("usage: wts-publish-filter <src-ref> <dst-ref> <patterns-file> <strip-file>".into());
    }
    let pats_raw = std::fs::read(&a[3]).map_err(|e| format!("patterns: {e}"))?;
    let pats = String::from_utf8_lossy(&pats_raw);
    let mut res = Vec::new();
    for l in pats.lines().filter(|l| !l.is_empty()) {
        res.push(Regex::new(&ere_to_rust(l)).map_err(|_| "a pattern line does not compile".to_string())?);
    }
    if res.is_empty() {
        return Err("no patterns".into());
    }
    let strip_text = std::fs::read_to_string(&a[4]).map_err(|e| format!("strip: {e}"))?;
    let subs = parse_strip(&strip_text)?;

    let common = String::from_utf8_lossy(&git_out(&["rev-parse", "--git-common-dir"])?).trim().to_string();
    let store = Store { objdir: PathBuf::from(common).join("objects") };
    let list = git_out(&["rev-list", "--reverse", "--topo-order", "--parents", "--simplify-merges", &a[1]])?;
    let mut cat = Cat::new()?;

    let mut commit_map: HashMap<String, String> = HashMap::new();
    let mut tree_map: HashMap<String, String> = HashMap::new();
    let mut blob_map: HashMap<String, Option<String>> = HashMap::new();
    let (mut changed, mut total) = (0usize, 0usize);
    let mut tip = String::new();
    for line in String::from_utf8_lossy(&list).lines() {
        let ids: Vec<&str> = line.split(' ').collect();
        let old = ids[0];
        total += 1;
        let mut new_parents: Vec<String> = Vec::new();
        for p in &ids[1..] {
            let np = commit_map.get(*p).ok_or("parent not yet rewritten")?;
            if !new_parents.contains(np) {
                new_parents.push(np.clone());
            }
        }
        let raw = cat.get(old)?;
        let hdr_end = find(&raw, b"\n\n", 0).ok_or("commit without body")?;
        let header = &raw[..hdr_end];
        let mut new_raw = Vec::with_capacity(raw.len());
        let mut tree_new = String::new();
        let mut first = true;
        for hl in header.split(|b| *b == b'\n') {
            if !first && (hl.first() == Some(&b' ')) {
                // continuation of a multi-line header: copy unchanged
                new_raw.push(b'\n');
                new_raw.extend_from_slice(hl);
                continue;
            }
            if !first {
                new_raw.push(b'\n');
            }
            first = false;
            if let Some(t) = hl.strip_prefix(b"tree ") {
                let t = String::from_utf8_lossy(t).to_string();
                let nt = match tree_map.get(&t) {
                    Some(x) => x.clone(),
                    None => {
                        let nt = rewrite_tree(&mut cat, &store, &t, &res, &subs, &mut blob_map)?;
                        tree_map.insert(t.clone(), nt.clone());
                        nt
                    }
                };
                tree_new = nt.clone();
                new_raw.extend_from_slice(format!("tree {nt}").as_bytes());
                // parents come from the simplified list (filter-branch uses --simplify-merges)
                for np in &new_parents {
                    new_raw.extend_from_slice(format!("\nparent {np}").as_bytes());
                }
            } else if hl.starts_with(b"parent ") {
                // dropped: replaced by new_parents right after the tree line
                if !new_raw.is_empty() && new_raw.last() == Some(&b'\n') {
                    new_raw.pop();
                }
            } else if hl.starts_with(b"mergetag") || hl.starts_with(b"gpgsig") {
                return Err("signed commit: filter-branch would drop the signature; unsupported".into());
            } else {
                new_raw.extend_from_slice(hl);
            }
        }
        let _ = tree_new;
        new_raw.extend_from_slice(&raw[hdr_end..]);
        let new = if new_raw == raw { old.to_string() } else { changed += 1; store.put("commit", &new_raw)? };
        commit_map.insert(old.to_string(), new.clone());
        tip = new;
    }
    let st = Command::new("git").args(["update-ref", &a[2], &tip]).status().map_err(|e| e.to_string())?;
    if !st.success() {
        return Err("update-ref failed".into());
    }
    let _ = cat.child.kill();
    let _ = cat.child.wait();
    eprintln!("wts-publish-filter: {total} commits, {changed} rewritten, {} -> {tip}", a[2]);
    Ok(())
}

fn rewrite_tree(
    cat: &mut Cat,
    store: &Store,
    tree: &str,
    res: &[Regex],
    subs: &[Sub],
    blob_map: &mut HashMap<String, Option<String>>,
) -> R<String> {
    let raw = cat.get(tree)?;
    let mut i = 0;
    while i < raw.len() {
        let sp = raw[i..].iter().position(|b| *b == b' ').ok_or("bad tree")? + i;
        let nul = raw[sp..].iter().position(|b| *b == 0).ok_or("bad tree")? + sp;
        let name = &raw[sp + 1..nul];
        let sha_at = nul + 1;
        let end = sha_at + 20;
        if name == b"justfile" {
            let blob = raw_to_hex(&raw[sha_at..end]);
            let nb = match blob_map.get(&blob) {
                Some(x) => x.clone(),
                None => {
                    let data = cat.get(&blob)?;
                    let hit = data.split(|b| *b == b'\n').any(|l| res.iter().any(|r| r.is_match(l)));
                    let nb = if hit { Some(store.put("blob", &sed(subs, &data))?) } else { None };
                    blob_map.insert(blob.clone(), nb.clone());
                    nb
                }
            };
            return match nb {
                None => Ok(tree.to_string()),
                Some(nb) => {
                    let mut t = raw[..i].to_vec();
                    t.extend_from_slice(b"100644 justfile\0");
                    t.extend_from_slice(&hex_to_raw(&nb));
                    t.extend_from_slice(&raw[end..]);
                    store.put("tree", &t)
                }
            };
        }
        i = end;
    }
    Ok(tree.to_string())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("wts-publish-filter: {e}");
        std::process::exit(1);
    }
}
