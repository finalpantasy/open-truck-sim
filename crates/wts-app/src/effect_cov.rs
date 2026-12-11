//! `ots effects [--game ats|ets2] [--radius M] [--tsv PATH] [--cook DIR] [--sector-cache DIR] [--own-cache DIR]`
//!
//! Effect coverage of the first slice (docs/slice.md, docs/effect-coverage.md): every draw of the
//! sectors within `--radius` (default 5,500 m, view step 2) of the Barstow spot, grouped by the
//! effect name of its material. Per effect: draws, LOD 0 triangles, the same within 300 m and 1,500 m of
//! the spot, the formula and blend class the renderer picks (`wts_render::scene::material_info_of`), the
//! texture slots the material names that nothing reads, and an example. CPU only, no window.
//! `--md PATH` writes docs/effect-coverage.md (flag table in `effect_flags.rs`); `--vehicle-log FILE` is an `ots play --trailer` log, whose "material effects" lines give the truck and trailer.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use wts_cook::blob::{MaterialView, MeshView};
use wts_cook::{CookedMesh, Decoder, Store};
use wts_formats::defs::WorldDefs;
use wts_formats::material::Material;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_stream::SectorId;
use wts_world::{SECTOR_SIZE, SectorBuilder};

use crate::Common;

#[path = "effect_md.rs"]
mod md;

const SPOT_BARSTOW: [f64; 2] = [-95851.8, 12555.4];

#[derive(Clone, Default)]
struct MatRec {
    effect: String,
    kind: u32,
    class: String,
    /// Texture slots the material names that the renderer does not bind.
    unread: Vec<String>,
}

#[derive(Default, Clone)]
struct Row {
    draws: u64,
    tris: u64,
    draws_300: u64,
    tris_300: u64,
    draws_1500: u64,
    tris_1500: u64,
    rec: MatRec,
    example_mesh: String,
    example_material: String,
    /// Weight of the example (triangles within 1,500 m win).
    example_weight: u64,
    materials: BTreeSet<String>,
}

impl Row {
    fn add(&mut self, o: &Row) {
        self.draws += o.draws;
        self.tris += o.tris;
        self.draws_300 += o.draws_300;
        self.tris_300 += o.tris_300;
        self.draws_1500 += o.draws_1500;
        self.tris_1500 += o.tris_1500;
        if self.rec.effect.is_empty() {
            self.rec = o.rec.clone();
        }
        if o.example_weight > self.example_weight {
            self.example_weight = o.example_weight;
            self.example_mesh = o.example_mesh.clone();
            self.example_material = o.example_material.clone();
        }
        self.materials.extend(o.materials.iter().cloned());
    }
}

fn kind_name(k: u32) -> &'static str {
    use wts_render::gpu_types::*;
    match k {
        FX_DIF => "dif",
        FX_AMOD => "amod",
        FX_MULT => "mult",
        FX_MULT_IAMOD => "mult_iamod",
        FX_WEIGHT => "weight",
        FX_OVER_OPAC => "over_opac",
        FX_OCLU => "oclu",
        FX_LEAVES => "leaves",
        FX_GRASS => "grass",
        FX_GLASS => "glass",
        FX_PAINT => "paint",
        FX_LAMP => "lamp",
        FX_SIGN => "sign",
        FX_MSDF => "msdf",
        FX_UNLIT => "unlit",
        FX_WEIGHT_TG => "weight_tg",
        _ => "?",
    }
}

fn class_name(flags: u32, hidden: bool) -> String {
    use wts_render::gpu_types::*;
    if hidden {
        return "hidden".into();
    }
    let mut v = Vec::new();
    for (bit, n) in [(MAT_CUTOUT, "cutout"), (MAT_BLEND, "blend"), (MAT_WATER, "water"), (MAT_VEG, "veg"), (MAT_GLOW, "glow"), (MAT_LIGHT, "light"), (MAT_DECAL, "decal"), (MAT_MULT, "multiply")] {
        if flags & bit != 0 {
            v.push(n);
        }
    }
    if v.is_empty() { "opaque".into() } else { v.join("+") }
}

struct Ctx {
    store: Store,
    vfs: Arc<Vfs>,
    mats: RwLock<HashMap<String, Arc<MatRec>>>,
}

