//! Scripted stills for `ots play`: a truck from one game standing in the
//! other game's world. `docs/teaser.md` has the commands and the pictures.
//!
//! ```text
//! ots play --game <world game> --map NAME --cook DIR
//!          --truck-from <truck game> --truck NAME
//!          --stand x,z,heading | x,y,z,heading      heading in degrees, 0 north (-Z), 90 east
//!          --cam dist,azimuth,height,fov[,aim_up[,aim_ahead]]   around the truck; azimuth 0 is behind it, 180 in front
//!          --cam-abs x,y,z,yaw,pitch_down,fov                   anywhere
//!          --frame WxH --ss N --settle S --steer DEG --still DIR [--still-name NAME]
//! ```
//!
//! Two games in one run: the world (map, models, materials, cook store)
//! comes from `--game`; the truck's definition files, models and textures
//! are read from a second file system opened on `--truck-from`. The two are
//! never merged, so a path both games have (`/vehicle/truck/share/...`,
//! `/material/...`) cannot resolve to the wrong game: each reader holds one
//! file system only. The renderer shares textures by key, so the truck's
//! texture keys are salted when it comes from another game
//! (`truck_model::Materials::foreign`); its mesh and material keys already
//! live under `/play/truck/`.
//!
//! The truck does not run the simulation here. It is set on the ground the
//! collision reports under each wheel (a plane through the contact points)
//! and stays there, so a place whose ground has gaps farther on still works.
//! `--cam` and `--cam-abs` may be given several times: one picture each,
//! taken once everything around that camera is drawn and no upload is
//! pending for `--settle` seconds. The pictures are the renderer's frame as
//! it is: no HUD is drawn on them.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use glam::{DVec3, Quat, Vec3};
use wts_drive::{CollisionView, TruckSpec, TruckState};
use wts_formats::defs::units;
use wts_formats::vfs::Vfs;
use wts_render::Camera;
use wts_stream::WorldPos;

use super::super::{Flight, camera};
use super::truck_model::Extra;
use crate::shot::write_png;
use crate::{floats, take};

#[path = "still_list.rs"]
mod still_list; // still list hook: the `--still-list` file (one picture a line), written by `just shots-batch`

/// x, y (y optional; none takes the lane's), z, heading in degrees.
type Stand = (f64, Option<f64>, f64, f64);

/// One picture of a `--still-list`: where the truck stands and the file it goes to.
struct Listed {
    stand: Stand,
    on_lane: Option<bool>,
    out: PathBuf,
}

/// `x,z,heading`, `x,y,z,heading`, `x,z,lane` or `x,z,lane-` (on the nearest lane, along it or against it).
fn parse_stand(s: &str) -> Result<(Stand, Option<bool>)> {
    let mut s = s.trim().to_string();
    let mut on_lane = None;
    for (word, against) in [(",lane-", true), (",lane", false)] {
        if s.ends_with(word) {
            s = format!("{},0", s.trim_end_matches(word));
            on_lane = Some(against);
        }
    }
    let v: Vec<f64> = s.split(',').map(|x| x.trim().parse::<f64>()).collect::<Result<_, _>>().with_context(|| format!("--stand {s}"))?;
    Ok((
        match v[..] {
            [x, z, h] => (x, None, z, h),
            [x, y, z, h] => (x, Some(y), z, h),
            _ => bail!("--stand takes x,z,heading or x,y,z,heading"),
        },
        on_lane,
    ))
}

/// `--cam` (`abs` false: around the truck, or `seat`) or `--cam-abs` (`abs` true).
fn parse_cam(abs: bool, s: &str) -> Result<Cam> {
    if abs {
        let v = floats(s, 6, "--cam-abs")?;
        return Ok(Cam::Fixed([v[0], v[1], v[2], v[3], v[4], v[5]]));
    }
    if s.trim() == "seat" {
        return Ok(Cam::Seat);
    }
    if s.trim() == "chase" {
        return Ok(Cam::Chase);
    }
    let v: Vec<f64> = s.split(',').map(|x| x.trim().parse::<f64>()).collect::<Result<_, _>>().with_context(|| format!("--cam {s}"))?;
    if v.len() < 4 || v.len() > 6 {
        bail!("--cam takes dist,azimuth,height,fov[,aim_up[,aim_ahead]]");
    }
    Ok(Cam::Around([v[0], v[1], v[2], v[3], v.get(4).copied().unwrap_or(1.7), v.get(5).copied().unwrap_or(-2.0)]))
}

