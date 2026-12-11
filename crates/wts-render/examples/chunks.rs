//! Checks of the chunk API on a generated scene (no game files).
//!
//! 1. Origin test: the same chunk drawn in sector (0, 0) and in sector
//!    (1250, 0), 5,000,000 m east, with the camera moved by the same amount.
//!    Prints the largest pixel difference.
//! 2. Streaming test: 16 chunks added and removed over 200 frames. Prints the
//!    slowest frame (GPU and render thread) and GPU memory before and after.
//!
//! `cargo run --release -p wts-render --example chunks [-- --out DIR]`

use std::sync::Arc;
use std::time::Instant;

use wts_cook::{CookedMesh, CookedTexture, MeshInput, cook_mesh};
use wts_formats::texture::Format;
use wts_render::gpu_types::{MAT_CUTOUT, MAT_VEG};
use wts_render::scene::{Flat, MaterialDesc, assemble};
use wts_render::{ArenaReserve, Camera, Options, RenderConfig, Renderer, SectorId};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 40) as f32) / (1u64 << 24) as f32
    }
}

/// An RGBA8 texture with a full mip chain.
fn texture(size: u32, mut pixel: impl FnMut(u32, u32) -> [u8; 4]) -> Arc<CookedTexture> {
    let mut level: Vec<u8> = (0..size * size).flat_map(|i| pixel(i % size, i / size)).collect();
    let mut mips = Vec::new();
    let mut s = size as usize;
    loop {
        mips.push(level.clone());
        if s == 1 {
            break;
        }
        let h = s / 2;
        let mut next = vec![0u8; h * h * 4];
        for y in 0..h {
            for x in 0..h {
                for c in 0..4 {
                    let at = |dx: usize, dy: usize| u32::from(level[((y * 2 + dy) * s + x * 2 + dx) * 4 + c]);
                    next[(y * h + x) * 4 + c] = ((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8;
                }
            }
        }
        level = next;
        s = h;
    }
    Arc::new(CookedTexture { width: size, height: size, format: Format::Rgba8, srgb: true, repeat: [true, true], mips })
}

fn grid(cells: u32, size: f32) -> CookedMesh {
    let n = cells + 1;
    let mut pos = Vec::new();
    let mut nor = Vec::new();
    let mut uv = Vec::new();
    for z in 0..n {
        for x in 0..n {
            let (fx, fz) = (x as f32 / cells as f32, z as f32 / cells as f32);
            let h = ((fx * 19.0).sin() + (fz * 23.0).cos()) * 0.15;
            pos.push([(fx - 0.5) * size, h, (fz - 0.5) * size]);
            nor.push([0.0, 1.0, 0.0]);
            uv.push([fx * 8.0, fz * 8.0]);
        }
    }
    let mut idx = Vec::new();
    for z in 0..cells {
        for x in 0..cells {
            let a = z * n + x;
            idx.extend_from_slice(&[a, a + n, a + 1, a + 1, a + n, a + n + 1]);
        }
    }
    cook_mesh(&[MeshInput { material: 0, part: 0, positions: &pos, normals: &nor, uvs: &uv, indices: &idx }])
}

fn cube() -> CookedMesh {
    let faces: [([f32; 3], [f32; 3], [f32; 3]); 6] = [
        ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
        ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
    ];
    let (mut pos, mut nor, mut uv, mut idx) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (n, u, v) in faces {
        let base = pos.len() as u32;
        for (a, b) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            pos.push([(n[0] + u[0] * a + v[0] * b) * 0.5, (n[1] + u[1] * a + v[1] * b) * 0.5 + 0.5, (n[2] + u[2] * a + v[2] * b) * 0.5]);
            nor.push(n);
            uv.push([a * 0.5 + 0.5, b * 0.5 + 0.5]);
        }
        idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    cook_mesh(&[MeshInput { material: 0, part: 0, positions: &pos, normals: &nor, uvs: &uv, indices: &idx }])
}

/// Two crossed upright quads, 1 m wide and tall, drawn from both sides.
fn plant() -> CookedMesh {
    let (mut pos, mut nor, mut uv, mut idx) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (dx, dz) in [(1.0f32, 0.0f32), (0.0, 1.0)] {
        for side in [1.0f32, -1.0] {
            let base = pos.len() as u32;
            for (a, b) in [(-0.5f32, 0.0f32), (0.5, 0.0), (0.5, 1.0), (-0.5, 1.0)] {
                pos.push([dx * a, b, dz * a]);
                nor.push([dz * side, 0.0, -dx * side]);
                uv.push([a + 0.5, 1.0 - b]);
            }
            if side > 0.0 {
                idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
            } else {
                idx.extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
            }
        }
    }
    cook_mesh(&[MeshInput { material: 0, part: 0, positions: &pos, normals: &nor, uvs: &uv, indices: &idx }])
}

/// One 70 m tile of ground, boxes and plants centred on `center` (metres from the sector origin).
fn make_chunk(sector: SectorId, center: [f64; 3], seed: u64) -> Flat {
    let mut rng = Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
    let hue = [0.5 + rng.next() * 0.5, 0.5 + rng.next() * 0.5, 0.5 + rng.next() * 0.5];
    let ground = texture(512, |x, y| {
        let c = if ((x / 32) + (y / 32)) % 2 == 0 { 150.0 } else { 95.0 };
        let n = ((x * 7 + y * 13) % 17) as f32;
        [(c * hue[0] + n) as u8, (c * hue[1] + n) as u8, (c * hue[2] + n) as u8, 255]
    });
    let leaves = texture(512, |x, y| {
        let (fx, fy) = (x as f32 / 512.0 - 0.5, y as f32 / 512.0 - 0.5);
        let blob = ((fx * 40.0).sin() * (fy * 36.0).cos() + 1.0) * 0.5;
        let inside = fx * fx * 4.0 + fy * fy * 4.0 < 0.9 && blob > 0.25;
        [(40.0 + blob * 30.0) as u8, (90.0 + blob * 90.0 * hue[1]) as u8, 30, if inside { 255 } else { 0 }]
    });
    let meshes = [Arc::new(grid(96, 70.0)), Arc::new(cube()), Arc::new(plant())];
    let materials = [
        MaterialDesc { flags: 0, tint: [1.0; 3], texture: Some(ground.clone()), hidden: false, ..Default::default() },
        MaterialDesc { flags: 0, tint: [0.8, 0.7, 0.6], texture: Some(ground), hidden: false, ..Default::default() },
        MaterialDesc { flags: MAT_CUTOUT | MAT_VEG, tint: [1.0; 3], texture: Some(leaves), hidden: false, ..Default::default() },
    ];
    let o = sector.origin();
    let world = |x: f32, y: f32, z: f32| [o.x + center[0] + f64::from(x), o.y + center[1] + f64::from(y), o.z + center[2] + f64::from(z)];
    let mut instances = vec![wts_world::Instance { position: world(0.0, 0.0, 0.0), basis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] }];
    let mut draws = vec![wts_world::Draw { mesh: 0, submesh: 0, instance: 0, material: 0 }];
    for i in 0..90 {
        let (x, z) = ((rng.next() - 0.5) * 64.0, (rng.next() - 0.5) * 64.0);
        #[allow(clippy::approx_constant)]
        let (c, s) = ((rng.next() * 6.28).cos(), (rng.next() * 6.28).sin());
        let boxy = i < 40;
        let (w, h) = if boxy { (1.0 + rng.next() * 4.0, 1.0 + rng.next() * 7.0) } else { (2.0 + rng.next() * 3.0, 2.0 + rng.next() * 5.0) };
        draws.push(wts_world::Draw { mesh: if boxy { 1 } else { 2 }, submesh: 0, instance: instances.len() as u32, material: if boxy { 1 } else { 2 } });
        instances.push(wts_world::Instance { position: world(x, 0.1, z), basis: [[c * w, 0.0, -s * w], [0.0, h, 0.0], [s * w, 0.0, c * w]] });
    }
    assemble(&meshes, &instances, &draws, &materials, Some(o))
}

fn save(dir: &str, name: &str, w: u32, h: u32, rgba: &[u8]) {
    std::fs::create_dir_all(dir).expect("output folder");
    let file = std::io::BufWriter::new(std::fs::File::create(format!("{dir}/{name}")).expect("png file"));
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().and_then(|mut wr| wr.write_image_data(rgba)).expect("png write");
}

fn origin_test(out: Option<&str>) {
    let (w, h) = (1280, 720);
    let mut r = Renderer::new(Options { width: w, height: h, supersample: 1, mesh_shaders: None, lod_pixels: 1.0 }).expect("renderer");
    r.set_sun(135.0, 40.0);
    let (mut shots, mut empty) = (Vec::new(), Vec::new());
    for sector in [SectorId::new(0, 0), SectorId::new(1250, 0)] {
        let o = sector.origin();
        let id = r.add_chunk(sector, make_chunk(sector, [2000.0, 0.0, 2000.0], 7)).expect("add chunk");
        r.flush_uploads().expect("flush");
        let cam = Camera { position: [o.x + 2000.25, o.y + 9.5, o.z + 2045.75], yaw: 8.0, pitch: 14.0, fov_y: 55.0, near: 0.1, roll: 0.0 };
        for _ in 0..4 {
            r.render(&cam).expect("render");
        }
        assert!(r.chunk_ready(id));
        let stats = r.frame_stats();
        println!("origin test: sector ({}, {}) origin x = {} m, triangles drawn {} (camera) {} (shadow)", sector.x, sector.z, o.x, stats.camera_triangles(), stats.shadow_triangles());
        shots.push(r.read_rgba().expect("readback"));
        r.remove_chunk(id);
        for _ in 0..4 {
            r.render(&cam).expect("render");
        }
        // The same view with the chunk gone: only sky. It tells sky pixels from scene pixels.
        empty.push(r.read_rgba().expect("readback"));
    }
    // Clouds are fixed in the world, so the sky 5,000 km east is a different sky.
    // The chunk test is the pixels the chunk covers in either picture.
    let (mut max, mut differing, mut covered, mut sky_max) = (0u8, 0usize, 0usize, 0u8);
    for i in 0..(w * h) as usize {
        let px = |s: &Vec<u8>| [s[i * 4], s[i * 4 + 1], s[i * 4 + 2]];
        let (a, b) = (px(&shots[0]), px(&shots[1]));
        let d = (0..3).map(|c| a[c].abs_diff(b[c])).max().unwrap();
        if a != px(&empty[0]) || b != px(&empty[1]) {
            covered += 1;
            max = max.max(d);
            differing += usize::from(d > 0);
        } else {
            sky_max = sky_max.max(d);
        }
    }
    println!("origin test: max pixel difference {max} of 255 over the {covered} pixels the chunk covers ({differing} differ); sky pixels (world-fixed clouds) differ by up to {sky_max}");
    if let Some(dir) = out {
        save(dir, "chunks_origin_0.png", w, h, &shots[0]);
        save(dir, "chunks_origin_5000km.png", w, h, &shots[1]);
    }
}

fn stream_test() {
    let (w, h) = (1920, 1080);
    let config = RenderConfig { reserve: Some(ArenaReserve::default()), ..RenderConfig::default() };
    let mut r = Renderer::with_config(Options { width: w, height: h, supersample: 1, mesh_shaders: None, lod_pixels: 1.0 }, config).expect("renderer");
    r.set_sun(135.0, 40.0);
    let cam = Camera { position: [4000.0, 45.0, 4190.0], yaw: 0.0, pitch: 16.0, fov_y: 55.0, near: 0.1, roll: 0.0 };
    // The chunk data is made before the frames: making it is the streamer's job, not the renderer's.
    let mut ready: Vec<(SectorId, Flat)> = (0..16u32)
        .map(|i| {
            let (gx, gz) = (i % 4, i / 4);
            let sector = SectorId::new((gx / 2) as i32, (gz / 2) as i32);
            let o = sector.origin();
            let center = [4000.0 + (f64::from(gx) - 1.5) * 70.0 - o.x, 0.0, 4000.0 + (f64::from(gz) - 1.5) * 70.0 - o.z];
            (sector, make_chunk(sector, center, u64::from(i) + 1))
        })
        .collect();
    ready.reverse();
    for _ in 0..20 {
        r.render(&cam).expect("render");
    }
    let start = r.gpu_memory();
    let mut ids = Vec::new();
    let (mut gpu_max, mut cpu_max, mut wall_max, mut api_max) = (0f64, 0f64, 0f64, 0f64);
    let (mut gpu_sum, mut peak, mut peak_tris, mut pending_max) = (0f64, start, 0u64, 0u64);
    for frame in 0..200u32 {
        let t = Instant::now();
        if frame < 80 && frame % 5 == 0 {
            let (sector, flat) = ready.pop().unwrap();
            ids.push(r.add_chunk(sector, flat).expect("add chunk"));
        }
        if (100..180).contains(&frame) && frame % 5 == 0 {
            assert!(r.remove_chunk(ids.remove(0)));
        }
        let api = t.elapsed().as_secs_f64() * 1e3;
        let times = r.render(&cam).expect("render");
        let wall = t.elapsed().as_secs_f64() * 1e3;
        gpu_max = gpu_max.max(times.total_ms);
        gpu_sum += times.total_ms;
        cpu_max = cpu_max.max(times.cpu_ms + api);
        api_max = api_max.max(api);
        wall_max = wall_max.max(wall);
        pending_max = pending_max.max(r.pending_upload_bytes());
        let m = r.gpu_memory();
        if m.allocated > peak.allocated {
            peak = m;
        }
        peak_tris = peak_tris.max(r.frame_stats().camera_triangles());
        if frame == 99 {
            println!("stream test: frame 99: {} chunks, {} ready, {} textures, pending {} bytes", r.chunk_count(), ids.iter().filter(|&&id| r.chunk_ready(id)).count(), m.textures, r.pending_upload_bytes());
        }
    }
    let end = r.gpu_memory();
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    println!("stream test: 16 chunks added and removed over 200 frames at {w}x{h}");
    println!("stream test: GPU frame max {gpu_max:.3} ms, mean {:.3} ms", gpu_sum / 200.0);
    println!("stream test: render thread max {cpu_max:.3} ms (add/remove call max {api_max:.3} ms), wall max {wall_max:.3} ms");
    println!("stream test: most triangles in one frame {peak_tris}, largest upload backlog {:.2} MiB", mb(pending_max));
    println!("stream test: GPU memory allocated start {:.1} MiB, peak {:.1} MiB, end {:.1} MiB ({:+.2}%)", mb(start.allocated), mb(peak.allocated), mb(end.allocated), (end.allocated as f64 / start.allocated as f64 - 1.0) * 100.0);
    println!("stream test: driver blocks start {:.1} MiB, end {:.1} MiB ({:+.2}%)", mb(start.reserved), mb(end.reserved), (end.reserved as f64 / start.reserved as f64 - 1.0) * 100.0);
    println!("stream test: arrays used start {:.2} MiB, peak {:.2} MiB, end {:.2} MiB; textures start {}, peak {}, end {}; chunks end {}", mb(start.arena_used), mb(peak.arena_used), mb(end.arena_used), start.textures, peak.textures, end.textures, end.chunks);
}

fn main() {
    wts_trace::init("main");
    let args: Vec<String> = std::env::args().collect();
    let out = args.iter().position(|a| a == "--out").and_then(|i| args.get(i + 1)).map(String::as_str);
    origin_test(out);
    stream_test();
}
