//! The garage intro after Company Branding (`cutscene_garage_intro: "garage_intro"`): the message box of
//! `/ui/cutscene_msg.sii` with the five `intro_garage_*` texts, and the camera of
//! `/def/camera/intro_garage/intro_garage.sii` (3 shots, each with a 1 s black fade in and out).
//!
//! Spec `first-job.md` 9.7 (section 12), "Garage intro":
//! - Actions: the box is filled at 0.5 s and shown at 2.0 s; texts with delays 0, 5, 6, 7, 9 s, each counted from
//!   the text before (so about 2, 7, 13, 20 and 29 s in). Continue shows the next text at once and stops the
//!   automatic advance; Continue on the last text, or the close button, ends the box. Without input the last
//!   text stays up.
//! - Camera: positions and aims are given about the HQ garage item's placement; shots in `animations[]` order,
//!   each on its `camera_index` with that camera's `camera_fov`; the cutscene loops until the box ends.
//! - The end (box closed): `player.flags` bit 5 and the Garage and Driver Managers unlock (the caller).
//!
//! Not stated by the spec, so chosen here and listed as open in the lane report: the key frames are joined by
//! straight lines at `frame_duration` each; `camera_fov` is used as the vertical field of view.

use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::Overlay;

use super::screen::{Fit, Locale, Screen, Templates};
use super::Assets;

pub const CAMERA_FILE: &str = "/def/camera/intro_garage/intro_garage.sii";
/// When the box is shown (the third action).
pub const BOX_AT: f64 = 2.0;
/// The texts and their delays (the fourth action's pairs).
pub const TEXTS: [(&str, f64); 5] = [("intro_garage_1", 0.0), ("intro_garage_2", 5.0), ("intro_garage_3", 6.0), ("intro_garage_4", 7.0), ("intro_garage_5", 9.0)];

const CONTINUE: i32 = 210;
const CLOSE: i32 = 500;
const MESSAGE: i32 = 100;

/// The box's clock: which text shows at a time from the cutscene start.
#[derive(Clone, Debug, PartialEq)]
pub struct Messages {
    pub at: usize,
    auto: bool,
    delays: Vec<f64>,
}

impl Messages {
    pub fn new(delays: &[f64]) -> Messages {
        Messages { at: 0, auto: true, delays: delays.to_vec() }
    }

    /// When text `i` appears without input.
    pub fn appear(&self, i: usize) -> f64 {
        BOX_AT + self.delays.iter().take(i + 1).sum::<f64>()
    }

    pub fn visible(&self, t: f64) -> bool {
        t >= self.appear(0)
    }

    pub fn tick(&mut self, t: f64) {
        while self.auto && self.at + 1 < self.delays.len() && t >= self.appear(self.at + 1) {
            self.at += 1;
        }
    }

    /// Continue: the next text now (and no more automatic advance), or true at the last one (the end).
    pub fn cont(&mut self) -> bool {
        self.auto = false;
        if self.at + 1 < self.delays.len() {
            self.at += 1;
            false
        } else {
            true
        }
    }
}

/// One shot: key frames (garage-local), their time step and the camera's field of view.
#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub positions: Vec<[f32; 3]>,
    pub aims: Vec<[f32; 3]>,
    pub frame: f64,
    pub fov: f32,
    /// Seconds of black fade at the start (type 0) and at the end (type 1).
    pub fade_in: f64,
    pub fade_out: f64,
}

impl Shot {
    pub fn length(&self) -> f64 {
        self.frame * self.positions.len().saturating_sub(1).max(1) as f64
    }
}

/// Where the camera is at a time: garage-local position, aim, field of view and the black fade's alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub position: [f32; 3],
    pub aim: [f32; 3],
    pub fov: f32,
    pub black: f32,
}

fn hex_or_float(s: &str) -> Option<f32> {
    let s = s.trim();
    match s.strip_prefix('&') {
        Some(h) => u32::from_str_radix(h, 16).ok().map(f32::from_bits),
        None => s.parse().ok(),
    }
}

fn triple(s: &str) -> Option<[f32; 3]> {
    let inner = s.trim().strip_prefix('(')?.strip_suffix(')')?;
    let mut it = inner.split(',').map(hex_or_float);
    Some([it.next()??, it.next()??, it.next()??])
}

