//! Stored expected-value tables: `check_table(spec, rule, f, tolerance)`.
//!
//! A table is a TSV at `<WTS_ORACLE_TABLES>/<spec>/<rule>.tsv` (default `A:/dev/wts-re/oracle/tables`): a header
//! row of column names, then one row per case. `f` gets a [`TableRow`] (inputs by column name) and returns
//! the outputs as `(column, value)` pairs; every returned column must exist in the table and is compared with an
//! absolute tolerance. Columns `f` does not return are inputs or ignored.
//!
//! Cells: a number (`1`, `2.5`, `NaN`), a `0x` hex word (read exactly as `u64`; as a number it is that value),
//! `-` (no value: the oracle run produced nothing there) or any other text.
//!
//! Columns: a name that repeats in the header is addressed by occurrence, `name#2` is the second `name`
//! (1-based; plain `name` is the first), and `@5` is the column at position 5 (0-based). That works for inputs
//! (`row.get("hyst#2")`) and for output names. Compare rules: a numeric or hex cell must be within the tolerance;
//! a `-` cell matches only an output of `f64::NAN` (report "no value" that way); a `NaN` cell matches `NaN`; a text
//! cell is not comparable as a number and panics (read it with [`TableRow::text`] and assert it yourself).

use std::path::PathBuf;

const DEFAULT_TABLES: &str = "A:/dev/wts-re/oracle/tables";
/// Mismatches printed before the rest are only counted.
const SHOW: usize = 10;

/// One table cell.
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Num(f64),
    Hex(u64),
    /// `-`: no value.
    Dash,
    Text(String),
}

impl Cell {
    fn parse(raw: &str) -> Cell {
        // Text keeps its spaces (a search needle may end in one); only the line end is cut.
        let raw = raw.trim_end_matches(['\r', '\n']);
        let s = raw.trim();
        if s == "-" {
            return Cell::Dash;
        }
        if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            if let Ok(v) = u64::from_str_radix(h, 16) {
                return Cell::Hex(v);
            }
        }
        // A whole number a double cannot hold exactly (packed text words of the desktop tables) is kept exact as `Hex`.
        if let Ok(v) = s.parse::<u64>() {
            if v as f64 as u64 != v {
                return Cell::Hex(v);
            }
        }
        match s.parse::<f64>() {
            Ok(v) => Cell::Num(v),
            Err(_) => Cell::Text(raw.to_string()),
        }
    }
    /// Numeric value; `-` is NaN, text is None.
    fn num(&self) -> Option<f64> {
        match self {
            Cell::Num(v) => Some(*v),
            Cell::Hex(v) => Some(*v as f64),
            Cell::Dash => Some(f64::NAN),
            Cell::Text(_) => None,
        }
    }
    fn show(&self) -> String {
        match self {
            Cell::Num(v) => v.to_string(),
            Cell::Hex(v) => format!("{v:#x}"),
            Cell::Dash => "-".into(),
            Cell::Text(t) => t.clone(),
        }
    }
}

/// A parsed table: header names and rows of cells.
#[derive(Debug)]
pub struct Table {
    pub head: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
}

/// Column index for `name` (`name`, `name#n`, `@pos`); Err names what is wrong.
fn column(head: &[String], name: &str) -> Result<usize, String> {
    if let Some(p) = name.strip_prefix('@') {
        let i: usize = p.parse().map_err(|_| format!("bad column position `{name}`"))?;
        return if i < head.len() { Ok(i) } else { Err(format!("position {i} out of range ({} columns)", head.len())) };
    }
    let (base, nth) = match name.rsplit_once('#') {
        Some((b, n)) if n.parse::<usize>().is_ok() => (b, n.parse::<usize>().unwrap()),
        _ => (name, 1),
    };
    if nth == 0 {
        return Err(format!("occurrence in `{name}` is 1-based"));
    }
    head.iter().enumerate().filter(|(_, h)| h.as_str() == base).nth(nth - 1).map(|(i, _)| i).ok_or_else(|| format!("no column `{name}` (columns: {head:?})"))
}

