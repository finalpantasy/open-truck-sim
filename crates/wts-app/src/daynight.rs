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
use glam::{DVec3, Quat};
use winit::keyboard::KeyCode;
use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::daylight::{CLOCK_START_HOURS, Climate, Clock, Daylight, SpotLight, lamps_on_elevation};
use wts_render::sky::SkyCache;

use crate::fly::flag;
use crate::take;


pub struct DayNight {
    vfs: Arc<Vfs>,
    climate: Climate,
    lamps_on: f32,
    clock: Option<Clock>,
    rate: f32,
    beams: Option<crate::beams::HeadUnit>,
    /// This frame's AI traffic beam records (kept to reuse the allocation).
    ai_records: Vec<SpotLight>,
    /// Mask texture slots by path (loaded on the first frame with a truck; `NO_TEXTURE` when a mask would not load).
    beam_masks: Vec<(String, u32)>,
    pub headlights: bool,
    shown: Option<f32>,
    /// The light of the last hour worked out, for the AI beams' daylight (ai_beams.rs).
    last_light: Option<Daylight>,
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
            climate.start_chain(hours.unwrap_or(CLOCK_START_HOURS), sky_mt());
        }
        // G12-SKY-COLOR, G12-SKY-W-SRC: a launch-time evening set keeps the rising keyframes and starts the w ramp (spec 9.13 KS4).
        if let Some(h) = hours {
            climate.note_clock_set(h);
        }
        if climate.is_empty() {
            eprintln!("ots: def/climate/default/nice.sii not found or empty: no light is drawn");
        }
        let beams = truck.and_then(|t| crate::beams::HeadUnit::load(vfs, t));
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
            ai_records: Vec::new(),
            beam_masks: Vec::new(),
            headlights,
            shown: None,
            last_light: None,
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
            // The generator belongs to the environment: it moves to the new climate, so the sequence continues (spec RA4-ENTRY).
            let rng = self.climate.sky_rng.take().unwrap_or_else(sky_mt);
            c.start_chain(self.clock.as_ref().map_or(CLOCK_START_HOURS, |c| c.hours), rng);
        }
        println!("climate: {name}");
        self.climate = c;
        self.shown = None;
    }

    /// A teleport: the next climate lookup is immediate.
    pub fn note_teleport(&mut self) {
        self.place.note_teleport();
    }

    /// The clock's hour (always running or stopped at one: stock has no clock-less state, spec RA4-C1).
    pub fn hours(&self) -> Option<f32> {
        self.clock.as_ref().map(|c| c.hours)
    }

    /// The air temperature of the weather sample at `hours` (see `Climate::air_temperature`), for the truck's brakes.
    pub fn air_temperature(&self, hours: f32, bad_entry: Option<usize>) -> Option<f32> {
        self.climate.air_temperature(hours, bad_entry)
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
            let hours = self.clock.as_ref().map_or(CLOCK_START_HOURS, |c| c.hours);
            // With the per-keyframe chain (spec RA4-ENTRY) a weather commit draws every keyframe again from the environment's generator.
            if self.climate.weather_commit(hours) || self.climate.redraw(hours, raw) {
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
                self.last_light = Some(d);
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

    /// The slot of one mask texture, loading it on first use (a few small files, once).
    fn beam_mask(&mut self, r: &mut Renderer, path: &str) -> u32 {
        if let Some((_, s)) = self.beam_masks.iter().find(|(p, _)| p == path) {
            return *s;
        }
        let slot = self
            .vfs
            .texture(path.trim_start_matches('/'), 4096)
            .ok()
            .and_then(|t| r.flare_texture(wts_cook::blob::path_hash(&format!("/play/beam-mask/{path}")), &Arc::new(wts_cook::texture::as_it_is(&t))).ok())
            .unwrap_or(wts_render::gpu_types::NO_TEXTURE);
        if slot == wts_render::gpu_types::NO_TEXTURE {
            eprintln!("ots: head-light mask {path} did not load: that beam stays off");
        }
        self.beam_masks.push((path.to_string(), slot));
        slot
    }

    /// The head-light records of the player truck (spec render-frame.md RA5, `beams.rs`): low, high or parking, each lamp
    /// with its refracted twin, k = 1.0 in the main view. Front and roof beams stay off (open: RUN RA5-ROOF-FLAGS).
    fn beams(&mut self, r: &mut Renderer, truck: Option<(DVec3, Quat)>) {
        use crate::beams;
        let mut lights = [SpotLight::default(); 4];
        let unit = self.beams.take();
        if let (Some(unit), Some((pos, rot))) = (&unit, truck) {
            let word = beams::word(self.headlights, crate::truck_lights::low_beam() <= 0.0, crate::truck_lights::last().high_beam);
            if let Some(rec) = beams::build(unit, word, beams::K_MAIN_VIEW) {
                let (b, _) = beams::choose(unit, word).expect("built");
                let slots = [self.beam_mask(r, beams::mask_path(b, false)), self.beam_mask(r, beams::mask_path(b, true))];
                for (l, rec) in lights.iter_mut().zip(rec) {
                    *l = beams::place(&rec, pos, rot);
                    l.mask = slots[rec.mask as usize];
                }
            }
        }
        self.beams = unit;
        r.set_spot_lights(&lights);
        // AI traffic beams (render-frame.md RA5-AI, ai_beams.rs).
        self.ai_records.clear();
        if let Some((pos, _)) = truck {
            let inputs = self.last_light.zip(self.clock.as_ref()).map(|(d, c)| crate::ai_beams::inputs_at(&d, c.hours));
            crate::ai_beams::frame_records(pos, inputs, &mut self.ai_records);
        }
        if !self.ai_records.is_empty() {
            let slot = self.beam_mask(r, crate::ai_beams::MASK);
            for l in &mut self.ai_records {
                l.mask = slot;
            }
        }
        r.set_ai_spot_lights(&self.ai_records);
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

/// The environment's entry-draw generator (spec RA4-ENTRY): SHA-1 of the wall-clock seconds seeds an MT19937 as stock does;
/// `OTS_SKY_MT_SEED=n` fixes the seed for a test or a shot.
fn sky_mt() -> wts_render::sky_rng::SkyMt {
    match std::env::var("OTS_SKY_MT_SEED").ok().and_then(|v| v.trim().parse::<u32>().ok()) {
        Some(seed) => wts_render::sky_rng::SkyMt::from_seed(seed),
        None => wts_render::sky_rng::SkyMt::from_clock(),
    }
}
