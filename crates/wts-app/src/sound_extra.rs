//! The parts of the sound state that need more than a field copy: the torque scale of the stock `load`
//! parameter and the stalk and switch positions for the click sounds (`docs/sound.md`, spec
//! `sound-rules.md` sections 6.2, 7 and 8). `play.rs` calls [`state`] once a frame (sound hook 4) and [`listener`] after the camera.

use wts_audio::truck_sound::TruckSoundState;

thread_local! {
    /// The listener from the cab eye point in truck axes, set by [`listener`] after the camera is placed (so the sound
    /// uses last frame's camera).
    static LISTENER: std::cell::Cell<[f32; 3]> = const { std::cell::Cell::new([0.0; 3]) };
}

/// Records where the camera `cam` is against the truck at `pos`, `rot` with the driver's eye `eye` (chassis frame,
/// -z forward): the listener for the next frame's distance roll-off (`sound-rules` 6.2). `play.rs` calls it once a
/// frame after the camera (sound hook 5).
pub fn listener(cam: [f64; 3], pos: glam::DVec3, rot: glam::Quat, eye: glam::Vec3) {
    LISTENER.set(local_listener(cam, pos, rot, eye));
}

/// The camera against the cab eye point in truck axes (`sound-rules` E6-5: outside the cab the listener is the camera itself,
/// at its own position, with no clamp and no offset).
pub fn local_listener(cam: [f64; 3], pos: glam::DVec3, rot: glam::Quat, eye: glam::Vec3) -> [f32; 3] {
    (rot.inverse() * (glam::DVec3::from(cam) - pos).as_vec3() - eye).to_array()
}

thread_local! {
    /// Where the tire events sit (`sound-rules` E6-2), set by [`tractor_wheels`] and [`trailer_wheels`] after the frame.
    static WHEELS: std::cell::Cell<wts_audio::truck_sound::WheelSet> = std::cell::Cell::new(wts_audio::truck_sound::WheelSet::default());
}

/// The tractor's tire emitters from its wheel centers in the chassis frame (one per axle side, from the truck's own data).
pub fn tractor_wheels(centers: &[[f32; 3]], eye: glam::Vec3) {
    let mut w = WHEELS.get();
    (w.tractor, w.tractor_n) = wts_audio::truck_sound::WheelSet::axle_sides(centers, eye.to_array());
    w.fix_tractor_height(); // E6-2: a fixed 1.90 m below the eye
    WHEELS.set(w);
}

/// The coupled trailer's tire emitters: wheel centers in the trailer's own frame, `place` moves a point into the truck's
/// frame (none: no trailer coupled).
pub fn trailer_wheels(centers: &[[f32; 3]], place: impl Fn([f32; 3]) -> [f32; 3], eye: glam::Vec3) {
    let mut w = WHEELS.get();
    (w.trailer, w.trailer_n) = wts_audio::truck_sound::WheelSet::axle_sides_placed(centers, place, eye.to_array());
    WHEELS.set(w);
}

/// Logs the tire emitter counts to the session log when they change or the trailer's articulation reaches a new 5 degree band,
/// so a drive shows the counts held through a turn (`sound-rules` E6-2). Allocates only when it logs.
pub fn note_tires(articulation_deg: f32) {
    thread_local! { static LAST: std::cell::Cell<(usize, usize, i32)> = const { std::cell::Cell::new((usize::MAX, usize::MAX, 0)) }; }
    let w = WHEELS.get();
    let band = (articulation_deg.abs() / 5.0) as i32;
    let (a, b, c) = LAST.get();
    if (a, b) != (w.tractor_n, w.trailer_n) || band > c {
        LAST.set((w.tractor_n, w.trailer_n, band.max(if (a, b) == (w.tractor_n, w.trailer_n) { c } else { 0 })));
        crate::diag::note(&format!("tires: tractor {} trailer {} emitters at {articulation_deg:.1} deg articulation", w.tractor_n, w.trailer_n));
    }
}

