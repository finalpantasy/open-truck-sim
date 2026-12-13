//! RQ-DRV-COAST / RQ-DRV-KICK8: the bobtail W900 on the 10-speed box coasts and downshifts as stock's capture unit did
//! (stock telemetry rows, behavior only: gear 8 at 12.03 m/s, 10.41 m/s 5.4 s later = 0.30 m/s2; gear 7 within 1.5 s of the
//! throttle press at 10.4 m/s). Reads the player's install (WTS_GAME or the default Steam path); skipped when it is absent.
use std::path::Path;
use std::sync::Arc;
use wts_drive::collision::{CollisionView, SectorCollision};
use wts_drive::{Truck, TruckChoice, TruckSpec, Tuning, TICK_HZ};
use wts_formats::vfs::Vfs;
use wts_input::Controls;
use wts_stream::SectorId;

#[test]
fn bobtail_w900_10_speed_coasts_at_stock_rate_and_downshifts_at_the_press() {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let Ok(vfs) = Vfs::open(Path::new(&game)) else { return };
    let Ok(spec) = TruckSpec::load(&vfs, &TruckChoice { truck: "kenworth.w900", chassis: Some("6x4_mid"), engine: Some("isx15_550"), transmission: Some("10_speed_retarder") }) else { return };
    let v = [[0.0, 0.0, 0.0], [20000.0, 0.0, 0.0], [20000.0, 0.0, 20000.0], [0.0, 0.0, 20000.0]];
    let col = Arc::new(SectorCollision::from_triangles(SectorId::new(0, 0), [0.0, 0.0, 0.0], &v, &[[0, 2, 1], [0, 3, 2]]));
    let view = CollisionView::of(&[col]);
    let mut t = Truck::new(spec, Tuning::default(), [2000.0, 0.02, 2500.0], [0.0, -1.0]);
    let hz = TICK_HZ as f32;
    let (mut released, mut pressed) = (None::<f32>, None::<f32>);
    let (mut at_12, mut at_press, mut gear7) = (None::<(f32, f32)>, None::<(f32, f32)>, None::<f32>);
    for i in 0..(120 * TICK_HZ) {
        let time = i as f32 / hz;
        let throttle = if released.is_none() || pressed.is_some() { 1.0 } else { 0.0 };
        let s = t.tick(Controls { throttle, ..Controls::default() }, &view);
        if released.is_none() && s.speed >= 12.0 && s.gear == 8 {
            released = Some(time);
        } else if released.is_some() && pressed.is_none() {
            if at_12.is_none() && s.speed <= 11.9 {
                at_12 = Some((time, s.speed));
            }
            if s.speed <= 10.4 {
                pressed = Some(time);
                at_press = Some((time, s.speed));
            }
        } else if let Some(p) = pressed {
            if s.gear == 7 && gear7.is_none() {
                gear7 = Some(time - p);
            }
            if time - p > 3.0 {
                break;
            }
        }
    }
    let ((t0, v0), (t1, v1)) = (at_12.expect("released at 12 m/s in gear 8"), at_press.expect("coasted to 10.4 m/s"));
    let decel = (v0 - v1) / (t1 - t0);
    // Stock: 0.30 m/s2 (12.035 to 10.409 m/s in 5.4 s). Ours measured 0.31; a trailer coupled would give 0.22.
    assert!((0.27..=0.34).contains(&decel), "coast decel {decel} m/s2");
    let after = gear7.expect("gear 7 after the press");
    assert!(after <= 1.5, "gear 7 {after} s after the press (stock: within 1.5 s)");
}
