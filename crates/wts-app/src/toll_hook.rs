//! Toll hook behind `--toll-gate x,y,z,kind,toll` (x,y,z may be `here` = the truck's first frame) (kind: one_time, start, end, oversize; repeatable). Runs the settled
//! rules of tolls-enforcement-complete on test gates: circle volume and latch (G3), speed window (G4), toll amount (G5,
//! T1, T2), the activation and the stored start (T3, T6), the pay step (T5). The map's own tollgate hookups are not
//! built yet (world content counts them as "animated hookup not built"), so gates come from the command line; each
//! activates by itself once the truck is inside its circle and in the speed window, standing in for the activation
//! key. Not wired: the end-gate route answer (T6 route planner, a straight line from the start gate stands in), money
//! into the bank (economy lane), HUD messages, telemetry `player.tollgate.paid`, barriers (G6, T11 open).
use wts_rules::tollgate::{GateType, HookupClass, RouteRecord, TriggerDef};
use wts_rules::tolls::{Activation, DistanceToll, Gate, JobContext, MapAction, Payment, pay_step, MAP_SCALE};

pub const HELP: &str = "  --toll-world  toll hook: the map's own toll sites (Trigger items), read around the truck\n  --toll-gate X,Y,Z,KIND,TOLL (or here,KIND,TOLL)  toll hook: a test tollgate at a world point (KIND one_time|start|end|oversize); activates by itself in range\n";

/// Radius of a test gate's circle, metres, and its speed window in km/h before conversion. Test data, not stock.
const RADIUS: f32 = 10.0;
const MAX_KMH: f32 = 1000.0;

struct Placed {
    pos: [f64; 3],
    def: TriggerDef,
    gate: Gate,
    node: u64,
    entered: bool,
    /// Already activated during this stay in the circle.
    fired: bool,
    /// A map toll site (wts-world tollgate.rs): its polygon is the volume instead of the circle.
    site: Option<wts_world::tollgate::Site>,
}

pub struct TollHook {
    gates: Vec<Placed>,
    toll: DistanceToll,
    start_pos: Option<[f64; 3]>,
    pub balance: i64,
    pub paid: Vec<i32>,
    /// `--toll-world`: the map's own toll sites, read around the truck (stand-ins listed in wts-world tollgate.rs).
    finder: Option<wts_world::tollgate::Finder>,
}

/// Takes every `--toll-gate` out of `args`.
pub fn from_args(args: &mut Vec<String>) -> Option<TollHook> {
    let mut gates = Vec::new();
    while let Some(i) = args.iter().position(|a| a == "--toll-gate") {
        args.remove(i);
        if i < args.len() {
            let v = args.remove(i);
            if let Some(p) = parse(&v, gates.len() as u64) {
                gates.push(p);
            } else {
                eprintln!("toll: bad --toll-gate {v:?}");
            }
        }
    }
    let world = args.iter().position(|a| a == "--toll-world").map(|i| args.remove(i)).is_some();
    let finder = world.then(|| wts_world::tollgate::Finder::new(std::env::var("WTS_GAME").unwrap_or_else(|_| crate::DEFAULT_GAME.into()).into(), "usa"));
    (!gates.is_empty() || world).then(|| TollHook { gates, toll: DistanceToll::default(), start_pos: None, balance: 0, paid: Vec::new(), finder })
}

fn parse(v: &str, node: u64) -> Option<Placed> {
    let f: Vec<&str> = v.split(',').collect();
    let n = |i: usize| f.get(i)?.trim().parse::<f64>().ok();
    let (pos, k) = if f[0].trim() == "here" { ([f64::NAN; 3], 1) } else { ([n(0)?, n(1)?, n(2)?], 3) }; // "here": the truck's first frame
    let toll = n(k + 1).unwrap_or(0.0) as f32;
    let mut gate = Gate::default();
    match f.get(k)?.trim() {
        "one_time" => gate.override_with(MapAction::OneTime(toll)),
        "start" => gate.override_with(MapAction::Start(toll)),
        "end" => gate.override_with(MapAction::End(toll)),
        "oversize" => {
            gate = Gate { kind: Some(GateType::Oversize), toll };
            true
        }
        _ => false,
    }
    .then_some(())?;
    let mut def = TriggerDef::defaults(HookupClass::Tollgate);
    (def.distance, def.length, def.width, def.max_speed, def.one_way) = (RADIUS, 0.0, 0.0, MAX_KMH, false);
    def.validate().then_some(())?;
    Some(Placed { pos, def, gate, node, entered: false, fired: false, site: None })
}

/// A gate for a map toll site: type and toll from the item (T3), speed window open (stand-in, RUN TG-R1).
fn place_site(s: wts_world::tollgate::Site, node: u64) -> Placed {
    use wts_world::tollgate::Kind;
    let mut gate = Gate::default();
    gate.override_with(match s.kind { Kind::OneTime => MapAction::OneTime(s.toll), Kind::Start => MapAction::Start(s.toll), Kind::End => MapAction::End(s.toll) });
    let mut def = TriggerDef::defaults(HookupClass::Tollgate);
    (def.distance, def.length, def.width, def.max_speed, def.one_way) = (RADIUS, 0.0, 0.0, MAX_KMH, false);
    let n = s.corners.len() as f64;
    let pos = [s.corners.iter().map(|c| c[0]).sum::<f64>() / n, 0.0, s.corners.iter().map(|c| c[1]).sum::<f64>() / n];
    Placed { pos, def, gate, node, entered: false, fired: false, site: Some(s) }
}

