//! Table test: our access-rule word build against stock's rule-word builder rows (oracle, behavior only; 1224 rows of
//! tokens and params to word and flags, run on the shipped vehicle and trailer type tables). Source: traffic-complete spec
//! 27.29 and 27.30 in the RE notes; the rows hold behavior only. Columns: token count, tokens, params, rule word, flags, ok.

#[cfg(test)]
mod tests {
    use wts_world::access_word::{AccessDefs, RuleDef};

    const ROWS: &str = include_str!("oracle_rows/access_rule_word_rows.tsv");

    #[test]
    fn rule_word_matches_every_oracle_row() {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new(&game)) else { eprintln!("SKIP: game install not found (set WTS_GAME)"); return };
        let d = AccessDefs::load(&vfs);
        let mut n = 0;
        for line in ROWS.lines().skip(1) {
            let c: Vec<&str> = line.split('\t').collect();
            let ntok: usize = c[0].parse().unwrap();
            let nparams: usize = c[8].parse().unwrap();
            let nums: Vec<i64> = c[3..3 + nparams].iter().map(|v| v.parse().unwrap()).collect();
            let tokens: Vec<String> = c[1..1 + ntok].iter().map(|s| s.to_string()).collect();
            let want = (u64::from_str_radix(c[9].trim_start_matches("0x"), 16).unwrap(), c[10].parse::<u8>().unwrap());
            let got = d.rule_word(&RuleDef { access: true, nums, tokens, more: vec![] });
            assert_eq!(got, want, "row {line}");
            n += 1;
        }
        assert_eq!(n, 1224);
    }
}
