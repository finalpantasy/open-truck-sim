//! The allocation-free entry points `wts-drive` switches to: they fit the fixed call memory, allocate nothing
//! (the simulation tick is guarded against allocation) and agree with the typed wrappers.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use wts_translate::rt::ARENA_BYTES;
use wts_translated::live::{self, LateralConsts, LateralWheel};
use wts_translated::*;

struct Counting;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::SeqCst);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static A: Counting = Counting;

#[test]
fn live_calls_fit_allocate_nothing_and_match_the_wrappers() {
    if !available() {
        eprintln!("SKIPPED live entry points: {STATUS}");
        assert_eq!(live::spring_curve(&[0.0; 21], 20.0, 0.5), None);
        return;
    }
    assert!(live::largest_call_bytes(live::MAX_WHEELS) <= ARENA_BYTES, "{} bytes", live::largest_call_bytes(live::MAX_WHEELS));
    let table: Vec<f32> = (0..21).map(|i| i as f32 * 0.1).collect();
    let k = LateralConsts { step: 0.0055556, stiffness: 250.0, damping: 80.0, viscous: 0.1, grip: 1.0, side_mask: 0, chassis_type: 0 };
    let w = [LateralWheel { touching: true, slip: 0.5, load: 30000.0, q: 0.37, mu_k_y: 0.79, z: 0.001 }; 6];
    let (mut z, mut f) = ([0.0f32; 6], [0.0f32; 6]);
    let before = ALLOCS.load(Ordering::SeqCst);
    let s = live::spring_curve(&table, 20.0, 0.43).unwrap();
    let d = live::damper_force(1000.0, -0.2, 0.5, 0.7).unwrap();
    let zc = live::z_cg(&[5202.0, 2027.0], &[0.0, 5.0], 4).unwrap();
    let l = live::inertia_length(&[0.0, 5.0, 6.3]).unwrap();
    let rho = live::tire_rho(10.0, -18.0, 0.55).unwrap();
    let eb = live::engine_brake(wts_formats::token("diesel"), 200.0, 0.0, 1.0, 650.0, 0.0, 2500.0, 0.5).unwrap();
    let q = live::slip_q(0.5, 2.0, -1.0, 0.5, [0.75, 0.79], [0.9, 0.85]).unwrap();
    live::slip_lateral(&w, &k, &mut z, &mut f).unwrap();
    let t = live::align_torque(0.5, 10.0, -1000.0).unwrap();
    assert_eq!(ALLOCS.load(Ordering::SeqCst), before, "a live call allocated");
    assert_eq!(live::engine_brake(wts_formats::token("electric"), 200.0, 0.0, 1.0, 650.0, 0.0, 2500.0, 0.5), None);

    let bits = |a: f32, b: f32| assert_eq!(a.to_bits(), b.to_bits());
    bits(s, SpringCurve { samples: table.clone(), steps: 20.0, x: 0.43 }.call().unwrap().unwrap());
    bits(d, DamperForce { coefficient: 1000.0, rate: -0.2, rebound: 0.5, high_speed: 0.7 }.call().unwrap().unwrap());
    let wheels = vec![[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 5.0], [0.0, 0.0, 5.0]];
    bits(zc, ZCg { split: 0.0, front_mask: 0, rear_mask: 0, kerb: vec![5202.0, 2027.0], wheels }.call().unwrap().unwrap());
    let wheels3 = vec![[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 5.0], [0.0, 0.0, 5.0], [0.0, 0.0, 6.3], [0.0, 0.0, 6.3]];
    bits(l, InertiaLength { wheels: wheels3 }.call().unwrap().unwrap());
    bits(rho, TireRho { wheel: 0, velocity: vec![[0.0, 10.0]], omega: vec![-18.0], radius: vec![0.55] }.call().unwrap().unwrap());
    let eb2 = EngineBrake { cold_boost: 0.0, engine_speed: 200.0, clutch: 0.0, level: 1.0, kind: wts_formats::token("diesel"), torque: 2500.0, idle: 650.0, brake_factor: 0.5 };
    bits(eb, eb2.clone().call().unwrap().unwrap());
    let mut sq = SlipQ {
        kinetic_x: vec![0.75],
        kinetic_y: vec![0.79],
        static_x: vec![0.9],
        static_y: vec![0.85],
        count: 1,
        q: vec![0.0],
        velocity: vec![[0.5, 2.0]],
        omega: vec![-1.0],
        radius: vec![0.5],
    };
    sq.call().unwrap().unwrap();
    bits(q, sq.q[0]);
    let mut t2 = [0.0];
    stock_align_torque(1, &[1], &[[0.5, 10.0]], &[[-1000.0, 0.0]], &mut t2).unwrap().unwrap();
    bits(t, t2[0]);
    let mut sl = SlipLateral {
        build_variant: 0,
        variant_gate: 1,
        step: k.step,
        force: vec![[0.0; 2]; 6],
        velocity: vec![[0.5, 0.0]; 6],
        contact: vec![1; 6],
        load: vec![30000.0; 6],
        grip: 1.0,
        count: 6,
        context: 0,
        side_mask: 0,
        kinetic_y: vec![0.79; 6],
        q: vec![0.37; 6],
        bristle: vec![0.001; 6],
        bristle_next: vec![0.0; 6],
        stiffness: 250.0,
        damping: 80.0,
        viscous: 0.1,
        locator_limit: 0.0,
        chassis_type: 0,
        locators: Vec::new(),
    };
    sl.call().unwrap().unwrap();
    for i in 0..6 {
        bits(z[i], sl.bristle[i]);
        bits(f[i], sl.force[i][0]);
    }
}

/// Cost of one call's setup (process rule: timings reported before and after the arena change).
#[test]
fn call_setup_timing() {
    if !available() {
        return;
    }
    let n = 200_000;
    let t = std::time::Instant::now();
    for i in 0..n {
        std::hint::black_box(live::damper_force(1000.0, std::hint::black_box(i as f32 * 1e-6), 0.5, 0.7));
    }
    let damper = t.elapsed().as_nanos() as f64 / n as f64;
    let k = LateralConsts { step: 0.0055556, stiffness: 250.0, damping: 80.0, viscous: 0.1, grip: 1.0, side_mask: 0, chassis_type: 0, ..Default::default() };
    let w = [LateralWheel { touching: true, slip: 0.5, load: 30000.0, q: 0.37, mu_k_y: 0.79, z: 0.001 }; 6];
    let (mut z, mut f) = ([0.0f32; 6], [0.0f32; 6]);
    let t = std::time::Instant::now();
    for _ in 0..n / 10 {
        live::slip_lateral(std::hint::black_box(&w), &k, &mut z, &mut f);
    }
    let lateral = t.elapsed().as_nanos() as f64 / (n / 10) as f64;
    println!("TIMING damper_force call {damper:.0} ns, slip_lateral (6 wheels) call {lateral:.0} ns");
}
