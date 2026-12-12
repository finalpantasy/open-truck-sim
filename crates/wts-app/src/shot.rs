//! Headless shots and the benchmark.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use wts_render::{Camera, Options, RenderConfig, Renderer, ShadowConfig, ShadowMode};
use wts_world::Area;

use crate::{Common, World, floats, take};

struct ShotArgs {
    camera: Camera,
    opts: Options,
    radius: f64,
    /// Sun azimuth (degrees clockwise from north) and elevation.
    sun: Option<(f32, f32)>,
    out: PathBuf,
    frames: usize,
    /// Bench: metres per frame along the view direction.
    speed: f64,
    shadow: ShadowConfig,
}

fn parse(args: &mut Vec<String>) -> Result<ShotArgs> {
    let at = floats(&take(args, "--at").context("--at x,y,z")?, 3, "--at")?;
    let look = take(args, "--look")
        .map(|l| floats(&l, 2, "--look"))
        .transpose()?
        .unwrap_or_else(|| vec![0.0, 10.0]);
    let size = take(args, "--size").unwrap_or_else(|| "1920x1080".into());
    let (w, h) = size.split_once('x').context("--size WxH")?;
    let mesh_shaders = match take(args, "--mesh").as_deref() {
        Some("on") => Some(true),
        Some("off") => Some(false),
        _ => None,
    };
    Ok(ShotArgs {
        camera: Camera {
            position: [at[0], at[1], at[2]],
            yaw: look[0],
            pitch: look[1],
            fov_y: take(args, "--fov")
                .and_then(|f| f.parse().ok())
                .unwrap_or(55.0),
            near: 0.1,
            roll: 0.0,
        },
        opts: Options {
            width: w.parse()?,
            height: h.parse()?,
            supersample: take(args, "--ss").and_then(|s| s.parse().ok()).unwrap_or(2),
            mesh_shaders,
            lod_pixels: take(args, "--lod-px")
                .and_then(|s| s.parse().ok())
                .unwrap_or(1.0),
        },
        sun: take(args, "--sun")
            .map(|s| floats(&s, 2, "--sun"))
            .transpose()?
            .map(|v| (v[0] as f32, v[1] as f32)),
        radius: take(args, "--radius")
            .and_then(|r| r.parse().ok())
            .unwrap_or(700.0),
        out: take(args, "--out")
            .unwrap_or_else(|| "out/shot.png".into())
            .into(),
        frames: take(args, "--frames")
            .and_then(|f| f.parse().ok())
            .unwrap_or(300),
        speed: take(args, "--speed")
            .and_then(|f| f.parse().ok())
            .unwrap_or(0.5),
        shadow: match take(args, "--shadow-mode") {
            Some(m) => ShadowConfig::for_mode(
                ShadowMode::parse(&m).with_context(|| format!("--shadow-mode {m}"))?,
            ),
            None => ShadowConfig::from_env(),
        },
    })
}

pub fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::io::BufWriter::new(
        std::fs::File::create(path).with_context(|| path.display().to_string())?,
    );
    let mut enc = png::Encoder::new(file, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    enc.write_header()?.write_image_data(rgba)?;
    Ok(())
}

/// Opens the world, builds the spot and uploads it. Prints what it did.
fn prepare(c: &Common, a: &ShotArgs) -> Result<(World, Renderer)> {
    let t = Instant::now();
    let world = World::open(c)?;
    let t_open = t.elapsed().as_secs_f64();
    let area = Area {
        center: a.camera.position,
        radius: a.radius,
    };
    let (scene, loaded) = world.scene(&c.map, area)?;
    let t_build = t.elapsed().as_secs_f64() - t_open;
    let flat = wts_render::scene::flatten(&scene, &world.vfs, &world.jobs, &world.cache);
    let t_flat = t.elapsed().as_secs_f64() - t_open - t_build;
    let mut r = Renderer::with_config(
        a.opts.clone(),
        RenderConfig {
            shadow: a.shadow,
            ..RenderConfig::default()
        },
    )?;
    r.set_scene(&flat)?;
    let t_up = t.elapsed().as_secs_f64() - t_open - t_build - t_flat;
    let info = r.scene_info();
    println!(
        "device {} | mesh shaders {}",
        r.device_name(),
        r.mesh_shaders()
    );
    println!(
        "open {t_open:.2} s | map load + build {t_build:.2} s | materials + textures {t_flat:.2} s | upload {t_up:.2} s"
    );
    println!(
        "{} sectors {} items | draws {} instances {} triangles {} meshlets {} | textures {} ({:.0} MB, {} missing, {} dropped) geometry {:.0} MB | hidden draws {}",
        loaded.sectors,
        loaded.items.len(),
        info.draws,
        info.instances,
        info.triangles,
        info.meshlets,
        info.textures,
        info.texture_bytes as f64 / 1e6,
        info.missing_textures,
        info.dropped_textures,
        info.geometry_bytes as f64 / 1e6,
        info.hidden_draws
    );
    println!("items in area: {:?}", scene.stats.items);
    println!("cache {:?}", world.cache.stats());
    if !scene.stats.missing.is_empty() {
        println!(
            "missing ({}): {}",
            scene.stats.missing.len(),
            scene
                .stats
                .missing
                .iter()
                .take(12)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if let Some((az, el)) = a.sun {
        r.set_sun(az, el);
    }
    Ok((world, r))
}

pub fn shot(c: &Common, mut args: Vec<String>) -> Result<()> {
    let a = parse(&mut args)?;
    let (_world, mut r) = prepare(c, &a)?;
    // First frame warms the pipelines; the second is the one measured and kept.
    r.render(&a.camera)?;
    let t = r.render(&a.camera)?;
    let rgba = r.read_rgba()?;
    write_png(&a.out, a.opts.width, a.opts.height, &rgba)?;
    println!(
        "gpu: cull {:.3} ms, shadow {:.3} ms, opaque+cutout+sky {:.3} ms, blend {:.3} ms, frame {:.3} ms",
        t.cull_ms, t.shadow_ms, t.opaque_ms, t.blend_ms, t.total_ms
    );
    println!("wrote {}", a.out.display());
    Ok(())
}

pub fn bench(c: &Common, mut args: Vec<String>) -> Result<()> {
    let a = parse(&mut args)?;
    let (_world, mut r) = prepare(c, &a)?;
    r.render(&a.camera)?;
    wts_trace::reset();
    let fwd = a.camera.forward();
    let mut cam = a.camera;
    let t = Instant::now();
    for i in 0..a.frames {
        let s = a.speed * i as f64;
        cam.position = [
            a.camera.position[0] + fwd.x * s,
            a.camera.position[1],
            a.camera.position[2] + fwd.z * s,
        ];
        cam.yaw = a.camera.yaw + (i as f64 * 0.2).sin() * 10.0;
        r.render(&cam)?;
        wts_trace::frame_mark();
    }
    let wall = t.elapsed().as_secs_f64();
    println!(
        "{} frames in {wall:.2} s: {:.3} ms per frame wall ({:.0} fps)",
        a.frames,
        wall * 1e3 / a.frames as f64,
        a.frames as f64 / wall
    );
    print!("{}", wts_trace::report_table());
    Ok(())
}
