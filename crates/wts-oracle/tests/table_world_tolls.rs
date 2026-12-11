//! Toll gate and enforcement tables (`tolls-enforcement-complete`, `enforcement`, `rules`): gate data rules G2 to G5,
//! camera window, limit store, speeding trigger, police near, trailer legality.

use wts_rules::camera_window::{camera_window, speeding_fires, store_limit};
use wts_rules::tollgate::{rotate_local, toll_amount, GateType, HookupClass, RouteRecord, TriggerDef};
use wts_rules::tolls::{police_near_for_attempt, PoliceCar};

const TE: &str = "tolls-enforcement-complete";

/// The table stores f32 values as their shortest decimal text; compare ours the same way (so float max matches).
fn dec(x: f32) -> f64 {
    format!("{x}").parse().unwrap()
}

/// G2: r (circle distance), len, wid, off, fwd (offset_forward), minv and maxv (km/h), onew, rev -> ok and the validated
/// offset, min_ms, max_ms, reverse.
#[test]
fn tollgate_validate_g2() {
    wts_oracle::check_table(TE, "tollgate-validate", |r| {
        let mut d = TriggerDef::defaults(HookupClass::Tollgate);
        d.distance = r.get("r") as f32;
        d.length = r.get("len") as f32;
        d.width = r.get("wid") as f32;
        d.offset = r.get("off") as f32;
        d.offset_forward = r.get("fwd") as f32;
        d.min_speed = r.get("minv") as f32;
        d.max_speed = r.get("maxv") as f32;
        d.one_way = r.int("onew") != 0;
        d.reverse = r.int("rev") != 0;
        let ok = d.validate();
        if ok {
            vec![("ok", 1.0), ("offset", d.offset as f64), ("min_ms", dec(d.min_speed)), ("max_ms", dec(d.max_speed)), ("reverse", d.reverse as u8 as f64)]
        } else {
            // A rejected def keeps its input values (G2: untouched); the table lists them as the stock left them.
            vec![("ok", 0.0)]
        }
    }, 1e-6);
}

/// G3: hookup point = position + rotated local offset; columns px, pz (y is 5 in the case), quaternion w x y z, local v.
#[test]
fn tollgate_offset_g3() {
    wts_oracle::check_table(TE, "tollgate-offset", |r| {
        let p = rotate_local([r.get("px") as f32, 5.0, r.get("pz") as f32], [r.get("qw") as f32, r.get("qx") as f32, r.get("qy") as f32, r.get("qz") as f32], [r.get("vx") as f32, 0.0, r.get("vz") as f32]);
        vec![("x", p[0] as f64), ("y", p[1] as f64), ("z", p[2] as f64)]
    }, 1e-4);
}

fn gate_with_speeds(r: &wts_oracle::TableRow) -> TriggerDef {
    let mut d = TriggerDef::defaults(HookupClass::Tollgate);
    d.min_speed = r.get("minv") as f32;
    d.max_speed = r.get("maxv") as f32;
    d
}

/// G4 speed window: v (signed forward speed), minv and maxv (m/s, already validated), hasveh (a vehicle is present) -> ok.
#[test]
fn tollgate_speedgate_g4() {
    wts_oracle::check_table(TE, "tollgate-speedgate", |r| {
        let d = gate_with_speeds(r);
        let v = if r.int("hasveh") != 0 { Some(r.get("v") as f32) } else { None };
        vec![("ok", (r.int("active") != 0 && d.speed_ok(v)) as u8 as f64)]
    }, 0.0);
}

/// G4 activation: the same plus the entered latch (`active`).
#[test]
fn tollgate_activatable_g4() {
    wts_oracle::check_table(TE, "tollgate-activatable", |r| {
        let d = gate_with_speeds(r);
        let v = if r.int("hasveh") != 0 { Some(r.get("v") as f32) } else { None };
        vec![("ok", d.activatable(r.int("active") != 0, v) as u8 as f64)]
    }, 0.0);
}

