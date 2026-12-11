//! Differential tests against the stock game, without any stock code in this repo.
//!
//! The emulator ("oracle") and its case files live outside the repo in the private reverse-engineering
//! tree; a case file names one stock function and how to build its inputs. At test time this helper
//! copies a case file into a temporary folder, replaces its input rows with rows the test generates,
//! runs the emulator on the player's own install and hands back the outputs. Nothing it reads or
//! writes is kept: the expected values exist only while the test runs.
//!
//! Where things are (environment, with the defaults of the main development machine):
//! - `WTS_ORACLE`: the emulator binary (default `A:/dev/wts-targets/oracle2/release/oracle.exe`).
//! - `WTS_ORACLE_CASES`: the case-file folder (default `A:/dev/wts-re/oracle/cases`).
//! - `WTS_GAME`: the ATS install (default the Steam folder on F:); the emulator reads its executable read only.
//!
//! When any of them is missing the test prints why and passes, so the landing gate passes on machines
//! without the install. Set `WTS_ORACLE_REQUIRED=1` to turn a skip into a failure.

mod tables;
pub use tables::{check_table, check_table_in, parse_tsv, tables_dir, Cell, Table, TableRow};

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

const DEFAULT_ORACLE: &str = "A:/dev/wts-targets/oracle2/release/oracle.exe";
const DEFAULT_CASES: &str = "A:/dev/wts-re/oracle/cases";
const DEFAULT_GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";

/// One input value for a row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Val {
    Int(i64),
    /// Written with the shortest round-trip text, so the emulator stores the same 32-bit float the test uses.
    F32(f32),
}

impl Val {
    fn toml(self) -> String {
        match self {
            Val::Int(i) => i.to_string(),
            Val::F32(f) => {
                assert!(f.is_finite(), "oracle inputs must be finite");
                format!("{f:?}")
            }
        }
    }
}

/// Input row: variable name and value; variables a row leaves out keep the case file's default.
pub type Inputs = Vec<(&'static str, Val)>;

/// One output row of the emulator.
#[derive(Clone, Debug, Default)]
pub struct Row {
    /// Every column of the table (inputs, then outputs) by name, as text.
    pub cols: HashMap<String, String>,
    /// Logged stub calls, for example `fine_paid from ... rdx=0 r8=180`.
    pub calls: Vec<String>,
    /// The emulator's reason when this row did not run to the end.
    pub error: Option<String>,
}

impl Row {
    /// A column as a number; panics with the column list when it is missing or not a number.
    pub fn num(&self, name: &str) -> f64 {
        let v = self.cols.get(name).unwrap_or_else(|| panic!("oracle row has no column {name}: {:?}", self.cols.keys().collect::<Vec<_>>()));
        v.parse().unwrap_or_else(|_| panic!("oracle column {name} = {v:?} is not a number"))
    }
    pub fn int(&self, name: &str) -> i64 {
        let x = self.num(name);
        assert_eq!(x.fract(), 0.0, "oracle column {name} = {x} is not whole");
        x as i64
    }
    /// A register argument a logged stub received (`reg` = "rdx" or "r8"), from its first logged call.
    pub fn call_arg(&self, stub: &str, reg: &str) -> Option<u64> {
        let call = self.calls.iter().find(|c| c.starts_with(stub) && c[stub.len()..].starts_with(' '))?;
        let key = format!(" {reg}=");
        let at = call.find(&key)? + key.len();
        call[at..].split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
    }
}

/// A located emulator, case folder and install.
#[derive(Clone, Debug)]
pub struct Oracle {
    exe: PathBuf,
    cases: PathBuf,
    game_exe: PathBuf,
}

fn env_or(key: &str, default: &str) -> PathBuf {
    std::env::var_os(key).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(default))
}

impl Oracle {
    /// Finds everything a run needs, or says what is missing.
    pub fn find() -> Result<Oracle, String> {
        let exe = env_or("WTS_ORACLE", DEFAULT_ORACLE);
        let cases = env_or("WTS_ORACLE_CASES", DEFAULT_CASES);
        let game_exe = env_or("WTS_GAME", DEFAULT_GAME).join("bin/win_x64/amtrucks.exe");
        for (what, p, var) in [("emulator", &exe, "WTS_ORACLE"), ("case folder", &cases, "WTS_ORACLE_CASES"), ("game executable", &game_exe, "WTS_GAME")] {
            if !p.exists() {
                return Err(format!("{what} not found at {} (set {var})", p.display()));
            }
        }
        Ok(Oracle { exe, cases, game_exe })
    }

