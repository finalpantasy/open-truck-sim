//! Lane and trajectory access words (traffic-complete spec 27.29, 27.29 addendum, 27.30; RT-ACCESS2).
//!
//! A word has 20 vehicle bits (0-19, the order of `traffic_vehicle_type.sii`), nine trailer bits (40-48, the order of
//! `traffic_trailer_type.sii`) and three flag bits: 60 exclusive, 61 context-specific, 62 player access off. A rule
//! (`rule: "actor_access"` in `traffic_rules.sii`) builds a rule word from its tokens; a lane type folds its rules,
//! additional rules included, onto an accumulator. Behavior written from measured lane words and the shipped defs.
//!
//! Not implemented (open, RT-ACCESS3): the disallow lane row of `freeway.no_trucks` and the start-side, group-pass and
//! forced-fallback steps of the neighbor combine. [`combine_neighbors`] is the end-side step of spec 27.29 addendum items 2-4,
//! without a stock row for a lane next to a different lane.

use std::collections::HashMap;

use wts_formats::defs::units;
use wts_formats::sii::Unit;
use wts_formats::vfs::Vfs;

pub const TRAILER_SHIFT: u32 = 40;
const VEHICLE_MASK: u64 = (1 << 40) - 1;
const TRAILER_MASK: u64 = 0xffff << TRAILER_SHIFT;
/// The 60 low bits ORed by the neighbor combine.
const LOW60: u64 = (1 << 60) - 1;
pub const EXCLUSIVE: u64 = 1 << 60;
pub const CONTEXT: u64 = 1 << 61;
pub const PLAYER_OFF: u64 = 1 << 62;
/// A trajectory with no rule (`_tj_default`): every vehicle and trailer bit (56 bits).
pub const TJ_DEFAULT_WORD: u64 = (1 << 56) - 1;

const F_ALLOW: u8 = 1;
const F_VEHICLE: u8 = 2;
const F_TRAILER: u8 = 4;
const F_PLAYER: u8 = 8;

/// A vehicle or trailer type: its name and tags. A rule token names a type or tags it; the hash covers 13 characters.
#[derive(Clone, Debug, Default)]
pub struct TypeEntry {
    pub name: String,
    pub tags: Vec<String>,
}

fn token_eq(a: &str, b: &str) -> bool {
    a.chars().take(13).eq(b.chars().take(13))
}

impl TypeEntry {
    fn hit(&self, token: &str) -> bool {
        token_eq(&self.name, token) || self.tags.iter().any(|t| token_eq(t, token))
    }
}

/// One `traffic_rule_data` unit.
#[derive(Clone, Debug, Default)]
pub struct RuleDef {
    pub access: bool,
    pub nums: Vec<i64>,
    pub tokens: Vec<String>,
    pub more: Vec<String>,
}

