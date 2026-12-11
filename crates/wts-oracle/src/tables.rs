//! Stored expected-value tables: `check_table(spec, rule, f, tolerance)`.
//!
//! A table is a TSV at `<WTS_ORACLE_TABLES>/<spec>/<rule>.tsv` (default `A:/dev/wts-re/oracle/tables`): a header
//! row of column names, then one numeric row per case. `f` gets a [`TableRow`] (inputs by column name) and returns
//! the outputs as `(column, value)` pairs; every returned column must exist in the table and is compared with an
//! absolute tolerance. Columns `f` does not return are inputs or ignored.

use std::path::PathBuf;

const DEFAULT_TABLES: &str = "A:/dev/wts-re/oracle/tables";
/// Mismatches printed before the rest are only counted.
const SHOW: usize = 10;

/// One table row: column values by name.
pub struct TableRow<'a> {
    names: &'a [String],
    vals: &'a [f64],
}

impl TableRow<'_> {
    /// Value of column `name`; panics when the table has no such column.
    pub fn get(&self, name: &str) -> f64 {
        let i = self.names.iter().position(|n| n == name).unwrap_or_else(|| panic!("table has no column `{name}` (columns: {:?})", self.names));
        self.vals[i]
    }
    pub fn int(&self, name: &str) -> i64 {
        self.get(name).round() as i64
    }
}

/// Folder holding the tables.
pub fn tables_dir() -> PathBuf {
    std::env::var_os("WTS_ORACLE_TABLES").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(DEFAULT_TABLES))
}

/// Parse a TSV into (header, rows). Non-numeric cells are an error.
pub fn parse_tsv(text: &str) -> Result<(Vec<String>, Vec<Vec<f64>>), String> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#'));
    let head: Vec<String> = lines.next().ok_or("empty table")?.split('\t').map(|s| s.trim().to_string()).collect();
    let mut rows = Vec::new();
    for (i, l) in lines.enumerate() {
        let r: Result<Vec<f64>, _> = l.split('\t').map(|c| c.trim().parse::<f64>()).collect();
        let r = r.map_err(|e| format!("row {}: {e}", i + 1))?;
        if r.len() != head.len() {
            return Err(format!("row {}: {} cells, header has {}", i + 1, r.len(), head.len()));
        }
        rows.push(r);
    }
    Ok((head, rows))
}

/// Compare `f` with the table for `spec` / `rule` (spec file stem such as `economy-complete`, rule id such as
/// `E1`). Missing table: prints a note and returns `false` (the test passes, like the install-reading tests;
/// `WTS_ORACLE_REQUIRED=1` makes it a failure). Differences beyond `tolerance` panic after listing the first
/// mismatches with their inputs. Returns `true` when the table was checked. The parity scanner counts a call
/// with literal `spec` and `rule` as a test of that rule.
pub fn check_table(spec: &str, rule: &str, f: impl Fn(&TableRow) -> Vec<(&'static str, f64)>, tolerance: f64) -> bool {
    let path = tables_dir().join(spec).join(format!("{rule}.tsv"));
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            let msg = format!("check_table {spec} {rule}: no table at {} ({e})", path.display());
            if std::env::var("WTS_ORACLE_REQUIRED").is_ok_and(|v| v == "1") {
                panic!("{msg}");
            }
            eprintln!("SKIP {msg}");
            return false;
        }
    };
    let (head, rows) = parse_tsv(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let (mut bad, mut checked) = (0usize, 0usize);
    for (i, vals) in rows.iter().enumerate() {
        let row = TableRow { names: &head, vals };
        let outs = f(&row);
        let mut diffs = Vec::new();
        for (name, ours) in outs {
            let Some(c) = head.iter().position(|n| n == name) else { panic!("{}: no output column `{name}`", path.display()) };
            checked += 1;
            if !((ours - vals[c]).abs() <= tolerance) {
                diffs.push(format!("{name}: table {} ours {ours}", vals[c]));
            }
        }
        if !diffs.is_empty() {
            bad += 1;
            if bad <= SHOW {
                let inputs: Vec<String> = head.iter().zip(vals).map(|(n, v)| format!("{n}={v}")).collect();
                eprintln!("MISMATCH {spec} {rule} row {}: {} | {}", i + 1, diffs.join(", "), inputs.join(" "));
            }
        }
    }
    eprintln!("check_table {spec} {rule}: {} rows, {checked} values, {bad} rows differ", rows.len());
    assert!(bad == 0, "{spec} {rule}: {bad} of {} rows differ from the table (first {SHOW} printed above)", rows.len());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_rejects() {
        let (h, r) = parse_tsv("a\tb\n1\t2.5\n3\t4\n").unwrap();
        assert_eq!(h, ["a", "b"]);
        assert_eq!(r, [vec![1.0, 2.5], vec![3.0, 4.0]]);
        assert!(parse_tsv("a\tb\n1\n").is_err());
        assert!(parse_tsv("a\n x\n").is_err());
    }

    #[test]
    fn missing_table_skips() {
        assert!(!check_table("no-such-spec", "R0", |_| vec![], 0.0));
    }
}
