//! The truck against the world's obstacles (ours; the drivetrain spec does
//! not cover crashes).
//!
//! [`Truck::tick_with_obstacles`] runs the ordinary tick and then, when the
//! truck's or the trailer's box touches an obstacle triangle of
//! `wts_world::collide`, takes the approach speed out with impulses (with
//! friction, no bounce) and moves the bodies a capped distance out of the
//! obstacle. The fifth wheel is solved together with the contacts, so a
//! loaded trailer does not shove a stopped truck on into a wall.
//!
//! The bodies: the truck is two boxes from its chassis model's box and its
//! fifth-wheel point (cab and hood in front, the low frame behind), the
//! trailer one box. They start [`CLEARANCE`] above the ground, so kerbs and
//! anything else the wheels can climb never touch them: wheels stay with the
//! ground ray casts of `wheels.rs`.
//!
//! One triangle against one box: a separating-axis test (13 axes) says
//! whether they overlap and how far the box is from leaving along each axis.
//! The contact pushes along the triangle's plane normal, toward the nearer
//! side. A triangle the box would leave much sooner some other way (the top
//! of a block the box met from the side, the next panel of a wall it slides
//! along) is left to its neighbors, which is what keeps a slide along a wall
//! of many triangles from catching on every seam. The contact points are the
//! corners of the triangle cut to the box.
//!
//! Determinism: the step reads only the truck's state and the obstacle view
//! it is given; the view's sectors are in a fixed order and each visits its
//! triangles in stored order. No heap use. With no obstacle touched the state
//! and the replay hash are exactly those of the plain tick; a touched tick
//! adds its corrected state to the hash.
//!
//! Streaming: [`ObstacleWorld`] holds the sectors, built on jobs. The truck
//! never waits for it: a needed sector that is not in yet has no obstacles,
//! and [`ContactReport::ticks_missing`] counts those ticks.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use wts_input::Controls;
use wts_jobs::{Handle, Jobs};
use wts_stream::SectorId;
use wts_cook::Store;
use wts_formats::vfs::Vfs;
use wts_world::SectorBuilder;
use wts_world::collide::SectorCollide;

use super::{Quat, Truck, Vec3};
use crate::collision::{CollisionView, sector_of};
use crate::state::TruckState;
use crate::trailer::{self, Body};

/// The body boxes start this far above the ground, metres.
pub const CLEARANCE: f32 = 0.45;
/// Most contact points one tick solves.
pub const MAX_CONTACTS: usize = 96;
const PASSES: usize = 10;
/// A tick looks at the sectors within this of the truck, metres (truck plus
/// trailer plus a second of travel).
pub const OBSTACLE_REACH: f64 = 60.0;

/// Working values of the contact step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContactTuning {
    /// Friction of body on obstacle.
    pub friction: f32,
    /// Share of the pitch and roll a contact impulse would cause that the
    /// bodies take (a real cab crumples instead of rearing up).
    pub tilt: f32,
    /// Share of the overlap taken out per tick, and the most, metres.
    pub push: f32,
    pub max_push: f32,
    /// Overlap left alone, metres.
    pub slop: f32,
    /// A triangle is used when leaving along its normal is at most this much
    /// further than the nearest way out, metres.
    pub seam: f32,
    /// A face is met when the level part of its push direction is at least
    /// this long (0.7: faces within 45 degrees of upright).
    pub upright: f32,
}

impl Default for ContactTuning {
    fn default() -> Self {
        ContactTuning { friction: 0.35, tilt: 0.25, push: 0.4, max_push: 0.1, slop: 0.01, seam: 0.15, upright: 0.7 }
    }
}

/// What the contact steps did, summed by the caller over a run.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ContactReport {
    /// Ticks in which a body touched an obstacle.
    pub ticks_touching: u64,
    /// Ticks in which a sector the truck needed had no obstacles loaded.
    pub ticks_missing: u64,
    /// Most contact points in one tick, and ticks that had more than fit.
    pub most_contacts: u32,
    pub ticks_overflowed: u64,
    /// Deepest overlap seen, metres.
    pub deepest: f32,
    /// Largest speed taken out of a body in one tick, m/s.
    pub hardest: f32,
    /// Contact points and deepest overlap of the last tick.
    pub last_contacts: u32,
    pub last_depth: f32,
}

/// The Tracy zone of the contact step. As with the tick's zone, the one call
/// site lives here and making an [`ObstacleWorld`], a fixed [`ObstacleView`]
/// or a [`Streamer`] runs it once, so that no tick allocates.
fn contact_zone() -> wts_trace::tracy_client::Span {
    wts_trace::tracy_client::span!("truck_contacts")
}

/// The obstacles a tick may look at: up to four sectors.
#[derive(Clone, Default)]
pub struct ObstacleView {
    sectors: [Option<Arc<SectorCollide>>; 4],
    /// Needed sectors that were not loaded when the view was made.
    pub missing: u32,
}