/// One table row: cell values by column.
pub struct TableRow<'a> {
    names: &'a [String],
    cells: &'a [Cell],
}

impl TableRow<'_> {
    fn cell(&self, name: &str) -> &Cell {
        &self.cells[column(self.names, name).unwrap_or_else(|e| panic!("{e}"))]
    }
    /// Value of column `name`; panics when the table has no such column or the cell is text. `-` is NaN.
    pub fn get(&self, name: &str) -> f64 {
        self.cell(name).num().unwrap_or_else(|| panic!("column `{name}` = `{}` is text, not a number", self.cell(name).show()))
    }
    pub fn int(&self, name: &str) -> i64 {
        self.get(name).round() as i64
    }
    /// Exact `0x` hex word (or a non-negative whole number).
    pub fn hex(&self, name: &str) -> u64 {
        match self.cell(name) {
            Cell::Hex(v) => *v,
            Cell::Num(v) if *v >= 0.0 && v.fract() == 0.0 => *v as u64,
            c => panic!("column `{name}` = `{}` is not a hex word", c.show()),
        }
    }
    /// The cell as written (`-` and numbers too).
    pub fn text(&self, name: &str) -> String {
        self.cell(name).show()
    }
    /// True when the cell holds a value (not `-`).
    pub fn has(&self, name: &str) -> bool {
        !matches!(self.cell(name), Cell::Dash)
    }
}

/// Folder holding the tables.
pub fn tables_dir() -> PathBuf {
    std::env::var_os("WTS_ORACLE_TABLES").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(DEFAULT_TABLES))
}

/// Parse a TSV into header and rows of [`Cell`]s. Every row must have as many cells as the header.
pub fn parse_tsv(text: &str) -> Result<Table, String> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#'));
    let head: Vec<String> = lines.next().ok_or("empty table")?.split('\t').map(|s| s.trim().to_string()).collect();
    let mut rows = Vec::new();
    for (i, l) in lines.enumerate() {
        let r: Vec<Cell> = l.split('\t').map(Cell::parse).collect();
        if r.len() != head.len() {
            return Err(format!("row {}: {} cells, header has {}", i + 1, r.len(), head.len()));
        }
        rows.push(r);
    }
    Ok(Table { head, rows })
}