enum Cam {
    /// Around the truck: distance, azimuth from behind (degrees), height over the
    /// truck's origin, field of view, and the aim point (up, ahead of the origin).
    Around([f64; 6]),
    /// Position, yaw, pitch down, field of view.
    Fixed([f64; 6]),
    /// `--cam seat`: the driver's own view, from the truck's interior camera.
    Seat,
    /// `--cam chase`: stock's chase camera at rest (render-frame.md G13), from `chase_cam`.
    Chase,
}

/// The chase camera at rest behind a truck at `pos` turned by `rot`: the rule the drive view uses.
fn chase_still(pos: DVec3, rot: Quat) -> super::chase_cam::Place {
    super::chase_cam::still_place(pos, rot)
}

pub(super) struct Teaser {
    truck_game: Option<PathBuf>,
    /// `--truck-preset FILE`: a `vehicle` unit of the truck's game listing every accessory (def/vehicle/truck_desktop/*.sii).
    pub(super) preset: Option<String>,
    /// What the truck loader takes ahead of the truck's own defaults.
    pub(super) truck: Extra,
    /// Chassis, engine and transmission file stems of the preset.
    parts: Vec<(String, String)>,
    /// x, y (y optional; none takes the lane's), z, heading in degrees.
    stand: Option<Stand>,
    /// `--stand x,z,lane` or `x,z,lane-`: on the nearest lane, along it or against it.
    on_lane: Option<bool>,
    cams: Vec<Cam>,
    frame: Option<(u32, u32)>,
    ss: u32,
    settle: f64,
    steer: f32,
    out: PathBuf,
    name: String,
    held: Option<TruckState>,
    told: bool,
    cam: usize,
    quiet_since: Option<f64>,
    cam_since: f64,
    /// `--still-list`: one entry a camera, in the same order (empty without it).
    list: Vec<Listed>,
    /// The truck was just moved to the next listed stand: once the world there is complete it is set on the ground again.
    fresh: bool,
}

