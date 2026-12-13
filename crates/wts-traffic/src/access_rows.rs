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

/// RT-PREFAB-ACCESS-WORD (6.11a item 1, 27.30 item 5), real-format rows from the install: the .ppd curve blocks' traffic rule tokens
/// (ConverterPIX `ppd_curve_t`, SCS wiki prefab descriptor page) as the nav cache holds them, resolved to curve words by the shipped
/// defs. Rows: `trucks_only` admits truck bits and no car; `rail_tram` only the tram; a rule with no access content (`cross_line`,
/// `lane_join`) and no rule leave the all-types word, so only those two names get an entry.
#[cfg(test)]
mod curve_rows {
    use crate::density::Density;

    #[test]
    fn prefab_curve_rules_resolve_to_words_from_the_install() {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new(&game)) else { eprintln!("SKIP: game install not found (set WTS_GAME)"); return };
        let Some(graph) = wts_nav::cache::path_for(std::path::Path::new(&game)).ok().and_then(|p| wts_nav::cache::load(&p).ok()) else { eprintln!("SKIP: no lane graph cache for the game install (set WTS_GAME)"); return };
        let d = Density::load(&vfs);
        let bit = |n: &str| d.type_bits[n];
        let admits = |rule: &str, ty: &str| wts_world::access_word::AccessDefs::admits(d.curve_access[rule], bit(ty));
        assert!(admits("trucks_only", "truck_light") || admits("trucks_only", "truck_heavy") || admits("trucks_only", "truck"), "trucks_only admits a truck type");
        assert!(!admits("trucks_only", "car"), "trucks_only refuses a car");
        assert!(!admits("rail_tram", "car") && !admits("rail_tram", "truck_light"), "rail_tram refuses road vehicles");
        for plain in ["cross_line", "cross_end", "lane_split", "lane_join", "private_road", "limit_40"] {
            assert!(!d.curve_access.contains_key(plain), "{plain} has no word of its own");
        }
        // The nav cache carries those tokens on the real curves: trucks_only on 3, rail_tram on 50 (Barstow-area data not required).
        let on = |n: &str| graph.edges.iter().filter(|e| e.kind == wts_nav::kind::PREFAB && e.traffic_rule != u16::MAX && graph.names[usize::from(e.traffic_rule)] == n).count();
        assert!(on("trucks_only") > 0 && on("cross_line") > 1000, "curve rule tokens are in the nav cache");
    }
}
