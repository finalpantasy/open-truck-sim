//! Per-frame trace of `ots play` for side-by-side checks against the stock game: env
//! `OTS_TRACE_FRAME=<path>` writes one CSV line per drawn frame.
//!
//! The file starts with `# wts drive curve v1`, so `hookmatch diff stock.csv ots.csv` maps the drive
//! curve columns (`t_us`, `speed_mm_s`, `rpm_x10`, ...) onto the stock telemetry names itself. Columns:
//! - `sim_us`, `t_us`: simulated time of the latest simulation step (the same value twice: `sim_us`
//!   is the stock harness's name, `t_us` the drive curve's);
//! - `frame`, `frame_ms`: frame count and the wall time the frame took;
//! - `cam_x`, `cam_y`, `cam_z`: camera position, world metres; `cam_fov_v_deg`, `cam_fov_h_deg`: full
//!   field of view of the picture; `cam_near`: near plane, metres;
//! - `exposure_adapted`: the exposure the frame used divided by 0.2645 (the stock frame's final scale is
//!   `adapted x 0.2645`, specs `render-frame.md`), `ots_exposure_used`: our own multiplier;
//! - `truck_world_placement_x/y/z`: truck origin, world metres (hookmatch's `metrics` reads them);
//! - the drive curve columns of `crates/wts-baseline/src/script.rs`, in its units, with `along` and `side`
//!   taken from where and how the truck stood on the first traced frame. `phase` is 0 until the throttle
//!   is first pressed, 1 after, 2 once the brake is pressed after that.
//!
//! Nothing is allocated per frame: one buffered file, written with `write!` and flushed every 60 frames.

use std::fs::File;
use std::io::{BufWriter, Write};

use glam::{DVec3, Quat, Vec3};
use wts_drive::{TICK_HZ, TruckState};
use wts_render::Camera;

/// The stock frame's final exposure is the adapted value times this (render-frame spec).
const STOCK_EXPOSURE_FACTOR: f32 = 0.2645;

pub struct FrameTrace {
    out: BufWriter<File>,
    frame: u64,
    /// Where the truck stood and the way it faced (flat, unit) on the first traced frame.
    origin: Option<(DVec3, DVec3, f64)>,
    phase: u8,
    last: Option<(u64, f32)>,
    accel: f32,
}

/// The trace asked for by `OTS_TRACE_FRAME`, if any.
pub fn open() -> Option<FrameTrace> {
    let path = std::env::var_os("OTS_TRACE_FRAME")?;
    let file = match File::create(&path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("OTS_TRACE_FRAME {}: {e}", path.to_string_lossy());
            return None;
        }
    };
    let mut out = BufWriter::with_capacity(1 << 16, file);
    let _ = writeln!(out, "# wts drive curve v1");
    let _ = writeln!(out, "# side: ours");
    let _ = writeln!(out, "# source: ots play, OTS_TRACE_FRAME, one line per drawn frame");
    let _ = writeln!(
        out,
        "sim_us,frame,frame_ms,cam_x,cam_y,cam_z,cam_fov_v_deg,cam_fov_h_deg,cam_near,exposure_adapted,ots_exposure_used,truck_world_placement_x,truck_world_placement_y,truck_world_placement_z,t_us,phase,speed_mm_s,along_mm,side_mm,gear,rpm_x10,throttle_pm,brake_pm,steer_right_pm,accel_mm_s2,yaw_urad,pitch_urad"
    );
    println!("frame trace: {}", path.to_string_lossy());
    Some(FrameTrace { out, frame: 0, origin: None, phase: 0, last: None, accel: 0.0 })
}

fn flat_forward(q: [f32; 4]) -> (DVec3, f64) {
    let f = (Quat::from_array(q) * Vec3::NEG_Z).as_dvec3();
    let flat = DVec3::new(f.x, 0.0, f.z).try_normalize().unwrap_or(DVec3::NEG_Z);
    (flat, f.y.clamp(-1.0, 1.0).asin())
}

impl FrameTrace {
    /// One line for this frame. `aspect` is the picture's width over height, `exposure` the multiplier the frame used.
    pub fn frame(&mut self, s: &TruckState, cam: &Camera, aspect: f32, exposure: f32, frame_ms: f32) {
        let sim_us = (s.tick as f64 * 1e6 / f64::from(TICK_HZ)).round() as i64;
        let pos = DVec3::from(s.position);
        let (fwd, pitch) = flat_forward(s.orientation);
        let (o, ofwd, oyaw) = *self.origin.get_or_insert((pos, fwd, fwd.x.atan2(-fwd.z)));
        let right = DVec3::new(-ofwd.z, 0.0, ofwd.x);
        let along = (pos - o).dot(ofwd);
        let side = (pos - o).dot(right);
        let yaw = {
            let d = fwd.x.atan2(-fwd.z) - oyaw;
            (d + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI
        };
        if self.phase == 0 && s.throttle > 0.0 {
            self.phase = 1;
        } else if self.phase == 1 && s.brake > 0.0 {
            self.phase = 2;
        }
        // Acceleration over the simulation steps since the last frame that had new ones.
        if let Some((tick, speed)) = self.last
            && s.tick > tick
        {
            self.accel = (s.speed - speed) * TICK_HZ as f32 / (s.tick - tick) as f32;
        }
        if self.last.is_none_or(|(t, _)| s.tick > t) {
            self.last = Some((s.tick, s.speed));
        }
        let h = 2.0 * ((cam.fov_y.to_radians() * 0.5).tan() * aspect).atan().to_degrees();
        let r = |v: f64| v.round() as i64;
        let _ = writeln!(
            self.out,
            "{sim_us},{},{frame_ms:.3},{:.4},{:.4},{:.4},{:.4},{h:.4},{:.3},{:.5},{:.5},{:.4},{:.4},{:.4},{sim_us},{},{},{},{},{},{},{},{},{},{},{},{}",
            self.frame,
            cam.position[0],
            cam.position[1],
            cam.position[2],
            cam.fov_y,
            cam.near,
            exposure / STOCK_EXPOSURE_FACTOR,
            exposure,
            pos.x,
            pos.y,
            pos.z,
            self.phase,
            r(f64::from(s.speed) * 1e3),
            r(along * 1e3),
            r(side * 1e3),
            s.gear,
            r(f64::from(s.rpm) * 10.0),
            r(f64::from(s.throttle) * 1e3),
            r(f64::from(s.brake) * 1e3),
            r(f64::from(s.steer) * 1e3),
            r(f64::from(self.accel) * 1e3),
            r(yaw * 1e6),
            r(pitch * 1e6),
        );
        self.frame += 1;
        // `ots play` can end by `exit`, which skips the drop: hand the lines to the file about once a second.
        if self.frame.is_multiple_of(60) {
            let _ = self.out.flush();
        }
    }
}

impl Drop for FrameTrace {
    fn drop(&mut self) {
        let _ = self.out.flush();
    }
}
