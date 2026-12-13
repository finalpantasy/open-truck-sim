//! Stock reference rows (`vs-stock/<area>.tsv`) and the PASS/FAIL verdict.
//!
//! Columns (tab separated, `#` lines are comments): `id  spot  metric  stock  lo  hi  unit  source  date`.
//! `lo`/`hi` are the accepted range for ours; both empty means the row is informational (no verdict).

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Ref {
    pub id: String,
    pub spot: String,
    pub metric: String,
    pub stock: Option<f64>,
    pub lo: Option<f64>,
    pub hi: Option<f64>,
    pub unit: String,
    pub source: String,
    pub date: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail,
    Info,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Verdict::Pass => "PASS",
            Verdict::Fail => "FAIL",
            Verdict::Info => "info",
        }
    }
}

fn num(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() || s == "-" {
        None
    } else {
        s.parse().ok()
    }
}

/// Parses the file text. A row with fewer than 9 columns or a bad number in stock/lo/hi is an error naming the line.
pub fn parse(text: &str) -> Result<Vec<Ref>, String> {
    let mut rows = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') || line.starts_with("id\t") {
            continue;
        }
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() < 9 {
            return Err(format!("line {}: {} columns, need 9", n + 1, c.len()));
        }
        for (i, name) in [(3, "stock"), (4, "lo"), (5, "hi")] {
            let t = c[i].trim();
            if !t.is_empty() && t != "-" && t.parse::<f64>().is_err() {
                return Err(format!("line {}: {name} '{t}' is not a number", n + 1));
            }
        }
        rows.push(Ref {
            id: c[0].into(),
            spot: c[1].into(),
            metric: c[2].into(),
            stock: num(c[3]),
            lo: num(c[4]),
            hi: num(c[5]),
            unit: c[6].into(),
            source: c[7].into(),
            date: c[8].trim().into(),
        });
    }
    Ok(rows)
}

pub fn verdict(ours: f64, r: &Ref) -> Verdict {
    match (r.lo, r.hi) {
        (None, None) => Verdict::Info,
        (lo, hi) => {
            if lo.is_none_or(|l| ours >= l) && hi.is_none_or(|h| ours <= h) {
                Verdict::Pass
            } else {
                Verdict::Fail
            }
        }
    }
}

/// `$OTS_STOCK_REFS` or the default directory, then `vs-stock/<area>.tsv`. None when the file is absent.
pub fn root() -> String {
    std::env::var("OTS_STOCK_REFS").unwrap_or_else(|_| "A:/dev/wts-re/stock-refs".into())
}

pub fn find(area: &str) -> Option<PathBuf> {
    let root = root();
    let p = Path::new(&root)
        .join("vs-stock")
        .join(format!("{area}.tsv"));
    p.is_file().then_some(p)
}

pub fn fmt_range(r: &Ref) -> String {
    match (r.lo, r.hi) {
        (Some(l), Some(h)) => format!("{l:.2}..{h:.2}"),
        (Some(l), None) => format!(">={l:.2}"),
        (None, Some(h)) => format!("<={h:.2}"),
        (None, None) => "-".into(),
    }
}

pub fn fmt_stock(r: &Ref) -> String {
    r.stock.map_or("-".into(), |s| format!("{s:.2}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: &str = "# c\nid\tspot\tmetric\tstock\tlo\thi\tunit\tsource\tdate\nt1\t-95700,12500\tper_km\t0.29\t0.07\t0.51\t/km\tspec 27.16\t2026-12-12\nt1\t-95700,12500\tstuck\t-\t\t\tn\tnone\t2026-12-12\n";

    #[test]
    fn parses_rows_skips_comments_and_header() {
        let r = parse(T).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(
            (r[0].stock, r[0].lo, r[0].hi),
            (Some(0.29), Some(0.07), Some(0.51))
        );
        assert_eq!((r[1].stock, r[1].lo, r[1].hi), (None, None, None));
        assert_eq!(r[0].spot, "-95700,12500");
    }

    #[test]
    fn bad_rows_name_the_line() {
        assert!(parse("a\tb\n").unwrap_err().starts_with("line 1"));
        assert!(
            parse("a\tb\tc\tx\t\t\tu\ts\td\n")
                .unwrap_err()
                .contains("stock")
        );
    }

    #[test]
    fn verdict_is_inclusive_and_info_without_range() {
        let r = parse(T).unwrap();
        assert_eq!(verdict(0.07, &r[0]), Verdict::Pass);
        assert_eq!(verdict(0.51, &r[0]), Verdict::Pass);
        assert_eq!(verdict(0.06, &r[0]), Verdict::Fail);
        assert_eq!(verdict(0.52, &r[0]), Verdict::Fail);
        assert_eq!(verdict(9.0, &r[1]), Verdict::Info);
    }

    #[test]
    fn one_sided_range() {
        let mut r = parse(T).unwrap().remove(0);
        r.hi = None;
        assert_eq!(verdict(100.0, &r), Verdict::Pass);
        r.lo = None;
        r.hi = Some(1.0);
        assert_eq!(verdict(2.0, &r), Verdict::Fail);
    }
}