impl ObstacleView {
    /// A view of fixed sectors (tests and tools).
    pub fn of(sectors: &[Arc<SectorCollide>]) -> ObstacleView {
        drop(contact_zone());
        let mut v = ObstacleView::default();
        for (slot, s) in v.sectors.iter_mut().zip(sectors) {
            *slot = Some(s.clone());
        }
        v
    }

    pub fn sectors(&self) -> impl Iterator<Item = &Arc<SectorCollide>> {
        self.sectors.iter().flatten()
    }
}

/// Loaded sector obstacles plus the builds in flight.
#[derive(Default)]
pub struct ObstacleWorld {
    sectors: BTreeMap<SectorId, Arc<SectorCollide>>,
    pending: Vec<(SectorId, Handle<Option<SectorCollide>>)>,
    known: Option<BTreeSet<SectorId>>,
    failed: BTreeSet<SectorId>,
}

impl ObstacleWorld {
    pub fn new() -> Self {
        drop(contact_zone());
        Self::default()
    }

    /// Names the sectors the map has. Others are never counted as missing.
    pub fn set_known(&mut self, ids: impl IntoIterator<Item = SectorId>) {
        self.known = Some(ids.into_iter().collect());
    }

    /// Starts making a sector's obstacles on a job (`source` reads the cache
    /// or builds). Does nothing when the sector is loaded or under way.
    pub fn submit(&mut self, jobs: &Jobs, id: SectorId, source: impl FnOnce() -> Option<SectorCollide> + Send + 'static) {
        if self.sectors.contains_key(&id) || self.pending.iter().any(|p| p.0 == id) || self.failed.contains(&id) {
            return;
        }
        self.pending.push((id, jobs.spawn(source)));
    }

    /// Swaps in every finished build. Never waits. Returns how many arrived.
    pub fn poll(&mut self) -> usize {
        let (mut arrived, mut i) = (0, 0);
        while i < self.pending.len() {
            if self.pending[i].1.is_done() {
                let (id, handle) = self.pending.swap_remove(i);
                match handle.join() {
                    Some(c) => {
                        self.sectors.insert(id, Arc::new(c));
                    }
                    None => {
                        self.failed.insert(id);
                    }
                }
                arrived += 1;
            } else {
                i += 1;
            }
        }
        arrived
    }

    pub fn insert(&mut self, c: SectorCollide) {
        self.sectors.insert(c.id, Arc::new(c));
    }

    pub fn remove(&mut self, id: SectorId) {
        self.sectors.remove(&id);
    }

    pub fn get(&self, id: SectorId) -> Option<&Arc<SectorCollide>> {
        self.sectors.get(&id)
    }

    pub fn loaded(&self) -> impl Iterator<Item = SectorId> + '_ {
        self.sectors.keys().copied()
    }

    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Sectors a tick at `pos` looks at, in a fixed order.
    pub fn needed(&self, pos: [f64; 3]) -> impl Iterator<Item = SectorId> + '_ {
        self.within(pos, OBSTACLE_REACH)
    }

    /// The map's sectors within `reach` metres of `pos`, in a fixed order.
    pub fn within(&self, pos: [f64; 3], reach: f64) -> impl Iterator<Item = SectorId> + '_ {
        let lo = sector_of(pos[0] - reach, pos[2] - reach);
        let hi = sector_of(pos[0] + reach, pos[2] + reach);
        (lo.x..=hi.x).flat_map(move |x| (lo.z..=hi.z).map(move |z| SectorId::new(x, z))).filter(move |id| self.known.as_ref().is_none_or(|k| k.contains(id)))
    }

    /// Needed sectors that are neither loaded, under way nor failed.
    pub fn wanted(&self, pos: [f64; 3]) -> impl Iterator<Item = SectorId> + '_ {
        self.needed(pos).filter(|id| !self.sectors.contains_key(id) && !self.failed.contains(id) && !self.pending.iter().any(|p| p.0 == *id))
    }

    /// The obstacles for a tick at `pos`: whatever of the needed sectors is
    /// loaded. Never waits.
    pub fn view(&self, pos: [f64; 3]) -> ObstacleView {
        let mut v = ObstacleView::default();
        for (slot, id) in self.needed(pos).enumerate().take(4) {
            match self.sectors.get(&id) {
                Some(s) => v.sectors[slot] = Some(s.clone()),
                None => v.missing += u32::from(!self.failed.contains(&id)),
            }
        }
        v
    }
}

/// A box of a body, in the body's model frame.
#[derive(Debug, Clone, Copy)]
struct Part {
    /// 0: the truck, 1: the trailer.
    body: usize,
    center: Vec3,
    half: Vec3,
}