/// Compare `f` with the table for `spec` / `rule` (spec file stem such as `economy-complete`, rule id such as
/// `E1`). Missing table: prints a note and returns `false` (the test passes, like the install-reading tests;
/// `WTS_ORACLE_REQUIRED=1` makes it a failure). Differences beyond `tolerance` panic after listing the first
/// mismatches with their inputs. Returns `true` when the table was checked. The parity scanner counts a call
/// with literal `spec` and `rule` as a test of that rule.
pub fn check_table(spec: &str, rule: &str, f: impl Fn(&TableRow) -> Vec<(&'static str, f64)>, tolerance: f64) -> bool {
    check_table_in(&tables_dir(), spec, rule, f, tolerance)
}

/// [`check_table`] with the tables folder given.
pub fn check_table_in(dir: &std::path::Path, spec: &str, rule: &str, f: impl Fn(&TableRow) -> Vec<(&'static str, f64)>, tolerance: f64) -> bool {
    let path = dir.join(spec).join(format!("{rule}.tsv"));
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
    let Table { head, rows } = parse_tsv(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let (mut bad, mut checked) = (0usize, 0usize);
    for (i, cells) in rows.iter().enumerate() {
        let row = TableRow { names: &head, cells };
        let outs = f(&row);
        let mut diffs = Vec::new();
        for (name, ours) in outs {
            let c = column(&head, name).unwrap_or_else(|e| panic!("{}: output column: {e}", path.display()));
            let want = cells[c].num().unwrap_or_else(|| panic!("{}: output column `{name}` holds text `{}`; compare it with row.text()", path.display(), cells[c].show()));
            checked += 1;
            let same = if want.is_nan() || ours.is_nan() { want.is_nan() && ours.is_nan() } else { (ours - want).abs() <= tolerance };
            if !same {
                diffs.push(format!("{name}: table {} ours {ours}", cells[c].show()));
            }
        }
        if !diffs.is_empty() {
            bad += 1;
            if bad <= SHOW {
                let inputs: Vec<String> = head.iter().zip(cells).map(|(n, v)| format!("{n}={}", v.show())).collect();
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
        let t = parse_tsv("a\tb\n1\t2.5\n3\t4\n").unwrap();
        assert_eq!(t.head, ["a", "b"]);
        assert_eq!(t.rows, [vec![Cell::Num(1.0), Cell::Num(2.5)], vec![Cell::Num(3.0), Cell::Num(4.0)]]);
        assert!(parse_tsv("a\tb\n1\n").is_err());
    }

    #[test]
    fn dash_hex_text_cells() {
        let t = parse_tsv("a\tb\tc\td\n-\t0xff\tword\tNaN\n").unwrap();
        assert_eq!(t.rows[0][0], Cell::Dash);
        assert_eq!(t.rows[0][1], Cell::Hex(255));
        assert_eq!(t.rows[0][2], Cell::Text("word".into()));
        assert!(matches!(t.rows[0][3], Cell::Num(v) if v.is_nan()));
        let r = TableRow { names: &t.head, cells: &t.rows[0] };
        assert!(!r.has("a") && r.has("b"));
        assert_eq!(r.hex("b"), 255);
        assert_eq!(r.get("b"), 255.0);
        assert!(r.get("a").is_nan());
        assert_eq!(r.text("c"), "word");
        assert_eq!(r.text("a"), "-");
    }

    #[test]
    fn hex_is_exact_above_2_53() {
        let t = parse_tsv("h\n0xffffffffffffffff\n").unwrap();
        assert_eq!(TableRow { names: &t.head, cells: &t.rows[0] }.hex("h"), u64::MAX);
    }

    #[test]
    fn repeated_names_by_occurrence_and_position() {
        let t = parse_tsv("x\thyst\ty\thyst\n1\t2\t3\t4\n").unwrap();
        let r = TableRow { names: &t.head, cells: &t.rows[0] };
        assert_eq!((r.get("hyst"), r.get("hyst#1"), r.get("hyst#2")), (2.0, 2.0, 4.0));
        assert_eq!((r.get("@0"), r.get("@3")), (1.0, 4.0));
        assert!(column(&t.head, "hyst#3").is_err());
        assert!(column(&t.head, "hyst#0").is_err());
        assert!(column(&t.head, "@4").is_err());
    }

    #[test]
    fn missing_table_skips() {
        assert!(!check_table("no-such-spec", "R0", |_| vec![], 0.0));
    }

    fn with_table(rule: &str, body: &str, f: impl Fn(&TableRow) -> Vec<(&'static str, f64)>) -> std::thread::Result<bool> {
        let dir = std::env::temp_dir().join(format!("wts-oracle-unit-{}", std::process::id())).join("spec");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{rule}.tsv")), body).unwrap();
        let base = dir.parent().unwrap().to_path_buf();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check_table_in(&base, "spec", rule, f, 1e-9)));
        let _ = std::fs::remove_dir_all(&base);
        r
    }

    #[test]
    fn check_compares_dash_hex_and_repeated_columns() {
        let body = "k\thyst\tv\thyst\n-\t1\t0x10\t2\n";
        let ok = with_table("t1", body, |r| vec![("k", f64::NAN), ("hyst#1", r.get("hyst")), ("hyst#2", 2.0), ("v", 16.0), ("@3", 2.0)]);
        assert!(ok.unwrap());
        // the second `hyst` differing is caught (the old parser compared only the first)
        assert!(with_table("t2", body, |_| vec![("hyst#2", 3.0)]).is_err());
        // a `-` cell against a number is a mismatch
        assert!(with_table("t3", body, |_| vec![("k", 0.0)]).is_err());
    }
}
