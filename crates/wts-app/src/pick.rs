//! `ots pick`: what is drawn at a pixel of a parity picture.
//!
//! ```text
//! ots pick --spots bench/parity-spots.json --out DIR --id SPOT --px X,Y[;X,Y...] [--hits N] [--cameras slice-cameras.json]
//! ```
//!
//! Builds the same scene as `ots parity` for the spot (pose from `DIR/<id>.game.json`), sends
//! a ray through each pixel (picture pixels, 0,0 top left) and prints the surfaces it crosses,
//! nearest first: distance, world position, the material file, its effect, textures, diffuse
//! and the stored vertex colour there. No GPU. A cut-out's transparent texels count as hits,
//! so ask for more than one hit (`--hits`, default 3) when the pixel shows through a fence or
//! a tree.

use anyhow::{Context, Result};
use glam::{DVec3, Mat3, Vec3};
use serde_json::Value;
use wts_formats::material::Material as Mat;
use wts_world::Area;

use crate::{Common, World, take};

struct Hit {
    t: f32,
    draw: usize,
    /// Mesh vertex indices of the triangle and the hit's barycentric weights.
    tri: [u32; 3],
    w: [f32; 3],
}

/// Ray against one triangle, both faces (Moeller and Trumbore 1997).
fn tri_hit(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<(f32, [f32; 3])> {
    let (e1, e2) = (b - a, c - a);
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - a;
    let u = s.dot(p) * inv;
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if u < 0.0 || v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t > 0.05).then_some((t, [1.0 - u - v, u, v]))
}

/// Whether the ray passes the box (slab test).
fn box_hit(o: Vec3, d: Vec3, lo: Vec3, hi: Vec3) -> bool {
    let inv = d.recip();
    let (t0, t1) = ((lo - o) * inv, (hi - o) * inv);
    let (near, far) = (t0.min(t1).max_element(), t0.max(t1).min_element());
    far >= near.max(0.0)
}