#[derive(Debug, Clone, Copy)]
struct Contact {
    body: usize,
    /// From the body's centre of mass to the point, physics frame.
    r: Vec3,
    /// Out of the obstacle, toward the body.
    n: Vec3,
    depth: f32,
    held: f32,
    rubbed: f32,
}

const NO_CONTACT: Contact = Contact { body: 0, r: Vec3::ZERO, n: Vec3::ZERO, depth: 0.0, held: 0.0, rubbed: 0.0 };

/// The boxes of a truck: (cab and hood, frame behind the cab), chassis frame.
fn truck_parts(t: &Truck) -> ([Part; 2], usize) {
    let s = &t.spec;
    let front = s.axles.iter().map(|a| a.z).fold(f32::MAX, f32::min);
    let rear = s.axles.iter().map(|a| a.z).fold(f32::MIN, f32::max);
    let (mut z0, mut z1) = (s.body_min[2], s.body_max[2]);
    if !(z0 < front && z1 > rear && z1 - z0 < 15.0) {
        (z0, z1) = (front - 1.3, rear + 1.2);
    }
    let half_w = if s.body_max[0] > 0.5 { s.body_max[0].min(1.3) } else { 1.25 };
    let top = if s.body_max[1] > CLEARANCE + 1.0 { s.body_max[1].min(4.2) } else { 3.0 };
    let whole = Part { body: 0, center: Vec3::new(0.0, 0.5 * (CLEARANCE + top), 0.5 * (z0 + z1)), half: Vec3::new(half_w, 0.5 * (top - CLEARANCE), 0.5 * (z1 - z0)) };
    // Behind the cab the truck is only its frame, up to the fifth wheel's plate.
    let fw = t.fifth_wheel;
    let cab_end = fw.z - 1.0;
    if !(cab_end > z0 + 2.0 && cab_end < z1 - 0.5 && fw.y > CLEARANCE + 0.2 && fw.y < top - 0.5) {
        return ([whole, whole], 1);
    }
    let low_top = fw.y + 0.1;
    let cab = Part { body: 0, center: Vec3::new(0.0, 0.5 * (CLEARANCE + top), 0.5 * (z0 + cab_end)), half: Vec3::new(half_w, 0.5 * (top - CLEARANCE), 0.5 * (cab_end - z0)) };
    let frame = Part { body: 0, center: Vec3::new(0.0, 0.5 * (CLEARANCE + low_top), 0.5 * (cab_end + z1)), half: Vec3::new(half_w, 0.5 * (low_top - CLEARANCE), 0.5 * (z1 - cab_end)) };
    ([cab, frame], 2)
}

fn trailer_part(spec: &crate::data::TrailerSpec) -> Part {
    let (lo, hi) = (Vec3::from(spec.body_min), Vec3::from(spec.body_max));
    let half_w = if hi.x > 0.5 { hi.x.min(1.3) } else { 1.25 };
    let top = if hi.y > CLEARANCE + 1.0 { hi.y.min(4.3) } else { 4.0 };
    let bottom = CLEARANCE + 0.1;
    let (z0, z1) = if hi.z - lo.z > 3.0 && hi.z - lo.z < 30.0 { (lo.z, hi.z) } else { (-1.0, 12.0) };
    Part { body: 1, center: Vec3::new(0.0, 0.5 * (bottom + top), 0.5 * (z0 + z1)), half: Vec3::new(half_w, 0.5 * (top - bottom), 0.5 * (z1 - z0)) }
}

/// A triangle (in the box's frame) against the box of half extents `h`.
/// None when they are apart. Otherwise the unit direction along the
/// triangle's plane normal that moves the box out, how far that is, how far
/// the nearest way out over all axes is, and the direction of that way.
fn box_triangle(h: Vec3, v: &[Vec3; 3]) -> Option<(Vec3, f32, f32, Vec3)> {
    let edges = [v[1] - v[0], v[2] - v[1], v[0] - v[2]];
    let n = edges[0].cross(edges[1]);
    let len = n.length();
    if len < 1e-9 {
        return None;
    }
    let n = n / len;
    // How far the box moves along +a and along -a to be clear of the triangle.
    let leave = |a: Vec3| {
        let r = h.x * a.x.abs() + h.y * a.y.abs() + h.z * a.z.abs();
        let (p0, p1, p2) = (a.dot(v[0]), a.dot(v[1]), a.dot(v[2]));
        (p0.max(p1).max(p2) + r, r - p0.min(p1).min(p2))
    };
    let (up, down) = leave(n);
    if up <= 0.0 || down <= 0.0 {
        return None;
    }
    let (mut nearest, mut way) = if up <= down { (up, n) } else { (down, -n) };
    let out = (way, nearest);
    for a in [Vec3::X, Vec3::Y, Vec3::Z] {
        let (p, m) = leave(a);
        if p <= 0.0 || m <= 0.0 {
            return None;
        }
        if p.min(m) < nearest {
            (nearest, way) = if p <= m { (p, a) } else { (m, -a) };
        }
        for e in edges {
            let c = a.cross(e);
            let l = c.length();
            if l < 1e-6 * e.length().max(1e-6) {
                continue;
            }
            let c = c / l;
            let (p, m) = leave(c);
            if p <= 0.0 || m <= 0.0 {
                return None;
            }
            if p.min(m) < nearest {
                (nearest, way) = if p <= m { (p, c) } else { (m, -c) };
            }
        }
    }
    Some((out.0, out.1, nearest, way))
}

