//! The offer rules of `market` against the stock saves the spec `job-offers.md` quotes.
//!
//! The saves are not in the repo: they are read at test time from `OTS_OFFER_SAVES` (default
//! `A:/dev/world-truck-sim/run/offer-saves`): `s1.sii` (S1, a fresh stock profile at minute 628)
//! and `s2/<minute>.sii` (S2 at five times). A test whose save is missing says so and passes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use wts_freight::market::{self, Rules};
use wts_freight::mt::Mt;

fn dir() -> PathBuf {
    std::env::var_os("OTS_OFFER_SAVES").map_or_else(|| PathBuf::from("A:/dev/world-truck-sim/run/offer-saves"), PathBuf::from)
}

/// One unit of a text save: kind, name, fields in order.
struct U {
    kind: String,
    name: String,
    fields: Vec<(String, String)>,
}

impl U {
    fn get(&self, k: &str) -> Option<&str> {
        self.fields.iter().find(|f| f.0 == k).map(|f| f.1.as_str())
    }
    fn num(&self, k: &str) -> u32 {
        self.get(k).and_then(|v| v.parse().ok()).unwrap_or(u32::MAX)
    }
    fn list(&self, k: &str) -> Vec<&str> {
        let p = format!("{k}[");
        self.fields.iter().filter(|f| f.0.starts_with(&p)).map(|f| f.1.as_str()).collect()
    }
}

fn load(name: &str) -> Option<Vec<U>> {
    let path = dir().join(name);
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!("skipped: no save at {}", path.display());
        return None;
    };
    let d = wts_save::container::decode(&bytes).expect("save decodes");
    let text = if d.bytes.starts_with(b"BSII") { wts_save::text::to_text(&wts_save::bsii::Document::parse(&d.bytes).expect("BSII")) } else { String::from_utf8_lossy(&d.bytes).into_owned() };
    let mut out: Vec<U> = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if let Some(head) = l.strip_suffix('{') {
            if let Some((kind, name)) = head.split_once(" : ") {
                out.push(U { kind: kind.trim().into(), name: name.trim().into(), fields: Vec::new() });
            }
        } else if let Some((k, v)) = l.split_once(": ")
            && let Some(u) = out.last_mut() {
                u.fields.push((k.trim().into(), v.trim().trim_matches('"').into()));
            }
    }
    Some(out)
}

/// Every company with its offers (`None` for an empty slot) and its cargo market seeds.
struct Save {
    game_time: u32,
    companies: Vec<(String, Vec<Option<(String, u32, u32, u32, u8)>>, Vec<u32>)>,
}

fn save(name: &str) -> Option<Save> {
    let units = load(name)?;
    let by_name: BTreeMap<&str, &U> = units.iter().map(|u| (u.name.as_str(), u)).collect();
    let game_time = units.iter().find(|u| u.kind == "economy").expect("economy").num("game_time");
    let companies = units
        .iter()
        .filter(|u| u.kind == "company")
        .map(|c| {
            let offers = c
                .list("job_offer")
                .iter()
                .map(|id| {
                    let o = by_name[id];
                    let cargo = o.get("cargo").unwrap_or("null");
                    (cargo != "null").then(|| (cargo.to_string(), o.num("shortest_distance_km"), o.num("ferry_time"), o.num("expiration_time"), o.num("urgency") as u8))
                })
                .collect();
            let seeds = c.list("cargo_offer_seeds").iter().map(|s| s.parse().unwrap()).collect();
            (c.name.clone(), offers, seeds)
        })
        .collect();
    Some(Save { game_time, companies })
}

#[test]
fn s1_offer_facts() {
    let Some(s) = save("s1.sii") else { return };
    assert_eq!(s.game_time, 628);
    assert_eq!(s.companies.len(), 2186);
    let offers: Vec<_> = s.companies.iter().flat_map(|c| c.1.iter().flatten()).collect();
    let slots: usize = s.companies.iter().map(|c| c.1.len()).sum();
    assert_eq!((slots, offers.len()), (6837, 6353));

    // 3.3 step 7 at long distance rank 0: the skill cap is 403 km and no offer passes it.
    let rules = Rules::default();
    assert_eq!(rules.max_distance_per_rank[0], 403.0);
    assert_eq!(offers.iter().map(|o| o.1).max(), Some(403));

    // 3.3 step 6: no company offers one cargo twice.
    for (name, list, _) in &s.companies {
        let cargoes: Vec<&String> = list.iter().flatten().map(|o| &o.0).collect();
        let set: BTreeSet<&String> = cargoes.iter().copied().collect();
        assert_eq!(set.len(), cargoes.len(), "{name}");
    }

    // 3.6 and 3.3 step 13: offers filled at minute 600 (urgency 0, no sleep) carry the expiry
    // clamped to their earliest start: 600 + trunc(km / 62 * 60) +
    // ferry_time - 100 holds for 5384 of 6353 (the spec's count since 2026-12-08).
    let clamped = offers.iter().filter(|o| o.4 == 0 && i64::from(o.3) == market::earliest_start(&rules, 600, o.1, o.2, 0, 0)).count();
    assert_eq!(clamped, 5384);
    // The rest were refilled later (floor now + 5) or are not clamped; none expires before 605.
    assert!(offers.iter().all(|o| o.3 >= 605));
    // 3.5: urgent rank 0 gives urgency 0 everywhere.
    assert!(offers.iter().all(|o| o.4 == 0));

    // 4.1: the seeds of minute 628, drawn at 600: 600 + 180 ..= 600 + 1799.
    let seeds: Vec<u32> = s.companies.iter().flat_map(|c| c.2.iter().copied()).collect();
    assert!(s.companies.iter().all(|c| c.2.len() == market::SEEDS || c.2.is_empty()));
    assert!(!seeds.is_empty() && seeds.iter().all(|&x| (780..2400).contains(&x)), "{:?}", (seeds.iter().min(), seeds.iter().max()));
}

#[test]
fn s2_cargo_market_queue() {
    // 4.1: between two saves the expired seeds drop out in order and new ones are appended.
    let (Some(a), Some(b)) = (save("s2/4895.sii"), save("s2/7988.sii")) else { return };
    let later: BTreeMap<&str, &Vec<u32>> = b.companies.iter().map(|c| (c.0.as_str(), &c.2)).collect();
    let mut mt = Mt::new(1);
    let (mut checked, mut dropped) = (0, 0);
    for (name, _, seeds) in &a.companies {
        let Some(&want) = later.get(name.as_str()) else { continue };
        if seeds.is_empty() {
            continue;
        }
        let mut got = seeds.clone();
        market::refill(&mut got, b.game_time, &mut mt, (180, 1800));
        let kept = seeds.iter().filter(|&&x| x > b.game_time).count();
        dropped += seeds.len() - kept;
        assert_eq!(got.len(), want.len(), "{name}");
        // The kept seeds match exactly, in order. The appended ones were drawn between the saves;
        // S2 runs mods that change `cargo_validity_*`, so only their lower bound holds.
        assert_eq!(got[..kept], want[..kept], "{name}");
        assert!(want[kept..].iter().all(|&x| x >= a.game_time + 180), "{name}: {want:?}");
        checked += 1;
    }
    assert!(checked > 2000 && dropped > 0, "{checked} companies, {dropped} seeds dropped");
}
