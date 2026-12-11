//! Scripted check that the driving-controls inputs reach the truck: the hill-brake latch (driving-controls-complete 2.2),
//! the engine-brake candidate test (5) and the H-shifter clutch inputs (8.4a). One log line per sample.
//!
//! ```text
//! drive_inputs [--game DIR] [--truck NAME] [--grade PERCENT]   (positive grade: the nose points uphill)
//! ```

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use wts_drive::collision::{CollisionView, SectorCollision};
use wts_drive::{Truck, TruckChoice, TruckSpec, Tuning};
use wts_formats::vfs::Vfs;
use wts_input::Controls;
use wts_stream::SectorId;

fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    Some(args.remove(i))
}

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let game = take(&mut args, "--game").unwrap_or_else(|| "F:/Steam/steamapps/common/Euro Truck Simulator 2".into());
    let name = take(&mut args, "--truck").unwrap_or_else(|| "daf.xf_euro6".into());
    let grade: f64 = take(&mut args, "--grade").map_or(Ok(6.4), |s| s.parse())?;
    let vfs = Vfs::open(Path::new(&game)).with_context(|| game.clone())?;
    let spec = TruckSpec::load(&vfs, &TruckChoice { truck: &name, chassis: None, engine: None, transmission: None })?;
    let y = |z: f64| ((2500.0 - z) * grade / 100.0) as f32;
    let v = [[0.0, y(0.0), 0.0], [4000.0, y(0.0), 0.0], [4000.0, y(4000.0), 4000.0], [0.0, y(4000.0), 4000.0f32]];
    let col = Arc::new(SectorCollision::from_triangles(SectorId::new(0, 0), [0.0, 0.0, 0.0], &v, &[[0, 2, 1], [0, 3, 2]]));
    let view = CollisionView::of(&[col]);
    let mut truck = Truck::new(spec, Tuning::default(), [2000.0, 1.0, 2500.0], [0.0, -1.0]);
    println!("grade {grade} %, hill_brake_assist on");
    // Settle on the slope with the parking brake, then hold the truck still with the pedal and release it.
    let park = Controls { parking_brake: true, ..Controls::default() };
    for _ in 0..180 {
        truck.tick(park, &view);
    }
    println!("-- pedal 0.7 for 1.5 s, then released (spec 2.2: latch 0.3 held, then 1 per s)");
    for i in 0..300 {
        let brake = if i < 90 { 0.7 } else { 0.0 };
        let s = truck.tick(Controls { brake, ..Controls::default() }, &view);
        if i % 6 == 0 {
            println!("t {:4.2} s  pedal {brake:.2}  sent to brakes {:.3}  latch {:.3}  speed {:6.3} m/s", i as f32 / 60.0, s.brake, truck.hill_latch(), s.speed);
        }
    }
    println!("-- clutch inputs (8.4a), range 1, g_clutch_brake 0.5 on the axis a");
    for a in [0.0, 0.5, 0.95, 1.0] {
        let mut t = Tuning::default();
        t.clutch_brake = 0.5;
        let mut k = Truck::new(TruckSpec::load(&vfs, &TruckChoice { truck: &name, chassis: None, engine: None, transmission: None })?, t, [2000.0, 1.0, 2500.0], [0.0, -1.0]);
        k.tick(Controls { clutch: a, ..Controls::default() }, &view);
        let (c, u) = k.clutch_inputs();
        println!("a {a:.2}  c {c:.3}  u {u:.3}");
    }
    println!("-- engine brake level 1 set; counts only with throttle 0, clutch axis 0 and a gear (spec 5)");
    truck.set_engine_brake(1.0);
    for (label, c) in [("coast, gear", Controls::default()), ("throttle 0.2", Controls { throttle: 0.2, ..Controls::default() }), ("clutch 0.1", Controls { clutch: 0.1, ..Controls::default() })] {
        let mut s = truck.tick(Controls { throttle: 1.0, ..Controls::default() }, &view);
        for _ in 0..240 {
            s = truck.tick(Controls { throttle: 1.0, ..Controls::default() }, &view);
        }
        s = truck.tick(c, &view);
        println!("{label:14}  gear {:2}  engine brake counted {:.1}  speed {:5.2} m/s", s.gear, truck.engine_brake_effective(), s.speed);
    }
    Ok(())
}
