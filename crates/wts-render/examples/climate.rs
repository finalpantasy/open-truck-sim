//! Prints what the game's clear-weather definition holds, for checking how
//! `wts_render::daylight` reads it.
//!
//! climate --game DIR [--climate default] raw KEY[,KEY...]   every profile, every variant of the keys
//! climate --game DIR [--climate default] day [STEP_MIN]     the light we derive, through the day

use std::path::PathBuf;

use wts_formats::{model::Model, token_text, vfs::Vfs};
use wts_render::daylight::{Climate, Daylight, VARIANT, sun_angles};

fn main() -> anyhow::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut take = |name: &str| args.iter().position(|a| a == name).map(|i| { args.remove(i); args.remove(i) });
    let game = PathBuf::from(take("--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into()));
    let climate = take("--climate").unwrap_or_else(|| "default".into());
    let vfs = Vfs::open(&game)?;
    let c = Climate::load(&vfs, &climate);
    println!("{} profiles in def/climate/{climate}/nice.sii", c.profiles.len());
    match args.first().map(String::as_str) {
        Some("sky") => {
            if let Some(p) = c.profiles.first() {
                let mut keys: Vec<&String> = p.values.keys().chain(p.strings.keys()).collect();
                keys.sort();
                keys.dedup();
                println!("profile 0 keys ({}): {:?}", keys.len(), keys);
            }
            for hr in [8.0f32, 13.0, 18.0, 22.0] {
                let (az, el) = sun_angles(hr);
                let rising = (hr - 12.792f32).rem_euclid(24.0) > 12.0;
                let d = Daylight::at(&c, hr, wts_render::daylight::lamps_on_elevation(&vfs));
                println!("\n=== {:02}:00 (az={:.1}, el={:.1}, rising={}) ===", hr as u32, az, el, rising);
                if let Some((a, b, w)) = c.around(el, rising) {
                    println!("profiles: {} (el={:.1}) .. {} (el={:.1}) w={:.3}", a.name, a.elevation, b.name, b.elevation, w);
                    for k in ["skybox_texture", "skycloud_mask_texture", "stars_texture"] {
                        println!("  {k}: a={:?} b={:?}", a.get_str(k, VARIANT), b.get_str(k, VARIANT));
                    }
                    for k in ["sky_color", "sky_bottom_color", "sun_color", "sun_halo_color", "sun_opacity", "moon_color", "moon_halo_color", "moon_halo_scale", "starmap_color", "stars_color", "fog_color", "fog_color2", "skybox_azimuth", "skybox_blend", "min_scale", "max_scale", "target_gray"] {
                        println!("  {k}: a={:?} b={:?}", a.values.get(k).and_then(|r| r.get(VARIANT)), b.values.get(k).and_then(|r| r.get(VARIANT)));
                    }
                }
                println!("  Daylight target_gray={:.4} ambient={:?} sun_color={:?} fog={:?} fog_sun={:?} sky_top={:?}", d.target_gray, d.ambient, d.sun_color, d.fog, d.fog_sun, d.sky_top);
            }
            println!("\n=== asset/skybox/skybox.pmd ===");
            let m = Model::load(&vfs, "asset/skybox/skybox.pmd")?;
            for p in &m.pieces {
                let name = m.part_names.get(p.part).map(|t| token_text(*t)).unwrap_or_default();
                let (mut u0, mut u1, mut v0, mut v1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
                let (mut y0, mut y1) = (f32::MAX, f32::MIN);
                for (pos, uv) in p.positions.iter().zip(&p.uvs) {
                    u0 = u0.min(uv[0]); u1 = u1.max(uv[0]);
                    v0 = v0.min(uv[1]); v1 = v1.max(uv[1]);
                    let len = (pos[0]*pos[0] + pos[1]*pos[1] + pos[2]*pos[2]).sqrt().max(1e-6);
                    let dy = pos[1] / len;
                    y0 = y0.min(dy); y1 = y1.max(dy);
                }
                println!("part={name} verts={} uv1={} u=[{u0:.4}..{u1:.4}] v=[{v0:.4}..{v1:.4}] dy=[{y0:.4}..{y1:.4}]", p.positions.len(), p.uv1.len());
                let step = (p.positions.len() / 8).max(1);
                for i in (0..p.positions.len()).step_by(step).take(10) {
                    let pos = p.positions[i];
                    let len = (pos[0]*pos[0] + pos[1]*pos[1] + pos[2]*pos[2]).sqrt().max(1e-6);
                    let (dx, dy, dz) = (pos[0]/len, pos[1]/len, pos[2]/len);
                    let el = dy.clamp(-1.0, 1.0).asin().to_degrees();
                    let az = dx.atan2(-dz).to_degrees();
                    let uv = p.uvs[i];
                    let uv1 = p.uv1.get(i).copied().unwrap_or([0.0, 0.0]);
                    println!("  v{i}: dir=({dx:.3},{dy:.3},{dz:.3}) az={az:.1} el={el:.1} uv0=({:.4},{:.4}) uv1=({:.4},{:.4})", uv[0], uv[1], uv1[0], uv1[1]);
                }
                if name == "sky" {
                    let mut rings: Vec<(i32, f32, f32)> = p.positions.iter().zip(&p.uvs).map(|(pos, uv)| {
                        let len = (pos[0]*pos[0] + pos[1]*pos[1] + pos[2]*pos[2]).sqrt().max(1e-6);
                        let dy = pos[1] / len;
                        ((dy * 1000.0).round() as i32, dy, uv[1])
                    }).collect();
                    rings.sort_by_key(|r| r.0);
                    rings.dedup_by_key(|r| r.0);
                    println!("  sky rings (dy -> v): {:?}", rings.iter().map(|r| (r.1, r.2)).collect::<Vec<_>>());
                }
            }
            for tpath in ["/asset/skybox/s_nice_05/s_nice05_10_80_g.tobj", "/asset/skybox/shared/skies/clear_01_40_g.tobj", "/asset/skybox/shared/skies/clear_02_20_g.tobj", "/asset/skybox/s_nice_05/s_nice05_10_80_c.tobj", "/asset/skybox/shared/stars.tobj"] {
                match vfs.texture(tpath.trim_start_matches('/'), 4096) {
                    Ok(t) => {
                        println!("tex {tpath}: {}x{} {:?} srgb={} mips={} repeat={:?}", t.width, t.height, t.format, t.srgb, t.mips.len(), t.repeat);
                        if let Some(m0) = t.mips.first() {
                            if t.format == wts_formats::texture::Format::Rgb9e5 {
                                let (mut mn, mut mx, mut sum) = ([f32::MAX; 3], [0.0f32; 3], [0.0f64; 3]);
                                let n = (m0.len() / 4).max(1);
                                for px in m0.chunks_exact(4) {
                                    let w = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                                    let exp = ((w >> 27) & 31) as i32 - 24;
                                    let scale = (2.0f32).powi(exp);
                                    let c = [(w & 0x1ff) as f32 * scale, ((w >> 9) & 0x1ff) as f32 * scale, ((w >> 18) & 0x1ff) as f32 * scale];
                                    for i in 0..3 { mn[i] = mn[i].min(c[i]); mx[i] = mx[i].max(c[i]); sum[i] += f64::from(c[i]); }
                                }
                                let row = |y: u32| {
                                    let i = (y * t.width) as usize * 4;
                                    let w = u32::from_le_bytes([m0[i], m0[i+1], m0[i+2], m0[i+3]]);
                                    let scale = (2.0f32).powi(((w >> 27) & 31) as i32 - 24);
                                    [(w & 0x1ff) as f32 * scale, ((w >> 9) & 0x1ff) as f32 * scale, ((w >> 18) & 0x1ff) as f32 * scale]
                                };
                                println!("  rgb9e5 min={mn:?} max={mx:?} mean=[{:.4},{:.4},{:.4}] top={:?} mid={:?} bot={:?}",
                                    sum[0]/n as f64, sum[1]/n as f64, sum[2]/n as f64, row(0), row(t.height/2), row(t.height-1));
                                let y = (t.height as f32 * 0.90) as u32;
                                print!("  horizon v=0.90 across u: ");
                                for k in 0..8 {
                                    let x = (t.width * k) / 8;
                                    let i = (y * t.width + x) as usize * 4;
                                    let w = u32::from_le_bytes([m0[i], m0[i+1], m0[i+2], m0[i+3]]);
                                    let scale = (2.0f32).powi(((w >> 27) & 31) as i32 - 24);
                                    print!("u{}:({:.2},{:.2},{:.2}) ", k, (w & 0x1ff) as f32 * scale, ((w >> 9) & 0x1ff) as f32 * scale, ((w >> 18) & 0x1ff) as f32 * scale);
                                }
                                println!();
                            } else if t.format == wts_formats::texture::Format::Rgba8 {
                                let (mut mn, mut mx, mut sum) = ([255u8; 4], [0u8; 4], [0u64; 4]);
                                let n = (m0.len() / 4).max(1) as u64;
                                for px in m0.chunks_exact(4) {
                                    for i in 0..4 { mn[i] = mn[i].min(px[i]); mx[i] = mx[i].max(px[i]); sum[i] += u64::from(px[i]); }
                                }
                                println!("  rgba8 min={mn:?} max={mx:?} mean=[{:.1},{:.1},{:.1},{:.1}]", sum[0] as f64/n as f64, sum[1] as f64/n as f64, sum[2] as f64/n as f64, sum[3] as f64/n as f64);
                            }
                        }
                    }
                    Err(e) => println!("tex {tpath}: ERR {e:#}"),
                }
            }
        }
        Some("raw") => {
            for key in args.get(1).map_or("diffuse", String::as_str).split(',') {
                println!("== {key}");
                for p in &c.profiles {
                    let rows = p.values.get(key).cloned().unwrap_or_default();
                    let text: Vec<String> = rows.iter().map(|r| r.iter().map(|v| format!("{v:.4e}")).collect::<Vec<_>>().join(",")).collect();
                    println!("{:>6.1} {:>2} | {}", p.elevation, p.direction, text.join(" | "));
                }
            }
        }
        _ => {
            let step: f32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(60.0);
            let mut t = 0.0;
            while t < 24.0 {
                let (az, el) = sun_angles(t);
                let d = Daylight::at(&c, t, wts_render::daylight::lamps_on_elevation(&vfs));
                println!(
                    "{:02}:{:02} sun az {:6.1} el {:6.1} | diffuse {} ambient {} | fog {} dens {:.5} start {:.1} | target_gray {:.4e} night {:.2}",
                    t as u32, ((t.fract()) * 60.0).round() as u32, az, el, e3(d.sun_color), e3(d.ambient), e3(d.fog), d.fog_curve[1], d.fog_curve[0], d.target_gray, d.night
                );
                t += step / 60.0;
            }
        }
    }
    Ok(())
}

fn e3(c: [f32; 3]) -> String {
    format!("({:.3e}, {:.3e}, {:.3e})", c[0], c[1], c[2])
}