/// One `traffic_lane_data` unit (rank 0 when absent).
#[derive(Clone, Debug, Default)]
pub struct LaneDef {
    pub name: String,
    pub rank: u32,
    pub rules: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct AccessDefs {
    pub vehicles: Vec<TypeEntry>,
    pub trailers: Vec<TypeEntry>,
    pub rules: HashMap<String, RuleDef>,
    pub lanes: Vec<LaneDef>,
}

fn last_segment(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

fn rule_ref(s: &str) -> String {
    s.trim().trim_start_matches("traffic_rule.").to_string()
}

fn type_entries(us: &[Unit]) -> Vec<TypeEntry> {
    us.iter().map(|u| TypeEntry { name: last_segment(&u.name).to_string(), tags: u.all("tags").map(|t| t.trim().to_string()).collect() }).collect()
}

/// Units of `<dir>/<stem>.sii` then `<dir>/<stem>.*.sii` in file order.
fn units_in_file_order(vfs: &Vfs, dir: &str, stem: &str) -> Vec<Unit> {
    let (mut files, _) = vfs.list(dir);
    files.sort_by_key(|f| (f != &format!("{stem}.sii"), f.clone()));
    files.iter().filter(|f| f.strip_prefix(stem).is_some_and(|r| r.starts_with('.') && r.ends_with(".sii"))).flat_map(|f| units(vfs, &format!("{dir}/{f}"))).collect()
}

impl AccessDefs {
    /// Reads the vehicle and trailer type arrays, the rules and the lane types from the install.
    pub fn load(vfs: &Vfs) -> Self {
        let mut d = AccessDefs::default();
        d.vehicles = type_entries(&units_in_file_order(vfs, "def/vehicle", "traffic_vehicle_type"));
        d.trailers = type_entries(&units_in_file_order(vfs, "def/vehicle", "traffic_trailer_type"));
        for u in units_in_file_order(vfs, "def/world", "traffic_rules") {
            d.rules.insert(u.short_name().to_string(), Self::rule_def(&u));
        }
        d.lanes = units_in_file_order(vfs, "def/world", "traffic_lane")
            .iter()
            .filter(|u| u.kind == "traffic_lane_data")
            .map(|u| LaneDef { name: u.short_name().to_string(), rank: u.get("rank").and_then(|r| r.trim().parse().ok()).unwrap_or(0), rules: u.all("traffic_rules").map(rule_ref).collect() })
            .collect();
        d
    }

    pub fn rule_def(u: &Unit) -> RuleDef {
        RuleDef {
            access: u.get("rule").is_some_and(|r| r.trim() == "actor_access"),
            nums: u.all("num_params").filter_map(|n| n.split_whitespace().next()?.parse().ok()).collect(),
            tokens: u.all("str_params").map(|s| s.trim().to_string()).collect(),
            more: u.all("additional_rules").map(rule_ref).collect(),
        }
    }

    /// The rule word and flags of an access rule (27.29 items 1-2).
    pub fn rule_word(&self, r: &RuleDef) -> (u64, u8) {
        let p = |i: usize| r.nums.get(i).copied();
        let mut flags = 0u8;
        let mut word = 0u64;
        if p(0).unwrap_or(0) != 0 {
            flags |= F_ALLOW;
        }
        match p(1) {
            Some(1) => word |= EXCLUSIVE,
            Some(2) => word |= CONTEXT,
            _ => {}
        }
        let vehicle = p(2).unwrap_or(1) != 0;
        let trailer = p(3).unwrap_or(1) != 0;
        if vehicle {
            flags |= F_VEHICLE;
        }
        if trailer {
            flags |= F_TRAILER;
        }
        if let Some(v) = p(4) {
            flags |= F_PLAYER;
            if v == 0 {
                word |= PLAYER_OFF;
            }
        }
        for t in &r.tokens {
            if vehicle {
                for (i, e) in self.vehicles.iter().enumerate().take(40) {
                    if e.hit(t) {
                        word |= 1 << i;
                    }
                }
            }
            if trailer {
                for (i, e) in self.trailers.iter().enumerate().take(16) {
                    if e.hit(t) {
                        word |= 1 << (TRAILER_SHIFT as usize + i);
                    }
                }
            }
        }
        (word, flags)
    }

    /// Applies one rule to an accumulator (27.30 item 2).
    pub fn apply_rule(&self, acc: u64, r: &RuleDef) -> u64 {
        if !r.access {
            return acc;
        }
        let (w, f) = self.rule_word(r);
        let allow = f & F_ALLOW != 0;
        // An earlier exclusive rule closes the word to later allows; a disallow always applies.
        if allow && acc & EXCLUSIVE != 0 {
            return acc;
        }
        let mut a = acc;
        let excl_allow = allow && w & EXCLUSIVE != 0;
        let mut part = |mask: u64, on: bool| {
            if !on {
                return;
            }
            let v = w & mask;
            if allow {
                a |= v;
            } else {
                a &= !v;
            }
            if excl_allow {
                a = a & !mask | v;
            }
        };
        part(VEHICLE_MASK, f & F_VEHICLE != 0);
        part(TRAILER_MASK, f & F_TRAILER != 0);
        if f & F_PLAYER != 0 {
            a = if w & PLAYER_OFF != 0 { a | PLAYER_OFF } else { a & !PLAYER_OFF };
        }
        a | (w & (EXCLUSIVE | CONTEXT))
    }

    /// Applies the named rule, then its additional rules in listed order (pre-order), onto `acc`.
    pub fn fold_rule(&self, mut acc: u64, name: &str, depth: u8) -> u64 {
        let Some(r) = self.rules.get(name) else { return acc };
        acc = self.apply_rule(acc, r);
        if depth < 8 {
            for m in &r.more {
                acc = self.fold_rule(acc, m, depth + 1);
            }
        }
        acc
    }

    /// The access word of a lane type: its rules in listed order on an accumulator that starts at 0 (27.30 item 3).
    pub fn lane_type_word(&self, lane: &LaneDef) -> u64 {
        lane.rules.iter().fold(0, |a, r| self.fold_rule(a, r, 0))
    }

    /// The lane-type table: ascending by rank, ties in file order; a lane flag's bits 12-19 index it.
    pub fn lane_type_table(&self) -> Vec<(String, u64)> {
        let mut v: Vec<&LaneDef> = self.lanes.iter().collect();
        v.sort_by_key(|l| l.rank);
        v.into_iter().map(|l| (l.name.clone(), self.lane_type_word(l))).collect()
    }

    /// The word of a trajectory or prefab curve with access rule `name`. `_tj_default` means no rule: every bit, plus
    /// bit 62 when the descriptor's derived flag 14 is set (27.30 item 5). Any other name folds onto that word.
    pub fn trajectory_word(&self, name: &str, flag14: bool) -> u64 {
        let a0 = TJ_DEFAULT_WORD | if flag14 { PLAYER_OFF } else { 0 };
        if name == "_tj_default" { a0 } else { self.fold_rule(a0, name, 0) }
    }

    /// Whether a word admits vehicle type `index` (bit test; bit 62 is the player flag and never read here).
    pub fn admits(word: u64, vehicle_index: usize) -> bool {
        vehicle_index < 40 && word >> vehicle_index & 1 == 1
    }

    pub fn vehicle_index(&self, name: &str) -> Option<usize> {
        self.vehicles.iter().position(|v| v.name == name)
    }
}

/// End-side neighbor combine (27.29 addendum items 2-4): the lane keeps the vehicle and trailer bits that at least one
/// connected lane also allows; bit 61 is own AND (OR of neighbors), or the AND over neighbors when own is clear; bit 60
/// stays when set, else takes the AND over neighbors; bit 62 is own. No neighbors: unchanged. Items 5-8 (empty mask,
/// group pass, forced fallback) are not read into rows and are not implemented.
pub fn combine_neighbors(own: u64, neighbors: &[u64]) -> u64 {
    if neighbors.is_empty() {
        return own;
    }
    let or = neighbors.iter().fold(0, |a, w| a | w);
    let and = neighbors.iter().fold(u64::MAX, |a, w| a & w);
    let mut out = own & or & LOW60 & !(EXCLUSIVE | CONTEXT);
    out |= own & PLAYER_OFF;
    let b61 = if own & CONTEXT != 0 { own & or & CONTEXT } else { and & CONTEXT };
    let b60 = if own & EXCLUSIVE != 0 { EXCLUSIVE } else { and & EXCLUSIVE };
    out | b61 | b60
}

#[cfg(test)]
mod tests {
    use super::*;

    // Rows: (lane type, measured or folded word) from the H1 lane dump (175 lanes: 168 road, 1 truck_lane, 6 train) and the
    // vehicle-lane rows (118 of 118 road); behavior values only.
    const ROAD: u64 = 0x3b00_0007_c17d;
    const TRUCK_LANE: u64 = 0x1000_2300_0006_0064;
    const RAIL_TRAIN: u64 = 0x5000_8400_0000_2800;

    fn defs() -> Option<AccessDefs> {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let vfs = Vfs::open(std::path::Path::new(&game)).ok()?;
        Some(AccessDefs::load(&vfs))
    }

    fn word(t: &[(String, u64)], name: &str) -> u64 {
        t.iter().find(|(n, _)| n == name).map(|x| x.1).unwrap_or_else(|| panic!("{name}"))
    }

    #[test]
    fn row_lane_type_words_fold_from_the_shipped_defs() {
        let Some(d) = defs() else { eprintln!("SKIP: game install not found (set WTS_GAME)"); return };
        assert_eq!(d.vehicles.len(), 20);
        assert_eq!(d.trailers.len(), 9);
        let t = d.lane_type_table();
        assert_eq!(word(&t, "road.local"), ROAD);
        assert_eq!(word(&t, "road.freeway"), ROAD);
        assert_eq!(word(&t, "road.freeway.truck_lane"), TRUCK_LANE);
        assert_eq!(word(&t, "rail.train"), RAIL_TRAIN);
        assert_eq!(word(&t, "side_road"), 0x3);
        assert_eq!(word(&t, "no_vehicles"), 0);
        // a type token sets every type that lists the tag: escorts ride a road lane
        assert!(AccessDefs::admits(ROAD, d.vehicle_index("escort_front").unwrap()));
        assert!(!AccessDefs::admits(ROAD, d.vehicle_index("car_custom").unwrap()));
        assert!(!AccessDefs::admits(ROAD, d.vehicle_index("train").unwrap()));
    }

    #[test]
    fn row_lane_type_index_is_rank_ascending_in_file_order() {
        let Some(d) = defs() else { eprintln!("SKIP: game install not found (set WTS_GAME)"); return };
        let t = d.lane_type_table();
        let at = |n: &str| t.iter().position(|(m, _)| m == n).unwrap();
        assert_eq!(at("road.divided"), 0x18);
        assert_eq!(at("road.freeway"), 0x21);
        assert_eq!(at("road.freeway.on_ramp"), 0x1a);
        assert_eq!(at("rail.train.cargo"), 0x07);
    }

    #[test]
    fn row_trajectory_words() {
        let Some(d) = defs() else { eprintln!("SKIP: game install not found (set WTS_GAME)"); return };
        assert_eq!(d.trajectory_word("_tj_default", false), 0xff_ffff_ffff_ffff);
        assert_eq!(d.trajectory_word("_tj_default", true), 0x4000_0000_0000_0000 | 0xff_ffff_ffff_ffff);
        for (n, w) in [
            ("car_only", 0x1000_0000_0006_0001u64),
            ("trucks_only", 0x1000_2100_0006_0024),
            ("bus_only", 0x1000_1000_0000_0100),
            ("tram_only", 0x5000_4000_0000_0400),
            ("es_fr_only", 0x10ff_ff00_0002_0000),
            ("es_ba_only", 0x10ff_ff00_0004_0000),
            ("es_only", 0x10ff_ff00_0006_0000),
            ("agri_check_t", 0x10ff_ff00_0000_0074),
            ("agri_check_o", 0xff_ffff_ffff_ff8b),
            ("no_trucks", 0xff_fcff_ffff_ff9b),
        ] {
            assert_eq!(d.trajectory_word(n, false), w, "{n}");
        }
    }

    fn mini() -> AccessDefs {
        let v = |n: &str, tags: &[&str]| TypeEntry { name: n.into(), tags: tags.iter().map(|s| s.to_string()).collect() };
        let r = |access, nums: &[i64], toks: &[&str]| RuleDef { access, nums: nums.to_vec(), tokens: toks.iter().map(|s| s.to_string()).collect(), more: vec![] };
        let mut d = AccessDefs { vehicles: vec![v("car", &["road"]), v("truck", &["road", "heavy"]), v("train", &[])], trailers: vec![v("semi", &["road"]), v("rail", &[])], ..Default::default() };
        d.rules.insert("road".into(), r(true, &[1, 0], &["road"]));
        d.rules.insert("trucks".into(), r(true, &[1, 1], &["heavy"]));
        d.rules.insert("any_car".into(), r(true, &[1, 0], &["car"]));
        d.rules.insert("no_truck".into(), r(true, &[0, 0], &["truck"]));
        d.rules.insert("no_veh".into(), r(true, &[1, 0, 0, 1], &["road"]));
        d.rules.insert("no_trl".into(), r(true, &[1, 0, 1, 0], &["road"]));
        d.rules.insert("hidden".into(), r(true, &[1, 0, 1, 1, 0], &["train"]));
        d.rules.insert("shown".into(), r(true, &[1, 0, 1, 1, 1], &["train"]));
        d.rules.insert("ctx".into(), r(true, &[1, 2], &["car"]));
        d
    }

    #[test]
    fn row_apply_order_and_params() {
        let d = mini();
        let f = |names: &[&str]| names.iter().fold(0, |a, n| d.fold_rule(a, n, 0));
        assert_eq!(f(&["road"]), 0b011 | 1 << 40);
        assert_eq!(f(&["road", "trucks"]), EXCLUSIVE | 0b010, "exclusive allow replaces the vehicle and trailer bits");
        assert_eq!(f(&["trucks", "road"]), f(&["trucks"]), "an allow after an exclusive is ignored");
        assert_eq!(f(&["trucks", "no_truck"]), EXCLUSIVE, "a disallow always applies");
        assert_eq!(f(&["road", "no_truck"]), 0b001 | 1 << 40);
        assert_eq!(f(&["no_veh"]), 1 << 40, "p2 = 0 leaves the vehicle bits clear");
        assert_eq!(f(&["no_trl"]), 0b011, "p3 = 0 leaves the trailer bits clear");
        assert_eq!(f(&["hidden"]), 0b100 | PLAYER_OFF, "p4 = 0 sets bit 62");
        assert_eq!(f(&["hidden", "shown"]), 0b100, "p4 > 0 clears it");
        assert_eq!(f(&["road", "ctx"]), 0b011 | 1 << 40 | CONTEXT);
        assert_eq!(f(&["unknown"]), 0);
    }

    #[test]
    fn row_neighbor_combine_end_side() {
        let road = ROAD;
        let trucks = 0x1000_2100_0006_0024u64;
        // spec 27.29 addendum test: own road, one neighbor trucks_only: truck bits only
        assert_eq!(combine_neighbors(road, &[trucks]) & LOW60, 0x2100_0006_0024);
        assert_eq!(combine_neighbors(road, &[trucks]) & EXCLUSIVE, EXCLUSIVE, "own bit 60 clear takes the AND over neighbors");
        assert_eq!(combine_neighbors(road, &[road]), road, "a lane beside an equal lane keeps its word");
        assert_eq!(combine_neighbors(road, &[]), road);
        assert_eq!(combine_neighbors(road | PLAYER_OFF, &[road]), road | PLAYER_OFF);
    }
}
