//! Repo rules that used to be prose in `AGENTS.md`, now checked on every landing (`just lint`,
//! called by `just land-self`). Each rule takes a tracked file's path and text and returns the
//! lines that break it. A message names the rule, the file and the line, and says the fix.
//!
//! Rules:
//! - `rust-only`: no Python files, and no script or build file that runs Python.
//! - `clean-room-files`: no SCS game files (archives, models, textures, sounds, map and unit
//!   files) and no decompiler databases or exports.
//! - `clean-room-address`: no addresses from the game executables (the 64-bit image at
//!   0x140000000) as hex numbers or decompiler labels.
//! - `user-path`: no user-profile paths (drive C, the Users folder) anywhere.
//! - `parser-source`: every reader in `crates/wts-formats/src` cites its public source in the
//!   module doc (a `//!` line with "Source").
//! - `native-cpu`: `target-cpu=native` is opt-in on the command line, never in a checked-in config.
//! - `doc-link`: paths that the root instructions name exist.
//! - `root-budget`: the root instructions stay small; a new rule becomes a lint here instead.

use std::fmt;

pub mod guess;
pub mod rustfmt_check;
pub mod spec;

/// One broken rule at one line (1-based; 0 for the whole file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub rule: &'static str,
    pub path: String,
    pub line: usize,
    pub message: String,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: [{}] {}", self.path, self.line, self.rule, self.message)
    }
}

pub(crate) fn v(rule: &'static str, path: &str, line: usize, message: impl Into<String>) -> Violation {
    Violation { rule, path: path.to_string(), line, message: message.into() }
}

/// Files that make up the root instructions every agent loads.
pub const ROOT_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

/// Most bytes the root instructions may hold together. Raise it only with the owner's yes; the
/// usual fix is to turn a rule into a check in this crate and delete its prose.
pub const ROOT_BUDGET: usize = 9_000;

fn ext(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, e)) if !stem.is_empty() => e.to_ascii_lowercase(),
        _ => String::new(),
    }
}

const PYTHON_EXT: [&str; 4] = ["py", "pyw", "pyc", "ipynb"];

/// SCS game file extensions (same list as `.gitignore`, which `git add -f` can bypass).
const SCS_EXT: [&str; 25] = [
    "scs", "sii", "sui", "mbd", "base", "aux", "snd", "data", "desc", "layer", "sbd", "ppd", "pmg", "pmd", "pma",
    "pmc", "pmp", "tobj", "dds", "mat", "bank", "fev", "fsb", "soundref", "font",
];

/// Decompiler databases and exports (Ghidra, IDA): they stay in the RE folder outside the repo.
const RE_EXT: [&str; 7] = ["gzf", "gpr", "rep", "idb", "i64", "til", "nam"];

/// Files that are not text: skipped by the text rules.
pub fn is_binary(path: &str) -> bool {
    matches!(
        ext(path).as_str(),
        "gz" | "png" | "jpg" | "jpeg" | "ico" | "ttf" | "otf" | "setup" | "spv" | "zst" | "bin" | "wav" | "ogg"
    )
}

/// `rust-only` and `clean-room-files`: rules on the path alone.
pub fn check_path(path: &str) -> Vec<Violation> {
    let mut out = Vec::new();
    let e = ext(path);
    if PYTHON_EXT.contains(&e.as_str()) {
        out.push(v("rust-only", path, 0, "Python file in the repo: every tool here is Rust (AGENTS.md). Port it to a Rust bin."));
    }
    if SCS_EXT.contains(&e.as_str()) {
        out.push(v(
            "clean-room-files",
            path,
            0,
            format!("`.{e}` is an SCS game file type: game data stays in the player's install. Generate test fixtures in code."),
        ));
    }
    let lower = path.to_ascii_lowercase();
    if RE_EXT.contains(&e.as_str()) || lower.split('/').any(|c| c.contains("decomp") || c == "wts-re") {
        out.push(v("clean-room-files", path, 0, "decompiler output or notes: these live in A:/dev/wts-re, outside the repo."));
    }
    out
}

fn is_script(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "justfile" || name == "build.rs" || matches!(ext(path).as_str(), "sh" | "ps1" | "bat" | "cmd" | "nu")
}