    /// For a test: the oracle with the named case file, or `None` after printing why the test is skipped
    /// (a panic instead when `WTS_ORACLE_REQUIRED=1`).
    pub fn for_test(case: &str) -> Option<Oracle> {
        let found = Oracle::find().and_then(|o| {
            if o.case_path(case).exists() { Ok(o) } else { Err(format!("case file {case}.toml not found in {}", o.cases.display())) }
        });
        match found {
            Ok(o) => Some(o),
            Err(why) if std::env::var("WTS_ORACLE_REQUIRED").is_ok_and(|v| v == "1") => panic!("oracle required but absent: {why}"),
            Err(why) => {
                eprintln!("SKIPPED oracle differential test ({case}): {why}");
                None
            }
        }
    }

    fn case_path(&self, case: &str) -> PathBuf {
        self.cases.join(format!("{case}.toml"))
    }

    /// Runs the named case file (`fines_amount` for `fines_amount.toml`) on these rows instead of its own.
    /// Returns one `Row` per input row, in order.
    pub fn run(&self, case: &str, rows: &[Inputs]) -> Result<Vec<Row>, String> {
        let text = std::fs::read_to_string(self.case_path(case)).map_err(|e| format!("read case {case}: {e}"))?;
        let toml = with_rows(&text, rows);
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("wts-oracle-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).map_err(|e| format!("temp folder: {e}"))?;
        let res = self.run_in(&dir, &toml, rows.len());
        let _ = std::fs::remove_dir_all(&dir);
        res
    }

    fn run_in(&self, dir: &Path, toml: &str, n: usize) -> Result<Vec<Row>, String> {
        let case_file = dir.join("case.toml");
        let out = dir.join("out.tsv");
        std::fs::write(&case_file, toml).map_err(|e| format!("write case: {e}"))?;
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
        let o = Command::new(&self.exe)
            .arg("run")
            .arg(&case_file)
            .arg("--out")
            .arg(&out)
            .arg("--exe")
            .arg(&self.game_exe)
            .arg("--threads")
            .arg(threads.to_string())
            .output()
            .map_err(|e| format!("start {}: {e}", self.exe.display()))?;
        let tsv = std::fs::read_to_string(&out).map_err(|e| format!("emulator wrote no table ({e}); stderr: {}", String::from_utf8_lossy(&o.stderr)))?;
        let log = std::fs::read_to_string(dir.join("out.tsv.log")).unwrap_or_default();
        parse(&tsv, &log, n)
    }
}

/// True for a TOML table header line: `[name]` or `[[name]]`, with an optional comment.
fn header(line: &str) -> Option<&str> {
    let t = line.split('#').next().unwrap_or("").trim();
    let inner = t.strip_prefix("[[").and_then(|s| s.strip_suffix("]]")).or_else(|| t.strip_prefix('[').and_then(|s| s.strip_suffix(']')))?;
    inner.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.').then_some(inner)
}

/// The case text without its own `[sweep]` and `[[case]]` rows, plus the given rows as `[[case]]` tables.
pub fn with_rows(text: &str, rows: &[Inputs]) -> String {
    let mut out = String::with_capacity(text.len() + rows.len() * 64);
    let mut skip = false;
    for line in text.lines() {
        if let Some(h) = header(line) {
            skip = h == "sweep" || h == "case";
        }
        if !skip {
            out.push_str(line);
            out.push('\n');
        }
    }
    for r in rows {
        out.push_str("\n[[case]]\n");
        for (k, v) in r {
            let _ = writeln!(out, "{k} = {}", v.toml());
        }
    }
    out
}

fn parse(tsv: &str, log: &str, n: usize) -> Result<Vec<Row>, String> {
    let mut lines = tsv.lines();
    let names: Vec<&str> = lines.next().ok_or("empty table")?.split('\t').collect();
    let mut rows: Vec<Row> = lines
        .filter(|l| !l.is_empty())
        .map(|l| Row { cols: names.iter().zip(l.split('\t')).map(|(k, v)| (k.to_string(), v.to_string())).collect(), ..Default::default() })
        .collect();
    if rows.len() != n {
        return Err(format!("emulator returned {} rows for {n} inputs", rows.len()));
    }
    // The log has one line per row, in the table's order: "case i: ok[; calls: a, b]" or "case i: FAILED: why"
    // (a failed row stays in the table with ERR outputs).
    for l in log.lines().filter(|l| l.starts_with("case ")) {
        let Some((head, rest)) = l.split_once(": ") else { continue };
        let Some(r) = head["case ".len()..].parse::<usize>().ok().and_then(|i| rows.get_mut(i)) else { continue };
        if let Some(why) = rest.strip_prefix("FAILED: ") {
            r.error = Some(why.to_string());
        } else if let Some(c) = rest.strip_prefix("ok; calls: ") {
            r.calls = c.split(", ").map(str::to_string).collect();
        }
    }
    Ok(rows)
}

/// Small deterministic generator (SplitMix64) so a failing row can be reproduced from its seed.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Whole number in `lo..=hi`.
    pub fn int(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next_u64() % (hi - lo + 1) as u64) as i64
    }
    /// 32-bit float in `[lo, hi)`.
    pub fn f32(&mut self, lo: f32, hi: f32) -> f32 {
        let u = (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32;
        lo + (hi - lo) * u
    }
    /// One of the given values.
    pub fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[self.next_u64() as usize % xs.len()]
    }
}