/// The triangle cut to the box: its corners, at most nine.
fn clip(h: Vec3, v: &[Vec3; 3]) -> ([Vec3; 9], usize) {
    let mut poly = [Vec3::ZERO; 9];
    let mut n = 3;
    poly[..3].copy_from_slice(v);
    for axis in 0..3 {
        for side in [1.0f32, -1.0] {
            // Keep what has side * p[axis] <= h[axis].
            let mut out = [Vec3::ZERO; 9];
            let mut m = 0;
            let d = |p: Vec3| side * p.to_array()[axis] - h.to_array()[axis];
            for i in 0..n {
                let (a, b) = (poly[i], poly[(i + 1) % n]);
                let (da, db) = (d(a), d(b));
                if da <= 0.0 && m < 9 {
                    out[m] = a;
                    m += 1;
                }
                if (da < 0.0) != (db < 0.0) && da != db && m < 9 {
                    out[m] = a + (b - a) * (da / (da - db));
                    m += 1;
                }
            }
            poly = out;
            n = m;
            if n == 0 {
                return (poly, 0);
            }
        }
    }
    (poly, n)
}

fn inv_i(b: &Body, v: Vec3) -> Vec3 {
    b.rot * ((b.rot.inverse() * v) * b.inv_inertia)
}

impl Truck {
    /// [`Truck::tick`], then the contact step against `obstacles`. `report`
    /// is added to. With no obstacle touched the result is the plain tick's.
    pub fn tick_with_obstacles(&mut self, input: Controls, view: &CollisionView, obstacles: &ObstacleView, tuning: &ContactTuning, report: &mut ContactReport) -> TruckState {
        // The wheels stand on the obstacles' `coll` floors as well as on the drawn ground (spec
        // item-collision-and-curves 10).
        let state = self.tick(input, &view.with_floors(obstacles.sectors()));
        report.ticks_missing += u64::from(obstacles.missing > 0);
        report.last_contacts = 0;
        report.last_depth = 0.0;
        if !self.contacts(obstacles, tuning, report) {
            return state;
        }
        // The corrected state is what the caller sees and what a replay must repeat.
        let state = self.state(&input);
        self.hash.push(&state);
        if let Some(t) = &self.trailer {
            self.hash.push_trailer(&t.state(&self.frame_origin, self.rot, self.pos + self.rot * self.fifth_wheel));
        }
        state
    }

    /// The truck's and the trailer's boxes: centre (world), rotation and half
    /// extents each. For drawing them (debug views).
    pub fn body_boxes(&self) -> ([([f64; 3], [f32; 4], [f32; 3]); 3], usize) {
        let mut out = [([0.0; 3], [0.0, 0.0, 0.0, 1.0], [0.0; 3]); 3];
        let (parts, n) = truck_parts(self);
        let mut k = 0;
        let mut put = |pos: Vec3, rot: Quat, p: &Part| {
            let c = pos + rot * p.center;
            out[k] = ([0, 1, 2].map(|i| self.frame_origin[i] + f64::from(c.to_array()[i])), rot.to_array(), p.half.to_array());
            k += 1;
        };
        for p in &parts[..n] {
            put(self.pos, self.rot, p);
        }
        if let Some(t) = &self.trailer {
            put(t.pos, t.rot, &trailer_part(&t.spec));
        }
        (out, k)
    }