impl Teaser {
    pub(super) fn take(args: &mut Vec<String>) -> Result<Teaser> {
        let truck_game = take(args, "--truck-from").map(PathBuf::from);
        let preset = take(args, "--truck-preset");
        let paint = take(args, "--paint").map(|s| floats(&s, 3, "--paint")).transpose()?.map(|v| Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32));
        let truck = Extra { foreign: truck_game.is_some(), first: Vec::new(), paint };
        let (mut stand, mut on_lane) = match take(args, "--stand") {
            Some(s) => parse_stand(&s).map(|(s, l)| (Some(s), l))?,
            None => (None, None),
        };
        let mut cams = Vec::new();
        loop {
            // In the order given: each flag is taken where it stands first.
            let around = args.iter().position(|a| a == "--cam");
            let fixed = args.iter().position(|a| a == "--cam-abs");
            match (around, fixed) {
                (Some(a), f) if f.is_none_or(|f| a < f) => cams.push(parse_cam(false, &take(args, "--cam").context("--cam")?)?),
                (_, Some(_)) => cams.push(parse_cam(true, &take(args, "--cam-abs").context("--cam-abs")?)?),
                _ => break,
            }
        }
        // still list hook (still_list.rs): one picture a line, each with its own stand, camera and file.
        let mut list = Vec::new();
        if let Some(file) = take(args, "--still-list") {
            if stand.is_some() || !cams.is_empty() {
                bail!("--still-list takes the place of --stand and --cam");
            }
            for l in still_list::read(std::path::Path::new(&file))? {
                let (s, lane) = parse_stand(&l.stand).with_context(|| format!("{file}: {}", l.out.display()))?;
                cams.push(parse_cam(l.abs, &l.cam).with_context(|| format!("{file}: {}", l.out.display()))?);
                list.push(Listed { stand: s, on_lane: lane, out: l.out });
            }
            if let Some(first) = list.first() {
                (stand, on_lane) = (Some(first.stand), first.on_lane);
            }
            println!("teaser: still list {file}: {} pictures", list.len());
        }
        let frame = take(args, "--frame").map(|s| s.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))).context("--frame WxH")).transpose()?;
        let ss = take(args, "--ss").map(|s| s.parse()).transpose().context("--ss")?.unwrap_or(1);
        let settle = take(args, "--settle").map(|s| s.parse()).transpose().context("--settle")?.unwrap_or(4.0);
        let steer: f32 = take(args, "--steer").map(|s| s.parse()).transpose().context("--steer")?.unwrap_or(0.0);
        let out = PathBuf::from(take(args, "--still").unwrap_or_else(|| "run/teaser".into()));
        let name = take(args, "--still-name").unwrap_or_else(|| "still".into());
        Ok(Teaser { truck_game, preset, truck, parts: Vec::new(), stand, on_lane, cams, frame, ss, settle, steer, out, name, held: None, told: false, cam: 0, quiet_since: None, cam_since: 0.0, list, fresh: false })
    }

    /// The file system the truck is read from: the other game's when `--truck-from` was given.
    pub(super) fn truck_vfs(&mut self, world: &Arc<Vfs>) -> Result<Arc<Vfs>> {
        let vfs = match &self.truck_game {
            Some(dir) => {
                let vfs = Vfs::open(dir).with_context(|| dir.display().to_string())?;
                println!("teaser: the truck is read from {}", dir.display());
                Arc::new(vfs)
            }
            None => world.clone(),
        };
        self.read_preset(&vfs)?;
        Ok(vfs)
    }

    /// The preset's accessories into `truck` and `parts` (`ots parity` reads the preview truck the same way).
    pub(super) fn read_preset(&mut self, vfs: &Vfs) -> Result<()> {
        if let Some(file) = &self.preset {
            // Every accessory of the preset, in its order; the paint unit may carry its own colour.
            for u in units(vfs, file.trim_start_matches('/')) {
                let Some(path) = u.get("data_path").map(|p| p.trim().trim_matches('"').trim_start_matches('/').to_string()) else { continue };
                if path.ends_with("/data.sii") {
                    continue;
                }
                if u.kind == "vehicle_paint_job_accessory" && self.truck.paint.is_none() {
                    self.truck.paint = u.get("base_color").and_then(super::truck_model::triple);
                }
                for slot in ["chassis", "engine", "transmission"] {
                    if let Some(stem) = path.rsplit_once(&format!("/{slot}/")).map(|(_, f)| f.trim_end_matches(".sii")) {
                        self.parts.push((slot.to_string(), stem.to_string()));
                    }
                }
                self.truck.first.push(path);
            }
            if self.truck.first.is_empty() {
                bail!("--truck-preset {file}: no accessory with a data_path");
            }
            println!("teaser: preset {file}: {} accessories, paint {:?}", self.truck.first.len(), self.truck.paint);
        }
        Ok(())
    }

    /// The preset's chassis, engine or transmission file stem.
    pub(super) fn part(&self, slot: &str) -> Option<&str> {
        self.parts.iter().find(|(s, _)| s == slot).map(|(_, stem)| stem.as_str())
    }

    /// Frame width, height and supersampling, when asked for.
    pub(super) fn frame(&self, default: (u32, u32)) -> (u32, u32, u32) {
        let (w, h) = self.frame.unwrap_or(default);
        (w, h, self.ss.max(1))
    }

    /// Where the world is first loaded around.
    pub(super) fn start(&self) -> Option<[f64; 3]> {
        self.stand.map(|(x, y, z, _)| [x, y.unwrap_or(0.0), z])
    }

    // ours: the default stand y is a tool choice of this stills CLI, not a stock rule and not a parity claim (reader-questions NG-12).
    /// Still list hook: every listed stand on its lane (`lane`, `lane-`) or at its lane's height when none
    /// was given. `near` is the nearest drivable lane to a point: its position and direction along it.
    pub(super) fn resolve(&mut self, near: impl Fn([f64; 3]) -> Option<([f64; 3], [f64; 2])>) {
        for (i, l) in self.list.iter_mut().enumerate() {
            let (x, y, z, _) = l.stand;
            let Some((p, along)) = near([x, y.unwrap_or(0.0), z]) else { continue };
            match l.on_lane.take() {
                Some(against) => {
                    let d = if against { [-along[0], -along[1]] } else { along };
                    l.stand = (p[0], Some(p[1]), p[2], d[0].atan2(-d[1]).to_degrees());
                    println!("teaser: list {i}: nearest lane: --stand {:.1},{:.1},{:.1},{:.1}", p[0], p[1], p[2], l.stand.3);
                }
                None if y.is_none() => l.stand.1 = Some(p[1]),
                None => {}
            }
        }
        if let Some(first) = self.list.first() {
            (self.stand, self.on_lane) = (Some(first.stand), None);
        }
    }

    /// The start pose: the stand's own place and heading, at the lane's height unless one was given.
    pub(super) fn start_pose(&mut self, lane: [f64; 3], along: [f64; 2]) -> Option<([f64; 3], [f64; 2])> {
        if let (Some(against), Some(s)) = (self.on_lane, self.stand.as_mut()) {
            let d = if against { [-along[0], -along[1]] } else { along };
            *s = (lane[0], Some(lane[1]), lane[2], d[0].atan2(-d[1]).to_degrees());
            println!("teaser: nearest lane: --stand {:.1},{:.1},{:.1},{:.1}", s.0, lane[1], s.2, s.3);
        }
        self.stand.map(|(x, y, z, h)| ([x, y.unwrap_or(lane[1]), z], [h.to_radians().sin(), -h.to_radians().cos()]))
    }

    /// The truck standing at `--stand`, on the ground under its wheels. None without `--stand`.
    /// `near_y` is the height to look for ground near; `rest` the suspension travel the wheel
    /// models are drawn at.
    pub(super) fn hold(&mut self, view: Option<&CollisionView>, spec: &TruckSpec, rest: &[f32], near_y: f64) -> Option<TruckState> {
        let (x, y, z, heading) = self.stand?;
        if let Some(h) = self.held {
            return Some(h);
        }
        let a = heading.to_radians();
        let (fwd, right) = (DVec3::new(a.sin(), 0.0, -a.cos()), DVec3::new(a.cos(), 0.0, a.sin()));
        let yaw = Quat::from_rotation_y((-a.sin() as f32).atan2(a.cos() as f32));
        let y0 = y.unwrap_or(near_y);
        let mut state = TruckState { position: [x, y0, z], orientation: yaw.to_array(), wheel_count: (spec.axles.len() * 2) as u32, steer_angle: self.steer.to_radians(), ..TruckState::default() };
        for (i, r) in rest.iter().enumerate().take(state.suspension.len()) {
            state.suspension[i] = *r;
        }
        let view = match view {
            Some(v) => v,
            None => return Some(state),
        };
        // The ground under each wheel: (right, back, height above y0).
        let mut hits: Vec<[f64; 3]> = Vec::with_capacity(spec.axles.len() * 2);
        let mut missed = 0;
        for axle in &spec.axles {
            for side in [-1.0f64, 1.0] {
                let (lx, lz) = (side * f64::from(axle.half_track), f64::from(axle.z));
                let p = DVec3::new(x, y0, z) + right * lx - fwd * lz;
                match [2.5f64, 30.0].into_iter().find_map(|up| view.cast([p.x, y0 + up, p.z], [0.0, -1.0, 0.0], up as f32 + 50.0).map(|hit| up - f64::from(hit.distance))) {
                    Some(h) => hits.push([lx, lz, h]),
                    None => missed += 1,
                }
            }
        }
        if hits.is_empty() {
            return Some(state);
        }
        // Least squares plane h = c + a*lx + b*lz through the contacts (flat when they do not span one).
        let n = hits.len() as f64;
        let mean = hits.iter().fold([0.0; 3], |m, h| [m[0] + h[0] / n, m[1] + h[1] / n, m[2] + h[2] / n]);
        let (mut sxx, mut sxz, mut szz, mut sxh, mut szh) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for h in &hits {
            let (dx, dz, dh) = (h[0] - mean[0], h[1] - mean[1], h[2] - mean[2]);
            sxx += dx * dx;
            sxz += dx * dz;
            szz += dz * dz;
            sxh += dx * dh;
            szh += dz * dh;
        }
        let det = sxx * szz - sxz * sxz;
        let (ka, kb) = if hits.len() >= 3 && det.abs() > 1e-6 { ((sxh * szz - szh * sxz) / det, (szh * sxx - sxh * sxz) / det) } else { (0.0, 0.0) };
        let c = mean[2] - ka * mean[0] - kb * mean[1];
        let normal = Vec3::new(-ka as f32, 1.0, -kb as f32).normalize();
        state.position[1] = y0 + c;
        state.orientation = (yaw * Quat::from_rotation_arc(Vec3::Y, normal)).normalize().to_array();
        if !self.told {
            self.told = true;
            let worst = hits.iter().map(|h| (h[2] - (c + ka * h[0] + kb * h[1])).abs()).fold(0.0, f64::max);
            println!(
                "teaser: truck standing at {x:.1}, {:.2}, {z:.1}, heading {heading:.1}; ground under {} of {} wheels, slope {:.1} deg, farthest wheel {:.3} m off the plane{}",
                state.position[1],
                hits.len(),
                hits.len() + missed,
                f64::from(normal.y).acos().to_degrees(),
                worst,
                if missed > 0 { " (NO GROUND under some wheels)" } else { "" }
            );
        }
        self.held = Some(state);
        Some(state)
    }

    /// True while the picture being taken is from the driver's seat (`--cam seat`).
    pub(super) fn seat(&self) -> bool {
        matches!(self.cams.get(self.cam), Some(Cam::Seat))
    }

    /// The camera of the picture being taken, for a truck at `pos` turned by `rot`.
    pub(super) fn camera(&self, pos: DVec3, rot: Quat) -> Option<Camera> {
        match self.cams.get(self.cam)? {
            Cam::Seat => None,
            Cam::Fixed(v) => Some(camera([v[0], v[1], v[2]], v[3], v[4], v[5] as f32)),
            Cam::Chase => {
                let (at, yaw, down, fov) = chase_still(pos, rot);
                Some(camera(at, yaw, down, fov))
            }
            Cam::Around([dist, azimuth, height, fov, aim_up, aim_ahead]) => {
                let fwd = (rot * Vec3::NEG_Z).as_dvec3();
                let flat = DVec3::new(fwd.x, 0.0, fwd.z).try_normalize().unwrap_or(DVec3::NEG_Z);
                let a = (flat.x.atan2(-flat.z).to_degrees() + azimuth).to_radians();
                let eye = pos + DVec3::new(-a.sin(), 0.0, a.cos()) * *dist + DVec3::Y * *height;
                let d = (pos + flat * *aim_ahead + DVec3::Y * *aim_up - eye).try_normalize().unwrap_or(DVec3::NEG_Z);
                Some(camera(eye.to_array(), d.x.atan2(-d.z).to_degrees(), (-d.y).clamp(-1.0, 1.0).asin().to_degrees(), *fov as f32))
            }
        }
    }

    /// After a frame was drawn from `cam`: saves the picture once the world around it has
    /// been complete and quiet for the settle time. True when the last picture is saved.
    pub(super) fn after_frame(&mut self, f: &mut Flight, cam: WorldPos, time_s: f64) -> Result<bool> {
        if self.cams.is_empty() {
            return Ok(false);
        }
        let standing = self.stand.is_none() || self.held.is_some();
        let complete = standing && f.not_drawn(cam) == 0 && f.renderer.pending_upload_bytes() == 0;
        let late = time_s - self.cam_since > 90.0;
        if !complete && !late {
            self.quiet_since = None;
            return Ok(false);
        }
        let since = *self.quiet_since.get_or_insert(time_s);
        if time_s - since < self.settle && !late {
            return Ok(false);
        }
        if late {
            println!("teaser: picture {} taken after 90 s though the world around the camera was not complete", self.cam);
        } else if std::mem::take(&mut self.fresh) {
            // still list hook: the truck was moved before the ground there was in; set it on the ground now and wait again.
            (self.held, self.told, self.quiet_since) = (None, false, None);
            return Ok(false);
        }
        let (w, h, _) = self.frame((crate::fly::frame_w(), crate::fly::frame_h()));
        let path = match self.list.get(self.cam) {
            Some(l) => l.out.clone(), // still list hook: each picture to its own file
            None => self.out.join(if self.cams.len() == 1 { format!("{}.png", self.name) } else { format!("{}-{:02}.png", self.name, self.cam) }),
        };
        write_png(&path, w, h, &f.renderer.read_rgba()?)?;
        println!("teaser: saved {} ({w}x{h}, supersample {}) at {time_s:.2} s, {:.2} s after the last", path.display(), self.ss.max(1), time_s - self.cam_since);
        let ((level, exposure), (target, spec_e)) = (f.renderer.metered(), f.renderer.metered_spec());
        println!("teaser: meter level {level:.3}, exposure {exposure:.4}; stock metering target {target:.4}, exposure {:.4}", spec_e.unwrap_or(0.0));
        if let Some(s) = f.renderer.cube_stats() {
            let faces = ["+X", "-X", "+Y", "-Y", "+Z", "-Z"];
            for (n, [all, top, bottom]) in faces.iter().zip(s) {
                println!("teaser: cube {n} mean luminance {all:.3} (top half {top:.3}, bottom half {bottom:.3})");
            }
        }
        self.cam += 1;
        self.quiet_since = None;
        self.cam_since = time_s;
        if let Some(next) = self.list.get(self.cam).filter(|l| Some(l.stand) != self.stand) {
            // still list hook: the next picture's truck stands elsewhere; the camera (and the streaming with it) follows.
            (self.stand, self.held, self.told, self.fresh) = (Some(next.stand), None, false, true);
        }
        Ok(self.cam >= self.cams.len())
    }
}

