//! `--cost-report [PATH]` hook for `ots play`, and the `ots cost-diff` subcommand.
//! The measuring is `wts_trace::cost`; docs/threads.md ("Cost report").

use anyhow::{bail, Context, Result};
use wts_trace::cost::{self, Cost};

/// The flag, and the path after it when the next argument is not another flag.
pub struct CostHook {
    pub on: bool,
    path: Option<String>,
}

impl CostHook {
    /// Takes `--cost-report [PATH]` out of `args` and, when given, turns the histogram on
    /// (call before the first `threads::begin`).
    pub fn parse(args: &mut Vec<String>) -> CostHook {
        let Some(i) = args.iter().position(|a| a == "--cost-report") else { return CostHook { on: false, path: None } };
        args.remove(i);
        let path = (i < args.len() && !args[i].starts_with("--")).then(|| args.remove(i));
        cost::enable();
        CostHook { on: true, path }
    }

    /// Prints the TSV and writes it to the path.
    pub fn finish(&self, r: &wts_trace::threads::Report) {
        let tsv = Cost::from_report(r).tsv();
        print!("{tsv}");
        if let Some(p) = &self.path {
            if let Err(e) = std::fs::write(p, &tsv) {
                eprintln!("cost report: cannot write {p}: {e}");
            }
        }
    }
}

/// `ots cost-diff A.tsv B.tsv [--pct N] [--floor-pp N]`
pub fn cost_diff(mut args: Vec<String>) -> Result<()> {
    let mut num = |name: &str, default: f64| -> f64 {
        args.iter().position(|a| a == name).and_then(|i| (i + 1 < args.len()).then(|| i)).map_or(default, |i| {
            let v = args[i + 1].parse().unwrap_or(default);
            args.drain(i..=i + 1);
            v
        })
    };
    let pct = num("--pct", 10.0);
    let floor = num("--floor-pp", 0.3);
    if args.len() != 2 {
        bail!("usage: ots cost-diff A.tsv B.tsv [--pct 10] [--floor-pp 0.3]");
    }
    let load = |p: &str| Cost::parse(&std::fs::read_to_string(p).with_context(|| p.to_string())?).map_err(anyhow::Error::msg);
    print!("{}", cost::diff(&load(&args[0])?, &load(&args[1])?, pct, floor));
    Ok(())
}
