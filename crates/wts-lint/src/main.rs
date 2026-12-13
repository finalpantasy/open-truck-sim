//! `wts-lint`: runs every rule of the lib over the tracked files of the repo it is started in.
//! Prints one line per violation (`path:line: [rule] message`) and exits 1 if there is any.
//! Flags: `--fmt-only` runs just the rustfmt syntax check (`just fmt-check`); `--all-rs` checks every tracked `*.rs` file.

use std::collections::HashSet;
use std::process::{Command, ExitCode};

use wts_lint::rustfmt_check::{run_rustfmt, rust_files};
use wts_lint::{check_file, check_path, check_root_budget, is_binary, Violation, ROOT_FILES};

fn git(args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("git")
        .args(args)
        .output()
        .map_err(|e| format!("running git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(out.stdout)
}

fn main() -> ExitCode {
    let root = match git(&["rev-parse", "--show-toplevel"]) {
        Ok(r) => String::from_utf8_lossy(&r).trim().to_string(),
        Err(e) => {
            eprintln!("wts-lint: {e}");
            return ExitCode::from(2);
        }
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fmt_only = args.iter().any(|a| a == "--fmt-only");
    let all_rs = args.iter().any(|a| a == "--all-rs");
    let mut bad: Vec<Violation> = Vec::new();
    let rs = rust_files(&root, all_rs);
    match run_rustfmt(&root, &rs) {
        Ok(rep) => {
            bad.extend(rep.syntax);
            if !rep.diff_files.is_empty() {
                println!(
                    "wts-lint: warning: {} files (checked {} .rs files and the modules they load) differ from rustfmt; not failing, main is not rustfmt-clean",
                    rep.diff_files.len(),
                    rs.len()
                );
            }
        }
        Err(e) => {
            eprintln!("wts-lint: {e}");
            return ExitCode::from(2);
        }
    }
    if fmt_only {
        for b in &bad {
            println!("{b}");
        }
        println!(
            "wts-lint: rustfmt syntax check over {} .rs files: {} errors",
            rs.len(),
            bad.len()
        );
        return if bad.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let listed = match git(&["-C", &root, "ls-files", "-z"]) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("wts-lint: {e}");
            return ExitCode::from(2);
        }
    };
    let files: Vec<String> = listed
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect();
    let mut known: HashSet<String> = HashSet::new();
    for f in &files {
        let mut p = f.as_str();
        known.insert(p.to_string());
        while let Some((dir, _)) = p.rsplit_once('/') {
            known.insert(dir.to_string());
            p = dir;
        }
    }
    let exists = |p: &str| known.contains(p);
    let mut root_sizes = Vec::new();
    let mut guess_hits: Vec<wts_lint::guess::Hit> = Vec::new();
    for f in &files {
        bad.extend(check_path(f));
        let Ok(bytes) = std::fs::read(format!("{root}/{f}")) else {
            continue;
        };
        if ROOT_FILES.contains(&f.as_str()) {
            root_sizes.push((f.as_str(), bytes.iter().filter(|&&b| b != b'\r').count()));
            // LF bytes: a CRLF checkout must not change the budget
        }
        if is_binary(f) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        bad.extend(check_file(f, text, &exists));
        guess_hits.extend(wts_lint::guess::scan(f, text));
    }
    bad.extend(check_root_budget(&root_sizes));
    if args.iter().any(|a| a == "--write-no-guess-baseline") {
        let _ = std::fs::write(format!("{root}/{}", wts_lint::guess::BASELINE), wts_lint::guess::render_baseline(&guess_hits));
    }
    let baseline = std::fs::read_to_string(format!("{root}/{}", wts_lint::guess::BASELINE)).unwrap_or_default();
    let (gbad, stale) = wts_lint::guess::compare(&guess_hits, &baseline);
    bad.extend(gbad);
    for s in &stale {
        println!("wts-lint: no-guess marker gone, delete its row from {}: {s}", wts_lint::guess::BASELINE);
    }
    for b in &bad {
        println!("{b}");
    }
    if bad.is_empty() {
        println!("wts-lint: {} tracked files, all rules pass", files.len());
        ExitCode::SUCCESS
    } else {
        println!(
            "wts-lint: {} violations (rules: crates/wts-lint/src/lib.rs)",
            bad.len()
        );
        ExitCode::FAILURE
    }
}