/// Printed by `ots play --help` after the driving flags.
pub(super) const HELP: &str = "\
scripted stills with a truck from the other game (docs/teaser.md):
  --truck-from DIR --truck NAME [--truck-preset def/vehicle/truck_desktop/NAME.sii] [--paint r,g,b]
  --stand x,z,heading | x,y,z,heading | x,z,lane   --cam dist,azimuth,height,fov[,aim_up[,aim_ahead]] | --cam seat | --cam chase
  --still-list FILE   one picture a line: stand=<as --stand> cam=<as --cam> | cam-abs=<as --cam-abs> out=<png path> (just shots-batch writes it)
  --cam-abs x,y,z,yaw,pitch_down,fov   --frame WxH --ss N --settle S --steer DEG --still DIR --still-name NAME
";

#[cfg(test)]
mod tests {
    use super::*;

    /// G13: the chase still sits where stock's rest chase camera does: 7.06 m back, 4.28 m up, 18 degrees down, 62 degrees wide.
    #[test]
    fn chase_still_is_the_rest_pose() {
        let (pos, rot) = (DVec3::new(100.0, 10.0, -50.0), Quat::from_rotation_y(0.7));
        let (at, yaw, down, fov) = chase_still(pos, rot);
        let fwd = (rot * Vec3::NEG_Z).as_dvec3();
        let rel = DVec3::from_array(at) - pos;
        assert!((rel.dot(-fwd) - 7.06).abs() < 0.01, "back {}", rel.dot(-fwd));
        assert!((rel.y - 4.28).abs() < 0.01, "up {}", rel.y);
        assert!((down - 18.0).abs() < 1e-3);
        assert!((yaw - super::super::chase_cam::heading_of(rot)).abs() < 1e-3);
        assert!((fov - crate::cameras::vertical_fov(62.0)).abs() < 1e-3);
        assert!(matches!(parse_cam(false, "chase"), Ok(Cam::Chase)));
    }
}
