//! `spec-lint` (`just spec-lint`): the rules of [`wts_lint::spec`] over `A:/dev/wts-re/specs/*.md`
//! (`OTS_SPEC_DIR` overrides the folder), or over the files named. Prints `file:line: [rule] reason`,
//! then counts; exit 1 on any finding, 2 when it cannot read.
//!
//! `spec-lint status <spec>`: the land gate's question. `<spec>` is a name or path inside the spec
//! folder; exit 0 only when its header line says `Status: COMPLETE`, 1 otherwise, with the reason.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use wts_lint::spec::{lint, status_line};

fn status(dir: &Path, name: &str) -> Result<String, String> {
    let root = dir.canonicalize().map_err(|e| format!("spec folder {}: {e}", dir.display()))?;
    let path = root.join(name).canonicalize().or_else(|_| PathBuf::from(name).canonicalize());
    let path = path.map_err(|e| format!("spec {name}: not found in {} ({e})", dir.display()))?;
    if !path.starts_with(&root) {
        return Err(format!("spec {name}: not under {}", dir.display()));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("spec {name}: {e}"))?;
    let Some((line, said, complete)) = status_line(&text) else {
        return Err(format!("spec {name}: no `Status:` line in its header"));
    };
    let said: String = said.chars().take(160).collect();
    if complete { Ok(format!("spec {name}:{line} is COMPLETE")) } else { Err(format!("spec {name}:{line} is not COMPLETE: {said}")) }
}

fn main() -> ExitCode {
    let dir = PathBuf::from(std::env::var("OTS_SPEC_DIR").unwrap_or_else(|_| "A:/dev/wts-re/specs".to_string()));
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("status") {
        let Some(name) = args.get(1) else {
            eprintln!("usage: spec-lint status <spec>");
            return ExitCode::from(2);
        };
        return match status(&dir, name) {
            Ok(m) => {
                println!("{m}");
                ExitCode::SUCCESS
            }
            Err(m) => {
                println!("{m}");
                ExitCode::FAILURE
            }
        };
    }
    let mut files: Vec<PathBuf> = args.iter().map(PathBuf::from).collect();
    if files.is_empty() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("spec-lint: {}: {e}", dir.display());
                return ExitCode::from(2);
            }
        };
        files = entries.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
        files.sort();
    }
    let mut rules: BTreeMap<&str, usize> = BTreeMap::new();
    let mut flagged = 0;
    let mut out = String::new();
    for f in &files {
        let shown = f.to_string_lossy().replace('\\', "/");
        let text = match std::fs::read(f) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) => {
                eprintln!("spec-lint: {shown}: {e}");
                return ExitCode::from(2);
            }
        };
        let found = lint(&shown, &text);
        flagged += usize::from(!found.is_empty());
        for v in found {
            *rules.entry(v.rule).or_default() += 1;
            out.push_str(&format!("{v}\n"));
        }
    }
    let total: usize = rules.values().sum();
    let by_rule: Vec<String> = rules.iter().map(|(r, n)| format!("{r} {n}")).collect();
    out.push_str(&format!("spec-lint: {total} findings in {flagged} of {} specs ({})\n", files.len(), by_rule.join(", ")));
    // A closed pipe (`| head`) is not an error.
    let _ = std::io::Write::write_all(&mut std::io::stdout(), out.as_bytes());
    if total == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