/// `rust-only`: a script, build file or Rust `Command` that runs Python.
pub fn check_python_calls(path: &str, text: &str) -> Vec<Violation> {
    let script = is_script(path);
    let rust = ext(path) == "rs";
    if !script && !rust {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let l = line.to_ascii_lowercase();
        if !rust && l.trim_start().starts_with('#') {
            continue;
        }
        let hit = if rust {
            // Only a spawned process: a tool that looks for Python in transcripts may name it.
            l.contains("command::new(") && ["\"python\"", "\"python3\"", "\"python.exe\"", "\"py\"", "\"pip\""].iter().any(|s| l.contains(s))
        } else {
            words(&l).any(|w| matches!(w, "python" | "python3" | "python.exe" | "pip" | "pip3" | "pipx"))
                || l.contains("py -3")
        };
        if hit {
            out.push(v("rust-only", path, i + 1, "runs Python: every tool here is Rust (AGENTS.md). Write it as a Rust bin."));
        }
    }
    out
}

fn words(l: &str) -> impl Iterator<Item = &str> {
    l.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')).filter(|w| !w.is_empty())
}

/// `user-path`: a user-profile path. The repo is public.
pub fn check_user_paths(path: &str, text: &str) -> Vec<Violation> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let l = line.to_ascii_lowercase().replace('\\', "/");
        let l = l.replace("//", "/");
        if l.contains("c:/users/") || l.contains("/c/users/") {
            out.push(v("user-path", path, i + 1, "user-profile path in a public repo: use a repo-relative path or A:/dev/..."));
        }
    }
    out
}

fn is_hex(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

/// A hex digit run that is an address in a 64-bit image based at 0x140000000.
fn image_address(digits: &str) -> bool {
    let d = digits.trim_start_matches('0');
    d.len() == 9 && (d.starts_with("14") || d.starts_with("15"))
}

/// `clean-room-address`: `0x14xxxxxxx` numbers and `FUN_14xxxxxxx`-style decompiler labels.
pub fn check_addresses(path: &str, text: &str) -> Vec<Violation> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let b = line.as_bytes();
        let mut found = false;
        let mut k = 0;
        while k < b.len() && !found {
            let word_start = k == 0 || !(b[k - 1].is_ascii_alphanumeric() || b[k - 1] == b'_');
            let mut start = None;
            if word_start && b[k] == b'0' && b.get(k + 1).is_some_and(|c| *c == b'x' || *c == b'X') {
                start = Some(k + 2);
            } else if word_start {
                for p in ["FUN_", "DAT_", "LAB_", "sub_", "PTR_", "off_", "unk_", "loc_", "byte_", "dword_", "qword_"] {
                    if b[k..].starts_with(p.as_bytes()) {
                        start = Some(k + p.len());
                    }
                }
            }
            if let Some(s) = start {
                let mut e = s;
                while e < b.len() && is_hex(b[e]) {
                    e += 1;
                }
                let ends = e == b.len() || !(b[e].is_ascii_alphanumeric() || b[e] == b'_');
                if ends && image_address(&line[s..e]) {
                    found = true;
                }
                k = e.max(k + 1);
            } else {
                k += 1;
            }
        }
        if found {
            out.push(v(
                "clean-room-address",
                path,
                i + 1,
                "looks like an address in the game executable: addresses and byte patterns stay in the RE notes outside the repo.",
            ));
        }
    }
    out
}

/// `parser-source`: a reader in `crates/wts-formats/src` must cite its public source.
pub fn check_parser_source(path: &str, text: &str) -> Vec<Violation> {
    let Some(name) = path.strip_prefix("crates/wts-formats/src/") else { return Vec::new() };
    if ext(path) != "rs" || matches!(name, "lib.rs" | "stock.rs") {
        return Vec::new();
    }
    let cites = text.lines().take_while(|l| l.starts_with("//!") || l.trim().is_empty()).any(|l| l.starts_with("//!") && l.to_ascii_lowercase().contains("source"));
    if cites {
        Vec::new()
    } else {
        vec![v(
            "parser-source",
            path,
            1,
            "format reader without its public source: add a `//! Source (public): ...` line (SCS modding wiki, an open parser, SCS Blender Tools).",
        )]
    }
}

/// `native-cpu`: CPU-tuned builds are opt-in, never set in a checked-in config.
pub fn check_native_cpu(path: &str, text: &str) -> Vec<Violation> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let config = name == "Cargo.toml" || (path.contains(".cargo/") && ext(path) == "toml") || name == "rust-toolchain.toml";
    if !config {
        return Vec::new();
    }
    text.lines()
        .enumerate()
        .filter(|(_, l)| l.replace(' ', "").contains("target-cpu=native"))
        .map(|(i, _)| v("native-cpu", path, i + 1, "target-cpu=native in a checked-in config: pass it in RUSTFLAGS for your own runs only."))
        .collect()
}