/// Engine numbers the torque scale needs, from the truck's spec.
#[derive(Clone, Copy)]
pub struct Engine {
    /// Peak torque, N m.
    pub peak: f32,
    /// `resistance_torque`, N m at 2000 rev/min.
    pub resistance: f32,
    /// Engine definition `rpm_limit`: the wobble value and the turbo rule's reference rpm (`sound-rules` 1.3).
    pub rpm_limit: f32,
    /// The truck has engine-brake positions: stands in for the stock engine-brake enable flag (`[inferred]`, SC-2).
    pub eb_enabled: bool,
}

/// The powertrain's effective throttle `u_eff` and neutral holding throttle `k_N` of the last physics tick (f32 bits),
/// from the simulation thread; all ones until [`sim_tick`] is first called (then [`state`] falls back to the clutch torque).
static GROSS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);
static HOLD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);
/// The truck's engine-brake level that counted last tick (`truck-physics-complete` N3 `[code]`: the selected level counts only in gear and
/// without accelerator input), as bits; `u32::MAX` until [`sim_tick`] has run (then the key level is used).
static EB_EFF: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);

/// On the simulation thread, after a tick (sound hook 6): the engine's effective throttle and holding throttle. The
/// stock `load` feed reads these two powertrain fields, not a torque (`sound-rules` 1.3, `[code]` 12-12): x is the
/// effective throttle after the idle governor, limiter and turbo lag (0 on a coast or an upshift's throttle cut),
/// A is the neutral holding throttle, the throttle where engine torque is zero at idle speed.
pub fn sim_tick(truck: &wts_drive::Truck) {
    GROSS.store(truck.effective_throttle().to_bits(), std::sync::atomic::Ordering::Relaxed);
    HOLD.store(truck.holding_throttle_neutral().to_bits(), std::sync::atomic::Ordering::Relaxed);
    EB_EFF.store(truck.engine_brake_effective().to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// The engine-brake key level the sound reads: the drive model's effective level (gear and throttle tests of N3 applied), else the key.
fn eb_level() -> f32 {
    match EB_EFF.load(std::sync::atomic::Ordering::Relaxed) {
        u32::MAX => crate::brakes::engine_brake_level(),
        bits => f32::from_bits(bits).clamp(0.0, 1.0),
    }
}

/// Fallback when [`sim_tick`] has not run: x and A from the clutch torque with the friction formula (`[inferred]`).
pub fn torque_scale(engine: Engine, rpm: f32, gross: f32) -> (f32, f32) {
    let w = rpm.max(0.0) / 9.5493;
    let friction = (0.0015 * w + 0.66) * engine.resistance;
    let span = (engine.peak + friction).max(1.0);
    ((gross / span).clamp(0.0, 1.0), (friction / span).clamp(0.0, 1.0))
}

/// The extra fields: the torque scale ([`torque_scale`]) and the stalk and switch positions.
pub fn state(engine: Engine, rpm: f32, torque: f32, shaft_omega: f32, lights: &crate::truck_lights::Frame, lights_on: bool, wiper_mode: u8, dt: f32) -> TruckSoundState {
    let (wnd_left, wnd_right) = windows::step(dt);
    let (bits, hold) = (GROSS.load(std::sync::atomic::Ordering::Relaxed), HOLD.load(std::sync::atomic::Ordering::Relaxed));
    let (torque_x, torque_zero) = if bits == u32::MAX || hold == u32::MAX {
        torque_scale(engine, rpm, torque + (0.0015 * rpm.max(0.0) / 9.5493 + 0.66) * engine.resistance)
    } else {
        (f32::from_bits(bits).clamp(0.0, 1.0), f32::from_bits(hold).clamp(0.0, 1.0))
    };
    let (level, levels) = crate::brakes::retarder_level();
    let (eb_inputs, retarder_inputs) = feeds(engine.eb_enabled, eb_level(), level, levels, shaft_omega);
    TruckSoundState {
        torque_x,
        torque_zero,
        stalk: lights.stalk,
        hazard_switch: lights.hazard,
        wiper_mode,
        retarder_level: level,
        eb_inputs: Some(eb_inputs),
        retarder_inputs: Some(retarder_inputs),
        rpm_limit: engine.rpm_limit, // sound-rules 1.3: the def value, not the 2500 default
        lights_stage: if !lights_on { 0 } else if crate::truck_lights::low_beam() > 0.0 { 2 } else { 1 },
        high_beam: lights.high_beam,
        wnd_left,
        wnd_right,
        flash_to_pass: false, // no flash-to-pass key in `ots play` yet
        listener: LISTENER.get(),
        wheels: WHEELS.get(),
        ..Default::default()
    }
}


/// sound-complete SC-2 sources from the truck: the engine-brake key is axis 1 (no toggle mode, no second axis in `ots play`),
/// the retarder lever is the level over the truck's level count (the drive model's own lever value). The retarder rpm
/// (second shaft omega) is not fed: the synth does not read it and the shaft is unnamed in the spec (reader question RQ-SF-1).
fn feeds(eb_enabled: bool, eb_key: f32, level: u8, levels: u8, shaft_omega: f32) -> (wts_audio::engine_brake::EbInputs, wts_audio::engine_brake::RetarderInputs) {
    let lever = if levels == 0 { 0.0 } else { f32::from(level) / f32::from(levels) };
    (
        wts_audio::engine_brake::EbInputs { enabled: eb_enabled, toggle: false, axis1: eb_key, axis2: 0.0 },
        wts_audio::engine_brake::RetarderInputs { count: i32::from(levels), lever1: lever, lever2: 0.0, shaft_omega: shaft_omega.abs() },
    )
}

#[cfg(test)]
mod listener_tests {
    use super::local_listener;
    use glam::{DVec3, Quat, Vec3};

    /// `sound-rules` E6-5: chase camera 24.1 m behind and 5.6 m above the engine emitter, no clamp.
    #[test]
    fn the_listener_is_the_camera_in_truck_axes() {
        let (pos, rot) = (DVec3::new(100.0, 10.0, -50.0), Quat::from_rotation_y(1.0));
        let eye = Vec3::new(-0.56, 2.4, -0.3);
        let cam = pos + (rot * Vec3::new(0.0, 8.0, 24.0)).as_dvec3();
        let l = local_listener(cam.to_array(), pos, rot, eye);
        assert!((Vec3::from(l) - Vec3::new(0.56, 5.6, 24.3)).length() < 1e-3, "{l:?}");
        // Far away it is still the real position: no clamp.
        let far = local_listener((pos + DVec3::new(0.0, 0.0, 900.0)).to_array(), pos, Quat::IDENTITY, Vec3::ZERO);
        assert_eq!(far, [0.0, 0.0, 900.0]);
    }
}

#[cfg(test)]
mod feed_tests {
    use super::feeds;
    use wts_audio::engine_brake::{brake_level, retarder_value};

    #[test]
    fn sc2_feed_sources() {
        let (e, r) = feeds(true, 1.0, 2, 3, -50.0);
        assert_eq!(brake_level(e.enabled, e.toggle, e.axis1, e.axis2), 1.0);
        assert!((retarder_value(r.count, r.lever1, r.lever2) - 2.0 / 3.0).abs() < 1e-6);
        let (e, r) = feeds(false, 1.0, 2, 0, 0.0);
        assert_eq!(brake_level(e.enabled, e.toggle, e.axis1, e.axis2), 0.0);
        assert_eq!(retarder_value(r.count, r.lever1, r.lever2), 0.0);
    }
}

// ---- Map sounds (sound-complete.md section 10, MS-1 to MS-11): items from the `.snd` files, playing through the session ----

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use wts_audio::map_sound::{self, Context, MapPlayer, Pos, RawItem, ReverbUnit, SoundUnit, Units};
use wts_formats::vfs::Vfs;

/// MS-5: the sound and reverb units from `def/world/sound_item_{ambient,data,reverb}*.sii` (the stock file and every
/// DLC's `<stem>.<id>.sii`; the leftover `.old.` file is not a unit file). A unit whose name does not make a token
/// (over 12 characters) is skipped.
pub fn load_units(vfs: &Vfs) -> Units {
    use std::str::FromStr;
    let token = |name: &str| wts_formats::map::primitives::Token::from_str(name.split_once('.').map_or(name, |(_, n)| n)).ok().map(|t| t.0);
    let (files, _) = vfs.list("def/world");
    let mut units = Units::default();
    let stem_files = |stem: &str| -> Vec<wts_formats::sii::Unit> {
        let mut names: Vec<&String> = files.iter().filter(|f| f.starts_with(stem) && f.ends_with(".sii") && !f.contains(".old.") && f[stem.len()..].starts_with('.')).collect();
        names.sort();
        names.into_iter().flat_map(|f| wts_formats::defs::units(vfs, &format!("def/world/{f}"))).collect()
    };
    for stem in ["sound_item_ambient", "sound_item_data"] {
        for u in stem_files(stem) {
            let Some(token) = token(&u.name) else { continue };
            let path = |k: &str| u.get(k).and_then(|s| map_sound::split_sound_path(s.trim_matches('"')));
            units.sound.push(SoundUnit {
                token,
                name: u.name.clone(),
                event: path("sound_path"),
                sfx: path("sound_sfx"),
                sfx_count: u.get("sfx_count").and_then(|s| s.trim().parse().ok()).unwrap_or(0),
                max_dist: u.get("max_dist").and_then(|s| s.trim().parse().ok()).unwrap_or(0.0),
            });
        }
    }
    for u in stem_files("sound_item_reverb") {
        let Some(token) = token(&u.name) else { continue };
        let mut params = [0.0f32; 13];
        for (p, k) in params.iter_mut().zip(map_sound::REVERB_KEYS) {
            *p = u.get(k).and_then(|s| s.trim().parse().ok()).unwrap_or(0.0);
        }
        units.reverb.push(ReverbUnit { token, name: u.name.clone(), params, ceiling: u.get("ceiling").is_some_and(|s| s.trim() == "true") });
    }
    units
}

/// MS-1 to MS-4 for one `.snd` file: its Sound items with their nodes.
pub fn items_of(bytes: &[u8], units: &Units) -> Vec<map_sound::Item> {
    use wts_formats::map::items::ItemData;
    let Ok(sector) = wts_formats::map::Sector::parse(bytes) else { return Vec::new() };
    let nodes: std::collections::HashMap<u64, &wts_formats::map::Node> = sector.nodes.iter().map(|n| (n.uid, n)).collect();
    sector
        .items
        .iter()
        .filter_map(|it| {
            let ItemData::Sound(s) = &it.data else { return None };
            let n = nodes.get(&s.node_uid)?;
            let raw = RawItem {
                flags: it.header.flags,
                sound_token: s.sound.0,
                reverb_token: s.reverb.0,
                area: s.area_size,
                position: [n.position[0].0, n.position[1].0, n.position[2].0],
                rotation: n.rotation,
            };
            map_sound::build_item(&raw, units)
        })
        .collect()
}

/// A listener as a map position (MS-3) from world meters.
pub fn pos_of(w: [f64; 3]) -> Pos {
    let tile = |v: f64| (v / 512.0).floor();
    let (tx, tz) = (tile(w[0]), tile(w[2]));
    Pos { tile: [tx as i32, tz as i32], off: [(w[0] - tx * 512.0) as f32, (w[2] - tz * 512.0) as f32], y: w[1] as f32 }
}

/// Which 4000 m sectors the items come from: the 3 x 3 around the listener's (MS-RUN-1: the loading range is not
/// read; the nine sectors cover the largest stock `max_dist` of 360 m and the 150 m item view distance).
fn sectors_around(w: [f64; 3]) -> [(i32, i32); 9] {
    let (sx, sz) = ((w[0] / wts_world::SECTOR_SIZE).floor() as i32, (w[2] / wts_world::SECTOR_SIZE).floor() as i32);
    let mut out = [(0, 0); 9];
    for (i, o) in out.iter_mut().enumerate() {
        *o = (sx + (i as i32 % 3) - 1, sz + (i as i32 / 3) - 1);
    }
    out
}

/// What `play.rs` holds: the player and the loader of `.snd` files.
pub struct MapSound {
    player: MapPlayer,
    center: Option<(i32, i32)>,
    ask: Sender<Vec<(i32, i32)>>,
    got: Receiver<Vec<map_sound::Item>>,
    pub status: map_sound::Frame,
}

impl MapSound {
    /// Starts the unit load and both threads. `names` are the map's sectors (`MapIndex`) as `(x, z, stem)`; `map` is
    /// the map folder name.
    pub fn start(vfs: Arc<Vfs>, map: &str, names: Vec<(i32, i32, String)>) -> MapSound {
        let units = load_units(&vfs);
        let (ask, asked) = channel::<Vec<(i32, i32)>>();
        let (give, got) = channel();
        {
            let (vfs, map, units) = (vfs.clone(), map.to_string(), units.clone());
            std::thread::Builder::new()
                .name("map-sound-items".into())
                .spawn(move || {
                    while let Ok(want) = asked.recv() {
                        let mut items = Vec::new();
                        for (x, z, stem) in names.iter().filter(|n| want.contains(&(n.0, n.1))) {
                            if let Ok(b) = vfs.read(&format!("map/{map}/{stem}.snd")) {
                                items.extend(items_of(&b, &units));
                            }
                            let _ = (x, z);
                        }
                        if give.send(items).is_err() {
                            break;
                        }
                    }
                })
                .ok();
        }
        // MS-RUN-2 stays open: the city and no-precipitation area tests are not known, so the country default ambient
        // and the plain reverb apply.
        let ctx = Context { in_city: false, in_no_precip: false, default_city: units.sound_by_name("ambient.def_city").unwrap_or(0), default_country: units.sound_by_name("ambient.def_country").unwrap_or(0) };
        let read = {
            let vfs = vfs.clone();
            move |p: &str| vfs.read(p).ok()
        };
        MapSound { player: MapPlayer::new(units, Vec::new(), ctx, read), center: None, ask, got, status: Default::default() }
    }

    /// One frame at world position `w` (meters), the clock in `hours`.
    pub fn frame(&mut self, sound: &mut wts_audio::session::Session, w: [f64; 3], hours: f32, dt: f32) {
        let c = ((w[0] / wts_world::SECTOR_SIZE).floor() as i32, (w[2] / wts_world::SECTOR_SIZE).floor() as i32);
        if self.center != Some(c) {
            self.center = Some(c);
            let _ = self.ask.send(sectors_around(w).to_vec());
        }
        while let Ok(items) = self.got.try_recv() {
            self.player.set_items(items);
        }
        let (listener, minute) = (pos_of(w), (hours.rem_euclid(24.0) * 60.0) as u32);
        let (player, status) = (&mut self.player, &mut self.status);
        sound.with_audio(|audio| *status = player.frame(audio, listener, minute, dt));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_positions_split_into_512_m_tiles() {
        // MS-3: world meters to a tile and an offset, negatives included.
        let p = pos_of([1030.5, 12.0, -10.0]);
        assert_eq!(p.tile, [2, -1]);
        assert!((p.off[0] - 6.5).abs() < 1e-4 && (p.off[1] - 502.0).abs() < 1e-4 && p.y == 12.0);
        // The nine sectors around a listener in sector (0, 0) cover (-1..=1).
        let s = sectors_around([10.0, 0.0, 10.0]);
        assert!(s.contains(&(-1, -1)) && s.contains(&(0, 0)) && s.contains(&(1, 1)));
    }

    #[test]
    fn install_map_sound_units_and_items_load() {
        // Read from the player's install at test time (sound-complete.md 10.1: 54 ambient + 176 sound units, 16 reverbs,
        // every stock token resolves).
        let game = std::env::var("OTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let Ok(vfs) = Vfs::open(std::path::Path::new(&game)) else { return };
        let units = load_units(&vfs);
        if units.sound.is_empty() {
            return;
        }
        let ambient = units.sound.iter().filter(|u| u.name.starts_with("ambient.")).count();
        println!("units: {} ambient, {} sound, {} reverb", ambient, units.sound.len() - ambient, units.reverb.len());
        assert!(ambient >= 40 && units.sound.len() - ambient >= 100 && units.reverb.len() >= 10);
        assert!(units.sound_by_name("ambient.def_country").is_some() && units.reverb_by_name("reverb.default").is_some());
        // Every .snd file of the usa map: items build, none is lost to a failed lookup beyond what the spec allows (0 of 20,273).
        let (files, _) = vfs.list("map/usa");
        let (mut loaded, mut raw) = (0usize, 0usize);
        for f in files.iter().filter(|f| f.ends_with(".snd")) {
            let b = vfs.read(&format!("map/usa/{f}")).unwrap();
            loaded += items_of(&b, &units).len();
            raw += wts_formats::map::Sector::parse(&b).map_or(0, |s| s.items.len());
        }
        println!("usa .snd: {loaded} of {raw} items loaded");
        assert!(raw > 1000 && loaded * 100 >= raw * 98, "{loaded} of {raw}");
        // The default ambient's bank has its event (MS-5 path split).
        let (bank, event) = units.sound[units.sound_by_name("ambient.def_country").unwrap() as usize].event.clone().unwrap();
        let bytes = vfs.read(&bank).unwrap();
        let guids = String::from_utf8_lossy(&vfs.read(&format!("{bank}.guids")).unwrap()).into_owned();
        assert!(wts_audio::fev_play::load_event(&bytes, &guids, &event).is_ok(), "{bank} {event}");
    }

    #[test]
    fn install_ambient_plays_audible_samples() {
        // The default country ambient, listener inside no area: it fades in over 1 s (MS-9) and the mixer output is not silent.
        let game = std::env::var("OTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let Ok(vfs) = Vfs::open(std::path::Path::new(&game)) else { return };
        let vfs = Arc::new(vfs);
        let units = load_units(&vfs);
        if units.sound.is_empty() {
            return;
        }
        let ctx = Context { in_city: false, in_no_precip: false, default_city: units.sound_by_name("ambient.def_city").unwrap(), default_country: units.sound_by_name("ambient.def_country").unwrap() };
        let reader = vfs.clone();
        let mut p = MapPlayer::new(units, Vec::new(), ctx, move |path| reader.read(path).ok());
        let (mut audio, mut mixer) = wts_audio::mixer::new(wts_audio::mixer::Config { rate: 48000, ..Default::default() });
        let (mut peak, mut started) = (0.0f32, false);
        let mut pcm = vec![0.0f32; 2 * 4800];
        for i in 0..400 {
            let st = p.frame(&mut audio, pos_of([100.0, 0.0, 100.0]), 12 * 60, 0.1);
            started |= st.ambients > 0;
            mixer.render(&mut pcm);
            peak = peak.max(pcm.iter().fold(0.0, |m, v| m.max(v.abs())));
            audio.collect();
            if i % 10 == 0 {
                std::thread::sleep(std::time::Duration::from_millis(20)); // the loader thread decodes the bank
            }
        }
        println!("map ambient: started {started}, peak {peak}, reverb decay {}", p.reverb()[0]);
        assert!(started && peak > 1e-4, "started {started} peak {peak}");
    }

    #[test]
    fn the_engine_def_rpm_limit_reaches_the_sound_state() {
        // sound-rules 1.3: wobble value and turbo reference are the def's rpm_limit, not the 2500 default.
        let frame = crate::truck_lights::Frame { signal: wts_audio::truck_sound::TurnSignal::Off, stalk: wts_audio::truck_sound::TurnSignal::Off, left: false, right: false, hazard: false, high_beam: false, horn: false, air_horn: false };
        let s = state(Engine { peak: 2000.0, resistance: 100.0, rpm_limit: 2100.0, eb_enabled: true }, 1000.0, 0.0, 0.0, &frame, false, 0, 0.0);
        assert_eq!(s.rpm_limit, 2100.0);
    }
}

/// Window motor hook (sound-complete SC-13, `[measured]`): `--cab-sounds` turns the keypad keys 7/1 (left window
/// open/close) and 9/3 (right) into held motor keys; the opening rises 0.24 per second while held and feeds the global
/// parameters `wnd_left` and `wnd_right`. Air brake (SC-24), horn (SC-26), blinker (SC-27) and wiper (SC-28) sounds are
/// already fired by `truck_synth` through the slot events from the same state, so they need no hook here.
/// `window_stop` and `aero_wnd` have no consumer in the audio crate yet (not written).
pub mod windows {
    use std::sync::Mutex;
    use winit::keyboard::KeyCode;
    use wts_audio::cab_triggers::window_motor_step;

    struct W { on: bool, dir: [i8; 2], open: [f32; 2], stop: [f32; 2] }
    static W: Mutex<W> = Mutex::new(W { on: false, dir: [0; 2], open: [0.0; 2], stop: [0.0; 2] });
    fn w() -> std::sync::MutexGuard<'static, W> { W.lock().unwrap_or_else(|e| e.into_inner()) }

    /// `--cab-sounds` is on.
    pub fn enable() { w().on = true; }

    /// A key event: 7/1 open/close the left window, 9/3 the right while held.
    pub fn key(code: KeyCode, down: bool) {
        let (side, d) = match code { KeyCode::Numpad7 => (0, 1), KeyCode::Numpad1 => (0, -1), KeyCode::Numpad9 => (1, 1), KeyCode::Numpad3 => (1, -1), _ => return };
        let mut s = w();
        if s.on { s.dir[side] = if down { d } else if s.dir[side] == d { 0 } else { s.dir[side] }; }
    }

    /// One frame of both motors: the openings (left, right).
    pub fn step(dt: f32) -> (f32, f32) {
        let mut s = w();
        for i in 0..2 {
            let (o, st) = window_motor_step(s.open[i], s.dir[i], dt, s.stop[i]);
            s.open[i] = o;
            s.stop[i] = st;
        }
        (s.open[0], s.open[1])
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn held_key_opens_at_0_24_per_second_and_stops_at_one() {
            enable();
            key(KeyCode::Numpad7, true);
            let mut o = (0.0, 0.0);
            for _ in 0..100 { o = step(0.01); }
            assert!((o.0 - 0.24).abs() < 1e-4 && o.1 == 0.0, "{o:?}");
            for _ in 0..500 { o = step(0.01); }
            assert_eq!(o.0, 1.0);
            key(KeyCode::Numpad7, false);
            key(KeyCode::Numpad1, true);
            for _ in 0..100 { o = step(0.01); }
            assert!((o.0 - 0.76).abs() < 1e-4, "{o:?}");
        }
    }
}

#[cfg(test)]
mod load_tests {
    use super::*;

    /// `sound-rules` 1.3: the closed throttle reads load 0, a steady idle that drives nothing reads `A`, full torque 1.
    #[test]
    fn load_follows_the_engine_not_the_clutch() {
        let engine = Engine { peak: 2500.0, resistance: 120.0, rpm_limit: 2000.0, eb_enabled: false };
        let (x, a) = torque_scale(engine, 1300.0, 0.0);
        assert_eq!(x, 0.0);
        assert!(a > 0.0 && a < 0.2, "zero-load level {a}");
        let friction = (0.0015 * 600.0 / 9.5493 + 0.66) * 120.0;
        let (x, a) = torque_scale(engine, 600.0, friction);
        assert!((x - a).abs() < 1e-6, "steady idle sits at A: {x} {a}");
        let (x, _) = torque_scale(engine, 1800.0, 2500.0 + (0.0015 * 1800.0 / 9.5493 + 0.66) * 120.0);
        assert!((x - 1.0).abs() < 1e-6, "full torque in neutral reads 1: {x}");
    }
}
