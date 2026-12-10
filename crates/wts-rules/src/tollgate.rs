//! Gate and trigger data rules (spec tolls-enforcement-complete G1, G2, G3, G4, G5, G6; "Round 4: gate and trigger data").
//!
//! Settled rules only: field defaults by class (G1), the load-time shape check (G2), the volume test (G3),
//! the activation speed window (G4), the toll amount (G5) and the `ab_toll` barrier phases (G6).
//! Open and left out: TG-R1 (prompt visibility against speed), TG-R2 (how a Gate item pairs an interval
//! override with its profile), TG-R3 (autopass circle first-prompt distance), the rectangle volume test
//! (rules-complete.md FINE-41) and TE-R1 to TE-R14 (enforcement).

/// Hookup class chain: tollgate -> gate_trigger -> trigger_hookup (G1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookupClass {
    /// Bare trigger hookup (camera, police).
    Trigger,
    GateTrigger,
    Tollgate,
}

/// km/h to m/s factor, applied in f32 (G2 step 3).
pub const KMH_TO_MS: f32 = 1.0 / 3.6;
/// Leave margin added to the circle radius, metres (G3 step 4).
pub const LEAVE_MARGIN_M: f32 = 2.0;

/// Trigger unit fields. Speeds are km/h until [`TriggerDef::validate`] converts them to m/s.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TriggerDef {
    pub distance: f32,
    pub length: f32,
    pub width: f32,
    pub offset: f32,
    pub offset_forward: f32,
    pub offset_side: f32,
    pub min_speed: f32,
    pub max_speed: f32,
    pub one_way: bool,
    pub reverse: bool,
    pub trailer_activation: bool,
    pub truck_allowed: bool,
    pub bus_allowed: bool,
    pub car_allowed: bool,
}

impl TriggerDef {
    /// Class defaults (G1): a field missing from the unit file keeps these.
    pub fn defaults(class: HookupClass) -> Self {
        let (max_speed, one_way, trailer_activation) = match class {
            HookupClass::Trigger => (f32::MAX, false, true),
            HookupClass::GateTrigger => (1.0, false, false),
            HookupClass::Tollgate => (1.0, true, false),
        };
        TriggerDef {
            distance: 0.0,
            length: 0.0,
            width: 0.0,
            offset: 0.0,
            offset_forward: 0.0,
            offset_side: 0.0,
            min_speed: 0.0,
            max_speed,
            one_way,
            reverse: false,
            trailer_activation,
            truck_allowed: true,
            bus_allowed: true,
            car_allowed: true,
        }
    }

    /// Load-time shape check and normalisation (G2). Returns false (def untouched) when the hookup is rejected.
    pub fn validate(&mut self) -> bool {
        let circle_ok = self.distance == 0.0 && self.length > 0.0 && self.width > 0.0;
        let none_ok = self.length == 0.0 && self.width == 0.0;
        if !(circle_ok || none_ok) {
            return false; // "Badly defined trigger dimensions"
        }
        if self.offset_forward != 0.0 && self.offset == 0.0 {
            self.offset = self.offset_forward;
        }
        self.min_speed *= KMH_TO_MS;
        self.max_speed *= KMH_TO_MS;
        if self.offset < 0.0 {
            self.offset = -self.offset;
            self.reverse = !self.reverse;
        }
        if !self.one_way && self.reverse && self.width == 0.0 {
            self.reverse = false; // a rectangle keeps it
        }
        true
    }

    /// Vehicle class gate (G3 step 5).
    pub fn allows(&self, kind: VehicleKind) -> bool {
        match kind {
            VehicleKind::Truck => self.truck_allowed,
            VehicleKind::Bus => self.bus_allowed,
            VehicleKind::Car => self.car_allowed,
        }
    }

    /// Local offsets (side, 0, z) of the hookup point(s) for a validated def (G3 steps 1 and 2).
    /// One-way: z = -offset (reverse off) or +offset (reverse on). Two-way with a nonzero offset: both +/-offset.
    pub fn local_points(&self) -> ([(f32, f32); 2], usize) {
        let s = self.offset_side;
        if self.one_way {
            let z = if self.reverse { self.offset } else { -self.offset };
            ([(s, z), (s, z)], 1)
        } else if self.offset != 0.0 {
            ([(s, self.offset), (s, -self.offset)], 2)
        } else {
            ([(s, 0.0), (s, 0.0)], 1)
        }
    }