/// `spira-cargo`: a justfile line that runs cargo under `spira-tool` must neutralize sccache for any caller env, only where it opts out
/// (the `vs-stock` build): spira injects RUSTC_WRAPPER=sccache and passes CARGO_INCREMENTAL through, which sccache refuses.
pub fn check_spira_cargo(path: &str, text: &str) -> Vec<Violation> {
    if path != "justfile" {
        return Vec::new();
    }
    text.lines()
        .enumerate()
        .filter(|(_, l)| l.contains("-n vs-stock-build") && l.contains("cargo"))
        .filter(|(_, l)| !(l.contains("env -u RUSTC_WRAPPER") && l.contains("CARGO_INCREMENTAL=0") && l.contains("--config tools/gate/no-sccache.toml")))
        .map(|(i, _)| v("spira-cargo", path, i + 1, "the vs-stock build needs `env -u RUSTC_WRAPPER -u CARGO_BUILD_RUSTC_WRAPPER CARGO_INCREMENTAL=0 cargo --config tools/gate/no-sccache.toml` (see docs/process.md 12-12)."))
        .collect()
}

/// `no-guess`: a Rust source line under `crates/` must not say a value was guessed, assumed or chosen
/// because a test passes. The one escape is an `open:` stub comment that names a RUN id or reader
/// question and carries no number.
pub fn check_no_guess(path: &str, text: &str) -> Vec<Violation> {
    if !path.starts_with("crates/") || ext(path) != "rs" {
        return Vec::new();
    }
    const WORDS: [&str; 14] = [
        "guess", "guesses", "guessed", "guessing", "assume", "assumes", "assumed", "assuming", "assumption",
        "assumptions", "probably", "presumably", "unguessed", "guesswork",
    ];
    const PHRASES: [&str; 3] = ["picked because", "chosen because it passes", "best fit"];
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        let hit = lower.split(|c: char| !(c.is_ascii_alphabetic() || c == '_')).any(|w| WORDS.contains(&w))
            || PHRASES.iter().any(|p| lower.contains(p));
        if hit && !is_open_stub(&lower) {
            out.push(v("no-guess", path, i + 1, "guess marker: cite a spec rule, or write `// open: <RUN id or reader question>` with no number."));
        }
    }
    out
}

/// `// open: <id>` comment whose words after `open:` hold no bare number.
fn is_open_stub(lower: &str) -> bool {
    let Some(at) = lower.find("// open:").or_else(|| lower.find("//! open:")).or_else(|| lower.find("/// open:")) else {
        return false;
    };
    let rest = &lower[at..];
    let rest = &rest[rest.find("open:").unwrap_or(0) + 5..];
    !rest.split_whitespace().any(|t| t.trim_matches(|c: char| ",.;:()".contains(c)).parse::<f64>().is_ok())
}

/// `doc-link`: repo paths named in backticks (or `@` imports) in a root file must exist.
/// `exists` answers for a repo-relative path (a tracked file or a folder that holds one).
pub fn check_doc_links(path: &str, text: &str, exists: &dyn Fn(&str) -> bool) -> Vec<Violation> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let mut refs: Vec<&str> = line.split('`').skip(1).step_by(2).collect();
        if let Some(rest) = line.trim().strip_prefix('@') {
            refs.push(rest.trim());
        }
        for r in refs {
            let r = r.split(['#', ' ']).next().unwrap_or("").trim_end_matches(['/', ':', '.', ',']);
            let repo_path = ["docs/", "crates/", "bench/", "tools/"].iter().any(|p| r.starts_with(p)) || (r.ends_with(".md") && !r.contains('/'));
            if !repo_path || r.contains(['<', '>', '*', '{', '$', '\\']) {
                continue;
            }
            // `crates/rw-runner/...` of another repo (Roadwright): only crates this repo has are checked.
            let top: Vec<&str> = r.splitn(3, '/').collect();
            if matches!(top[0], "crates" | "tools") && top.len() > 1 && !exists(&format!("{}/{}", top[0], top[1])) && r.contains('.') {
                continue;
            }
            if !exists(r) {
                out.push(v("doc-link", path, i + 1, format!("`{r}` does not exist: fix the path or drop the line.")));
            }
        }
    }
    out
}

