//! Spawn and remove zones (spec `traffic.md` 3.1, 3.2, 3.8; part A 1, 2.2, 7).
//!
//! Four zones follow the camera and the player's truck, each forward and
//! backward. A spawn point is accepted by [`Zones::accepts`]; a vehicle is
//! kept while [`Zones::keeps`] holds for its position.
//!
//! All positions are horizontal `[x, z]`.

use crate::params as k;

/// cos 50 deg and cos 40 deg: the forward and backward view cones.
const COS_FORWARD: f32 = 0.6428;
const COS_BACKWARD: f32 = 0.7660;
/// A zone owner that moved more than this in one 0.1 s cycle teleported.
const TELEPORT: f64 = 100.0;
/// The removal test predicts this far ahead, seconds.
const PREDICT: f64 = 30.0;

/// The bound of horizontal points on four axes: x, z, (x+z)/2, (x-z)/2, as [min, max] pairs.
/// `v` turned by the unit quaternion `q` = (w, x, y, z).
fn rotate(q: [f32; 4], v: [f64; 3]) -> [f64; 3] {
    let [w, x, y, z] = q.map(f64::from);
    let t = [2.0 * (y * v[2] - z * v[1]), 2.0 * (z * v[0] - x * v[2]), 2.0 * (x * v[1] - y * v[0])];
    [v[0] + w * t[0] + (y * t[2] - z * t[1]), v[1] + w * t[1] + (z * t[0] - x * t[2]), v[2] + w * t[2] + (x * t[1] - y * t[0])]
}

pub fn bound_of(points: &[[f64; 2]]) -> [f64; 8] {
    let mut b = [f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY];
    for p in points {
        for (a, v) in [p[0], p[1], 0.5 * (p[0] + p[1]), 0.5 * (p[0] - p[1])].into_iter().enumerate() {
            b[2 * a] = b[2 * a].min(v);
            b[2 * a + 1] = b[2 * a + 1].max(v);
        }
    }
    b
}

#[derive(Clone, Copy, Debug)]
pub struct Zone {
    pub position: [f64; 2],
    /// Unit, horizontal; backward zones hold the reversed owner axis.
    pub forward: [f32; 2],
    pub cos_half: f32,
    pub spawn_min: f32,
    pub spawn_max: f32,
    pub remove_min: f32,
    pub remove_max: f32,
    /// Owner's horizontal speed over the last cycle, m/s.
    pub speed: f32,
    pub backward: bool,
}

impl Zone {
    const fn new(backward: bool, cos_half: f32, spawn: [f32; 2], remove: [f32; 2]) -> Zone {
        Zone { position: [0.0; 2], forward: [0.0, 1.0], cos_half, spawn_min: spawn[0], spawn_max: spawn[1], remove_min: remove[0], remove_max: remove[1], speed: 0.0, backward }
    }

    fn to(&self, p: [f64; 2]) -> (f32, f32) {
        let d = [p[0] - self.position[0], p[1] - self.position[1]];
        let len = d[0].hypot(d[1]);
        if len < 1e-6 {
            return (0.0, 1.0);
        }
        (len as f32, ((d[0] * f64::from(self.forward[0]) + d[1] * f64::from(self.forward[1])) / len) as f32)
    }

    fn in_cone(&self, p: [f64; 2]) -> bool {
        self.to(p).1 > self.cos_half
    }

    /// The keep test for one zone. `velocity` is the vehicle's horizontal velocity.
    /// traffic-complete 10.3 (keep test, one zone; ours is horizontal).
    pub fn keeps(&self, p: [f64; 2], velocity: [f32; 2]) -> bool {
        let (d, cos) = self.to(p);
        if d < self.remove_min || (d < self.remove_max && cos > self.cos_half) {
            return true;
        }
        // The owner moves along its own axis; a backward zone's owner moves against it.
        let sign = if self.backward { -1.0 } else { 1.0 };
        let vz = [f64::from(self.forward[0] * self.speed * sign), f64::from(self.forward[1] * self.speed * sign)];
        let w = [f64::from(velocity[0]) - vz[0], f64::from(velocity[1]) - vz[1]];
        let r = [p[0] - self.position[0], p[1] - self.position[1]];
        let ww = w[0] * w[0] + w[1] * w[1];
        let t = if ww > 1e-12 { (-(r[0] * w[0] + r[1] * w[1]) / ww).clamp(0.0, PREDICT) } else { 0.0 };
        let at = [r[0] + t * w[0], r[1] + t * w[1]];
        at[0].hypot(at[1]) <= f64::from(self.remove_max)
    }
}

