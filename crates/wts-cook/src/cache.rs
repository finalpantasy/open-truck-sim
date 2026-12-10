//! The cooked-asset cache under `cache/`: one file per source model or
//! texture, named by a hash of the source path. A file is used only when its
//! recorded stamp matches the source's current one; otherwise the source is
//! cooked again and the file replaced. Cooked assets are also kept in memory
//! for the run, so each is cooked or read once.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow};
use wts_formats::model::Model;
use wts_formats::vfs::Vfs;
use xxhash_rust::xxh3::xxh3_64;

use crate::mesh::{CookedMesh, MeshInput, PieceExtra, cook_mesh_ex};
use crate::texture::{CookedTexture, cook_texture};

/// A cooked model with what the world build needs to pick parts and materials.
pub struct CookedModel {
    pub mesh: Arc<CookedMesh>,
    pub looks: Vec<u64>,
    pub variants: Vec<u64>,
    pub visible: Vec<Vec<bool>>,
    pub materials: Vec<Vec<String>>,
    pub part_names: Vec<u64>,
}

impl CookedModel {
    pub fn look_index(&self, look: u64) -> usize {
        self.looks.iter().position(|&l| l == look).unwrap_or(0)
    }
    pub fn variant_index(&self, variant: u64) -> usize {
        self.variants.iter().position(|&v| v == variant).unwrap_or(0)
    }
    pub fn shows(&self, variant: usize, part: usize) -> bool {
        self.visible.get(variant).and_then(|v| v.get(part)).copied().unwrap_or(true)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct CacheStats {
    pub models_cooked: usize,
    pub models_hit: usize,
    pub textures_cooked: usize,
    pub textures_hit: usize,
    pub failed: usize,
}

pub struct Cache {
    dir: PathBuf,
    /// Long side cap for textures (top mips above it are dropped).
    pub texture_max: u32,
    models: Mutex<HashMap<String, Option<Arc<CookedModel>>>>,
    textures: Mutex<HashMap<String, Option<Arc<CookedTexture>>>>,
    models_cooked: AtomicUsize,
    models_hit: AtomicUsize,
    textures_cooked: AtomicUsize,
    textures_hit: AtomicUsize,
    failed: AtomicUsize,
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    // Two threads can cook the same path at once (the maps are not locked over a cook), so the
    // temporary name is per write, not per process: a shared name made one of the renames fail.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let tmp = path.with_extension(format!("tmp{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&tmp, bytes).with_context(|| tmp.display().to_string())?;
    std::fs::rename(&tmp, path).with_context(|| path.display().to_string())?;
    Ok(())
}

/// The model metadata the mesh file does not carry, stored next to it.
fn meta_bytes(m: &Model) -> Vec<u8> {
    let mut s = String::new();
    let join = |v: &[u64]| v.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
    s += &format!("looks {}\n", join(&m.desc.looks));
    s += &format!("variants {}\n", join(&m.desc.variants));
    s += &format!("parts {}\n", join(&m.part_names));
    for v in &m.desc.visible {
        s += &format!("visible {}\n", v.iter().map(|b| if *b { '1' } else { '0' }).collect::<String>());
    }
    for row in &m.desc.materials {
        s += &format!("materials {}\n", row.join("|"));
    }
    s.into_bytes()
}

fn parse_meta(text: &str, mesh: CookedMesh) -> CookedModel {
    let mut m = CookedModel { mesh: Arc::new(mesh), looks: vec![], variants: vec![], visible: vec![], materials: vec![], part_names: vec![] };
    let nums = |s: &str| s.split(',').filter_map(|x| x.parse().ok()).collect::<Vec<u64>>();
    for line in text.lines() {
        let (k, v) = line.split_once(' ').unwrap_or((line, ""));
        match k {
            "looks" => m.looks = nums(v),
            "variants" => m.variants = nums(v),
            "parts" => m.part_names = nums(v),
            "visible" => m.visible.push(v.chars().map(|c| c == '1').collect()),
            "materials" => m.materials.push(if v.is_empty() { vec![] } else { v.split('|').map(str::to_string).collect() }),
            _ => {}
        }
    }
    m
}

impl Cache {
    pub fn new(dir: &Path) -> Result<Self> {
        for sub in ["models", "textures"] {
            std::fs::create_dir_all(dir.join(sub)).with_context(|| dir.display().to_string())?;
        }
        Ok(Cache {
            dir: dir.to_path_buf(),
            texture_max: 2048,
            models: Mutex::default(),
            textures: Mutex::default(),
            models_cooked: AtomicUsize::new(0),
            models_hit: AtomicUsize::new(0),
            textures_cooked: AtomicUsize::new(0),
            textures_hit: AtomicUsize::new(0),
            failed: AtomicUsize::new(0),
        })
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            models_cooked: self.models_cooked.load(Ordering::Relaxed),
            models_hit: self.models_hit.load(Ordering::Relaxed),
            textures_cooked: self.textures_cooked.load(Ordering::Relaxed),
            textures_hit: self.textures_hit.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
        }
    }

    fn file(&self, kind: &str, path: &str, ext: &str) -> PathBuf {
        self.dir.join(kind).join(format!("{:016x}.{ext}", xxh3_64(path.as_bytes())))
    }

    /// A model, from memory, the cache file, or cooked now. None when the
    /// source is missing or does not parse.
    pub fn model(&self, vfs: &Vfs, pmd: &str) -> Option<Arc<CookedModel>> {
        if let Some(m) = self.models.lock().unwrap_or_else(|e| e.into_inner()).get(pmd) {
            return m.clone();
        }
        let r = self.model_uncached(vfs, pmd);
        if let Err(e) = &r {
            self.failed.fetch_add(1, Ordering::Relaxed);
            if std::env::var_os("WTS_VERBOSE").is_some() {
                eprintln!("model {pmd}: {e:#}");
            }
        }
        let m = r.ok().map(Arc::new);
        self.models.lock().unwrap_or_else(|e| e.into_inner()).insert(pmd.to_string(), m.clone());
        m
    }

    fn model_uncached(&self, vfs: &Vfs, name: &str) -> Result<CookedModel> {
        // A posed model (`crate::posed`) is its body with one frame of a clip baked in.
        let (pmd, clip) = crate::posed::split(name);
        let pmg = format!("{}.pmg", pmd.trim_end_matches(".pmd"));
        let stamp_text = format!(
            "{:?}|{:?}|leaf clumps {}|{:?}",
            vfs.stamp(pmd).ok_or_else(|| anyhow!("{pmd}: not found"))?,
            vfs.stamp(&pmg).ok_or_else(|| anyhow!("{pmg}: not found"))?,
            crate::billboard::REV,
            clip.map(|c| (vfs.stamp(c), crate::posed::REV))
        );
        let stamp = xxh3_64(stamp_text.as_bytes());
        let file = self.file("models", name, "wtsm");
        let meta_file = file.with_extension("meta");
        if let (Ok(b), Ok(meta)) = (std::fs::read(&file), std::fs::read_to_string(&meta_file))
            && let Some(mesh) = CookedMesh::from_bytes(&b, stamp) {
                self.models_hit.fetch_add(1, Ordering::Relaxed);
                return Ok(parse_meta(&meta, mesh));
            }
        let mut model = Model::load(vfs, pmd)?;
        if let Some(c) = clip {
            crate::posed::pose(&mut model, &wts_formats::anim::Clip::load(vfs, c)?, 0);
        }
        if std::env::var("WTS_PROBE_CLUMPS").is_ok_and(|s| pmd.contains(&s)) {
            crate::billboard::describe(pmd, &model);
        }
        crate::billboard::expand_model(&mut model, &|m| wts_formats::material::Material::load(vfs, &crate::blob::resolve_material(pmd, m)).is_ok_and(|m| crate::billboard::is_leaf_effect(&m.effect)));
        let inputs: Vec<MeshInput<'_>> = model
            .pieces
            .iter()
            .map(|p| MeshInput {
                material: p.material as u32,
                part: p.part as u32,
                positions: &p.positions,
                normals: &p.normals,
                uvs: &p.uvs,
                indices: &p.indices,
            })
            .collect();
        let extras: Vec<PieceExtra<'_>> = model.pieces.iter().map(|p| PieceExtra { colors: &p.colors, uv1: &p.uv1, uv2: &p.uv2 }).collect();
        let mesh = cook_mesh_ex(&inputs, &extras);
        // The meta file carries no stamp: the stamped mesh file is what makes the pair valid, so it is written
        // last. Written first, a failed or interrupted meta write left a fresh mesh beside the old source's meta.
        write_atomic(&meta_file, &meta_bytes(&model))?;
        write_atomic(&file, &mesh.to_bytes(stamp))?;
        self.models_cooked.fetch_add(1, Ordering::Relaxed);
        Ok(parse_meta(&String::from_utf8_lossy(&meta_bytes(&model)), mesh))
    }

    /// A texture, from memory, the cache file, or cooked now.
    pub fn texture(&self, vfs: &Vfs, tobj: &str) -> Option<Arc<CookedTexture>> {
        if let Some(t) = self.textures.lock().unwrap_or_else(|e| e.into_inner()).get(tobj) {
            return t.clone();
        }
        let r = self.texture_uncached(vfs, tobj);
        if let Err(e) = &r {
            self.failed.fetch_add(1, Ordering::Relaxed);
            if std::env::var_os("WTS_VERBOSE").is_some() {
                eprintln!("texture {tobj}: {e:#}");
            }
        }
        let t = r.ok().map(Arc::new);
        self.textures.lock().unwrap_or_else(|e| e.into_inner()).insert(tobj.to_string(), t.clone());
        t
    }

    fn texture_uncached(&self, vfs: &Vfs, tobj: &str) -> Result<CookedTexture> {
        let stamp_text = format!("{:?}|{}", vfs.stamp(tobj).ok_or_else(|| anyhow!("{tobj}: not found"))?, self.texture_max);
        let stamp = xxh3_64(stamp_text.as_bytes());
        let file = self.file("textures", tobj, "wtst");
        if let Ok(b) = std::fs::read(&file)
            && let Some(t) = CookedTexture::from_bytes(&b, stamp) {
                self.textures_hit.fetch_add(1, Ordering::Relaxed);
                return Ok(t);
            }
        let t = cook_texture(&vfs.texture(tobj, self.texture_max)?)?;
        write_atomic(&file, &t.to_bytes(stamp))?;
        self.textures_cooked.fetch_add(1, Ordering::Relaxed);
        Ok(t)
    }
}