impl TollHook {
    /// One frame: the truck's world position, its speed in m/s. Returns the lines to print.
    pub fn frame(&mut self, truck: [f64; 3], speed: f32) -> Vec<String> {
        let mut out = Vec::new();
        for g in self.gates.iter_mut().filter(|g| g.pos[0].is_nan()) { g.pos = truck; }
        if let Some(f) = self.finder.as_mut() { // map toll sites; a bobtail truck (no trailer count here), so only class-0 sites stand
            let new = f.poll(truck[0], truck[2]);
            for s in new.into_iter().filter(|s| s.passes(0)) {
                if !self.gates.iter().any(|g| g.site.as_ref().is_some_and(|o| o.uid == s.uid)) {
                    let g = place_site(s, self.gates.len() as u64);
                    self.gates.push(g);
                }
            }
        }
        for i in 0..self.gates.len() {
            let g = &mut self.gates[i];
            let rel = [(truck[0] - g.pos[0]) as f32, (truck[1] - g.pos[1]) as f32, (truck[2] - g.pos[2]) as f32];
            if let Some(s) = &g.site { g.entered = s.contains(truck[0], truck[2]); } else {
            let Some(d2) = g.def.distance_sq([0.0; 3], [0.0, 0.0, 0.0, 1.0], &[rel]) else { continue };
            g.entered = g.def.circle_latch(g.entered, d2); }
            if !g.entered {
                g.fired = false;
                continue;
            }
            if g.fired || !g.def.activatable(g.entered, Some(speed)) {
                continue;
            }
            g.fired = true;
            let (gate, node, gpos) = (g.gate, g.node, g.pos);
            let route = match self.start_pos {
                Some(s) => RouteRecord::Ready(Some(((gpos[0] - s[0]).hypot(gpos[2] - s[2]) as f32) * MAP_SCALE)),
                None => RouteRecord::NotReady,
            };
            match self.toll.activate(gate, node, false, None, route) {
                Activation::Unknown => out.push("toll: Unknown tollgate type".into()),
                Activation::Nothing => out.push("toll: oversize gate, nothing to pay".into()),
                Activation::StoreStart { automatic } => {
                    self.start_pos = Some(gpos);
                    out.push(format!("toll: start gate stored (automatic {automatic})"));
                }
                Activation::Pay(a) => match { let p = pay_step(a, JobContext::NoJob); crate::hud_toll::show(&p); p } { // HUD message (hud_toll.rs)
                    Payment::Unable => out.push("toll: Unable to pay toll!".into()),
                    Payment::Player { amount } => {
                        self.balance -= i64::from(amount);
                        self.paid.push(amount);
                        if self.toll.start_node.is_none() { self.start_pos = None; }
                        out.push(format!("toll: Toll of ${amount} paid"));
                    }
                    Payment::Employer { amount } => out.push(format!("toll: Toll of ${amount} paid by your employer")),
                },
            }
        }
        out
    }

    pub fn report(&self) {
        println!("toll: {} gate(s), {} paid {:?}, balance {}", self.gates.len(), self.paid.len(), self.paid, self.balance);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hook(spec: &[&str]) -> TollHook {
        let mut a: Vec<String> = spec.iter().flat_map(|s| ["--toll-gate".to_string(), s.to_string()]).collect();
        from_args(&mut a).unwrap()
    }
    #[test]
    // tolls-enforcement-complete T3, T5, G5: a one-time gate charges its toll once per pass
    fn one_time_gate_charges_once_per_pass() {
        let mut h = hook(&["0,0,0,one_time,12.75"]);
        let mut lines = 0;
        for z in (-30..=30).map(|i| f64::from(i)) {
            lines += h.frame([0.0, 0.0, z], 5.0).len();
        }
        assert_eq!((lines, h.paid.clone(), h.balance), (1, vec![12], -12));
        assert_eq!(h.frame([0.0, 0.0, 0.0], 5.0).len(), 1); // out and in again: a second pass
    }
    #[test]
    // T6: a second start overwrites; the end gate pays distance * toll * 0.001 rounded up and clears the start
    fn start_then_end_pays_by_distance() {
        let mut h = hook(&["0,0,0,start,0", "0,0,100,end,5"]);
        assert!(h.frame([0.0, 0.0, 0.0], 5.0)[0].contains("start gate stored"));
        h.frame([0.0, 0.0, 50.0], 5.0);
        let l = h.frame([0.0, 0.0, 100.0], 5.0);
        assert_eq!(l, vec!["toll: Toll of $10 paid".to_string()]); // 100 m * 20 * 5 * 0.001 = 10
        assert!(h.toll.start_node.is_none());
    }
    #[test]
    // T3: an end gate without a stored start pays 0 ("Error computing toll")
    fn end_without_start_is_free() {
        let mut h = hook(&["0,0,0,end,5"]);
        assert_eq!(h.frame([0.0, 0.0, 0.0], 5.0), vec!["toll: Toll of $0 paid".to_string()]);
    }
}