/// traffic-complete 2.1 (the zone table and zone speed).
/// The four zones: camera forward and backward, truck forward and backward.
#[derive(Clone, Copy, Debug)]
pub struct Zones {
    pub z: [Zone; 4],
    started: bool,
    /// The full orientation (w, x, y, z) of the camera and truck owners for the gather volume (2.2: pitch and roll included),
    /// as stock stores it; `None` = level, from the forward axis alone.
    pub tilt: [Option<[f32; 4]>; 2],
}

pub const F_CAM: usize = 0;
pub const B_CAM: usize = 1;
pub const F_TRUCK: usize = 2;
pub const B_TRUCK: usize = 3;

impl Default for Zones {
    fn default() -> Zones {
        Zones::new()
    }
}

impl Zones {
    pub fn new() -> Zones {
        let fwd_spawn = [k::SPAWN_DISTANCE_MIN, k::SPAWN_DISTANCE_FORWARD];
        let fwd_remove = [k::REMOVE_DISTANCE_MIN, k::REMOVE_DISTANCE_FORWARD];
        let back_remove = [k::REMOVE_DISTANCE_MIN, k::REMOVE_DISTANCE_BACKWARD];
        Zones {
            z: [
                Zone::new(false, COS_FORWARD, fwd_spawn, fwd_remove),
                Zone::new(true, COS_BACKWARD, [0.5 * k::SPAWN_DISTANCE_MIN, 0.5 * k::SPAWN_DISTANCE_BACKWARD], back_remove),
                Zone::new(false, COS_FORWARD, fwd_spawn, fwd_remove),
                Zone::new(true, COS_BACKWARD, [k::SPAWN_DISTANCE_MIN, k::SPAWN_DISTANCE_BACKWARD], back_remove),
            ],
            started: false,
            tilt: [None; 2],
        }
    }

    /// Once per 0.1 s cycle: owners' positions and horizontal forward axes.
    pub fn update(&mut self, camera: ([f64; 2], [f32; 2]), truck: ([f64; 2], [f32; 2]), cycle: f32) {
        for (pair, (pos, fwd)) in [(F_CAM, camera), (F_TRUCK, truck)] {
            let len = fwd[0].hypot(fwd[1]);
            let fwd = if len > 1e-6 { [fwd[0] / len, fwd[1] / len] } else { self.z[pair].forward };
            let moved = (pos[0] - self.z[pair].position[0]).hypot(pos[1] - self.z[pair].position[1]);
            let speed = if !self.started || moved > TELEPORT { 0.0 } else { (moved / f64::from(cycle)) as f32 };
            for (i, back) in [(pair, false), (pair + 1, true)] {
                let z = &mut self.z[i];
                z.position = pos;
                z.forward = if back { [-fwd[0], -fwd[1]] } else { fwd };
                z.speed = speed;
            }
        }
        self.started = true;
    }

    /// The F_cam speed: the player speed for the spawn rate.
    pub fn player_speed(&self) -> f32 {
        self.z[F_CAM].speed
    }

    /// Whether some zone accepts a spawn point at `p` on a lane heading `dir`.
    pub fn accepts(&self, p: [f64; 2], dir: [f32; 2]) -> bool {
        (0..4).any(|i| self.zone_accepts(i, p, dir))
    }

    /// The accept test of one list (traffic-complete 2.2, 27.36 item 1): the front list is tested by the front pair only
    /// (F_cam owns the band and cone; the truck zone adds its cone), the back list by the back pair only.
    pub fn accepts_list(&self, back: bool, p: [f64; 2], dir: [f32; 2]) -> bool {
        self.zone_accepts(if back { B_CAM } else { F_CAM }, p, dir)
    }

    /// Whether an item bound (see [`bound_of`]) meets the gather volume of the front or back pair (2.2): the volume of
    /// either zone of the pair, each the bound of the owner and two corners R to each side and F R ahead (R = remove_max;
    /// F = 1 front, 1.25 back), widened 0.125 m. Horizontal axes only; the corners turn with the owner's full orientation
    /// (`tilt`, pitch and roll included) when it is known, else with its level forward axis.
    pub fn gather_meets(&self, back: bool, item: &[f64; 8]) -> bool {
        self.gather_count(back, item) > 0
    }