/// `root-budget`: the root instructions together stay under [`ROOT_BUDGET`] bytes.
pub fn check_root_budget(sizes: &[(&str, usize)]) -> Vec<Violation> {
    let total: usize = sizes.iter().map(|(_, n)| n).sum();
    if total <= ROOT_BUDGET {
        return Vec::new();
    }
    vec![v(
        "root-budget",
        sizes.first().map(|(p, _)| *p).unwrap_or("AGENTS.md"),
        0,
        format!(
            "root instructions are {total} bytes, over the {ROOT_BUDGET} budget: turn a rule into a check in crates/wts-lint and delete its prose, or shorten."
        ),
    )]
}

/// Every text rule on one tracked file.
pub fn check_file(path: &str, text: &str, exists: &dyn Fn(&str) -> bool) -> Vec<Violation> {
    // This crate holds the planted violations its tests check.
    if path.starts_with("crates/wts-lint/") {
        return Vec::new();
    }
    let mut out = check_python_calls(path, text);
    out.extend(check_user_paths(path, text));
    if path != "Cargo.lock" {
        out.extend(check_addresses(path, text));
    }
    out.extend(check_parser_source(path, text));
    out.extend(check_native_cpu(path, text));
    out.extend(check_no_guess(path, text));
    if ROOT_FILES.contains(&path) || path == "docs/goal.md" {
        out.extend(check_doc_links(path, text, exists));
    }
    out
}

