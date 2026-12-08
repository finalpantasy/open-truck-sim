//! Lit traffic-signal lamps in an `ots parity` picture (spec `world-content-2.md` sections 3, 6 and 11).
//!
//! A light is created when its sector loads and runs the clock of `wts_traffic::signals` from there; the stills
//! are taken a fixed time after the teleport. The lamp state is the one `ots play --traffic` uses
//! (`wts_traffic::signals`); this puts the lit lenses in the renderer's moving set for one picture.
//!
//! A child of `play` for the lens disc and lamp colours of `traffic.rs`; `play.rs` only declares the module.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use glam::{DVec3, Mat3, Vec3};
use wts_cook::blob::path_hash;
use wts_render::gpu_types::MAT_LAMP;
use wts_render::{Renderer, SharedChunk, SharedMaterial, SharedMesh};
use wts_traffic::signals::{Lamp, SignalSet};

use super::traffic::{disc, lens_colors};

/// Wall seconds from the teleport command to the screenshot. PLACEHOLDER: spec 3.3 gives 18 to 25 s and the spec 11
/// measurement run took its stills at +20 s; `wts-baseline shots` waits for the truck to stand still (not measured)
/// and 14 s more. MEASURE THE LIVE DELAY PER POSE AND REPLACE.
pub(crate) const STILL_AFTER_TELEPORT_S: f64 = 22.0;
/// Wall seconds from the teleport command to the light's creation (spec 11 item 1: 0.55 s).
const CREATE_AFTER_TELEPORT_S: f64 = 0.55;
/// Wall seconds of the cold first update (spec 11 item 5 and 6: 137 frames, 3.7 s of wall time in the dump).
const COLD_DELAY_WALL_S: f64 = 3.7;

/// Wall seconds between one still and the next in a run (teleport, wait for the truck, 14 s, shot). PLACEHOLDER: not
/// measured. The stock a11 still shows an offset-26 head green, which needs 42 s of ticking, so with a10 as the first
/// still of that area the interval would have to be at least 26 s. MEASURE AND REPLACE. 10 s keeps a10 and a11 in the same
/// [16, 36) s window that spec 13.5 item 4 gives for the two stock stills (a10 about 17.8 s ticking, a11 about 27.8 s).
pub(crate) const STILL_INTERVAL_S: f64 = 10.0;

/// What one `ots parity` run knows about the lights it has made: lights stay created while the run stays in the area
/// (spec `world-content-2.md` 11 item 1 and 2), so a later still near an earlier one finds them older.
#[derive(Default)]
struct Session {
    stills: u32,
    /// (prefab item, locator id) to the number of the still at which the light was created.
    created: HashMap<(u64, u32), u32>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

/// Seconds of ticking a light has at still number `now` when it was created at still number `made`: the step taken at
/// creation, then whole 0.1 s steps after the cold delay (every creation counts as a cold load: the stills are far apart).
fn ticking(now: u32, made: u32) -> f64 {
    let wall = f64::from(now - made) * STILL_INTERVAL_S + STILL_AFTER_TELEPORT_S - CREATE_AFTER_TELEPORT_S;
    let ticks = ((wall - COLD_DELAY_WALL_S) / wts_traffic::signals::STEP_S + 1e-6).floor().max(0.0);
    wts_traffic::signals::STEP_S * (1.0 + ticks)
}

/// Lamps are drawn this far from the camera, meters.
const RANGE: f64 = 700.0;

/// Puts the lamps lit at the still within `RANGE` of `at` into `r`. Returns how many.
pub(crate) fn add(world: &crate::World, r: &mut Renderer, map: &str, at: DVec3) -> Result<usize> {
    let set = SignalSet::build(&world.vfs, &world.defs, &world.jobs, map, [at.x, at.z], RANGE)?;
    // Each light's seconds of ticking at this still; the run's lights are remembered for the stills after this one.
    let tick: Vec<f64> = {
        let mut guard = SESSION.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let s = guard.get_or_insert_with(Session::default);
        let now = s.stills;
        s.stills += 1;
        set.signals.iter().map(|g| ticking(now, *s.created.entry((g.item, g.id)).or_insert(now))).collect()
    };
    let lit: Vec<_> = set
        .lenses
        .iter()
        .filter(|l| (DVec3::from_array(l.position) - at).length_squared() <= RANGE * RANGE && set.lamp_ticking(l.signal, tick[l.signal as usize]).lights(l.lamp))
        .filter(|l| l.lamp != Lamp::RedYellow)
        .collect();
    if lit.is_empty() {
        return Ok(0);
    }
    let meshes = vec![SharedMesh { key: path_hash("/parity/signals/lens disc"), data: Arc::new(disc()) }];
    let materials: Vec<SharedMaterial> = lens_colors(&world.vfs)
        .iter()
        .enumerate()
        .map(|(k, color)| SharedMaterial { key: path_hash(&format!("/parity/signals/lamp {k}")), flags: MAT_LAMP, tint: *color, texture: None, hidden: false, shading: Default::default() })
        .collect();
    let mut chunk = SharedChunk::new(meshes, materials, lit.len(), lit.len());
    for l in &lit {
        let k = match l.lamp {
            Lamp::Red => 0,
            Lamp::Yellow => 1,
            _ => 2,
        };
        let i = chunk.instance([0.0; 3], Mat3::IDENTITY.to_cols_array_2d());
        chunk.draw(0, 0, i, k);
    }
    r.add_movers(chunk)?;
    r.set_movers_origin(at.to_array());
    for (i, l) in lit.iter().enumerate() {
        let n = Vec3::from_array(l.normal).try_normalize().unwrap_or(Vec3::Z);
        let x = Vec3::Y.cross(n).try_normalize().unwrap_or(Vec3::X);
        let rad = l.radius.clamp(0.04, 0.2);
        // 2 cm in front of the head model's own lens, as `traffic.rs` does.
        r.set_mover(i, (DVec3::from_array(l.position) - at).as_vec3() + n * 0.02, Mat3::from_cols(x * rad, n.cross(x) * rad, n * rad));
    }
    Ok(lit.len())
}
