//! The truck as the frame loop moves it (`TruckDraw`, `WheelDraw`) and the stand-in boxes drawn when the
//! game's model cannot be put together. Moved out of play.rs unchanged (split-hot).

use std::sync::Arc;

use glam::{Mat3, Vec3};
use wts_cook::CookedMesh;
use wts_cook::blob::path_hash;
use wts_cook::mesh::{MeshInput, cook_mesh};
use wts_drive::TruckSpec;
use wts_render::{SharedChunk, SharedMaterial, SharedMesh};

use super::{cab_anim, mirrors, wipers};

/// A cube of edge 1 around the origin, one normal per face.
fn box_mesh() -> CookedMesh {
    let (mut pos, mut nrm, mut idx, mut uvs) = (Vec::with_capacity(24), Vec::with_capacity(24), Vec::with_capacity(36), Vec::<[f32; 2]>::with_capacity(24));
    // Each face: normal n and two edges u, v with u x v = n.
    let faces: [[[f32; 3]; 3]; 6] = [
        [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        [[-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]],
        [[0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]],
        [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
        [[0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        [[0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]],
    ];
    for [n, u, v] in faces {
        let (n, u, v) = (Vec3::from(n), Vec3::from(u), Vec3::from(v));
        let base = pos.len() as u32;
        for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            pos.push(((n + u * a + v * b) * 0.5).to_array());
            nrm.push(n.to_array());
            // Each face shows a whole texture (only `--truck-texture` puts one on).
            uvs.push([(a + 1.0) * 0.5, (1.0 - b) * 0.5]);
        }
        idx.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    cook_mesh(&[MeshInput { material: 0, part: 0, positions: &pos, normals: &nrm, uvs: &uvs, indices: &idx }])
}

/// A cylinder along X: radius 1, from x = -0.5 to 0.5.
fn cylinder_mesh(segments: u32) -> CookedMesh {
    let (mut pos, mut nrm, mut idx): (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<u32>) = (Vec::new(), Vec::new(), Vec::new());
    let ring = |i: u32| {
        let a = i as f32 / segments as f32 * std::f32::consts::TAU;
        (a.cos(), a.sin())
    };
    for i in 0..segments {
        let ((c0, s0), (c1, s1)) = (ring(i), ring(i + 1));
        let base = pos.len() as u32;
        for (x, c, s) in [(-0.5, c0, s0), (-0.5, c1, s1), (0.5, c1, s1), (0.5, c0, s0)] {
            pos.push([x, c, s]);
            nrm.push([0.0, c, s]);
        }
        idx.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        for (x, flip) in [(0.5f32, false), (-0.5, true)] {
            let base = pos.len() as u32;
            let n = [x.signum(), 0.0, 0.0];
            pos.extend([[x, 0.0, 0.0], [x, c0, s0], [x, c1, s1]]);
            nrm.extend([n, n, n]);
            idx.extend(if flip { [base, base + 2, base + 1] } else { [base, base + 1, base + 2] });
        }
    }
    let uvs = vec![[0.0f32; 2]; pos.len()];
    cook_mesh(&[MeshInput { material: 0, part: 0, positions: &pos, normals: &nrm, uvs: &uvs, indices: &idx }])
}

const M_PAINT: u32 = 0;
const M_FRAME: u32 = 1;
const M_GLASS: u32 = 2;
const M_TIRE: u32 = 3;
const M_HUB: u32 = 4;

/// One wheel for the per-frame update: its instances (number, basis at rest),
/// its centre at the design load and its suspension compression there.
pub(super) struct WheelDraw {
    pub(super) parts: Vec<(usize, Mat3)>,
    pub(super) center: Vec3,
    pub(super) steered: bool,
    pub(super) rest: f32,
}

/// The truck as the frame loop moves it: the game's model
/// (`truck_model::load`) or the stand-in boxes ([`truck_shape`]).
pub(super) struct TruckDraw {
    pub(super) chunk: Option<SharedChunk>,
    /// Flares hook (crate::flares): the placed models that may carry lamps.
    pub(super) lamps: Vec<crate::flares::LampPart>,
    pub(super) wheels: Vec<WheelDraw>,
    /// Instances drawn only in the chase view, and only from the driver's seat: number, position, basis.
    pub(super) outside: Vec<(usize, Vec3, Mat3)>,
    pub(super) inside: Vec<(usize, Vec3, Mat3)>,
    /// The steering wheel in the cab (drawn from the driver's seat): it turns about its own Z.
    pub(super) steering_wheel: Option<(usize, Vec3, Mat3)>,
    /// Cab instruments hook: the interior's needles, lamps and sticks.
    pub(super) cab: Option<cab_anim::Cab>,
    /// Wipers hook: exterior/interior wipers and windshield raindrops.
    pub(super) wipers: Option<wipers::Wipers>,
    /// The driver's eye in the chassis frame, the interior camera's vertical angle and its pitch down, degrees.
    pub(super) eye: Vec3,
    pub(super) fov: f32,
    pub(super) pitch_down: f32,
    /// Mirrors hook: the mirror glass faces.
    pub(super) mirror_glass: mirrors::Found,
}

fn diag(size: Vec3) -> [[f32; 3]; 3] {
    [[size.x, 0.0, 0.0], [0.0, size.y, 0.0], [0.0, 0.0, size.z]]
}

/// The stand-in when the game's model cannot be put together: boxes and
/// cylinders in the chassis frame (+X right, +Y up, -Z forward, origin on
/// the ground), sized from the truck's data.
pub(super) fn truck_shape(spec: &TruckSpec, rest: &[f32]) -> TruckDraw {
    let material = |name: &str, tint: [f32; 3]| SharedMaterial { key: path_hash(&format!("/play/truck/{name}")), flags: 0, tint, texture: None, hidden: false, shading: Default::default() };
    let materials = vec![material("paint", [0.55, 0.06, 0.05]), material("frame", [0.12, 0.12, 0.13]), material("glass", [0.05, 0.07, 0.09]), material("tire", [0.03, 0.03, 0.03]), material("hub", [0.6, 0.6, 0.62])];
    let meshes = vec![SharedMesh { key: path_hash("/play/truck/box"), data: Arc::new(box_mesh()) }, SharedMesh { key: path_hash("/play/truck/cylinder"), data: Arc::new(cylinder_mesh(24)) }];
    let mut chunk = SharedChunk::new(meshes, materials, 32, 32);

    let front = spec.axles.iter().map(|a| a.z).fold(f32::MAX, f32::min);
    let rear = spec.axles.iter().map(|a| a.z).fold(f32::MIN, f32::max);
    let top = spec.axles.iter().map(|a| a.y + a.radius).fold(0.0, f32::max);
    // The chassis model's box, when it looks like one; else from the axles.
    let (mut z0, mut z1) = (spec.body_min[2], spec.body_max[2]);
    if !(z0 < front && z1 > rear && z1 - z0 < 15.0) {
        (z0, z1) = (front - 1.3, rear + 1.2);
    }
    let cab0 = front + 1.5;
    let cab1 = (front + 3.7).min(rear - 1.0).max(cab0 + 1.5);
    let part = |chunk: &mut SharedChunk, lo: Vec3, hi: Vec3, mat: u32| {
        let (center, size) = ((lo + hi) * 0.5, hi - lo);
        let i = chunk.instance(center.to_array(), diag(size));
        chunk.draw(0, 0, i, mat);
        (i as usize, center, Mat3::from_diagonal(size))
    };
    // Frame rails, bumper, hood, cab, windshield.
    part(&mut chunk, Vec3::new(-0.45, top - 0.45, z0 + 0.3), Vec3::new(0.45, top - 0.1, z1), M_FRAME);
    part(&mut chunk, Vec3::new(-1.2, 0.45, z0), Vec3::new(1.2, 0.95, z0 + 0.3), M_HUB);
    part(&mut chunk, Vec3::new(-0.95, top - 0.1, z0 + 0.3), Vec3::new(0.95, top + 0.65, cab0), M_PAINT);
    let cab = part(&mut chunk, Vec3::new(-1.2, top - 0.1, cab0), Vec3::new(1.2, top + 1.95, cab1), M_PAINT);
    let glass = part(&mut chunk, Vec3::new(-1.1, top + 1.05, cab0 - 0.04), Vec3::new(1.1, top + 1.8, cab0), M_GLASS);

    let mut wheels = Vec::with_capacity(spec.axles.len() * 2);
    for a in &spec.axles {
        for side in [-1.0f32, 1.0] {
            let center = Vec3::new(side * a.half_track, a.y, a.z);
            let tire_size = Vec3::new(a.width, a.radius, a.radius);
            let hub_size = Vec3::new(a.width + 0.06, a.radius * 1.1, a.radius * 0.28);
            let tire = chunk.instance(center.to_array(), diag(tire_size));
            chunk.draw(1, 0, tire, M_TIRE);
            let hub = chunk.instance(center.to_array(), diag(hub_size));
            chunk.draw(0, 0, hub, M_HUB);
            let rest = rest.get(wheels.len()).copied().unwrap_or(0.0);
            wheels.push(WheelDraw { parts: vec![(tire as usize, Mat3::from_diagonal(tire_size)), (hub as usize, Mat3::from_diagonal(hub_size))], center, steered: a.steered, rest });
        }
    }
    TruckDraw { lamps: Vec::new(), chunk: Some(chunk), wheels, outside: vec![cab, glass], inside: Vec::new(), steering_wheel: None, cab: None, wipers: None, eye: Vec3::new(-0.5, top + 1.5, cab0 + 0.9), fov: 62.0, pitch_down: 4.0, mirror_glass: mirrors::Found::default() }
}
