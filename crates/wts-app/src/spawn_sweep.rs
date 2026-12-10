//! The test the game makes before it creates a job's trailer at a load point (`trailer-parking.md`
//! in the RE specs: L5, "Correction 2026-12-07" C1 and "Answers 2" B2, B3): the trailer's box, at the
//! pose it will stand in, is swept from 5 m straight above down to that pose. Only vehicle bodies count:
//! parked trailers and cars at `parked_trailer` / `parked_vehicle` hookups and traffic vehicles (the
//! game's body group 6); buildings and other map models do not. On a hit the job is not taken: the
//! player sees "trailer could not be created" and the offer stays listed.
//!
//! One test at take time, nothing per frame. Parked bodies are the vehicle models (`vehicle/...`, not
//! wheels) of the sector packages loaded at that moment; the game likewise sees only the parked bodies
//! it has made near the player.

use std::collections::HashMap;
use std::sync::Arc;

use wts_cook::Store;
use wts_cook::blob::MeshView;
use wts_stream::SectorId;
use wts_world::sector::SectorPackage;

/// How far above its pose the sweep starts, metres (B2/A2).
const DROP_M: f64 = 5.0;
/// Height of a traffic vehicle's box above its position, metres (traffic keeps no height; a coach is 3.5).
pub(super) const TRAFFIC_HEIGHT_M: f64 = 3.5;

/// A box: centre, its three unit axes, the half sizes along them.
#[derive(Clone, Copy, Debug)]
pub(super) struct Body {
    pub center: [f64; 3],
    pub axes: [[f64; 3]; 3],
    pub half: [f64; 3],
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

impl Body {
    /// An upright box at `position` (on the ground) facing `f` (x, z): `front` m ahead, `back` m behind,
    /// `half_width` to each side, `height` up.
    pub(super) fn upright(position: [f64; 3], f: [f64; 2], front: f64, back: f64, half_width: f64, height: f64) -> Body {
        let l = f[0].hypot(f[1]).max(1e-9);
        let fw = [f[0] / l, 0.0, f[1] / l];
        let right = [-fw[2], 0.0, fw[0]];
        let mid = (front - back) * 0.5;
        Body { center: [position[0] + fw[0] * mid, position[1] + height * 0.5, position[2] + fw[2] * mid], axes: [right, [0.0, 1.0, 0.0], fw], half: [half_width, height * 0.5, (front + back) * 0.5] }
    }

    /// A model's box `min`..`max` (model space, -z forward) placed with its origin at `origin` facing `f`
    /// (x, z), level: the job trailer at its load point.
    pub(super) fn of_model(origin: [f64; 3], f: [f64; 2], min: [f32; 3], max: [f32; 3]) -> Body {
        let l = f[0].hypot(f[1]).max(1e-9);
        // Model +z is the rear: world -f. Model +x is to the right of the forward (x, z) -> (-z, x).
        let (back, right) = ([-f[0] / l, 0.0, -f[1] / l], [-f[1] / l, 0.0, f[0] / l]);
        Body::placed(origin, [right, [0.0, 1.0, 0.0], back], min, max)
    }

    /// A model's box placed by an instance: `cols` the basis columns (they may carry a scale).
    fn placed(origin: [f64; 3], cols: [[f64; 3]; 3], min: [f32; 3], max: [f32; 3]) -> Body {
        let c = [0, 1, 2].map(|i| (f64::from(min[i]) + f64::from(max[i])) * 0.5);
        let h = [0, 1, 2].map(|i| (f64::from(max[i]) - f64::from(min[i])).abs() * 0.5);
        let len = cols.map(|v| dot(v, v).sqrt().max(1e-9));
        let center = [0, 1, 2].map(|r| origin[r] + cols[0][r] * c[0] + cols[1][r] * c[1] + cols[2][r] * c[2]);
        Body { center, axes: [0, 1, 2].map(|i| cols[i].map(|x| x / len[i])), half: [0, 1, 2].map(|i| h[i] * len[i]) }
    }