/// G5: type (0 one_time, 1 start, 2 end, 3 oversize), toll (rate), dist (route entry distance), cnt (entries, 0 = empty
/// list), ready (route record ready) -> amount.
#[test]
fn tollgate_amount_g5() {
    wts_oracle::check_table(TE, "tollgate-amount", |r| {
        let kind = match r.int("type") { 0 => GateType::OneTime, 1 => GateType::Start, 2 => GateType::End, _ => GateType::Oversize };
        let route = if r.int("ready") == 0 { RouteRecord::NotReady } else if r.int("cnt") == 0 { RouteRecord::Ready(None) } else { RouteRecord::Ready(Some(r.get("dist") as f32)) };
        vec![("amount", toll_amount(kind, r.get("toll") as f32, route) as f64)]
    }, 0.0);
}

/// O19: thr (cached threshold), tol, maxv, v, L (lane limit) -> ret (fires), thr_after.
fn camfire(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    let (f, t) = camera_window(r.get("thr") as f32, r.get("tol") as f32, r.get("maxv") as f32, r.get("v") as f32, r.get("L") as f32);
    vec![("ret", f as u8 as f64), ("thr_after", dec(t))]
}

#[test]
fn toll_camfire_o19() {
    wts_oracle::check_table(TE, "toll-camfire", camfire, 1e-4);
    wts_oracle::check_table("enforcement", "toll-camfire", camfire, 1e-4);
    wts_oracle::check_table("rules", "toll-camfire", camfire, 1e-4);
    wts_oracle::check_table("rules-complete", "toll-camfire", camfire, 1e-4);
}

/// O9 limit store: L, cap, sp (special job) -> Lstored.
fn lcap(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    vec![("Lstored", dec(store_limit(r.get("L") as f32, r.get("cap") as f32, r.int("sp") != 0)))]
}

#[test]
fn toll_lcap_o9() {
    wts_oracle::check_table(TE, "toll-lcap", lcap, 1e-5);
    let cap = |r: &wts_oracle::TableRow| vec![("L", dec(store_limit(r.get("s") as f32, r.get("cap") as f32, r.int("tok") != 0)))];
    wts_oracle::check_table("enforcement", "speedlim-store-cap", cap, 1e-5);
    wts_oracle::check_table("rules", "rules-speedlim-store-cap", cap, 1e-5);
}

/// O9 speeding trigger: L, v -> fired.
fn speedrule(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    vec![("fired", speeding_fires(r.get("L") as f32, r.get("v") as f32) as u8 as f64)]
}

#[test]
fn toll_speedrule_o9() {
    wts_oracle::check_table(TE, "toll-speedrule", speedrule, 0.0);
    wts_oracle::check_table("enforcement", "toll-speedrule", speedrule, 0.0);
    wts_oracle::check_table("rules-complete", "toll-speedrule", speedrule, 0.0);
}

/// O5: item (a map item was found), reg (its region, -1 none), n listed cars (0 to 2), ra and rb the owner region bytes, tok
/// (restriction entry token; 0x74847e52 is the `region` token per the case file), nent (0 or 1 entries), cb (the restriction
/// callback's answer, read as accept) -> near.
fn police_near_row(r: &wts_oracle::TableRow) -> Vec<(&'static str, f64)> {
    const REGION_TOKEN: i64 = 0x74847e52;
    let accepts = r.int("nent") == 0 || r.int("tok") != REGION_TOKEN || r.int("cb") != 0;
    let regions = [r.int("ra") as u8, r.int("rb") as u8];
    let cars: Vec<PoliceCar> = regions.iter().take(r.int("n") as usize).map(|&region| PoliceCar { region, accepts }).collect();
    let item = if r.int("item") != 0 { Some(r.int("reg") as i32) } else { None };
    vec![("near", police_near_for_attempt(item, &cars) as u8 as f64)]
}

#[test]
fn toll_policenear_o5() {
    wts_oracle::check_table(TE, "toll-policenear", police_near_row, 0.0);
    wts_oracle::check_table("rules-complete", "toll-policenear", police_near_row, 0.0);
    wts_oracle::check_table("rules", "toll-policenear", police_near_row, 0.0);
}
