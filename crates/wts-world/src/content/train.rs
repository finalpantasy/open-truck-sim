//! Standing trains: a depot consist on a rail lane.
//!
//! Stock spawns trains as AI traffic on rail lanes (`docs/world-content.md`, "Trains"). Parked trains are
//! the part a still shows: a locomotive and its cars standing on a rail lane. Rules used, from the game's
//! own definitions (`def/vehicle/traffic_storage_train*.sii`, `traffic_storage_trailer_train*.sii`,
//! `def/world/traffic_rules*.sui`, `traffic_rules_spawn.sui`) as the behavior spec reads them:
//! - locomotive: a `traffic_vehicle` of the `train` storage with the tag the rule names (`cargo`);
//! - cars: `traffic_trailer` units of the `trailer_train` storage with the rule's tag (`depot`, `depot_short`),
//!   each only where its `traffic_spawn_condition` (`type: area`) holds; `slave_trailer` follows the car;
//! - `s_train_dp` (inside a company area): frequency 0.02, at most one consist alive per area,
//!   5 to 8 `depot` cars or 2 to 3 `depot_short`;
//! - a parked train stands head first on the lane, cars behind it along the track.
//!
//! The roll is a hash of the area (stock rolls at spawn time, every load: `docs/world-content.md`).
//! `WTS_FORCE_TRAIN=<x>,<z>` stands a consist at that spot whatever the area and the roll say, so stills can
//! be compared; `WTS_TRAIN_DEBUG=1` prints what was chosen.

use glam::{DVec3, Mat3, Vec3};
use super::{Placer, Registry, Vehicle, chance};
use wts_formats::vfs::Vfs;
use crate::map::Loaded;
use crate::rail::{Kind, RailLane, rail_lanes};
use crate::train_rng::{ConsistGen, ConsistRng, derived_seed, group_count, pick};

/// `s_train_dp`: chance per area and at most one train alive per area.
const DEPOT_FREQUENCY: f32 = 0.02;
/// Spawn-timer interval constants `P_lo`, `P_hi`, measured in a live stock run (`runtime-measured.md`); the
/// timer uses `lerp(P_LO, P_HI, u)` with `u` a 15-bit random over 32767 (0..1 inclusive).
const P_LO: f64 = 0.5;
const P_HI: f64 = 1.5;
/// `s_train_crg` frequency (`def/world/traffic_rules_spawn.sui`).
const CARGO_FREQUENCY: f64 = 0.015;
/// Seconds a train stays alive near the player: from 600 m ahead (where it spawns) to 250 m behind (where it
/// despawns) at the locomotive's 72 km/h.
const CARGO_LIFETIME_S: f64 = 850.0 / 20.0;
/// Sectors with rail one train is spread over: stock allows one live train of a type in the whole world, and a
/// view reaches about this many rail sectors. Open: reader question NG-3.
const RAIL_SECTORS_IN_VIEW: f64 = 3.0;
/// Lane ends closer than this are one track continuing (the navigation graph's strict link distance).
const JOIN_M: f64 = 2.25;
/// Space between two coupled units, meters. Not read from any file.
const COUPLER_GAP_M: f64 = 0.5;

/// A path of rail points in the direction of travel.
struct Track {
    pts: Vec<DVec3>,
}

impl Track {
    fn length(&self) -> f64 {
        self.pts.windows(2).map(|w| (w[1] - w[0]).length()).sum()
    }

    /// The point `d` meters back from the end of the track.
    fn back_from_end(&self, d: f64) -> DVec3 {
        let mut left = d.max(0.0);
        for w in self.pts.windows(2).rev() {
            let l = (w[1] - w[0]).length();
            if left <= l {
                return w[1] + (w[0] - w[1]) * if l > 1e-9 { left / l } else { 0.0 };
            }
            left -= l;
        }
        self.pts[0]
    }
}

