//! Time of day and headlights for `ots play` and `ots fly` (docs/day-night.md).
//!
//! ```text
//! --time HH:MM      start the clock there (no flag: the fixed 1:00 pm frame, as before)
//! --time-rate X     game hours per real second while the clock runs (default 0.1)
//! --headlights      start with the low beams on
//! env OTS_GAME_MINUTES=N   game minutes at midnight of the day shown (the moon's phase follows it, spec render-frame.md N2; default 0)
//! keys in play:  T +30 min   G -30 min   Y clock runs / stops   L low beams
//! ```
//! The light of each hour comes from the game's own clear-weather file
//! (`wts_render::daylight`); the beams from the truck's own
//! `accessory_head_lights_data` unit: colour, range, beam angle, aspect, where
//! the reflectors sit and how each beam is turned.

use std::sync::Arc;

use anyhow::{Context, Result};
use glam::{DVec3, EulerRot, Quat, Vec3};
use winit::keyboard::KeyCode;
use wts_formats::defs::units;
use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::daylight::{CLOCK_START_HOURS, Climate, Clock, Daylight, SpotLight, lamps_on_elevation};
use wts_render::sky::SkyCache;

use crate::fly::flag;
use crate::take;

/// The low beams of one truck, in the truck's own frame (x right, y up, -z forward).
#[derive(Debug, Clone, Copy)]
struct Beams {
    /// Left and right reflector.
    at: [Vec3; 2],
    turn: [Quat; 2],
    color: [f32; 3],
    specular: f32,
    range: f32,
    tan_h: f32,
    tan_v: f32,
    /// The high beam: its colour, specular share, range, half width and height (same reflectors).
    high: Option<([f32; 3], f32, f32, f32, f32)>,
}

fn floats<const N: usize>(s: &str) -> Option<[f32; N]> {
    let inner = s.trim().trim_start_matches('(').trim_end_matches(')');
    let v: Vec<f32> = inner.split(',').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
    v.try_into().ok()
}

impl Beams {
    /// Reads one head light accessory of `truck` (`def/vehicle/truck/<truck>/head_light/`).
    fn load(vfs: &Vfs, truck: &str) -> Option<Self> {
        let dir = format!("def/vehicle/truck/{truck}/head_light");
        let (mut files, _) = vfs.list(&dir);
        // `standard.sii` (halogen) first when the truck has it; otherwise the first by name.
        files.sort_by_key(|f| (f != "standard.sii", f.clone()));
        let u = files.iter().flat_map(|f| units(vfs, &format!("{dir}/{f}"))).find(|u| u.kind == "accessory_head_lights_data")?;
        let v3 = |k: &str| u.get(k).and_then(floats::<3>);
        let one = |k: &str| u.get(k).and_then(|s| s.trim().parse::<f32>().ok());
        let offset = Vec3::from(v3("reflectors_offset")?);
        let half = one("reflectors_distance")? * 0.5;
        // Taken as pitch (negative is down), yaw (positive is left) and roll, in degrees.
        // The order is our reading of the numbers, not a documented fact.
        let turn = |k: &str| v3(k).map_or(Quat::IDENTITY, |r| Quat::from_euler(EulerRot::YXZ, r[1].to_radians(), r[0].to_radians(), r[2].to_radians()));
        let color = v3("low_beam_color")?;
        let spec = v3("low_beam_color_specular").unwrap_or(color);
        let angle = one("low_beam_angle")?.clamp(1.0, 170.0);
        let tan_h = (angle.to_radians() * 0.5).tan();
        Some(Beams {
            at: [offset - Vec3::X * half, offset + Vec3::X * half],
            turn: [turn("low_beam_left_rot"), turn("low_beam_right_rot")],
            color,
            specular: spec[0] / color[0].max(1e-6),
            range: one("low_beam_range")?,
            tan_h,
            tan_v: tan_h / one("low_beam_aspect").unwrap_or(2.0).max(0.1),
            high: (|| {
                let c = v3("hi_beam_color")?;
                let s = v3("hi_beam_color_specular").unwrap_or(c);
                let h = (one("hi_beam_angle")?.clamp(1.0, 170.0).to_radians() * 0.5).tan();
                Some((c, s[0] / c[0].max(1e-6), one("hi_beam_range")?, h, h / one("hi_beam_aspect").unwrap_or(2.0).max(0.1)))
            })(),
        })
    }
}