    /// How many zones of the pair gather the item (0, 1 or 2; 27.61): the pair's list is the first zone's gather plus the second
    /// zone's, with no merge, so an item in both volumes has two records. (The second zone's skip flag is not modelled.)
    pub fn gather_count(&self, back: bool, item: &[f64; 8]) -> u8 {
        let pair = if back { [B_CAM, B_TRUCK] } else { [F_CAM, F_TRUCK] };
        pair.iter().filter(|&&i| {
            let z = &self.z[i];
            let (r, f) = (f64::from(z.remove_max), if back { 1.25 } else { 1.0 });
            let corner = |s: f64| match self.tilt[i / 2] {
                // 2.2: the local corner (s R, s R / 2, -F R) turned by the owner's full orientation; a back zone's is the front
                // one turned 180 deg about its own vertical axis (q times (0, 0, 1, 0)).
                Some(q) => {
                    let q = if back { [-q[2], -q[3], q[0], q[1]] } else { q };
                    let v = rotate(q, [s * r, 0.5 * s * r, -f * r]);
                    [z.position[0] + v[0], z.position[1] + v[2]]
                }
                None => {
                    let ahead = [f64::from(z.forward[0]), f64::from(z.forward[1])];
                    let side = [-ahead[1], ahead[0]];
                    [z.position[0] + side[0] * r * s + ahead[0] * r * f, z.position[1] + side[1] * r * s + ahead[1] * r * f]
                }
            };
            let mut vol = bound_of(&[z.position, corner(1.0), corner(-1.0)]);
            for (j, v) in vol.iter_mut().enumerate() {
                *v += if j % 2 == 0 { -0.125 } else { 0.125 };
            }
            (0..4).all(|a| item[2 * a] <= vol[2 * a + 1] && vol[2 * a] <= item[2 * a + 1])
        }).count() as u8
    }

    fn zone_accepts(&self, i: usize, p: [f64; 2], dir: [f32; 2]) -> bool {
        let z = &self.z[i];
        let (d, cos) = z.to(p);
        if d < z.spawn_min || d > z.remove_max {
            return false;
        }
        if z.backward && (cos < -0.5 || dir[0] * z.forward[0] + dir[1] * z.forward[1] >= 0.0) {
            return false;
        }
        if d >= z.spawn_max {
            return true;
        }
        // Close: outside this zone's cone and its counterpart's (camera <-> truck).
        let other = &self.z[i ^ 2];
        cos <= z.cos_half && !other.in_cone(p)
    }