/// The track that ends at point `s` of lane `i`, with lanes that lead into it added behind until it is
/// `need` meters long (or no lane leads in). A junction takes the lane that arrives straightest.
fn track_to(lanes: &[RailLane], i: usize, s: f64, need: f64) -> Track {
    let lane = &lanes[i];
    let mut pts: Vec<DVec3> = Vec::new();
    let mut run = 0.0;
    for w in lane.points.windows(2) {
        let l = (w[1] - w[0]).length();
        if run >= s {
            break;
        }
        if pts.is_empty() {
            pts.push(w[0]);
        }
        let take = (s - run).min(l);
        pts.push(w[0] + (w[1] - w[0]) * if l > 1e-9 { take / l } else { 0.0 });
        run += l;
    }
    let mut track = Track { pts };
    let mut used = vec![i];
    while track.length() < need && track.pts.len() >= 2 {
        let (start, next) = (track.pts[0], track.pts[1]);
        let dir = (next - start).normalize_or_zero();
        let before = lanes
            .iter()
            .enumerate()
            .filter(|(k, l)| !used.contains(k) && l.points.last().is_some_and(|e| (*e - start).length() < JOIN_M) && l.points.len() >= 2)
            .map(|(k, l)| {
                let n = l.points.len();
                let d = (l.points[n - 1] - l.points[n - 2]).normalize_or_zero();
                (k, d.dot(dir))
            })
            .filter(|(_, c)| *c > 0.5)
            .max_by(|a, b| a.1.total_cmp(&b.1));
        let Some((k, _)) = before else { break };
        used.push(k);
        let mut pre: Vec<DVec3> = lanes[k].points.clone();
        pre.pop();
        pre.extend(track.pts);
        track.pts = pre;
    }
    track
}

/// Nearest point of any train lane to `(x, z)`: (lane, meters along it, distance).
fn nearest(lanes: &[RailLane], x: f64, z: f64) -> Option<(usize, f64, f64)> {
    let mut best: Option<(usize, f64, f64)> = None;
    for (i, l) in lanes.iter().enumerate() {
        let mut run = 0.0;
        for w in l.points.windows(2) {
            let (a, b) = (w[0], w[1]);
            let ab = b - a;
            let len2 = ab.x * ab.x + ab.z * ab.z;
            let t = if len2 > 1e-9 { (((x - a.x) * ab.x + (z - a.z) * ab.z) / len2).clamp(0.0, 1.0) } else { 0.0 };
            let d = (a.x + ab.x * t - x).hypot(a.z + ab.z * t - z);
            if best.is_none_or(|b| d < b.2) {
                best = Some((i, run + ab.length() * t, d));
            }
            run += ab.length();
        }
    }
    best
}

/// Whether a car's area conditions hold in an area with these tags: an empty list (no condition) always;
/// else some condition whose parameters name an area tag, a leading `!` meaning none of the rest.
fn car_allowed(v: &Vehicle, area: &[String]) -> bool {
    v.spawn_area.is_empty()
        || v.spawn_area.iter().any(|params| match params.split_first() {
            Some((first, rest)) if first == "!" => !rest.iter().any(|p| area.contains(p)),
            _ => params.iter().any(|p| area.contains(p)),
        })
}

/// Which rule makes a consist.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rule {
    /// `s_train_dp`: the rule's own chain (`depot 5-8` or `depot_short 2-3`).
    Depot,
    /// `s_train_crg`: one of the locomotive's `trailer_chains[]`.
    Cargo,
}

/// One group of a chain: a trailer type (`train_cargo`) or a unit name, and how many cars.
struct Group<'a> {
    name: &'a str,
    lo: usize,
    hi: usize,
}

fn parse_chain(chain: &str) -> Vec<Group<'_>> {
    chain
        .split('|')
        .filter_map(|g| {
            let mut w = g.split_whitespace();
            let name = w.next()?;
            let n = w.next_back().unwrap_or("1");
            let (lo, hi): (usize, usize) = match n.split_once('-') {
                Some((a, b)) => (a.parse().ok()?, b.parse().ok()?),
                None => (n.parse().ok()?, n.parse().ok()?),
            };
            Some(Group { name, lo, hi: hi.max(lo) })
        })
        .collect()
}