/// Reads `pub const BUILDER_VERSION: u32 = N;` out of the text of sector.rs.
pub fn parse_builder_version(text: &str) -> Option<u32> {
    let rest = text.split("pub const BUILDER_VERSION: u32 =").nth(1)?;
    rest.trim_start().split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// The landing gate for the cook-cache version. `base` is the value before the branch's own newest
/// edit of the line, `branch` the value after it, `main` the value on main's tip. Two branches that
/// both bump N to N+1 merge cleanly (identical lines), so the second cook change would ship without
/// a new version and caches would go stale. Returns the failure message, if any.
pub fn check_builder_version(base: u32, branch: u32, main: u32) -> Option<String> {
    (branch != base && branch <= main).then(|| {
        format!("BUILDER_VERSION collision: main is already at {main}; set {}", main + 1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(vs: &[Violation]) -> Vec<&'static str> {
        vs.iter().map(|v| v.rule).collect()
    }

    #[test]
    fn guess_markers_fail_unless_open_stub() {
        let p = "crates/x/src/a.rs";
        assert_eq!(check_no_guess(p, "let a = 1;\n// a guess\n/// Assumed length\n// probably so\n// best fit\n").len(), 4);
        assert_eq!(check_no_guess(p, "// chosen because it passes the table").len(), 1);
        assert!(check_no_guess(p, "// open: reader question urban-bit, RUN-3").is_empty());
        assert_eq!(check_no_guess(p, "// open: a guess of 20 here").len(), 1);
        assert!(check_no_guess("docs/a.md", "a guess").is_empty());
        assert_eq!(check_no_guess(p, "// it was guessed").len(), 1);
        assert!(check_no_guess(p, "let guesser_id = 1; // ok").is_empty());
    }

    #[test]
    fn python_files_and_calls_fail() {
        assert_eq!(rules(&check_path("tools/x/convert.py")), ["rust-only"]);
        assert_eq!(rules(&check_path("notes/a.ipynb")), ["rust-only"]);
        let j = "lint:\n    python3 tools/check.py\n    cargo run -p wts-lint\n";
        let got = check_python_calls("justfile", j);
        assert_eq!((got.len(), got[0].line), (1, 2));
        assert!(got[0].to_string().starts_with("justfile:2: [rust-only]"));
        assert_eq!(check_python_calls("crates/x/build.rs", "Command::new(\"python\")").len(), 1);
        assert!(check_python_calls("crates/x/src/a.rs", "// python is not used here").is_empty());
        assert!(check_python_calls("tools/x/src/main.rs", "matches!(w, \"python\" | \"pip\")").is_empty());
        assert!(check_python_calls("docs/a.md", "python3 x.py").is_empty());
        assert!(check_python_calls("justfile", "cargo run -p pythonic-name").is_empty());
    }

    #[test]
    fn scs_and_decompiler_files_fail() {
        assert_eq!(rules(&check_path("crates/wts-formats/tests/truck.pmg")), ["clean-room-files"]);
        assert_eq!(rules(&check_path("bench/def/city.SII")), ["clean-room-files"]);
        assert_eq!(rules(&check_path("re/amtrucks.gzf")), ["clean-room-files"]);
        assert_eq!(rules(&check_path("docs/decomp/notes.md")), ["clean-room-files"]);
        assert!(check_path("crates/wts-formats/src/model.rs").is_empty());
        assert!(check_path("docs/formats/models.md").is_empty());
        assert!(check_path(".gitignore").is_empty());
    }

    #[test]
    fn image_addresses_fail_and_other_hex_passes() {
        let t = "ok 0x20\nbad 0x1401a2b3c here\nlabel FUN_14012abcd\nlong 0x000000014012abcd\nhash 0x14abcdef12345678\nsmall 0x14000\n";
        let got = check_addresses("docs/a.md", t);
        assert_eq!(got.iter().map(|v| v.line).collect::<Vec<_>>(), [2, 3, 4]);
        assert!(got[0].to_string().contains("docs/a.md:2: [clean-room-address]"));
        assert!(check_addresses("a.rs", "let x = myFUN_140001234;").is_empty());
    }

    #[test]
    fn user_paths_fail() {
        // Built at run time so the landing gate's name and path scan does not see a literal one.
        let (drive, users) = ("C:", ["Us", "ers"].concat());
        let t = format!("ok A:/dev\nbad {drive}\\{users}\\someone\\x\nbad c:/{}/x\n", users.to_lowercase());
        let got = check_user_paths("AGENTS.md", &t);
        assert_eq!(got.iter().map(|v| v.line).collect::<Vec<_>>(), [2, 3]);
        assert!(check_user_paths("a.md", &format!("{drive}\\\\{users}\\\\x")).len() == 1);
    }

    #[test]
    fn parser_without_source_fails() {
        let bad = "//! Reads the thing.\n\nuse x;\n";
        let good = "//! Reads the thing.\n//!\n//! Source (public): SCS modding wiki.\n\nuse x;\n";
        assert_eq!(rules(&check_parser_source("crates/wts-formats/src/thing.rs", bad)), ["parser-source"]);
        assert!(check_parser_source("crates/wts-formats/src/thing.rs", good).is_empty());
        assert!(check_parser_source("crates/wts-formats/src/lib.rs", bad).is_empty());
        assert!(check_parser_source("crates/wts-app/src/thing.rs", bad).is_empty());
    }

    #[test]
    fn native_cpu_in_config_fails() {
        let t = "[build]\nrustflags = [\"-C\", \"target-cpu = native\"]\n";
        assert_eq!(check_native_cpu(".cargo/config.toml", t).len(), 1, "spaces are ignored");
        let t = "[build]\nrustflags = [\"-Ctarget-cpu=native\"]\n";
        assert_eq!(rules(&check_native_cpu(".cargo/config.toml", t)), ["native-cpu"]);
        assert!(check_native_cpu("docs/a.md", t).is_empty());
    }

    #[test]
    fn broken_doc_links_fail() {
        let exists = |p: &str| p == "docs/goal.md" || p == "AGENTS.md" || p == "crates/wts-lint";
        let t = "Read `docs/goal.md` first.\nSee `docs/gone.md` and `crates/wts-lint/`.\n@AGENTS.md\n`docs/<name>.md` is a placeholder\nRoadwright `crates/rw-runner/README.md`\nOurs `crates/wts-lint/src/gone.rs`\n";
        let got = check_doc_links("AGENTS.md", t, &exists);
        assert_eq!(got.iter().map(|v| v.line).collect::<Vec<_>>(), [2, 6]);
        assert_eq!(got[0].to_string(), "AGENTS.md:2: [doc-link] `docs/gone.md` does not exist: fix the path or drop the line.");
        assert_eq!(check_doc_links("CLAUDE.md", "@MISSING.md\n", &exists).len(), 1);
    }

    #[test]
    fn root_budget() {
        assert!(check_root_budget(&[("AGENTS.md", 5000), ("CLAUDE.md", 12)]).is_empty());
        let got = check_root_budget(&[("AGENTS.md", ROOT_BUDGET), ("CLAUDE.md", 12)]);
        assert_eq!(rules(&got), ["root-budget"]);
        assert!(got[0].message.contains("crates/wts-lint"));
    }

    #[test]
    fn builder_version_collision() {
        let src = "x\npub const BUILDER_VERSION: u32 = 53;\n";
        assert_eq!(parse_builder_version(src), Some(53));
        assert_eq!(check_builder_version(52, 53, 53).unwrap(), "BUILDER_VERSION collision: main is already at 53; set 54");
        assert!(check_builder_version(52, 53, 52).is_none());
        assert!(check_builder_version(52, 54, 53).is_none());
        assert!(check_builder_version(53, 53, 55).is_none());
    }
}
// Gate timing probe (gate-speed3): no code.