    /// Smallest squared 3-D distance from the hookup point(s) to any of `positions` (truck first, then trailers
    /// when `trailer_activation` is on; otherwise only the first is used). `None` when no position is given.
    pub fn distance_sq(&self, pos: [f32; 3], rot: [f32; 4], positions: &[[f32; 3]]) -> Option<f32> {
        let (pts, n) = self.local_points();
        let used = if self.trailer_activation { positions.len() } else { positions.len().min(1) };
        let mut best: Option<f32> = None;
        for p in &positions[..used] {
            for &(sx, z) in &pts[..n] {
                let w = rotate_local(pos, rot, [sx, 0.0, z]);
                let d2 = sq3(w, *p);
                best = Some(best.map_or(d2, |b| b.min(d2)));
            }
        }
        best
    }

    /// Circle latch update (G3 step 4): enter when d2 < r^2, leave when d2 > (r + 2)^2, both strict; otherwise unchanged.
    pub fn circle_latch(&self, entered: bool, d2: f32) -> bool {
        let r = self.distance;
        if !entered {
            d2 < r * r
        } else {
            let l = r + LEAVE_MARGIN_M;
            !(d2 > l * l)
        }
    }

    /// Activation speed rule (G4); validated def (m/s). `speed` is the signed forward speed; `None` = no vehicle.
    pub fn speed_ok(&self, speed: Option<f32>) -> bool {
        match speed {
            None => true,
            Some(v) => {
                let a = v.abs();
                self.min_speed <= a && a <= self.max_speed
            }
        }
    }