impl Ctx {
    fn mat(&self, key: &str, dec: &mut Decoder) -> Arc<MatRec> {
        if let Some(m) = self.mats.read().unwrap().get(key) {
            return m.clone();
        }
        let (path, hex) = key.rsplit_once('#').filter(|(_, h)| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit())).map_or((key, None), |(p, h)| (p, Some(h)));
        let parsed = match self.store.material(path, dec).and_then(MaterialView::new) {
            Some(v) => Some(v.to_material(path)),
            None => Material::load(&self.vfs, path.trim_start_matches('/')).ok(),
        };
        let rec = match parsed {
            Some(m) => {
                let i = wts_render::scene::material_info_of(&m, hex);
                let read: Vec<&str> = i.texture.iter().chain(i.layers.iter().flatten()).map(String::as_str).collect();
                let unread = m.textures.iter().filter(|(_, p)| !read.contains(&p.as_str())).map(|(s, _)| s.clone()).collect();
                MatRec { effect: m.effect.clone(), kind: i.kind, class: class_name(i.flags, i.hidden), unread }
            }
            None => MatRec { effect: "(unreadable)".into(), class: "hidden".into(), ..Default::default() },
        };
        let rec = Arc::new(rec);
        self.mats.write().unwrap().insert(key.to_string(), rec.clone());
        rec
    }
}

fn bump(out: &mut BTreeMap<String, Row>, rec: &MatRec, mat: &str, mesh_name: &str, tris: u64, dist: f64) {
    let r = out.entry(rec.effect.clone()).or_default();
    if r.rec.effect.is_empty() {
        r.rec = rec.clone();
    }
    r.draws += 1;
    r.tris += tris;
    if dist <= 300.0 {
        r.draws_300 += 1;
        r.tris_300 += tris;
    }
    if dist <= 1500.0 {
        r.draws_1500 += 1;
        r.tris_1500 += tris;
    }
    if r.materials.len() < 4000 {
        r.materials.insert(mat.to_string());
    }
    // A named model beats a generated mesh as the example; near beats far; bigger beats smaller.
    let model = !mesh_name.starts_with('(');
    let weight = (if dist <= 1500.0 { tris + 1 } else { 1 }) * if model { 1_000_000 } else { 1 };
    if weight > r.example_weight {
        r.example_weight = weight;
        r.example_mesh = mesh_name.to_string();
        r.example_material = mat.to_string();
    }
}

fn sector_rows(cx: &Ctx, pkg: &wts_world::SectorPackage) -> BTreeMap<String, Row> {
    let mut dec = Decoder::new().expect("decoder");
    let mut out: BTreeMap<String, Row> = BTreeMap::new();
    let o = pkg.origin;
    let model_tris: Vec<Option<Vec<u64>>> = pkg.models.iter().map(|p| cx.store.mesh(p, &mut dec).and_then(MeshView::new).map(|v| v.submeshes().iter().map(|s| u64::from(s.lods[0].index_count / 3)).collect())).collect();
    let mut gen_tris: HashMap<usize, Vec<u64>> = HashMap::new();
    let mut mesh = CookedMesh::default();
    for d in &pkg.draws {
        let (mi, ii) = (d.material as usize, d.instance as usize);
        if mi >= pkg.materials.len() || ii >= pkg.instances.len() {
            continue;
        }
        let rec = cx.mat(&pkg.materials[mi], &mut dec);
        let (tris, name) = if (d.mesh as usize) < pkg.models.len() {
            (model_tris[d.mesh as usize].as_ref().and_then(|t| t.get(d.submesh as usize).copied()).unwrap_or(0), pkg.models[d.mesh as usize].clone())
        } else if let Some(g) = pkg.generated_index(d.mesh) {
            let t = gen_tris.entry(g).or_insert_with(|| {
                pkg.decode_mesh(g, &mut mesh);
                mesh.submeshes.iter().map(|s| u64::from(s.lods[0].index_count / 3)).collect()
            });
            (t.get(d.submesh as usize).copied().unwrap_or(0), format!("(generated {:?})", pkg.mesh_classes.get(g)))
        } else {
            (0, "(none)".into())
        };
        let l = pkg.instances[ii].local;
        let (dx, dz) = (o[0] + f64::from(l[0]) - SPOT_BARSTOW[0], o[2] + f64::from(l[2]) - SPOT_BARSTOW[1]);
        bump(&mut out, &rec, &pkg.materials[mi], &name, tris, dx.hypot(dz));
    }
    out
}