/// Seed for a test: `WTS_ORACLE_SEED` when set, else the given fixed one (printed either way).
pub fn seed(default: u64) -> u64 {
    let s = std::env::var("WTS_ORACLE_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(default);
    eprintln!("oracle seed {s} (rerun with WTS_ORACLE_SEED={s})");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_replace_sweep_and_cases() {
        let text = "entry = 1\n[defaults]\na = 1\n[[case]]\na = 2\n[[out]]\nname = \"x\" # keep\nfields = [\n  { at = 0 },\n]\n[sweep]\na = [1, 2]\n";
        let t = with_rows(text, &[vec![("a", Val::Int(7)), ("b", Val::F32(0.1))]]);
        assert!(!t.contains("[sweep]") && !t.contains("a = 2") && !t.contains("a = [1, 2]"), "{t}");
        assert!(t.contains("[[out]]\nname = \"x\" # keep\nfields = [\n  { at = 0 },\n]\n"), "{t}");
        assert!(t.ends_with("[[case]]\na = 7\nb = 0.1\n"), "{t}");
    }

    #[test]
    fn table_and_log_parse_in_input_order() {
        let tsv = "a\tout\n1\t5\n2\tERR\n3\t9\n";
        let log = "case 0: ok; calls: fine_paid from 0x1 (in fn 0x2) rdx=0 r8=180\ncase 1: FAILED: unmapped read\ncase 2: ok\nall done\n";
        let r = parse(tsv, log, 3).unwrap();
        assert_eq!(r[0].int("out"), 5);
        assert_eq!(r[0].call_arg("fine_paid", "r8"), Some(180));
        assert_eq!(r[1].error.as_deref(), Some("unmapped read"));
        assert_eq!(r[2].int("a"), 3);
        assert_eq!(r[2].call_arg("fine_paid", "r8"), None);
        assert!(parse(tsv, log, 4).is_err());
    }

    #[test]
    fn rng_repeats_and_stays_in_range() {
        let (mut a, mut b) = (Rng::new(5), Rng::new(5));
        for _ in 0..1000 {
            let x = a.int(-3, 4);
            assert_eq!(x, b.int(-3, 4));
            assert!((-3..=4).contains(&x));
            let f = a.f32(0.5, 2.0);
            b.f32(0.5, 2.0);
            assert!((0.5..2.0).contains(&f));
        }
    }

    #[test]
    fn float_text_round_trips() {
        for f in [0.1f32, 2.777_778, 1e-7, 12.5, 0.0] {
            assert_eq!(Val::F32(f).toml().parse::<f64>().unwrap() as f32, f);
        }
    }
}