    /// A gate can be activated only with the entered latch on and the speed in the window (G4).
    pub fn activatable(&self, entered: bool, speed: Option<f32>) -> bool {
        entered && self.speed_ok(speed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VehicleKind {
    Truck,
    Bus,
    Car,
}

fn sq3(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (x, y, z) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    x * x + y * y + z * z
}

/// Hookup point: `pos` plus local vector `v` rotated by unit quaternion `q = [w, x, y, z]` (G3 step 1).
pub fn rotate_local(pos: [f32; 3], q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let (w, qx, qy, qz) = (q[0], q[1], q[2], q[3]);
    // v' = v + 2w (u x v) + 2 u x (u x v), u = (qx, qy, qz)
    let u = [qx, qy, qz];
    let c1 = cross(u, v);
    let c2 = cross(u, c1);
    [
        pos[0] + v[0] + 2.0 * (w * c1[0] + c2[0]),
        pos[1] + v[1] + 2.0 * (w * c1[1] + c2[1]),
        pos[2] + v[2] + 2.0 * (w * c1[2] + c2[2]),
    ]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// Gate type after any map override (G5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateType {
    OneTime = 0,
    Start = 1,
    End = 2,
    Oversize = 3,
}

/// State of the route record for an end gate (G5).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RouteRecord {
    NotReady,
    /// Ready; `None` is an empty entry list, `Some(d)` the entry distance in map-scaled meters.
    Ready(Option<f32>),
}

/// Toll amount in whole USD (G5); -1 means "Calculating toll" (route not ready).
pub fn toll_amount(kind: GateType, toll: f32, route: RouteRecord) -> i32 {
    match kind {
        GateType::OneTime => toll.trunc() as i32,
        GateType::Start | GateType::Oversize => 0,
        GateType::End => match route {
            RouteRecord::NotReady => -1,
            RouteRecord::Ready(None) => 0,
            RouteRecord::Ready(Some(d)) => ((d * toll) * 0.001f32).ceil() as i32,
        },
    }
}

/// Traffic-light order of a barrier cycle (G6): green, orange_to_red (closing), red (closed), orange_to_green (opening).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarrierPhase {
    Green,
    Closing,
    Red,
    Opening,
}

/// `ab_toll` profile intervals in seconds, in [`BarrierPhase`] order (G6).
pub const AB_TOLL_INTERVALS: [f32; 4] = [1.0, 1.0, 3.0, 1.0];

/// Phase at `t` seconds into the cycle (wraps).
pub fn barrier_phase(intervals: [f32; 4], t: f32) -> BarrierPhase {
    let total: f32 = intervals.iter().sum();
    let mut t = if total > 0.0 { t.rem_euclid(total) } else { 0.0 };
    let phases = [BarrierPhase::Green, BarrierPhase::Closing, BarrierPhase::Red, BarrierPhase::Opening];
    for (p, len) in phases.iter().zip(intervals) {
        if t < len {
            return *p;
        }
        t -= len;
    }
    BarrierPhase::Opening
}

/// Barrier solid present in red and opening, absent in closing and green (G6, box table of tolls-borders-ferries 14.2).
pub fn barrier_solid(phase: BarrierPhase) -> bool {
    matches!(phase, BarrierPhase::Red | BarrierPhase::Opening)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn proof(name: &str) -> Option<Vec<Vec<f32>>> {
        let p = PathBuf::from("A:/dev/wts-re/oracle/proof").join(name);
        let s = std::fs::read_to_string(p).ok()?;
        Some(
            s.lines()
                .skip(1)
                .filter(|l| !l.trim().is_empty())
                .map(|l| l.split('\t').map(|c| c.trim().parse::<f32>().unwrap()).collect())
                .collect(),
        )
    }

    #[test]
    // tolls-enforcement-complete G1, T1
    fn g1_defaults() {
        let t = TriggerDef::defaults(HookupClass::Trigger);
        assert!(t.max_speed == f32::MAX && !t.one_way && t.trailer_activation);
        let g = TriggerDef::defaults(HookupClass::GateTrigger);
        assert!(g.max_speed == 1.0 && !g.one_way && !g.trailer_activation);
        let l = TriggerDef::defaults(HookupClass::Tollgate);
        assert!(l.max_speed == 1.0 && l.one_way && !l.trailer_activation && l.truck_allowed);
        assert!(!l.reverse && l.distance == 0.0 && l.min_speed == 0.0);
    }

    #[test]
    // tolls-enforcement-complete G2
    fn g2_worked() {
        let mut d = TriggerDef::defaults(HookupClass::Tollgate);
        d.distance = 3.0;
        d.offset = -15.0;
        d.max_speed = 200.0;
        assert!(d.validate());
        assert_eq!((d.offset, d.max_speed, d.reverse), (15.0, 55.555557, true));
        let mut r = TriggerDef::defaults(HookupClass::Tollgate);
        r.distance = 3.0;
        r.length = 15.0;
        r.width = 6.0;
        assert!(!r.validate());
        let mut h = TriggerDef::defaults(HookupClass::Tollgate);
        h.distance = 3.0;
        h.max_speed = 30.0;
        h.offset = -5.0;
        h.validate();
        assert_eq!(h.max_speed, 8.333334);
    }

    #[test]
    // tolls-enforcement-complete G2
    fn g2_oracle_validate() {
        let Some(rows) = proof("tollgate-validate.tsv") else { return };
        assert_eq!(rows.len(), 13);
        for (i, r) in rows.iter().enumerate() {
            let mut d = TriggerDef::defaults(HookupClass::Tollgate);
            d.distance = r[0];
            d.length = r[1];
            d.width = r[2];
            d.offset = r[3];
            d.offset_forward = r[4];
            d.min_speed = r[5];
            d.max_speed = r[6];
            d.one_way = r[7] != 0.0;
            d.reverse = r[8] != 0.0;
            let ok = d.validate();
            assert_eq!(ok, r[9] != 0.0, "row {i}");
            assert_eq!(d.offset, r[10], "row {i} offset");
            assert_eq!(d.min_speed, r[11], "row {i} min");
            assert_eq!(d.max_speed, r[12], "row {i} max");
            assert_eq!(d.reverse, r[13] != 0.0, "row {i} reverse");
        }
    }

    #[test]
    // tolls-enforcement-complete G3
    fn g3_oracle_offset() {
        let Some(rows) = proof("tollgate-offset.tsv") else { return };
        assert_eq!(rows.len(), 7);
        for (i, r) in rows.iter().enumerate() {
            let p = rotate_local([r[0], 5.0, r[1]], [r[2], r[3], r[4], r[5]], [r[6], 0.0, r[7]]);
            for k in 0..3 {
                assert!((p[k] - r[8 + k]).abs() < 1e-3, "row {i} axis {k}: {p:?}");
            }
        }
    }

    fn autopass() -> TriggerDef {
        let mut d = TriggerDef::defaults(HookupClass::Tollgate);
        d.distance = 3.0;
        d.offset = -15.0;
        d.max_speed = 200.0;
        assert!(d.validate());
        d
    }

    #[test]
    // tolls-enforcement-complete G3
    fn g3_autopass_point_and_latch() {
        let d = autopass();
        // identity pose at origin: point is +15 on z (behind the hookup)
        let at = |z: f32| d.distance_sq([0.0; 3], [1.0, 0.0, 0.0, 0.0], &[[0.0, 0.0, z]]).unwrap();
        assert_eq!(at(15.0), 0.0);
        assert!(d.circle_latch(false, at(17.9)));
        assert!(!d.circle_latch(false, at(18.0))); // strict
        assert!(d.circle_latch(true, at(20.0))); // exactly r+2 stays
        assert!(!d.circle_latch(true, at(20.1)));
        assert!(d.circle_latch(true, at(19.0)));
    }

    #[test]
    // tolls-enforcement-complete G3
    fn g3_two_way_and_trailers() {
        let mut d = TriggerDef::defaults(HookupClass::GateTrigger);
        d.distance = 3.0;
        d.offset = 10.0;
        d.validate();
        let id = [1.0, 0.0, 0.0, 0.0];
        assert_eq!(d.distance_sq([0.0; 3], id, &[[0.0, 0.0, -10.0]]), Some(0.0));
        assert_eq!(d.distance_sq([0.0; 3], id, &[[0.0, 0.0, 10.0]]), Some(0.0));
        let truck = [0.0, 0.0, 100.0];
        let trailer = [0.0, 0.0, 10.0];
        assert!(d.distance_sq([0.0; 3], id, &[truck, trailer]).unwrap() > 0.0);
        d.trailer_activation = true;
        assert_eq!(d.distance_sq([0.0; 3], id, &[truck, trailer]), Some(0.0));
        assert_eq!(d.distance_sq([0.0; 3], id, &[]), None);
        // 3-D: height counts
        assert_eq!(d.distance_sq([0.0; 3], id, &[[0.0, 4.0, 10.0]]), Some(16.0));
    }

    #[test]
    // tolls-enforcement-complete G4
    fn g4_oracle_speed() {
        for name in ["tollgate-speedgate.tsv", "tollgate-activatable.tsv"] {
            let Some(rows) = proof(name) else { continue };
            assert!(rows.len() >= 66);
            for (i, r) in rows.iter().enumerate() {
                let mut d = TriggerDef::defaults(HookupClass::Tollgate);
                d.min_speed = r[1];
                d.max_speed = r[2];
                let veh = if r[4] != 0.0 { Some(r[0]) } else { None };
                let got = d.activatable(r[3] != 0.0, veh);
                assert_eq!(got, r[5] != 0.0, "{name} row {i}");
            }
        }
    }

    #[test]
    // tolls-enforcement-complete G4
    fn g4_worked() {
        let mut d = TriggerDef::defaults(HookupClass::Tollgate);
        d.validate();
        assert!(d.speed_ok(Some(0.2777778)) && !d.speed_ok(Some(0.2777779)));
        assert!(d.speed_ok(Some(-0.2)) && !d.speed_ok(Some(-0.3)));
        assert!(d.speed_ok(None));
        assert!(!d.activatable(false, Some(0.0)));
    }

    #[test]
    // tolls-enforcement-complete G5, T6
    fn g5_oracle_amount() {
        let Some(rows) = proof("tollgate-amount.tsv") else { return };
        assert_eq!(rows.len(), 17);
        for (i, r) in rows.iter().enumerate() {
            let kind = match r[0] as i32 {
                0 => GateType::OneTime,
                1 => GateType::Start,
                2 => GateType::End,
                _ => GateType::Oversize,
            };
            let route = if r[4] == 0.0 {
                RouteRecord::NotReady
            } else if r[3] == 0.0 {
                RouteRecord::Ready(None)
            } else {
                RouteRecord::Ready(Some(r[2]))
            };
            assert_eq!(toll_amount(kind, r[1], route), r[5] as i32, "row {i}");
        }
    }

    #[test]
    // tolls-enforcement-complete G5, T6
    fn g5_worked() {
        let end = |d, rate| toll_amount(GateType::End, rate, RouteRecord::Ready(Some(d)));
        assert_eq!(end(15151.0, 0.066), 1);
        assert_eq!(end(15152.0, 0.066), 2);
        assert_eq!(toll_amount(GateType::OneTime, 44.0, RouteRecord::NotReady), 44);
    }

    #[test]
    // tolls-enforcement-complete G6
    fn g6_barrier() {
        let p = |t| barrier_phase(AB_TOLL_INTERVALS, t);
        assert_eq!(p(0.5), BarrierPhase::Green);
        assert_eq!(p(1.5), BarrierPhase::Closing);
        assert_eq!(p(2.0), BarrierPhase::Red);
        assert_eq!(p(4.9), BarrierPhase::Red);
        assert_eq!(p(5.5), BarrierPhase::Opening);
        assert_eq!(p(6.5), BarrierPhase::Green);
        let solid: f32 = (0..600).filter(|i| barrier_solid(p(*i as f32 * 0.01))).count() as f32 * 0.01;
        assert!((solid - 4.0).abs() < 0.02);
    }
}
