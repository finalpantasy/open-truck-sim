//! `ots results-shot OUT.png [--size WxH] [--parked] [--damage PCT] [--level N] [--late MIN]`: the results screen
//! (`ui/menu_results.rs`) over a plain backdrop, for a side-by-side with stock's. The job is made up (a 41 km
//! first job); only the layout is being checked.
use anyhow::{Context, Result};
use std::sync::Arc;
use wts_economy::defs::EconomyDefs;
use wts_economy::delivery::{deliver, Delivered, Parked};
use wts_economy::pay::{CargoPay, JobInputs, JobKind, Skills};
use wts_formats::vfs::Vfs;
use wts_render::overlay::{system_font, Overlay};
use wts_render::{Camera, Options, Renderer};

use super::menu_results::{Results, View};
use crate::{take, Common};

pub fn results_shot(c: &Common, mut args: Vec<String>) -> Result<()> {
    let size = take(&mut args, "--size").and_then(|s| s.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))).unwrap_or((1920u32, 1080u32));
    let parked = args.iter().any(|a| a == "--parked");
    let damage: f32 = take(&mut args, "--damage").and_then(|d| d.parse().ok()).unwrap_or(0.0);
    let level: u32 = take(&mut args, "--level").and_then(|l| l.parse().ok()).unwrap_or(0);
    let late: f32 = take(&mut args, "--late").and_then(|m| m.parse().ok()).unwrap_or(0.0);
    let cat = take(&mut args, "--cat");
    let out = args.iter().find(|a| !a.starts_with("--")).cloned().or_else(|| cat.clone()).context("ots results-shot OUT.png")?;
    let vfs = Arc::new(Vfs::open(&c.game)?);
    if let Some(p) = cat {
        println!("{}", String::from_utf8_lossy(&vfs.read(&p)?));
        return Ok(());
    }
    let defs = EconomyDefs::load(&vfs);
    let job = Delivered {
        job: JobInputs { kind: JobKind::Quick, units: 7, distance_km: 41, urgency: 0, ferry_price: 0, cargo: CargoPay { unit_reward_per_km: 1.0, ..Default::default() } },
        distance_xp_km: 41.0,
        minutes_late: late,
        cargo_damage_pct: damage,
        parked: parked.then_some(Parked::Medium),
        double_trailer: false,
        parked_at_load: false,
    };
    let result = deliver(&defs, &job, level, &Skills::default());
    let view = View {
        defs: &defs,
        delivered: &job,
        result: &result,
        level,
        xp: wts_economy::level::xp_for(&defs.level_xp, level),
        cargo: "Stones",
        origin: "Evanston",
        destination: "Rock Springs",
        distance: "25 mi".into(),
        fuel: "3.1 gal".into(),
        minutes_taken: 45,
        late: result.late,
        level_name: "",
        next_level_name: "",
        skills: Skills::default(),
    };
    let mut r = Renderer::new(Options { width: size.0, height: size.1, supersample: 1, mesh_shaders: None, lod_pixels: 1.0 })?;
    let mut o = Overlay::new(&mut r, &system_font()?, &[16.0])?;
    let screen = Results::new(&vfs, &mut o, &mut r, &view)?;
    r.render(&Camera { position: [0.0, 0.0, 0.0], yaw: 0.0, pitch: 0.0, fov_y: 60.0, near: 0.1, roll: 0.0 })?;
    o.begin(size.0 as f32, size.1 as f32);
    o.rect(0.0, 0.0, size.0 as f32, size.1 as f32, [40, 60, 90, 255]);
    screen.draw(&mut o, size, None);
    o.draw_on_frame(&mut r)?;
    let rgba = r.read_rgba()?;
    crate::shot::write_png(std::path::Path::new(&out), size.0, size.1, &rgba)?;
    println!("ots results-shot: wrote {out}");
    Ok(())
}