    /// The removal keep test: kept while any zone keeps the point.
    pub fn keeps(&self, p: [f64; 2], velocity: [f32; 2]) -> bool {
        self.z.iter().any(|z| z.keeps(p, velocity))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2.2 / 27.52: a level owner's quaternion gives the level volume; a camera pitched 3 deg down (stock cab camera) keeps the
    /// apex on the right diagonal and moves the left corner 22 m nearer, so the left diagonal reaches 11 m past the apex.
    #[test]
    fn a_pitched_owner_widens_the_front_volume_on_one_diagonal_27_52() {
        let mut z = Zones::new();
        z.update(([0.0, 0.0], [0.0, -1.0]), ([0.0, 0.0], [0.0, -1.0]), 0.1);
        // Thin item boxes on the two diagonals 600 m out: (x - z)/2 max and (x + z)/2 min placed `off` m beyond the apex value 0.
        let left = |off: f64| [-610.0, -590.0, -600.0, -580.0, -600.0, -590.0, -10.0, -off];
        let right = |off: f64| [590.0, 610.0, -600.0, -580.0, off, 10.0, 590.0, 600.0];
        for (q, l, r) in [(None, false, false), (Some([1.0, 0.0, 0.0, 0.0]), false, false), (Some([(-1.5f32).to_radians().cos(), (-1.5f32).to_radians().sin(), 0.0, 0.0]), true, false)] {
            z.tilt = [q, q];
            assert_eq!(z.gather_meets(false, &left(8.0)), l, "{q:?}: left diagonal 8 m out");
            assert_eq!(z.gather_meets(false, &right(8.0)), r, "{q:?}: right diagonal 8 m out");
            assert!(!z.gather_meets(false, &left(12.0)), "{q:?}: left diagonal 12 m out");
        }
    }

    fn at_origin_facing_z() -> Zones {
        let mut z = Zones::new();
        z.update(([0.0, 0.0], [0.0, 1.0]), ([0.0, 0.0], [0.0, 1.0]), 0.1);
        z
    }

    #[test]
    fn table_values() {
        // traffic-complete 2.1
        let z = Zones::new();
        assert_eq!((z.z[F_CAM].spawn_min, z.z[F_CAM].spawn_max, z.z[F_CAM].remove_min, z.z[F_CAM].remove_max), (80.0, 600.0, 150.0, 800.0));
        assert_eq!((z.z[B_CAM].spawn_min, z.z[B_CAM].spawn_max, z.z[B_CAM].remove_max), (40.0, 100.0, 250.0));
        assert_eq!((z.z[B_TRUCK].spawn_min, z.z[B_TRUCK].spawn_max, z.z[B_TRUCK].remove_max), (80.0, 200.0, 250.0));
    }

    #[test]
    fn far_ring_spawns_in_any_direction() {
        let z = at_origin_facing_z();
        assert!(z.accepts([0.0, 700.0], [1.0, 0.0]), "ahead in the far ring");
        assert!(z.accepts([0.0, -650.0], [0.0, 1.0]));
        assert!(!z.accepts([0.0, 820.0], [1.0, 0.0]), "past remove_max");
    }

    #[test]
    fn close_spawns_only_outside_the_view_cones() {
        let z = at_origin_facing_z();
        assert!(!z.accepts([0.0, 300.0], [0.0, 1.0]), "straight ahead, in the cone");
        assert!(z.accepts([300.0, 0.0], [0.0, 1.0]), "to the side");
        assert!(!z.accepts([0.0, 50.0], [0.0, 1.0]), "nearer than spawn_min");
        // 60 deg off the axis: outside the 50 deg cone.
        let a = 60f64.to_radians();
        assert!(z.accepts([300.0 * a.sin(), 300.0 * a.cos()], [0.0, 1.0]));
    }

    #[test]
    fn camera_cone_blocks_a_point_the_truck_cannot_see() {
        let mut z = Zones::new();
        // Camera looks along +x, truck along +z.
        z.update(([0.0, 0.0], [1.0, 0.0]), ([0.0, 0.0], [0.0, 1.0]), 0.1);
        assert!(!z.accepts([300.0, 0.0], [0.0, 1.0]));
        assert!(!z.accepts([0.0, 300.0], [0.0, 1.0]));
        assert!(z.accepts([-300.0, -10.0], [0.0, 1.0]));
    }

    #[test]
    fn camera_backward_zone_adds_close_same_direction_lanes_behind() {
        let z = at_origin_facing_z();
        // 60 deg off the rear axis, 60 m away: outside both rear cones, inside cos >= -0.5.
        let p = [60.0 * 60f64.to_radians().sin(), -60.0 * 60f64.to_radians().cos()];
        assert!(z.accepts(p, [0.0, 1.0]), "40-80 m behind, same way");
        assert!(!z.accepts(p, [0.0, -1.0]), "oncoming lane behind");
        assert!(!z.accepts([0.0, -60.0], [0.0, 1.0]), "inside the rear cone");
    }

    #[test]
    fn removal_beyond_800_m_unless_closing() {
        // traffic-complete 10.3
        let z = at_origin_facing_z();
        assert!(z.keeps([0.0, -700.0], [0.0, 0.0]), "within remove_max behind: t* = 0 keeps it");
        assert!(!z.keeps([0.0, 850.0], [0.0, 10.0]), "far and driving away");
        assert!(z.keeps([0.0, 850.0], [0.0, -10.0]), "far but coming within 800 m in 30 s");
        assert!(!z.keeps([0.0, 1200.0], [0.0, -10.0]), "too far to close within 30 s");
    }

    #[test]
    fn zone_speed_and_teleport() {
        // traffic-complete 2.1
        let mut z = at_origin_facing_z();
        z.update(([0.0, 2.0], [0.0, 1.0]), ([0.0, 2.0], [0.0, 1.0]), 0.1);
        assert!((z.player_speed() - 20.0).abs() < 1e-4);
        z.update(([0.0, 500.0], [0.0, 1.0]), ([0.0, 500.0], [0.0, 1.0]), 0.1);
        assert_eq!(z.player_speed(), 0.0);
    }

    #[test]
    fn zone_motion_enters_the_prediction() {
        let mut z = at_origin_facing_z();
        // Owner drives +z at 20 m/s toward a parked car 1000 m ahead: inside 800 m within 30 s.
        z.update(([0.0, 2.0], [0.0, 1.0]), ([0.0, 2.0], [0.0, 1.0]), 0.1);
        assert!(z.keeps([0.0, 1000.0], [0.0, 0.0]));
    }
}
