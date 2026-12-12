//! Compiles the GLSL shaders to SPIR-V with `glslc` (Vulkan SDK).
//! Finds it through `GLSLC`, then `VULKAN_SDK`, then `PATH`.

use std::path::PathBuf;
use std::process::Command;

fn glslc() -> PathBuf {
    // A GLSLC naming a missing file (the dev-PC default in .cargo/config.toml, on another PC) falls through.
    if let Some(p) = std::env::var_os("GLSLC")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
    {
        return p;
    }
    if let Some(sdk) = std::env::var_os("VULKAN_SDK") {
        let exe = if cfg!(windows) { "glslc.exe" } else { "glslc" };
        for dir in ["Bin", "bin"] {
            let p = PathBuf::from(&sdk).join(dir).join(exe);
            if p.is_file() {
                return p;
            }
        }
    }
    "glslc".into()
}

fn main() {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let glslc = glslc();
    println!("cargo:rerun-if-env-changed=GLSLC");
    println!("cargo:rerun-if-env-changed=VULKAN_SDK");
    println!("cargo:rerun-if-changed=shaders/common.glsl");
    println!("cargo:rerun-if-changed=shaders/compact.glsl");
    println!("cargo:rerun-if-changed=shaders/ssao_common.glsl");
    // The effect families of draw.frag.
    for f in [
        "base", "layered", "mult", "glass", "water", "lamps", "veg", "ao",
    ] {
        println!("cargo:rerun-if-changed=shaders/fx_{f}.glsl");
    }
    // (output name, source, extra define): cull_mask.comp is cull.comp with the measuring mask.
    let shaders = [
        ("cull.comp", "cull.comp", None),
        ("cull_mask.comp", "cull.comp", Some("-DWTS_MASK")),
        ("prefix.comp", "prefix.comp", None),
        ("prefix_top.comp", "prefix.comp", Some("-DWTS_TOP")),
        ("emit.comp", "emit.comp", None),
        ("occl.comp", "occl.comp", None),
        ("cube_down.comp", "cube_down.comp", None),
        ("cube_up.comp", "cube_up.comp", None),
        ("draw.vert", "draw.vert", None),
        ("draw.task", "draw.task", None),
        ("draw.mesh", "draw.mesh", None),
        ("draw.frag", "draw.frag", None),
        ("draw_early.frag", "draw.frag", Some("-DWTS_EARLY")),
        ("draw_old.frag", "draw.frag", Some("-DWTS_OLD")),
        ("shadow.frag", "shadow.frag", None),
        ("sky.vert", "sky.vert", None),
        ("sky.frag", "sky.frag", None),
        ("flare.vert", "flare.vert", None),
        ("flare.frag", "flare.frag", None),
        ("rain.vert", "rain.vert", None),
        ("rain.frag", "rain.frag", None),
        ("glass_drops.vert", "glass_drops.vert", None),
        ("glass_drops.frag", "glass_drops.frag", None),
        ("ssao_z.comp", "ssao_z.comp", None),
        ("ssao_gtao.comp", "ssao_gtao.comp", None),
        ("ssao_blur.comp", "ssao_blur.comp", None),
        ("ssao_upscale.comp", "ssao_upscale.comp", None),
        ("contact_shadow.comp", "contact_shadow.comp", None),
        ("overlay.vert", "overlay.vert", None),
        ("overlay.frag", "overlay.frag", None),
        ("overlay_lines.vert", "overlay_lines.vert", None),
        ("overlay_lines.frag", "overlay_lines.frag", None),
    ];
    for (name, source, define) in shaders {
        let src = PathBuf::from("shaders").join(source);
        println!("cargo:rerun-if-changed={}", src.display());
        let status = Command::new(&glslc)
            .args(["--target-env=vulkan1.3", "-O"])
            .args(define)
            .arg("-o")
            .arg(out.join(format!("{name}.spv")))
            .arg(&src)
            .status()
            .unwrap_or_else(|e| {
                panic!("running {} ({e}); set GLSLC or VULKAN_SDK", glslc.display())
            });
        assert!(status.success(), "glslc failed on {name}");
    }
}