/// Share of the file's low beam colour that is used. Fitted: the beams were sized by eye at
/// the night exposure of 0.6; the exposure is 1.0 now that lamp pools set it, and 0.6 keeps
/// the beam on the road as bright on screen as it was.
const BEAM_GAIN: f32 = 0.6;

pub struct DayNight {
    vfs: Arc<Vfs>,
    climate: Climate,
    lamps_on: f32,
    clock: Option<Clock>,
    rate: f32,
    beams: Option<Beams>,
    pub headlights: bool,
    shown: Option<f32>,
    sky_cache: SkyCache,
    /// Set by `prepare`: sky pictures are read on jobs from then on.
    sky_jobs: Option<wts_jobs::Jobs>,
    sky_loading: Vec<(String, wts_jobs::Handle<Result<Arc<wts_cook::CookedTexture>>>)>,
    sky_last: Option<wts_render::sky::SkyState>,
    /// Lamps are lit at the hour shown.
    night: bool,
    lamps: crate::maplights::MapLights,
    cloud: crate::cloud_hook::CloudShadows,
    place: crate::climate_place::Place,
}

impl DayNight {
    /// Takes `--time`, `--time-rate` and `--headlights` out of `args`. `truck` names the
    /// truck whose head lights to read (none for a flight).
    pub fn new(vfs: &Arc<Vfs>, args: &mut Vec<String>, truck: Option<&str>) -> Result<Self> {
        let hours = take(args, "--time").map(|s| Clock::parse(&s).with_context(|| format!("--time {s}: want HH:MM"))).transpose()?;
        let rate_arg = take(args, "--time-rate").map(|s| s.parse()).transpose().context("--time-rate")?;
        let rate: f32 = rate_arg.unwrap_or(0.1);
        let headlights = flag(args, "--headlights");
        if let Some(m) = std::env::var("OTS_GAME_MINUTES").ok().and_then(|v| v.trim().parse::<f64>().ok()) {
            wts_render::daylight::set_day_start_minutes(m);
        }
        let mut climate = Climate::load(vfs, "default");
        // Stock draws the clear sky entry at random (spec render-frame.md 9.10 E1): a session does too, unless a shot or test pinned it.
        if std::env::var_os("OTS_SKY_VARIANT").is_none() && std::env::var_os("OTS_SKY_SEED").is_none() {
            let raw = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| (d.as_nanos() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) as u32 ^ (d.as_nanos() >> 32) as u32);
            climate.start_chain(hours.unwrap_or(CLOCK_START_HOURS), raw);
        }
        // G12-SKY-COLOR, G12-SKY-W-SRC: a launch-time evening set keeps the rising keyframes and starts the w ramp (spec 9.13 KS4).
        if let Some(h) = hours {
            climate.note_clock_set(h);
        }
        if climate.is_empty() {
            eprintln!("ots: def/climate/default/nice.sii not found or empty: no light is drawn");
        }
        let beams = truck.and_then(|t| Beams::load(vfs, t));
        if truck.is_some() && beams.is_none() {
            eprintln!("ots: no head light data for this truck: no beams");
        }
        Ok(DayNight {
            vfs: Arc::clone(vfs),
            climate,
            lamps_on: lamps_on_elevation(vfs),
            clock: Some(Clock { hours: hours.unwrap_or(CLOCK_START_HOURS), rate: if rate_arg.is_some() { rate } else { 0.0 } }),
            rate,
            beams,
            headlights,
            shown: None,
            sky_cache: SkyCache::new(2048),
            sky_jobs: None,
            sky_loading: Vec::with_capacity(4),
            sky_last: None,
            night: false,
            lamps: crate::maplights::MapLights::new(),
            cloud: Default::default(),
            place: Default::default(),
        })
    }

    /// Once per frame: the climate of the 4000 m sector under the camera (spec RA4-C2), looked up every 60 s and at once after
    /// a load or a teleport. A name the install has no keyframes for keeps the current climate.
    pub fn climate_place(&mut self, map: &str, x: f64, z: f64, dt: f32) {
        let vfs = Arc::clone(&self.vfs);
        let Some(name) = self.place.frame(&vfs, map, x, z, dt, |n| wts_render::daylight::keyframe_source(&vfs, n).is_some()) else { return };
        let mut c = Climate::load(&vfs, &name);
        if c.is_empty() {
            return;
        }
        if std::env::var_os("OTS_SKY_VARIANT").is_none() && std::env::var_os("OTS_SKY_SEED").is_none() {
            c.start_chain(self.clock.as_ref().map_or(CLOCK_START_HOURS, |c| c.hours), self.place_seed());
        }
        println!("climate: {name}");
        self.climate = c;
        self.shown = None;
    }

    fn place_seed(&self) -> u32 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos() ^ (d.as_secs() as u32).wrapping_mul(0x9E37_79B9))
    }

    /// A teleport: the next climate lookup is immediate.
    pub fn note_teleport(&mut self) {
        self.place.note_teleport();
    }

    /// The clock's hour (always running or stopped at one: stock has no clock-less state, spec RA4-C1).
    pub fn hours(&self) -> Option<f32> {
        self.clock.as_ref().map(|c| c.hours)
    }

    /// The running clock rate, game hours per real second.
    pub fn rate(&self) -> f32 {
        self.clock.as_ref().map_or(self.rate, |c| if c.rate != 0.0 { c.rate } else { self.rate })
    }

    /// Sets the running clock's rate, game hours per real second (the career clock: the game time scale / 3600,
    /// 0 while stopped). Nothing without a clock.
    pub fn set_running_rate(&mut self, rate: f32) {
        if let Some(c) = &mut self.clock {
            c.rate = rate;
        }
    }

    /// Restores saved clock hours and rate.
    pub fn set_clock(&mut self, hours: Option<f32>, rate: f32) {
        self.rate = rate;
        self.clock = Some(Clock { hours: hours.unwrap_or(CLOCK_START_HOURS).rem_euclid(24.0), rate: 0.0 });
        if let Some(h) = hours {
            self.climate.note_clock_set(h);
        }
        self.shown = None;
    }

    /// A key press in the play window.
    pub fn key(&mut self, key: KeyCode) {
        match key {
            KeyCode::KeyL => self.headlights = !self.headlights,
            KeyCode::KeyT | KeyCode::KeyG | KeyCode::KeyY if !self.climate.is_empty() => {
                let c = self.clock.get_or_insert(Clock { hours: CLOCK_START_HOURS, rate: 0.0 });
                match key {
                    KeyCode::KeyT => c.step(0.5),
                    KeyCode::KeyG => c.step(-0.5),
                    _ => c.rate = if c.rate == 0.0 { self.rate } else { 0.0 },
                }
            }
            _ => {}
        }
    }

    /// Once per frame, after `frame`: the street lamps near `at` go to the renderer while
    /// lamps are lit (crate::maplights).
    pub fn map_lights(&mut self, vfs: &std::sync::Arc<Vfs>, loader: &wts_world::WorldLoader, jobs: &wts_jobs::Jobs, r: &mut Renderer, at: DVec3) {
        self.lamps.frame(self.night, vfs, loader, jobs, r, at);
    }

    /// Flares hook (crate::flares): whether lamps are lit, and the map.s flares near the truck.
    pub fn night(&self) -> bool {
        self.night
    }

    pub fn map_flares(&self) -> &[crate::flares::MapFlare] {
        self.lamps.flares()
    }

    /// Once per frame: moves the clock and hands the light and the beams to the renderer.
    /// `truck` is the truck's position and orientation.
    pub fn frame(&mut self, r: &mut Renderer, dt: f32, truck: Option<(DVec3, Quat)>) {
        if let Some(c) = &mut self.clock {
            c.advance(dt);
        }
        self.light(r);
        self.cloud.frame(r, &self.vfs, self.sky_jobs.as_ref(), dt);
        self.beams(r, truck);
    }

    /// Before the first frame: the light and the sky pictures of the starting hour, read here
    /// so that no frame waits for the archive. From then on a sky picture the running clock
    /// reaches is read on a job, and the pictures shown stay up until it is in.
    pub fn prepare(&mut self, r: &mut Renderer, jobs: &wts_jobs::Jobs) {
        self.light(r);
        self.sky_jobs = Some(jobs.clone());
    }

    /// The light and the sky of the clock's hour, when it moved.
    fn light(&mut self, r: &mut Renderer) {
        if self.climate.is_empty() {
            return;
        }
        // sky-weather-complete S4: a redraw from the weather timers draws the sky entry again.
        if let Some(raw) = crate::weather::take_sky_redraw() {
            if self.climate.redraw(self.clock.as_ref().map_or(CLOCK_START_HOURS, |c| c.hours), raw) {
                self.shown = None;
            }
        }
        // G12-SKY-KF-CHAIN (spec render-frame.md FHd): the entries are drawn again when the hour crosses 12:00.
        if let Some(h) = self.clock.as_ref().map(|c| c.hours) {
            if self.climate.note_half(h) {
                self.shown = None;
            }
            self.climate.note_clock_hours(h);
        }
        let Some(c) = &self.clock else { return };
        let s = {
                // The light is worked out again only when the clock has moved a second of game time.
                if self.sky_loading.is_empty() && !self.shown.is_none_or(|h| (h - c.hours).abs() > 1.0 / 3600.0) {
                    return;
                }
                self.shown = Some(c.hours);
                let d = Daylight::at(&self.climate, c.hours, self.lamps_on);
                self.night = d.night > 0.0;
                self.cloud.set_layers(self.climate.cloud_layers(c.hours));
                r.set_daylight(Some(d));
                CLEAR_LIGHT_SET.store(true, std::sync::atomic::Ordering::Relaxed);
                self.climate.sky_at(c.hours)
        };
        crate::part!("sky resolve");
        let Some(jobs) = &self.sky_jobs else {
            let sky = self.sky_cache.resolve(&self.vfs, r, &s);
            self.sky_last = Some(sky);
            return r.set_sky(sky);
        };
        let mut i = 0;
        while i < self.sky_loading.len() {
            if self.sky_loading[i].1.is_done() {
                let (path, read) = self.sky_loading.swap_remove(i);
                self.sky_cache.put(r, &path, read.join());
            } else {
                i += 1;
            }
        }
        let mut waiting = false;
        for path in self.sky_cache.missing(&s) {
            waiting = true;
            if !self.sky_loading.iter().any(|l| l.0 == path) {
                let (vfs, p, max) = (self.vfs.clone(), path.to_string(), self.sky_cache.max_dim());
                self.sky_loading.push((path.to_string(), jobs.spawn_in(wts_jobs::Priority::Streaming, move || SkyCache::decode(&vfs, &p, max))));
            }
        }
        let mut sky = self.sky_cache.state(&s);
        match self.sky_last {
            // The pictures of the hour before stay up, with their own blend, until the new ones are read.
            Some(last) if waiting => (sky.tex_a, sky.tex_b, sky.blend, sky.stars_tex) = (last.tex_a, last.tex_b, last.blend, last.stars_tex),
            _ => self.sky_last = Some(sky),
        }
        r.set_sky(sky);
    }

    fn beams(&mut self, r: &mut Renderer, truck: Option<(DVec3, Quat)>) {
        let mut lights = [SpotLight::default(); 2];
        // Parking lights only (the light switch's first stage, truck_lights.rs) throw no beam.
        if let (true, Some(b), Some((pos, rot))) = (self.headlights && crate::truck_lights::low_beam() > 0.0, &self.beams, truck) {
            // The high beam (K): the file's hi_beam colour, range and angle (80 to 180 m on the W900).
            let (color, specular, range, tan_h, tan_v) = match b.high.filter(|_| crate::truck_lights::last().high_beam) {
                Some(h) => h,
                None => (b.color, b.specular, b.range, b.tan_h, b.tan_v),
            };
            for (i, l) in lights.iter_mut().enumerate() {
                let q = rot * b.turn[i];
                *l = SpotLight {
                    position: (pos + (rot * b.at[i]).as_dvec3()).to_array(),
                    forward: q * Vec3::NEG_Z,
                    right: q * Vec3::X,
                    color: color.map(|c| c * BEAM_GAIN),
                    specular,
                    range,
                    tan_h,
                    tan_v,
                };
            }
        }
        r.set_spot_lights(&lights);
    }
}

/// Set when the frame's clear-weather light went to the renderer. While a sky picture loads that
/// happens every frame, not only when the clock moved a game second; the rain light
/// (`weather.rs`, which runs after this in the frame) must then be put back, or the frames
/// flicker between the clear and the rain light.
static CLEAR_LIGHT_SET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the clear light was set since the last call (weather.rs).
pub fn take_clear_light_set() -> bool {
    CLEAR_LIGHT_SET.swap(false, std::sync::atomic::Ordering::Relaxed)
}