/// A random 32-bit draw for this consist from its position: stands in for the traffic manager's clock-seeded
/// generator (`train-spawning.md` TR-RNG4), so a spot always makes the same consist.
fn manager_draw(key: [f64; 3]) -> u32 {
    ((chance(key, 901) * 16_777_216.0) as u32) << 8 | (chance(key, 902) * 256.0) as u32 & 0xff
}

/// The cars of a chain, front to back (`train-spawning.md` Answers 3, TR-RNG3, TR-GRP): for each group one design,
/// found by starting at a random index of the type's designs and moving on until one passes its area
/// conditions, then a count of that design (`min + floor(r x (max - min + 1) / 2^32)`, no draw when min >= max).
/// All draws come from generator B.
fn chain_cars<'v>(chain: &str, pool: &'v [Vehicle], cargo_pool: &'v [Vehicle], area: &[String], any_tag: bool, b: &mut ConsistGen) -> Option<Vec<&'v Vehicle>> {
    let mut out = Vec::new();
    for g in parse_chain(chain).iter() {
        let designs: Vec<&Vehicle> = if g.name == "train_cargo" {
            cargo_pool.iter().filter(|v| !v.tags.last().is_some_and(|n| n.starts_with("train_car.cargo.rack"))).collect()
        } else {
            pool.iter().chain(cargo_pool).filter(|v| if any_tag { v.tags.iter().any(|n| n == g.name) } else { v.tags.last().is_some_and(|n| n == g.name) }).collect()
        };
        if designs.is_empty() {
            return None;
        }
        let start = pick(b.next(), designs.len());
        let v = (0..designs.len()).map(|k| designs[(start + k) % designs.len()]).find(|v| car_allowed(v, area))?;
        let n = if g.lo >= g.hi { g.lo } else { group_count(g.lo, g.hi, b.next()) };
        for _ in 0..n {
            out.push(v);
        }
    }
    Some(out)
}

/// The locomotive and cars of one consist, front to back: a locomotive of type `loco_kind` (`train`,
/// `train_wire`) with the tag, then the cars the rule asks for. `Err` names what could not be built.
/// Generator A picks the locomotive and the chain, B everything after (TR-RNG4).
fn pick_units(reg: &Registry, vfs: &Vfs, rule: Rule, loco_kind: &str, loco_tag: &str, area: &[String], key: [f64; 3]) -> Result<Vec<Vehicle>, &'static str> {
    let loco_all = reg.vehicles(vfs, loco_kind);
    let locos: Vec<&Vehicle> = loco_all.iter().filter(|v| v.tags.iter().any(|t| t == loco_tag)).collect();
    let car_all = reg.vehicles(vfs, "trailer_train");
    let cargo_all = reg.vehicles(vfs, "trailer_train_cargo");
    if locos.is_empty() {
        return Err("train: no locomotive");
    }
    let mut rng = ConsistRng::new(manager_draw(key));
    let loco = locos[if locos.len() > 1 { pick(rng.a.next(), locos.len()) } else { 0 }];
    let mut units: Vec<Vehicle> = vec![loco.clone()];
    // Candidate chains: the rule's own (`s_train_dp`: `depot 5-8`, `depot_short 2-3`), else the locomotive's.
    let own = ["depot 5-8".to_string(), "depot_short 2-3".to_string()];
    let chains: &[String] = if rule == Rule::Depot { &own } else { &loco.chains };
    let n = chains.len();
    if n == 0 {
        return Err("train: locomotive has no chain");
    }
    // One chain uniformly (no draw for one), the next ones in order with wrap if it cannot be built.
    let first = if n > 1 { pick(rng.a.next(), n) } else { 0 };
    // One more draw of A seeds B.
    let mut b = ConsistGen::seed(derived_seed(rng.a.next()));
    let Some(cars) = (0..n).find_map(|k| chain_cars(&chains[(first + k) % n], &car_all, &cargo_all, area, rule == Rule::Depot, &mut b)) else {
        return Err("train: no chain could be built");
    };
    for car in cars {
        units.push(car.clone());
        if rule == Rule::Depot {
            if let Some(slave) = car.slave.as_deref().and_then(|name| car_all.iter().find(|v| v.tags.last().is_some_and(|t| t == name))) {
                units.push(slave.clone());
            }
        }
    }
    Ok(units)
}