pub fn effects(c: &Common, mut args: Vec<String>) -> Result<()> {
    let radius: f64 = crate::take(&mut args, "--radius").map(|s| s.parse()).transpose().context("--radius")?.unwrap_or(5500.0);
    let tsv = crate::take(&mut args, "--tsv").map(PathBuf::from);
    let md = crate::take(&mut args, "--md").map(PathBuf::from);
    let vehicle_log = crate::take(&mut args, "--vehicle-log").map(PathBuf::from);
    let ets2 = c.map == "europe";
    let cook = PathBuf::from(crate::take(&mut args, "--cook").unwrap_or_else(|| if ets2 { wts_cook::all::cache_dir_tagged("ets2drive").display().to_string() } else { wts_cook::all::cache_dir().display().to_string() }));
    let shared_cache = PathBuf::from(crate::take(&mut args, "--sector-cache").unwrap_or_else(|| if ets2 { "A:/dev/cache/wts-world-ets2drive2" } else { "A:/dev/cache/wts-world" }.into()));
    let own_cache = PathBuf::from(crate::take(&mut args, "--own-cache").unwrap_or_else(|| format!("A:/dev/cache/effcov-world-{}", c.map)));
    if !args.is_empty() {
        bail!("unknown arguments {args:?}: ots effects [--game ats|ets2] [--radius M] [--tsv PATH] [--md PATH] [--vehicle-log FILE] [--cook DIR] [--sector-cache DIR] [--own-cache DIR]");
    }
    let vfs = Arc::new(Vfs::open(&c.game).with_context(|| c.game.display().to_string())?);
    let jobs = Jobs::new(c.jobs);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let store_index = cook.join("index.wtsi");
    let shared = SectorBuilder::new(vfs.clone(), defs.clone(), &store_index, &jobs, &c.map, &shared_cache)?;
    let own = SectorBuilder::new(vfs.clone(), defs.clone(), &store_index, &jobs, &c.map, &own_cache)?;
    let cx = Ctx { store: wts_cook::open(&store_index)?, vfs: vfs.clone(), mats: Default::default() };
    // Sectors whose square comes within `radius` of the spot.
    let ids: Vec<SectorId> = shared
        .sectors()
        .filter(|id| {
            let (ox, oz) = (id.origin().x, id.origin().z);
            let dx = (SPOT_BARSTOW[0].clamp(ox, ox + SECTOR_SIZE) - SPOT_BARSTOW[0]).abs();
            let dz = (SPOT_BARSTOW[1].clamp(oz, oz + SECTOR_SIZE) - SPOT_BARSTOW[1]).abs();
            dx.hypot(dz) <= radius
        })
        .collect();
    println!("{} sectors within {radius} m of the Barstow spot", ids.len());
    let t = Instant::now();
    let parts: Vec<BTreeMap<String, Row>> = jobs.map(&ids, 1, &|&id| {
        let key = shared.key(id);
        let mut pkg = None;
        if let Ok(bytes) = std::fs::read(shared.cache_path(id)) {
            pkg = shared.decode(&bytes, key, Instant::now());
        }
        let pkg = match pkg {
            Some(p) => p,
            None => match own.build(id) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("sector {} {}: {e:#}", id.x, id.z);
                    return BTreeMap::new();
                }
            },
        };
        sector_rows(&cx, &pkg)
    });
    let mut rows: BTreeMap<String, Row> = BTreeMap::new();
    for p in &parts {
        for (e, r) in p {
            rows.entry(e.clone()).or_default().add(r);
        }
    }
    println!("{} effects in {:.1} s", rows.len(), t.elapsed().as_secs_f64());
    let mut order: Vec<(&String, &Row)> = rows.iter().collect();
    order.sort_by_key(|(_, r)| std::cmp::Reverse((r.draws_1500, r.draws)));
    let mut s = String::from("effect\tdraws\ttris\tdraws_300\ttris_300\tdraws_1500\ttris_1500\tmaterials\tformula\tclass\tunread_slots\texample_mesh\texample_material\n");
    for (e, r) in &order {
        s.push_str(&format!("{e}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n", r.draws, r.tris, r.draws_300, r.tris_300, r.draws_1500, r.tris_1500, r.materials.len(), kind_name(r.rec.kind), r.rec.class, r.rec.unread.join(","), r.example_mesh, r.example_material));
    }
    if let Some(p) = &tsv {
        std::fs::write(p, &s)?;
    } else if md.is_none() {
        print!("{s}");
    }
    if let Some(p) = &md {
        let log = vehicle_log.as_ref().map(std::fs::read_to_string).transpose()?.unwrap_or_default();
        std::fs::write(p, md::markdown(&rows, &md::vehicle_effects(&log, "truck"), &md::vehicle_effects(&log, "trailer"), ids.len(), radius))?;
    }
    Ok(())
}