    /// Finds and solves this tick's contacts. True when a body touched.
    fn contacts(&mut self, obstacles: &ObstacleView, tuning: &ContactTuning, report: &mut ContactReport) -> bool {
        if obstacles.sectors.iter().all(Option::is_none) {
            return false;
        }
        let _zone = contact_zone();
        let (truck_parts, truck_n) = truck_parts(self);
        let mut parts = [truck_parts[0], truck_parts[1], truck_parts[0]];
        let mut part_n = truck_n;
        if let Some(t) = &self.trailer {
            parts[part_n] = trailer_part(&t.spec);
            part_n += 1;
        }
        let tilt = Vec3::new(tuning.tilt, 1.0, tuning.tilt);
        let mut bodies = [
            Body { rot: self.rot, linvel: self.linvel, angvel: self.angvel, com_w: self.pos + self.rot * self.c.com, inv_mass: 1.0 / (self.c.mass + self.c.cabin), inv_mass_up: 0.0, inv_inertia: self.c.inv_inertia * tilt },
            Body { rot: Quat::IDENTITY, linvel: Vec3::ZERO, angvel: Vec3::ZERO, com_w: Vec3::ZERO, inv_mass: 0.0, inv_mass_up: 0.0, inv_inertia: Vec3::ZERO },
        ];
        let mut origins = [self.pos, Vec3::ZERO];
        if let Some(t) = &self.trailer {
            bodies[1] = t.body();
            bodies[1].inv_inertia *= tilt;
            origins[1] = t.pos;
        }

        // ---- find
        let mut contacts = [NO_CONTACT; MAX_CONTACTS];
        let mut count = 0usize;
        let mut overflowed = false;
        let mut deepest = 0.0f32;
        for part in &parts[..part_n] {
            let body = &bodies[part.body];
            let (rot, inv) = (body.rot, body.rot.inverse());
            let center = origins[part.body] + rot * part.center;
            // The box's own box in the physics frame.
            let (ax, ay, az) = (rot * Vec3::X, rot * Vec3::Y, rot * Vec3::Z);
            let reach = Vec3::new(
                ax.x.abs() * part.half.x + ay.x.abs() * part.half.y + az.x.abs() * part.half.z,
                ax.y.abs() * part.half.x + ay.y.abs() * part.half.y + az.y.abs() * part.half.z,
                ax.z.abs() * part.half.x + ay.z.abs() * part.half.y + az.z.abs() * part.half.z,
            );
            for sector in obstacles.sectors.iter().flatten() {
                // From the sector's coordinates to the physics frame.
                let shift = Vec3::new((sector.origin[0] - self.frame_origin[0]) as f32, (sector.origin[1] - self.frame_origin[1]) as f32, (sector.origin[2] - self.frame_origin[2]) as f32);
                let lo = (center - reach - shift).to_array();
                let hi = (center + reach - shift).to_array();
                sector.query(lo.into(), hi.into(), &mut |_, tri| {
                    let v = tri.map(|p| inv * (Vec3::from(p.to_array()) + shift - center));
                    let Some((n, depth, nearest, way)) = box_triangle(part.half, &v) else { return };
                    // A face that is far out along its own normal is a seam between
                    // triangles, unless the nearest way out points the same way: a
                    // thin post turned a little from the box's face. Then that way
                    // is the contact.
                    let (n, depth) = if depth <= nearest + tuning.seam {
                        (n, depth)
                    } else if way.dot(n) >= 0.7 {
                        (way, nearest)
                    } else {
                        return;
                    };
                    // Obstacles push sideways only. A face that would lift the body
                    // or press it down (the top of a low block, a sloped barrier
                    // side, a beam overhead) is met as the upright wall under it or
                    // left to the faces beside it: the wheels and springs carry the
                    // truck, and a crash must not throw it into the air.
                    let n_w = rot * n;
                    let flat = Vec3::new(n_w.x, 0.0, n_w.z);
                    let l = flat.length();
                    if l < tuning.upright {
                        return;
                    }
                    let (poly, m) = clip(part.half, &v);
                    let (n_w, depth) = (flat / l, (depth / l).min(depth + tuning.seam));
                    deepest = deepest.max(depth);
                    for p in &poly[..m] {
                        let c = Contact { body: part.body, r: center + rot * *p - body.com_w, n: n_w, depth, held: 0.0, rubbed: 0.0 };
                        if count < MAX_CONTACTS {
                            contacts[count] = c;
                            count += 1;
                        } else {
                            overflowed = true;
                            // Full: the new point takes the place of the shallowest, when deeper.
                            let (mut least, mut at) = (f32::MAX, 0);
                            for (i, k) in contacts.iter().enumerate() {
                                if k.depth < least {
                                    (least, at) = (k.depth, i);
                                }
                            }
                            if depth > least {
                                contacts[at] = c;
                            }
                        }
                    }
                });
            }
        }
        if count == 0 {
            return false;
        }
        let contacts = &mut contacts[..count];

        // ---- speeds: contacts and the fifth wheel together
        let before = [bodies[0].linvel, bodies[1].linvel];
        let joint = self.trailer.as_ref().map(|t| (self.rot * (self.fifth_wheel - self.c.com), t.rot * (t.kingpin - t.com), t.limits));
        for _ in 0..PASSES {
            for c in contacts.iter_mut() {
                let b = &mut bodies[c.body];
                let at = b.linvel + b.angvel.cross(c.r);
                let k = b.inv_mass + c.n.dot(inv_i(b, c.r.cross(c.n)).cross(c.r));
                let held = (c.held - at.dot(c.n) / k).max(0.0);
                let p = c.n * (held - c.held);
                c.held = held;
                b.linvel += p * b.inv_mass;
                b.angvel += inv_i(b, c.r.cross(p));
                // Friction against the slide, within what the contact holds.
                let at = b.linvel + b.angvel.cross(c.r);
                let slide = at - c.n * at.dot(c.n);
                let s = slide.length();
                let room = tuning.friction * c.held - c.rubbed;
                if s > 1e-4 && room > 0.0 {
                    let t = slide / s;
                    let k = b.inv_mass + t.dot(inv_i(b, c.r.cross(t)).cross(c.r));
                    let j = (s / k).min(room);
                    c.rubbed += j;
                    b.linvel -= t * (j * b.inv_mass);
                    b.angvel -= inv_i(b, c.r.cross(t * j));
                }
            }
            if let Some((ra, rb, limits)) = &joint {
                let [a, b] = &mut bodies;
                trailer::couple(a, b, *ra, *rb, limits);
            }
        }

        // ---- positions: a capped share of the overlap, without turning
        let mut moved = [Vec3::ZERO; 2];
        for _ in 0..4 {
            for c in contacts.iter() {
                let need = c.depth - tuning.slop - c.n.dot(moved[c.body]);
                if need > 0.0 {
                    moved[c.body] += c.n * need;
                }
            }
        }
        for m in &mut moved {
            *m *= tuning.push;
            let l = m.length();
            if l > tuning.max_push {
                *m *= tuning.max_push / l;
            }
        }

        self.linvel = bodies[0].linvel;
        self.angvel = bodies[0].angvel;
        self.pos += moved[0];
        if let Some(t) = self.trailer.as_mut() {
            t.linvel = bodies[1].linvel;
            t.angvel = bodies[1].angvel;
            // The truck's way out is the trailer's too, or the coupling would open.
            t.pos += moved[0] + moved[1];
        }
        // The pushes differ by body: the hard lock closes the pivot again (spec 3.3).
        self.lock_fifth_wheel();
        report.ticks_touching += 1;
        report.ticks_overflowed += u64::from(overflowed);
        report.most_contacts = report.most_contacts.max(count as u32);
        report.deepest = report.deepest.max(deepest);
        report.hardest = report.hardest.max((bodies[0].linvel - before[0]).length()).max((bodies[1].linvel - before[1]).length());
        report.last_contacts = count as u32;
        report.last_depth = deepest;
        true
    }
}