    /// Half the extent of the box along the unit-or-not axis `l`.
    fn radius(&self, l: [f64; 3]) -> f64 {
        (0..3).map(|i| (self.half[i] * dot(self.axes[i], l)).abs()).sum()
    }
}

/// True when `b`, swept from [`DROP_M`] straight above down to where it stands, meets `other`
/// (separating axes of a box swept along a segment and a box: both boxes' axes, their crossings, and
/// the segment crossed with the other's axes).
pub(super) fn swept_meets(b: &Body, other: &Body) -> bool {
    let up = [0.0, DROP_M, 0.0];
    let mut axes: Vec<[f64; 3]> = Vec::with_capacity(18);
    axes.extend(b.axes);
    axes.extend(other.axes);
    for a in b.axes.iter().chain(std::iter::once(&up)) {
        for o in &other.axes {
            let c = cross(*a, *o);
            if dot(c, c) > 1e-9 {
                axes.push(c);
            }
        }
    }
    let d = [other.center[0] - b.center[0], other.center[1] - b.center[1], other.center[2] - b.center[2]];
    axes.iter().all(|&l| {
        // `b` covers [-r, r] plus the sweep's [0, up.l]; `other` covers [d.l - ro, d.l + ro].
        let (r, ro, at, s) = (b.radius(l), other.radius(l), dot(d, l), dot(up, l));
        at + ro >= s.min(0.0) - r && at - ro <= s.max(0.0) + r
    })
}

/// The first of `bodies` the swept trailer box meets.
pub(super) fn first_hit(b: &Body, bodies: &[Body]) -> Option<usize> {
    bodies.iter().position(|o| swept_meets(b, o))
}

/// How far from the viewer a parked vehicle's actor exists, ground plane, metres: a hookup is in the active
/// item list only while the camera is within `1.1 x 10 x b + 0.125` of its bounds (`world-items-complete.md` V2.3,
/// V2.4: out of range, the hookup's content is removed), and `trailer-parking.md` B2: a parked object whose body
/// is not made is invisible to the sweep. b is the item default 40 (V2.1); the stored byte of the stock hookups and
/// the distance at which the body itself is made are open (RUN WI-7, `reader-questions.md` 12-10 take-job).
pub(super) const PARKED_BODY_RANGE_M: f64 = 1.1 * 10.0 * 40.0 + 0.125;

/// True when a parked vehicle at `p` has its body made for a viewer at `viewer`.
pub(super) fn parked_body_made(viewer: [f64; 3], p: [f64; 3]) -> bool {
    (p[0] - viewer[0]).hypot(p[2] - viewer[2]) <= PARKED_BODY_RANGE_M
}

/// A vehicle's own model (`vehicle/...`), not one of its wheels.
fn is_vehicle_body(pmd: &str) -> bool {
    let p = pmd.trim_start_matches('/');
    p.starts_with("vehicle/") && !p.split('/').any(|part| part.starts_with("wheel"))
}

/// The parked vehicle bodies within `reach` m of `at` (ground plane) in the packages `package` hands
/// over (the sector of `at` and its neighbours): each vehicle model's box where its instance stands.
pub(super) fn parked_bodies(store: &Store, at: [f64; 3], reach: f64, viewer: [f64; 3], package: &dyn Fn(SectorId) -> Option<Arc<SectorPackage>>, out: &mut Vec<Body>) {
    // The sectors the reach touches: one to four.
    let mut ids: Vec<SectorId> = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)].map(|(sx, sz)| wts_drive::collision::sector_of(at[0] + sx * reach, at[2] + sz * reach)).to_vec();
    ids.sort_by_key(|id| (id.x, id.z));
    ids.dedup();
    let mut dec = wts_cook::Decoder::new().ok();
    let mut bounds: HashMap<u32, Option<([f32; 3], [f32; 3])>> = HashMap::new();
    for id in ids {
        {
            let Some(pkg) = package(id) else { continue };
            bounds.clear();
            let mut seen = std::collections::HashSet::new();
            for d in pkg.draws.iter().filter(|d| (d.mesh as usize) < pkg.models.len() && is_vehicle_body(&pkg.models[d.mesh as usize])) {
                if !seen.insert((d.mesh, d.instance)) {
                    continue;
                }
                let Some(inst) = pkg.instances.get(d.instance as usize) else { continue };
                let p = [0, 1, 2].map(|i| pkg.origin[i] + f64::from(inst.local[i]));
                if (p[0] - at[0]).hypot(p[2] - at[2]) > reach {
                    continue;
                }
                if !parked_body_made(viewer, p) {
                    continue;
                }
                let bb = *bounds.entry(d.mesh).or_insert_with(|| dec.as_mut().and_then(|dec| store.mesh(&pkg.models[d.mesh as usize], dec)).and_then(MeshView::new).map(|v| (v.header.min, v.header.max)));
                let Some((min, max)) = bb else { continue };
                out.push(Body::placed(p, inst.basis.map(|c| c.map(f64::from)), min, max));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trailer() -> Body {
        // A 14.6 m trailer facing +x, its origin at 0: model z -6.4 (its front, 6.4 m ahead) to 8.2 (its rear).
        Body::of_model([0.0, 0.0, 0.0], [1.0, 0.0], [-1.3, 0.3, -6.4], [1.3, 4.0, 8.2])
    }

    #[test]
    fn of_model_lies_along_the_facing() {
        let b = trailer();
        // Model -z is forward (+x here): the body's middle is (8.2 - 6.4) / 2 = 0.9 m behind the origin.
        assert!((b.center[0] + 0.9).abs() < 1e-5 && b.center[2].abs() < 1e-5, "{:?}", b.center);
        assert!((b.half[2] - 7.3).abs() < 1e-5 && (b.half[0] - 1.3).abs() < 1e-5);
    }

    #[test]
    fn sweep_meets_a_car_in_the_box_and_above_but_not_beside_it() {
        let b = trailer();
        // A car beside the trailer, 0.5 m clear of its side.
        let beside = Body::upright([-1.0, 0.0, 1.3 + 0.5 + 0.9], [1.0, 0.0], 2.4, 2.4, 0.9, 1.5);
        assert!(!swept_meets(&b, &beside));
        // The same car 0.3 m into the side.
        let into = Body::upright([-1.0, 0.0, 1.3 - 0.3 + 0.9], [1.0, 0.0], 2.4, 2.4, 0.9, 1.5);
        assert!(swept_meets(&b, &into));
        // A body hanging 7 m up over the box: the sweep starts 5 m up, so a box 4 m tall reaches 9 m.
        let above = Body::upright([0.0, 8.5, 0.0], [1.0, 0.0], 1.0, 1.0, 1.0, 1.0);
        assert!(swept_meets(&b, &above));
        let higher = Body::upright([0.0, 9.5, 0.0], [1.0, 0.0], 1.0, 1.0, 1.0, 1.0);
        assert!(!swept_meets(&b, &higher));
        // Turned 45 degrees, 2.3 m off the trailer's rear corner (-8.2, 1.3): its own corners reach 1.4 m.
        let corner = Body::upright([-9.8, 0.0, 2.9], [1.0, 1.0], 1.0, 1.0, 1.0, 2.0);
        assert!(!swept_meets(&b, &corner));
        assert_eq!(first_hit(&b, &[beside, into]), Some(1));
    }

    #[test]
    fn a_parked_body_far_from_the_viewer_is_not_made() {
        // The Bakersfield desktop case: the viewer at the HQ garage, the yard 2.2 km away.
        assert!(!parked_body_made([-104097.5, 0.0, 7746.6], [-105410.1, 5.4, 5962.6]));
        assert!(parked_body_made([-105400.0, 0.0, 5900.0], [-105410.1, 5.4, 5962.6]));
        assert!(parked_body_made([0.0, 0.0, 0.0], [440.0, 0.0, 0.0]) && !parked_body_made([0.0, 0.0, 0.0], [440.2, 0.0, 0.0]));
    }

    #[test]
    fn wheels_are_not_bodies() {
        assert!(is_vehicle_body("vehicle/trailer/scs_flatbed/flatbed/ch_45_sp_lod0.pmd"));
        assert!(is_vehicle_body("/vehicle/ai/pickup_01/body.pmd"));
        assert!(!is_vehicle_body("vehicle/wheel/trailer_01.pmd"));
        assert!(!is_vehicle_body("model/building/shed.pmd"));
    }
}