/// The shots of a `cinematic_camera` file, in `animations[]` order.
pub fn parse_shots(text: &str) -> Vec<Shot> {
    #[derive(Default)]
    struct Anim {
        cam: usize,
        frame: f64,
        positions: Vec<[f32; 3]>,
        aims: Vec<[f32; 3]>,
    }
    let (mut cameras, mut animations) = (Vec::<String>::new(), Vec::<String>::new());
    let mut fovs = std::collections::HashMap::<String, f32>::new();
    let mut anims = std::collections::HashMap::<String, Anim>::new();
    // (animation index, type) -> duration
    let mut fades = std::collections::HashMap::<(usize, u32), f64>::new();
    let (mut kind, mut name) = (String::new(), String::new());
    let (mut t_dur, mut t_type, mut t_anim) = (0.0, 0u32, 0usize);
    for line in text.lines().map(str::trim) {
        if let Some((k, n)) = line.split_once(" : ") {
            (kind, name) = (k.trim().to_string(), n.trim().trim_end_matches('{').trim().to_string());
            continue;
        }
        if line == "}" {
            if kind == "transition_info" {
                fades.insert((t_anim, t_type), t_dur);
            }
            kind.clear();
            continue;
        }
        let Some((k, v)) = line.split_once(':') else { continue };
        let (k, v) = (k.trim(), v.trim());
        let unq = || v.trim_matches('"').to_string();
        match (kind.as_str(), k) {
            ("cinematic_camera", "cameras[]") => cameras.push(unq()),
            ("cinematic_camera", "animations[]") => animations.push(unq()),
            ("orbit_camera", "camera_fov") => {
                fovs.insert(name.clone(), hex_or_float(v).unwrap_or(60.0));
            }
            ("camera_animation_info", key) => {
                let a = anims.entry(name.clone()).or_default();
                match key {
                    "camera_index" => a.cam = v.parse().unwrap_or(0),
                    "frame_duration" => a.frame = f64::from(hex_or_float(v).unwrap_or(1.0)),
                    "positions[]" => a.positions.extend(triple(v)),
                    "aims[]" => a.aims.extend(triple(v)),
                    _ => {}
                }
            }
            ("transition_info", "duration") => t_dur = f64::from(hex_or_float(v).unwrap_or(0.0)),
            ("transition_info", "type") => t_type = v.parse().unwrap_or(0),
            ("transition_info", "animation_index") => t_anim = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    animations
        .iter()
        .enumerate()
        .filter_map(|(i, n)| {
            let a = anims.remove(n)?;
            let fov = cameras.get(a.cam).and_then(|c| fovs.get(c)).copied().unwrap_or(60.0);
            (!a.positions.is_empty() && a.positions.len() == a.aims.len()).then(|| Shot {
                positions: a.positions,
                aims: a.aims,
                frame: a.frame.max(1e-3),
                fov,
                fade_in: fades.get(&(i, 0)).copied().unwrap_or(0.0),
                fade_out: fades.get(&(i, 1)).copied().unwrap_or(0.0),
            })
        })
        .collect()
}

/// The camera at `t` seconds from the cutscene start; the shots loop.
pub fn pose(shots: &[Shot], t: f64) -> Option<Pose> {
    let total: f64 = shots.iter().map(Shot::length).sum();
    if shots.is_empty() || total <= 0.0 {
        return None;
    }
    let mut t = t.rem_euclid(total);
    let shot = shots.iter().find(|s| {
        if t < s.length() {
            true
        } else {
            t -= s.length();
            false
        }
    })?;
    let f = t / shot.frame;
    let i = (f.floor() as usize).min(shot.positions.len() - 1);
    let j = (i + 1).min(shot.positions.len() - 1);
    let w = (f - i as f64).clamp(0.0, 1.0) as f32;
    let lerp = |a: [f32; 3], b: [f32; 3]| [a[0] + (b[0] - a[0]) * w, a[1] + (b[1] - a[1]) * w, a[2] + (b[2] - a[2]) * w];
    let fade_in = if shot.fade_in > 0.0 { 1.0 - (t / shot.fade_in).min(1.0) } else { 0.0 };
    let left = shot.length() - t;
    let fade_out = if shot.fade_out > 0.0 { 1.0 - (left / shot.fade_out).min(1.0) } else { 0.0 };
    Some(Pose { position: lerp(shot.positions[i], shot.positions[j]), aim: lerp(shot.aims[i], shot.aims[j]), fov: shot.fov, black: fade_in.max(fade_out) as f32 })
}

/// The message box.
pub struct GarageIntro {
    pub assets: Assets,
    screen: Screen,
    texts: Vec<String>,
    pub messages: Messages,
    continue_label: String,
}

impl GarageIntro {
    pub fn new(vfs: &Vfs, o: &mut Overlay, r: &mut Renderer) -> anyhow::Result<GarageIntro> {
        let mut assets = Assets::new(vfs)?;
        super::screen::fix_text_templates(vfs, &mut assets);
        let (locale, templates) = (Locale::load(vfs), Templates::load(vfs));
        let screen = Screen::load(vfs, "/ui/cutscene_msg.sii", &mut assets, &locale, &templates, o, r)?;
        let texts = TEXTS.iter().map(|(k, _)| locale.get(k).unwrap_or(k).to_string()).collect();
        let continue_label = locale.get("intro_continue").unwrap_or("Continue ($KEY$)").replace("$KEY$", "Enter");
        let delays: Vec<f64> = TEXTS.iter().map(|(_, d)| *d).collect();
        let mut g = GarageIntro { assets, screen, texts, messages: Messages::new(&delays), continue_label };
        g.sync();
        Ok(g)
    }

    fn sync(&mut self) {
        let text = self.texts.get(self.messages.at).cloned().unwrap_or_default();
        self.screen.set_label(MESSAGE, &text);
        let label = self.continue_label.clone();
        self.screen.set_label(CONTINUE, &label);
    }

    pub fn tick(&mut self, t: f64) {
        let before = self.messages.at;
        self.messages.tick(t);
        if self.messages.at != before {
            self.sync();
        }
    }

    /// Continue (Enter or the button); true at the end.
    pub fn cont(&mut self, t: f64) -> bool {
        if !self.messages.visible(t) {
            return false;
        }
        let end = self.messages.cont();
        self.sync();
        end
    }

    /// A click: true when it ends the box.
    pub fn click(&mut self, window: (u32, u32), p: [f32; 2], t: f64) -> bool {
        if !self.messages.visible(t) {
            return false;
        }
        let fit = Fit::new((window.0 as f32, window.1 as f32));
        match self.screen.hit(fit.design(p)) {
            Some(CONTINUE) => self.cont(t),
            Some(CLOSE) => true,
            _ => false,
        }
    }

    pub fn draw(&self, o: &mut Overlay, window: (u32, u32), t: f64, black: f32) {
        let (w, h) = (window.0 as f32, window.1 as f32);
        if black > 0.0 {
            o.rect(0.0, 0.0, w, h, [0, 0, 0, (black.clamp(0.0, 1.0) * 255.0) as u8]);
        }
        if self.messages.visible(t) {
            self.screen.draw(o, &self.assets, Fit::new((w, h)), None, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// firstjob-complete E35.
    #[test]
    fn texts_appear_at_2_7_13_20_29_seconds() {
        let delays: Vec<f64> = TEXTS.iter().map(|(_, d)| *d).collect();
        let m = Messages::new(&delays);
        let at: Vec<f64> = (0..5).map(|i| m.appear(i)).collect();
        assert_eq!(at, [2.0, 7.0, 13.0, 20.0, 29.0]);
        let mut m2 = m.clone();
        m2.tick(12.9);
        assert_eq!(m2.at, 1);
        m2.tick(1000.0);
        assert_eq!(m2.at, 4, "the last text stays up");
    }

    /// firstjob-complete E35.
    #[test]
    fn continue_stops_the_clock_and_ends_on_the_last_text() {
        let mut m = Messages::new(&[0.0, 5.0, 6.0]);
        assert!(!m.cont());
        assert_eq!(m.at, 1);
        m.tick(100.0);
        assert_eq!(m.at, 1, "no automatic advance after Continue");
        assert!(!m.cont());
        assert!(m.cont());
    }

    const FILE: &str = "SiiNunit\n{\ncinematic_camera : _nameless.c\n{\n cameras[]: \"_nameless.camera0\"\n cameras[]: \"_nameless.camera1\"\n animations[]: \"_nameless.a0\"\n animations[]: \"_nameless.a1\"\n transitions[]: \"_nameless.t0\"\n}\n\
orbit_camera : _nameless.camera0\n{\n camera_fov: &42a5fb2f\n}\norbit_camera : _nameless.camera1\n{\n camera_fov: 50\n}\n\
camera_animation_info : _nameless.a0\n{\n camera_index: 1\n frame_count: 2\n frame_duration: 1\n positions[]: (0, 0, 0)\n positions[]: (2, 0, 0)\n positions[]: (2, 0, 0)\n aims[]: (0, 0, -10)\n aims[]: (0, 0, -10)\n aims[]: (0, 0, -10)\n}\n\
camera_animation_info : _nameless.a1\n{\n camera_index: 0\n frame_count: 1\n frame_duration: &3f000000\n positions[]: (5, 5, 5)\n positions[]: (5, 5, 5)\n aims[]: (0, 0, 0)\n aims[]: (0, 0, 0)\n}\n\
transition_info : _nameless.t0\n{\n duration: &3f800000\n type: 0\n animation_index: 0\n}\n}\n";

    #[test]
    fn shots_follow_the_animation_list_and_loop() {
        let shots = parse_shots(FILE);
        assert_eq!(shots.len(), 2);
        assert_eq!(shots[0].fov, 50.0, "shot 0 runs on camera 1");
        assert!((shots[1].fov - 82.99).abs() < 0.01);
        assert_eq!((shots[0].length(), shots[1].length()), (2.0, 0.5));
        let p = pose(&shots, 0.5).unwrap();
        assert_eq!(p.position, [1.0, 0.0, 0.0]);
        assert_eq!(p.black, 0.5, "half way through the 1 s fade in");
        assert_eq!(pose(&shots, 2.25).unwrap().position, [5.0, 5.0, 5.0]);
        assert_eq!(pose(&shots, 2.5 + 0.5).unwrap().position, [1.0, 0.0, 0.0], "loops");
    }
}
