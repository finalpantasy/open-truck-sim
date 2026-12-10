//! Parity scoreboard.
//!
//! Renders our picture at every pose that has a stored stock picture, scores each pair with
//! `ots parity --ours-only`, prints one line per spot with the change against the last recorded
//! run, and appends the run to `docs/parity-scores.md` under the hash of main.
//!
//! ```text
//! wts-parity-score --ots PATH --stamp "2026-12-06 20:40"
//!                  [--stock A:/dev/wts-parity] [--work A:/dev/wts-parity/score]
//!                  [--doc docs/parity-scores.md] [--note TEXT] [--no-record]
//! ```
//!
//! Sets (`SETS`): the census spots and the Barstow slice poses. A set is a folder under
//! `--stock` with `spots.json` and `<id>.game.png` + `<id>.game.json` per pose. Poses without a
//! stored stock picture are left out. The stock folders are only read: the pairs are copied to
//! `--work/<set>` and our pictures, side-by-sides and score files are written there.
//!
//! The first call queues itself as one GPU job (`spira-tool heavy --gpu`, 580 s at most, about 3 minutes on a quiet GPU); inside the job
//! it runs `ots parity` once per set, side by side. The score is the mean colour difference of the frame
//! (CIE dE, "dE all" in the table `ots parity` prints); lower is closer to stock.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// Folders under the stock root, in the order they are printed.
const SETS: [&str; 2] = ["census", "slice"];
/// A change smaller than this is printed as no change (run-to-run noise of the renderer).
const QUIET: f64 = 0.05;

fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn flag(args: &mut Vec<String>, name: &str) -> bool {
    args.iter().position(|a| a == name).map(|i| args.remove(i)).is_some()
}

fn git(args: &[&str]) -> Result<String> {
    let out = Command::new("git").args(args).output().context("git")?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Ids of a set's poses that have a stored stock picture, sorted.
fn stored(dir: &Path) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for e in std::fs::read_dir(dir).with_context(|| format!("stock folder {}", dir.display()))? {
        let name = e?.file_name().to_string_lossy().to_string();
        // `<id>.game.png` only: `<id>.also1.game.png` is a second camera of the same pose.
        if let Some(id) = name.strip_suffix(".game.png")
            && !id.contains('.') && dir.join(format!("{id}.game.json")).exists() {
                ids.push(id.to_string());
            }
    }
    ids.sort();
    Ok(ids)
}

/// `label -> score` of the last run recorded in the document.
fn last_run(doc: &str) -> BTreeMap<String, f64> {
    let Some(at) = doc.rfind("\n## ") else { return BTreeMap::new() };
    doc[at..]
        .lines()
        .filter_map(|l| {
            let mut c = l.strip_prefix('|')?.split('|').map(str::trim);
            let label = c.next()?.trim_matches(['`', '*']).to_string();
            Some((label, c.next()?.trim_matches('*').parse().ok()?))
        })
        .collect()
}