impl Placer<'_> {
    /// Stands one consist, its locomotive's front at `s` meters along lane `i`, on the track behind.
    fn stand_consist(&mut self, lanes: &[RailLane], i: usize, s: f64, area: &[String], key: [f64; 3], rule: Rule) {
        let units = match pick_units(self.reg, self.vfs, rule, "train", "cargo", area, key) {
            Ok(u) => u,
            Err(why) => return self.count(why),
        };
        let units: Vec<&Vehicle> = units.iter().collect();
        // Coupler positions (z along the model): the locomotive's tow hook, each car's front and rear hook.
        let mut hooks = Vec::new();
        for (k, v) in units.iter().enumerate() {
            if (self.sizes)(&v.chassis).is_none() {
                return self.count("train: model not in the cooked store, left out");
            }
            let m = self.reg.model(self.vfs, &v.chassis);
            let Some(e) = self.reg.ends(self.vfs, &v.chassis) else { return self.count("train: model does not read") };
            // Where the data has none (`couplers` empty) the body ends stand in, with the gap constant (open: reader question NG-4).
            let (f, r) = if k == 0 { (e.0, m.couplers[2].unwrap_or(e.1)) } else { (m.couplers[0].unwrap_or(e.0 - COUPLER_GAP_M as f32 / 2.0), m.couplers[1].unwrap_or(e.1 + COUPLER_GAP_M as f32 / 2.0)) };
            hooks.push((f, r));
        }
        // Centers along the track measured back from the head: the locomotive's center is half its body
        // behind its front; each next center is the previous rear hook plus this car's front hook.
        let loco_len = f64::from(hooks[0].1 - hooks[0].0);
        let mut centers = vec![loco_len / 2.0];
        for k in 1..units.len() {
            let prev = centers[k - 1] + f64::from(hooks[k - 1].1);
            centers.push(prev + f64::from(-hooks[k].0));
        }
        let total = centers.last().copied().unwrap_or(0.0) + f64::from(hooks.last().map_or(0.0, |h| h.1));
        let track = track_to(lanes, i, s, total);
        if track.length() < total * 0.5 {
            return self.count("train: not enough track behind the head");
        }
        if std::env::var_os("WTS_TRAIN_DEBUG").is_some() {
            eprintln!("train track from {:?} to {:?}", track.pts[0], track.pts.last());
            eprintln!("train: lane {i} {} at s {s:.1} head {:?} {} cars {} track {:.0} m of {total:.0} m: {}", lanes[i].lane_type, lanes[i].at(s).0, match rule { Rule::Depot => "depot", Rule::Cargo => "cargo" }, units.len() - 1, track.length(), units.iter().map(|v| v.tags.last().cloned().unwrap_or_default()).collect::<Vec<_>>().join(" + "));
        }
        for (k, v) in units.iter().enumerate() {
            let (f, r) = hooks[k];
            let (head, tail) = (track.back_from_end(centers[k] + f64::from(f)), track.back_from_end(centers[k] + f64::from(r)));
            let dir = (head - tail).normalize_or_zero();
            if dir == DVec3::ZERO {
                continue;
            }
            let center = (head + tail) * 0.5;
            let zax = (-dir).as_vec3();
            let xax = Vec3::Y.cross(zax).normalize_or_zero();
            let yax = zax.cross(xax);
            let rot = Mat3::from_cols(xax, yax, zax);
            let m = self.reg.model(self.vfs, &v.chassis);
            self.vehicle(v, &m, center, rot, Vec::new());
        }
        self.count("train placed");
    }

    /// Trains of one sector: the forced one (`WTS_FORCE_TRAIN`), and depot trains in company areas.
    pub(super) fn trains(&mut self, map: &Loaded, holds: &dyn Fn([f64; 3]) -> bool) {
        // `x,z` or `x,z,depot`: the default is a cargo consist from the locomotive's chains.
        let forced: Option<(f64, f64, Rule)> = std::env::var("WTS_FORCE_TRAIN").ok().and_then(|v| {
            let mut it = v.split(',');
            let (x, z) = (it.next()?.trim().parse().ok()?, it.next()?.trim().parse().ok()?);
            Some((x, z, if it.next().is_some_and(|r| r.trim() == "depot") { Rule::Depot } else { Rule::Cargo }))
        });
        if std::env::var_os("WTS_NO_TRAINS").is_some() {
            return;
        }
        let lanes: Vec<RailLane> = rail_lanes(self.defs, map).into_iter().filter(|l| l.kind == Kind::Cargo).collect();
        if lanes.is_empty() {
            return;
        }
        if let Some((x, z, rule)) = forced
            && let Some((i, s, d)) = nearest(&lanes, x, z)
            && d < 30.0
        {
            let at = lanes[i].at(s).0;
            if holds(at.to_array()) {
                let area = super::zone_tags(&self.zones, at.x, at.z);
                self.stand_consist(&lanes, i, s, &area, at.to_array(), rule);
            }
        }
        self.natural_cargo(&lanes, holds);
        // One depot consist per company_area Traffic Area at most (world-items-complete.md T14: the gate is the area rule, not the local-area tag `company`, which depot_area also gives), rolled once at the area's center.
        let areas = depot_areas(&self.zones);
        for k in areas {
            let (poly, range) = (self.zones[k].poly.clone(), self.zones[k].range);
            let center = [poly.iter().map(|p| p[0]).sum::<f64>() / poly.len() as f64, 0.0, poly.iter().map(|p| p[1]).sum::<f64>() / poly.len() as f64];
            if !holds(center) || chance(center, 30) >= DEPOT_FREQUENCY {
                continue;
            }
            let one = [super::Zone { poly, range, tags: vec!["x".into()], rule: String::new() }];
            let inside: Vec<usize> = lanes.iter().enumerate().filter(|(_, l)| l.points.first().is_some_and(|p| !super::zone_tags(&one, p.x, p.z).is_empty())).map(|(i, _)| i).collect();
            if inside.is_empty() {
                continue;
            }
            let i = inside[(chance(center, 31) * inside.len() as f32) as usize % inside.len()];
            let s = lanes[i].length * f64::from(0.5 + 0.5 * chance(center, 32));
            let area = super::zone_tags(&self.zones, center[0], center[2]);
            self.stand_consist(&lanes, i, s, &area, center, Rule::Depot);
        }
    }
}