/// Keeps an [`ObstacleWorld`] filled around a moving point from its own
/// thread: reads each sector's obstacles from the cache (or builds them from
/// the sector's package) one at a time, a ring ahead of what a tick looks at,
/// and drops what is far behind. The ticking thread only takes a view.
#[derive(Clone)]
pub struct Streamer {
    shared: Arc<Shared>,
}

struct Shared {
    world: Mutex<ObstacleWorld>,
    at: Mutex<Option<[f64; 3]>>,
    loads: Mutex<Vec<Load>>,
}

/// One sector's obstacles arriving.
#[derive(Debug, Clone, Copy)]
pub struct Load {
    pub id: SectorId,
    pub ms: f32,
    pub bytes: usize,
    pub triangles: usize,
    pub cached: bool,
}

/// Sectors this far around the point are loaded ahead of need, metres.
const AHEAD: f64 = 400.0;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Streamer {
    /// Starts the loading thread. It ends when the last handle is dropped.
    pub fn start(builder: SectorBuilder, vfs: Arc<Vfs>, store: Arc<Store>) -> Streamer {
        let mut world = ObstacleWorld::new();
        world.set_known(builder.sectors());
        let shared = Arc::new(Shared { world: Mutex::new(world), at: Mutex::new(None), loads: Mutex::new(Vec::new()) });
        let weak = Arc::downgrade(&shared);
        let run = move || {
            wts_trace::init("obstacles");
            while let Some(shared) = weak.upgrade() {
                let Some(at) = *lock(&shared.at) else {
                    drop(shared);
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                };
                let next = {
                    let mut w = lock(&shared.world);
                    let far: Vec<SectorId> = w.loaded().filter(|id| !w.within(at, 3.0 * AHEAD).any(|n| n == *id)).collect();
                    for id in far {
                        w.remove(id);
                    }
                    // Nearest first: what a tick needs now, then the ring ahead.
                    w.within(at, OBSTACLE_REACH).chain(w.within(at, AHEAD)).find(|id| !w.sectors.contains_key(id) && !w.failed.contains(id))
                };
                let Some(id) = next else {
                    drop(shared);
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                };
                let made = wts_world::collide::load_cached(&builder, id).or_else(|| match builder.build(id) {
                    Ok(pkg) => Some(wts_world::collide::load_or_build(&builder, &pkg, &vfs, &store)),
                    Err(e) => {
                        eprintln!("obstacles of sector {} {}: {e:#}", id.x, id.z);
                        None
                    }
                });
                let mut w = lock(&shared.world);
                match made {
                    Some(c) => {
                        lock(&shared.loads).push(Load { id, ms: c.stats.ms, bytes: c.bytes(), triangles: c.stored_triangles(), cached: c.stats.cached });
                        w.insert(c);
                    }
                    None => {
                        w.failed.insert(id);
                    }
                }
            }
        };
        std::thread::Builder::new().name("obstacles".into()).spawn(run).expect("starting the obstacle thread");
        Streamer { shared }
    }

    /// The obstacles for a tick at `pos`, whatever is loaded. Never waits and
    /// never allocates; also tells the loading thread where the truck is.
    pub fn view(&self, pos: [f64; 3]) -> ObstacleView {
        *lock(&self.shared.at) = Some(pos);
        lock(&self.shared.world).view(pos)
    }

    /// As [`Streamer::view`], but waits until nothing needed is missing (tools
    /// whose runs must repeat exactly). Does not allocate.
    pub fn view_complete(&self, pos: [f64; 3]) -> ObstacleView {
        loop {
            let v = self.view(pos);
            if v.missing == 0 {
                return v;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Every sector that has arrived so far.
    pub fn loads(&self) -> Vec<Load> {
        lock(&self.shared.loads).clone()
    }

    /// The loaded obstacles of one sector.
    pub fn sector(&self, id: SectorId) -> Option<Arc<SectorCollide>> {
        lock(&self.shared.world).get(id).cloned()
    }
}

/// A truck that collides when the environment asks for it: see [`from_env`].
pub struct EnvTruck {
    truck: Truck,
    obstacles: Option<Streamer>,
    pub report: ContactReport,
}

/// Wraps a truck for tools that tick it in one place. With `OTS_COLLIDE=1`
/// its `tick` is [`Truck::tick_with_obstacles`] against the map named by
/// `WTS_GAME`, `WTS_COOK` (the cooked store's folder), `WTS_CACHE` (the sector
/// cache) and `WTS_MAP` (default `usa`), waiting for obstacles so that runs
/// repeat exactly; when it is dropped it prints what it touched. Without the
/// variable it is the plain truck.
pub fn from_env(truck: Truck) -> EnvTruck {
    static OBSTACLES: OnceLock<Option<Streamer>> = OnceLock::new();
    let obstacles = OBSTACLES.get_or_init(|| {
        if std::env::var("OTS_COLLIDE").is_ok_and(|v| v != "0") {
            let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("OTS_COLLIDE needs {name}"));
            let vfs = Arc::new(Vfs::open(var("WTS_GAME").as_ref()).expect("opening the game for OTS_COLLIDE"));
            let defs = Arc::new(wts_formats::defs::WorldDefs::load(&vfs));
            let index = std::path::PathBuf::from(var("WTS_COOK")).join("index.wtsi");
            // The builder keeps what it needs of the pool; builds run on the obstacle thread.
            let jobs = Box::leak(Box::new(Jobs::new(1)));
            let map = std::env::var("WTS_MAP").unwrap_or_else(|_| "usa".into());
            let builder = SectorBuilder::new(vfs.clone(), defs, &index, jobs, &map, var("WTS_CACHE").as_ref()).expect("opening the sector builder for OTS_COLLIDE");
            Some(Streamer::start(builder, vfs, Arc::new(Store::open(&index).expect("opening the cooked store for OTS_COLLIDE"))))
        } else {
            None
        }
    });
    EnvTruck { truck, obstacles: obstacles.clone(), report: ContactReport::default() }
}

impl EnvTruck {
    pub fn tick(&mut self, input: Controls, view: &CollisionView) -> TruckState {
        match &self.obstacles {
            Some(s) => {
                let obstacles = s.view_complete(self.truck.position());
                self.truck.tick_with_obstacles(input, view, &obstacles, &ContactTuning::default(), &mut self.report)
            }
            None => self.truck.tick(input, view),
        }
    }
}

impl std::ops::Deref for EnvTruck {
    type Target = Truck;
    fn deref(&self) -> &Truck {
        &self.truck
    }
}

impl std::ops::DerefMut for EnvTruck {
    fn deref_mut(&mut self) -> &mut Truck {
        &mut self.truck
    }
}

impl Drop for EnvTruck {
    fn drop(&mut self) {
        if self.obstacles.is_some() {
            let r = &self.report;
            eprintln!(
                "collisions on: {} ticks touched an obstacle (most contact points {}, deepest {:.3} m, hardest {:.2} m/s in a tick), {} ticks had a sector's obstacles missing",
                r.ticks_touching, r.most_contacts, r.deepest, r.hardest, r.ticks_missing
            );
        }
    }
}

// truck-physics-complete N8.2 (partial build, `[code]`): wheel contact point and its world transform. The
// per-wheel paved-surface value is `RUN TP-25` (its inputs are unnamed in the game) and is not built; the turn
// record and the rope have no force on the truck.

/// N8.2: wheel contact point in the truck frame: wheel position, plus the wheel's lateral offset on x, minus the
/// wheel radius on y.
pub fn wheel_contact_point(wheel_pos: [f32; 3], lateral_offset: f32, radius: f32) -> [f32; 3] {
    [wheel_pos[0] + lateral_offset, wheel_pos[1] - radius, wheel_pos[2]]
}

/// N8.2: contact-point world transform: pose position plus the pose rotation (row-major 3x3) applied to the local
/// point. STUB (reader question 2026-12-11 tp-b7 (2)): the 512 m sector wrap origin is open, so x and z come back
/// unwrapped with sector step 0 (via `rest_anchor::wrap_sector`).
pub fn contact_world(pos: [f32; 3], rot: [[f32; 3]; 3], local: [f32; 3]) -> ([f32; 3], [i32; 2]) {
    let w = |i: usize| pos[i] + rot[i][0] * local[0] + rot[i][1] * local[1] + rot[i][2] * local[2];
    let (x, sx) = crate::rest_anchor::wrap_sector(w(0));
    let (z, sz) = crate::rest_anchor::wrap_sector(w(2));
    ([x, w(1), z], [sx, sz])
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: Vec3 = Vec3::new(1.0, 2.0, 3.0);

    #[test]
    fn a_wall_in_front_pushes_straight_back() {
        // A big wall at z = -2.9: the box (front face at z = -3) is 0.1 m into it.
        let wall = [Vec3::new(-50.0, -50.0, -2.9), Vec3::new(50.0, -50.0, -2.9), Vec3::new(0.0, 80.0, -2.9)];
        let (n, depth, nearest, _) = box_triangle(H, &wall).unwrap();
        assert!((n - Vec3::Z).length() < 1e-5 && (depth - 0.1).abs() < 1e-5 && (nearest - 0.1).abs() < 1e-5);
        let (poly, m) = clip(H, &wall);
        assert!(m >= 4);
        for p in &poly[..m] {
            assert!(p.x.abs() <= 1.0001 && p.y.abs() <= 2.0001 && (p.z + 2.9).abs() < 1e-4);
        }
    }

    #[test]
    fn a_triangle_out_of_reach_is_apart() {
        let far = [Vec3::new(-1.0, 0.0, -3.2), Vec3::new(1.0, 0.0, -3.2), Vec3::new(0.0, 1.0, -3.2)];
        assert!(box_triangle(H, &far).is_none());
        // Past a corner on the diagonal: the boxes overlap, the shapes do not.
        let corner = [Vec3::new(1.2, 0.0, -2.2), Vec3::new(1.2, 1.0, -2.2), Vec3::new(2.2, 0.0, -3.2)];
        assert!(box_triangle(H, &corner).is_none());
    }

    #[test]
    fn the_top_of_a_block_met_from_the_side_is_far_along_its_normal() {
        // The top face (y = -1) of a block the box's front is 0.05 m into.
        let top = [Vec3::new(-5.0, -1.0, -2.95), Vec3::new(5.0, -1.0, -2.95), Vec3::new(0.0, -1.0, -9.0)];
        let (_, depth, nearest, _) = box_triangle(H, &top).unwrap();
        assert!((nearest - 0.05).abs() < 1e-4 && depth > 0.9);
    }

    #[test]
    fn a_thin_post_turned_from_the_box_face_has_a_near_way_out_along_the_face() {
        // One face of a 0.2 m post turned 15 degrees, the box's front 0.02 m into it.
        let (s, c) = 15f32.to_radians().sin_cos();
        let mid = Vec3::new(0.0, 0.0, -3.0);
        let half = Vec3::new(c, 0.0, s) * 0.1;
        let face = [mid - half - Vec3::Y * 5.0, mid + half - Vec3::Y * 5.0, mid + half + Vec3::Y * 5.0];
        let (n, depth, nearest, way) = box_triangle(H, &face).unwrap();
        assert!(depth > nearest + 0.15, "depth {depth} nearest {nearest}");
        assert!((way - Vec3::Z).length() < 1e-5 && way.dot(n) > 0.9 && nearest < 0.05);
    }
}

#[cfg(test)]
mod n8_2_tests {
    use super::*;

    // truck-physics-complete N8.2: contact point = wheel position + lateral offset on x - radius on y; the
    // transform rotates it by the pose; the sector wrap is an open reader question (tp-b7 (2)), so no wrap.
    #[test]
    fn n8_2_contact_point_and_world_transform() {
        assert_eq!(wheel_contact_point([1.0, 0.5, -3.0], 0.2, 0.5), [1.2, 0.0, -3.0]);
        // 90 degrees about y: local +x maps to world -z.
        let ry = [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]];
        let (p, s) = contact_world([10.0, 1.0, 600.0], ry, [2.0, 0.5, 0.0]);
        assert_eq!(s, [0, 0]);
        assert!((p[0] - 10.0).abs() < 1e-4 && (p[1] - 1.5).abs() < 1e-6 && (p[2] - 598.0).abs() < 1e-3);
    }
}
