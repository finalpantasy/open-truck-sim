//! Helpers for the economy table tests: stock install data, and a text reader for tables whose cells are not all numbers
//! (`-`, hex words, names), which `check_table` cannot parse.
#![allow(dead_code)]

use std::collections::HashMap;

/// `level_xp[]` of the player's install (`def/economy_data_xp.sii`); None (test passes, says so) without an install.
pub fn install_level_xp() -> Option<Vec<u32>> {
    const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";
    let vfs = wts_formats::vfs::Vfs::open(std::path::Path::new(GAME))
        .ok()
        .or_else(|| std::env::var("OTS_GAME").ok().and_then(|g| wts_formats::vfs::Vfs::open(std::path::Path::new(&g)).ok()));
    match vfs {
        Some(v) => Some(wts_economy::defs::EconomyDefs::load(&v).level_xp),
        None => {
            eprintln!("SKIP no game install for level_xp");
            None
        }
    }
}

/// One row of a text table: cells by column name.
pub struct Row {
    cells: HashMap<String, String>,
}

impl Row {
    pub fn s(&self, k: &str) -> &str {
        self.cells.get(k).unwrap_or_else(|| panic!("no column `{k}`")).as_str()
    }
    /// Number cell; `0x` hex and `NaN` accepted.
    pub fn f(&self, k: &str) -> f64 {
        let v = self.s(k);
        match v.strip_prefix("0x") {
            Some(h) => u64::from_str_radix(h, 16).unwrap() as f64,
            None => v.parse().unwrap_or_else(|e| panic!("column `{k}` = `{v}`: {e}")),
        }
    }
    pub fn n(&self, k: &str) -> i64 {
        self.f(k).round() as i64
    }
    pub fn hex(&self, k: &str) -> u64 {
        u64::from_str_radix(self.s(k).trim_start_matches("0x"), 16).unwrap()
    }
    /// True when the cell holds a value (not `-`).
    pub fn has(&self, k: &str) -> bool {
        self.s(k) != "-"
    }
}

/// Rows of `<WTS_ORACLE_TABLES>/<spec>/<rule>.tsv`; None (SKIP) when the table is missing.
pub fn rows(spec: &str, rule: &str) -> Option<Vec<Row>> {
    let path = wts_oracle::tables_dir().join(spec).join(format!("{rule}.tsv"));
    let Ok(text) = std::fs::read_to_string(&path) else {
        if std::env::var("WTS_ORACLE_REQUIRED").is_ok_and(|v| v == "1") {
            panic!("no table at {}", path.display());
        }
        eprintln!("SKIP no table at {}", path.display());
        return None;
    };
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let head: Vec<String> = lines.next()?.split('\t').map(|s| s.trim().to_string()).collect();
    Some(lines.map(|l| Row { cells: head.iter().cloned().zip(l.split('\t').map(|c| c.trim().to_string())).collect() }).collect())
}