impl Placer<'_> {
    /// A train alive at stock settings, frozen where a snapshot catches it. The `s_train_crg` rule fires every
    /// `P / frequency` seconds on average when no train of its type is alive (limit 1 per type), and the train
    /// lives `CARGO_LIFETIME_S` near the player, so the chance that one is alive is `L / (L + T)`; it is
    /// spread over the rail sectors in view. The roll is a hash of the sector's first rail lane (stock rolls at
    /// spawn time and the train drives: `docs/world-content.md`, known differences).
    fn natural_cargo(&mut self, lanes: &[RailLane], holds: &dyn Fn([f64; 3]) -> bool) {
        let mine: Vec<usize> = (0..lanes.len()).filter(|&i| lanes[i].points.first().is_some_and(|p| holds(p.to_array()))).collect();
        let total: f64 = mine.iter().map(|&i| lanes[i].length).sum();
        if mine.is_empty() || total < 300.0 {
            return;
        }
        // `WTS_TRAIN_SEED=<n>` re-rolls every natural train, as stock does at each load.
        let seed = std::env::var("WTS_TRAIN_SEED").ok().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0) * 7919;
        let key = lanes[mine[0]].points[0].to_array();
        let u = f64::from(chance(key, 43 + seed));
        let wait = (P_LO + (P_HI - P_LO) * u) / CARGO_FREQUENCY;
        let alive = CARGO_LIFETIME_S / (CARGO_LIFETIME_S + wait) / RAIL_SECTORS_IN_VIEW;
        if f64::from(chance(key, 40 + seed)) >= alive {
            return self.count("train: none alive in this sector (natural roll)");
        }
        let mut pick = f64::from(chance(key, 41 + seed)) * total;
        let mut chosen = mine[0];
        for &i in &mine {
            if pick <= lanes[i].length {
                chosen = i;
                break;
            }
            pick -= lanes[i].length;
        }
        let s = lanes[chosen].length * f64::from(chance(key, 42 + seed));
        let at = lanes[chosen].at(s).0;
        let area = super::zone_tags(&self.zones, at.x, at.z);
        self.stand_consist(lanes, chosen, s, &area, key, Rule::Cargo);
    }
}