pub fn pick(c: &Common, mut args: Vec<String>) -> Result<()> {
    let spots_path = take(&mut args, "--spots").unwrap_or_else(|| "bench/parity-spots.json".into());
    let out = std::path::PathBuf::from(take(&mut args, "--out").context("--out DIR (the parity folder with <id>.game.json)")?);
    let id = take(&mut args, "--id").context("--id SPOT")?;
    let px = take(&mut args, "--px").context("--px X,Y[;X,Y...]")?;
    let want: usize = take(&mut args, "--hits").and_then(|n| n.parse().ok()).unwrap_or(3);
    let file: Value = serde_json::from_str(&std::fs::read_to_string(&spots_path).with_context(|| spots_path.clone())?)?;
    let (w, h) = file["size"].as_str().unwrap_or("1920x1080").split_once('x').context("size WxH")?;
    let (w, h): (f64, f64) = (w.parse()?, h.parse()?);
    let spot = file["spots"].as_array().context("spots")?.iter().find(|s| s["id"].as_str() == Some(&id)).with_context(|| format!("no spot {id}"))?;
    let pose_path = out.join(format!("{id}.game.json"));
    let pose: Value = serde_json::from_str(&std::fs::read_to_string(&pose_path).with_context(|| pose_path.display().to_string())?)?;
    // `--cameras slice-cameras.json`: the game's own chase camera of the pose, as `ots parity --cameras` draws it.
    let cam = match take(&mut args, "--cameras") {
        Some(p) => crate::parity::camera_exact(&serde_json::from_str(&std::fs::read_to_string(&p).with_context(|| p.clone())?)?, &id, "cam2")?,
        None => crate::parity::camera(&file, spot, &pose)?,
    };
    // `--marks FILE`: world positions ("x,y,z" per line) to picture pixels, "px py distance" per line; no scene is built.
    if let Some(p) = take(&mut args, "--marks") {
        let (fwd, yaw) = (cam.forward(), cam.yaw.to_radians());
        let right = DVec3::new(yaw.cos(), 0.0, yaw.sin());
        let up = right.cross(fwd);
        let tan = (f64::from(cam.fov_y).to_radians() * 0.5).tan();
        for l in std::fs::read_to_string(&p).with_context(|| p.clone())?.lines() {
            let v = crate::floats(l.trim(), 3, "--marks")?;
            let d = DVec3::new(v[0], v[1], v[2]) - DVec3::from_array(cam.position);
            let z = d.dot(fwd);
            let (x, y) = if z > 0.1 { (d.dot(right) / z / (tan * w / h), d.dot(up) / z / tan) } else { (-9.0, -9.0) };
            println!("{:.1} {:.1} {:.1}", (x + 1.0) * 0.5 * w - 0.5, (1.0 - y) * 0.5 * h - 0.5, d.length());
        }
        return Ok(());
    }
    let world = World::open(c)?;
    let radius = spot["radius"].as_f64().or(file["radius"].as_f64()).unwrap_or(1500.0);
    let (scene, _) = world.scene(&c.map, Area { center: cam.position, radius })?;
    // `--ground FILE`: for each "x,y,z" line, the heights of the ground surfaces (`/umatlib/` generated meshes) over and under that spot: "y_plant top lowest count".
    if let Some(p) = take(&mut args, "--ground") {
        let pts: Vec<Vec<f64>> = std::fs::read_to_string(&p)?.lines().map(|l| crate::floats(l.trim(), 3, "--ground")).collect::<Result<_>>()?;
        let mut ys: Vec<Vec<f64>> = vec![Vec::new(); pts.len()];
        for d in scene.draws.iter().filter(|d| d.mesh >= scene.first_generated_mesh && scene.materials[d.material as usize].starts_with("/umatlib/")) {
            let (mesh, inst) = (&scene.meshes[d.mesh as usize], &scene.instances[d.instance as usize]);
            let basis = Mat3::from_cols_array_2d(&inst.basis);
            let inv = basis.inverse();
            let s = &mesh.submeshes[d.submesh as usize];
            let lod = &s.lods[0];
            let idx = &mesh.indices[lod.first_index as usize..(lod.first_index + lod.index_count) as usize];
            for (k, q) in pts.iter().enumerate() {
                let o = inv * (DVec3::new(q[0], 500.0, q[2]) - DVec3::from_array(inst.position)).as_vec3();
                let dl = inv * Vec3::NEG_Y;
                if !box_hit(o, dl, Vec3::from(mesh.min) - 0.01, Vec3::from(mesh.max) + 0.01) {
                    continue;
                }
                for t in idx.chunks_exact(3) {
                    let v = [t[0], t[1], t[2]].map(|i| Vec3::from(mesh.vertices[(i + s.vertex_base) as usize].pos));
                    if let Some((t, _)) = tri_hit(o, dl, v[0], v[1], v[2]) {
                        ys[k].push(500.0 - f64::from(t));
                    }
                }
            }
        }
        for (q, y) in pts.iter().zip(&ys) {
            let (hi, lo) = y.iter().fold((f64::NEG_INFINITY, f64::INFINITY), |a, &v| (a.0.max(v), a.1.min(v)));
            println!("{:.2} {hi:.2} {lo:.2} {}", q[1], y.len());
        }
        return Ok(());
    }

    let fwd = cam.forward();
    let yaw = cam.yaw.to_radians();
    let right = DVec3::new(yaw.cos(), 0.0, yaw.sin());
    let up = right.cross(fwd);
    let tan = (f64::from(cam.fov_y).to_radians() * 0.5).tan();
    let eye = DVec3::from_array(cam.position);
    for p in px.split(';') {
        let xy = crate::floats(p, 2, "--px")?;
        let (nx, ny) = ((xy[0] + 0.5) / w * 2.0 - 1.0, 1.0 - (xy[1] + 0.5) / h * 2.0);
        let dir = (fwd + right * (nx * tan * w / h) + up * (ny * tan)).normalize();
        let mut hits: Vec<Hit> = Vec::new();
        for (di, d) in scene.draws.iter().enumerate() {
            let (mesh, inst) = (&scene.meshes[d.mesh as usize], &scene.instances[d.instance as usize]);
            let basis = Mat3::from_cols_array_2d(&inst.basis);
            if basis.determinant().abs() < 1e-12 {
                continue;
            }
            let inv = basis.inverse();
            let o = inv * (eye - DVec3::from_array(inst.position)).as_vec3();
            let dl = inv * dir.as_vec3();
            if !box_hit(o, dl, Vec3::from(mesh.min) - 0.01, Vec3::from(mesh.max) + 0.01) {
                continue;
            }
            let s = &mesh.submeshes[d.submesh as usize];
            let lod = &s.lods[0];
            let idx = &mesh.indices[lod.first_index as usize..(lod.first_index + lod.index_count) as usize];
            for t in idx.chunks_exact(3) {
                let tri = [t[0] + s.vertex_base, t[1] + s.vertex_base, t[2] + s.vertex_base];
                let v = tri.map(|i| Vec3::from(mesh.vertices[i as usize].pos));
                if let Some((t, w)) = tri_hit(o, dl, v[0], v[1], v[2]) {
                    hits.push(Hit { t, draw: di, tri, w });
                }
            }
        }
        hits.sort_by(|a, b| a.t.total_cmp(&b.t));
        println!("pixel {},{}: {} surfaces on the ray", xy[0], xy[1], hits.len());
        for hit in hits.iter().take(want) {
            let d = &scene.draws[hit.draw];
            let mesh = &scene.meshes[d.mesh as usize];
            let at = eye + dir * f64::from(hit.t);
            let name = &scene.materials[d.material as usize];
            let kind = if d.mesh >= scene.first_generated_mesh { "generated" } else { "model" };
            println!("  {:.1} m at {:.1} {:.1} {:.1} | {kind} mesh {} submesh {} | {name}", hit.t, at.x, at.y, at.z, d.mesh, d.submesh);
            // Owning road or prefab item (0: not one; terrain strips and other items carry none yet).
            let class = d.mesh.checked_sub(scene.first_generated_mesh).and_then(|g| scene.generated_classes.get(g as usize));
            match scene.instance_items.get(d.instance as usize).copied().unwrap_or(0) {
                0 => println!("    item none (class {class:?})"),
                uid => println!("    item {uid:016x} (class {class:?})"),
            }
            let (path, _) = wts_world::terrain::split_tint(name);
            match Mat::load(&world.vfs, path) {
                Ok(m) => {
                    println!("    effect {} | diffuse {:?} | add_ambient {:?}", m.effect, m.diffuse(), m.attribute("add_ambient"));
                    for (slot, tex) in &m.textures {
                        println!("    {slot}: {tex}");
                    }
                }
                Err(e) => println!("    material does not load: {e:#}"),
            }
            if mesh.extras_subs.is_empty() && mesh.extras.len() == mesh.vertices.len() {
                let mut col = [0.0f32; 4];
                for (k, i) in hit.tri.iter().enumerate() {
                    let b = mesh.extras[*i as usize].color;
                    for ch in 0..4 {
                        col[ch] += hit.w[k] * f32::from(b[ch]) / 255.0;
                    }
                }
                println!("    vertex colour {:.2} {:.2} {:.2} alpha {:.2} (0.5 leaves the texture as it is)", col[0], col[1], col[2], col[3]);
            } else {
                println!("    no vertex colour or second UV set");
            }
        }
    }
    Ok(())
}