fn change(now: f64, before: Option<&f64>) -> String {
    match before {
        None => "new".into(),
        Some(b) if (now - b).abs() < QUIET => "0.0".into(),
        Some(b) => format!("{:+.1}", now - b),
    }
}

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if !flag(&mut args, "--inner") {
        // Outside the queue: run this same command as one GPU job.
        let me = std::env::current_exe()?;
        let status = Command::new("spira-tool").args(["heavy", "--gpu", "-n", "parity-score-run", "-t", "580", "--"]).arg(me).arg("--inner").args(&args).status().context("spira-tool")?;
        std::process::exit(status.code().unwrap_or(1));
    }
    let ots = PathBuf::from(take(&mut args, "--ots").context("--ots PATH (the release ots)")?);
    let stamp = take(&mut args, "--stamp").context("--stamp \"DATE TIME\"")?;
    let stock = PathBuf::from(take(&mut args, "--stock").unwrap_or_else(|| "A:/dev/wts-parity".into()));
    let work = PathBuf::from(take(&mut args, "--work").unwrap_or_else(|| "A:/dev/wts-parity/score".into()));
    let doc_path = PathBuf::from(take(&mut args, "--doc").unwrap_or_else(|| "docs/parity-scores.md".into()));
    let note = take(&mut args, "--note");
    let record = !flag(&mut args, "--no-record");
    if !args.is_empty() {
        bail!("unknown arguments: {args:?}");
    }

    let mut rows: Vec<(String, f64)> = Vec::new();
    let mut means: Vec<(String, f64)> = Vec::new();
    // Both sets render side by side inside the one job.
    let mut running = Vec::new();
    for set in SETS {
        let (from, to) = (stock.join(set), work.join(set));
        let ids = stored(&from)?;
        if ids.is_empty() {
            bail!("no stored stock pictures in {}", from.display());
        }
        std::fs::create_dir_all(&to)?;
        for id in &ids {
            for ext in ["game.png", "game.json"] {
                let (a, b) = (from.join(format!("{id}.{ext}")), to.join(format!("{id}.{ext}")));
                if !b.exists() || std::fs::read(&a)? != std::fs::read(&b)? {
                    std::fs::copy(&a, &b).with_context(|| format!("copy {}", a.display()))?;
                }
            }
        }
        let log = std::fs::File::create(to.join("ots.txt"))?;
        let child = Command::new(&ots).arg("parity").arg("--spots").arg(from.join("spots.json")).arg("--out").arg(&to).args(["--ours-only", "--only", &ids.join(",")]).stdout(log.try_clone()?).stderr(log).spawn().with_context(|| format!("run {}", ots.display()))?;
        running.push((set, ids, to, child));
    }
    for (set, ids, to, mut child) in running {
        let status = child.wait()?;
        let text = std::fs::read_to_string(to.join("ots.txt"))?;
        let mut sum = 0.0;
        let mut n = 0;
        // The score table `ots parity` prints: "| `id` | kind | dE all | ...".
        for line in text.lines() {
            let c: Vec<&str> = line.split('|').map(str::trim).collect();
            let (Some(id), Some(Ok(de))) = (c.get(1).and_then(|s| s.strip_prefix('`')).and_then(|s| s.strip_suffix('`')), c.get(3).map(|v| v.parse::<f64>())) else { continue };
            if !ids.iter().any(|i| i == id) {
                continue;
            }
            rows.push((format!("{set}/{id}"), de));
            sum += de;
            n += 1;
        }
        if n != ids.len() {
            bail!("`{set}`: {n} of {} spots scored ({status}); see {}", ids.len(), to.join("ots.txt").display());
        }
        means.push((format!("mean {set}"), sum / n as f64));
    }
    means.push(("mean all".into(), rows.iter().map(|r| r.1).sum::<f64>() / rows.len() as f64));

    let doc = std::fs::read_to_string(&doc_path).unwrap_or_default();
    let before = last_run(&doc);
    let (main, head, branch) = (git(&["rev-parse", "--short", "main"])?, git(&["rev-parse", "--short", "HEAD"])?, git(&["branch", "--show-current"])?);
    let mut title = format!("## {stamp}, main {main}");
    if head != main {
        let holds = Command::new("git").args(["merge-base", "--is-ancestor", "main", "HEAD"]).status().is_ok_and(|s| s.success());
        write!(title, ", branch {branch} at {head} ({})", if holds { "holds that main" } else { "BEHIND that main" })?;
    }
    if let Some(n) = &note {
        write!(title, ": {n}")?;
    }
    let mut table = String::from("| Spot | dE | Change |\n|---|---|---|\n");
    println!("{title}");
    for (label, de) in &rows {
        let ch = change(*de, before.get(label));
        println!("{label:<24} dE {de:5.1}  {ch}");
        writeln!(table, "| `{label}` | {de:.1} | {ch} |")?;
    }
    for (label, de) in &means {
        let ch = change(*de, before.get(label));
        println!("{label:<24} dE {de:5.2}  {ch}");
        writeln!(table, "| **{label}** | **{de:.2}** | {ch} |")?;
    }
    if record {
        let head_text = if doc.is_empty() { HEADER } else { "" };
        std::fs::write(&doc_path, format!("{doc}{head_text}\n{title}\n\n{table}"))?;
        println!("recorded in {}", doc_path.display());
    }
    Ok(())
}

const HEADER: &str = "# Parity scores\n\nOne section per run of `just parity-score`: our picture against the stored stock picture at every\ncensus spot and Barstow slice pose (`A:/dev/wts-parity/census`, `A:/dev/wts-parity/slice`). dE is\nthe mean colour difference of the frame; lower is closer to stock. Change is against the run\nabove it. The finish line these runs are judged against is `docs/slice.md`.\n";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_last_run_only() {
        let doc = "# t\n\n## a, main 1\n\n| Spot | dE | Change |\n|---|---|---|\n| `census/x` | 9.0 | new |\n\n## b, main 2\n\n| Spot | dE | Change |\n|---|---|---|\n| `census/x` | 12.5 | +3.5 |\n| **mean all** | **12.50** | +3.5 |\n";
        let last = last_run(doc);
        assert_eq!(last.get("census/x"), Some(&12.5));
        assert_eq!(last.get("mean all"), Some(&12.5));
        assert_eq!(change(12.0, last.get("census/x")), "-0.5");
        assert_eq!(change(12.52, last.get("census/x")), "0.0");
        assert_eq!(change(1.0, last.get("slice/y")), "new");
    }
}