/// Which trains a rail lane makes (`traffic_lane.rail.train*` types and their rules, `train-spawning.md` section 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsistKind {
    /// `s_train_crg`: a diesel locomotive tagged `cargo` and one of its chains.
    Cargo,
    /// `s_train_p`: a locomotive tagged `passenger` and its chain.
    Passenger,
    /// `s_train_w`: the electric (`train_wire`) type.
    Wire,
}

/// One unit of a moving train: the model to draw and where its couplers are along the model's z.
#[derive(Clone, Debug)]
pub struct TrainUnit {
    pub chassis: String,
    pub variant: String,
    pub look: String,
    /// Paint colours of the definition (sRGB), the first is used.
    pub colors: Vec<[u8; 3]>,
    /// z of the front and the rear coupler (the model looks along -z, so the front is the smaller z).
    pub hook_front: f32,
    pub hook_rear: f32,
    /// `max_speed` of the definition, km/h by the game's convention; 0 for a car.
    pub max_speed: f32,
    pub is_locomotive: bool,
}

/// The units of one consist, locomotive first. `area` are the Traffic Area tags where it spawns (they pick cars
/// whose `traffic_spawn_condition` holds), `key` seeds the draw. Loads the vehicle registry on first use.
pub fn plan_consist(vfs: &Vfs, kind: ConsistKind, area: &[String], key: [f64; 3]) -> Result<Vec<TrainUnit>, String> {
    let reg = super::REGISTRY.get_or_init(|| super::Registry::load(vfs));
    let (loco_kind, tag) = match kind {
        ConsistKind::Cargo => ("train", "cargo"),
        ConsistKind::Passenger => ("train", "passenger"),
        ConsistKind::Wire => ("train_wire", "passenger"),
    };
    let units = pick_units(reg, vfs, Rule::Cargo, loco_kind, tag, area, key).map_err(str::to_string)?;
    let mut out = Vec::new();
    for (k, v) in units.iter().enumerate() {
        let m = reg.model(vfs, &v.chassis);
        let Some(e) = reg.ends(vfs, &v.chassis) else { return Err(format!("train: model {} does not read", v.chassis)) };
        let (f, r) = if k == 0 { (e.0, m.couplers[2].unwrap_or(e.1)) } else { (m.couplers[0].unwrap_or(e.0 - COUPLER_GAP_M as f32 / 2.0), m.couplers[1].unwrap_or(e.1 + COUPLER_GAP_M as f32 / 2.0)) };
        out.push(TrainUnit { chassis: v.chassis.clone(), variant: v.variant.clone(), look: v.look.clone(), colors: v.colors.clone(), hook_front: f, hook_rear: r, max_speed: v.max_speed, is_locomotive: k == 0 });
    }
    Ok(out)
}

/// The Traffic Areas a depot consist may stand in: those whose rule gives the depot rule (world-items-complete.md T14).
fn depot_areas(zones: &[super::Zone]) -> Vec<usize> {
    (0..zones.len()).filter(|k| crate::items::item_rules_more::depot_rule_reachable(&[zones[*k].rule.as_str()])).collect()
}

#[cfg(test)]
mod depot_gate_tests {
    use super::*;

    // T14: `company_area` is the rule; `company` is the local-area tag that `depot_area` also gives, so it does not open the gate.
    #[test]
    fn depot_gate_is_the_company_area_rule() {
        let z = |rule: &str, tag: &str| super::super::Zone { poly: Vec::new(), range: 0.0, tags: vec![tag.into()], rule: rule.into() };
        assert_eq!(depot_areas(&[z("industry", "industrial"), z("company_area", "company"), z("depot_area", "company")]), vec![1]);
    }
}
