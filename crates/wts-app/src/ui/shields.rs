//! Road shields on the mini-map (gps-map-draw.md GPS-SH1 to SH3; rules in `map_icons.rs`).
//!
//! The overlay items come from the map files (`wts_nav::build::map_overlays`) on a loader thread, cached beside the
//! nav cache. The 800-odd `road_<look>` pictures cannot be one overlay atlas each (the overlay holds 160), so the same
//! thread decodes them once and packs them into one atlas of [`CELL`] px cells; `sync` uploads it on the render thread.
//! A look whose material is missing has no cell and draws nothing (G-SH2).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use wts_formats::texture::{Format, Texture};
use wts_formats::vfs::Vfs;
use wts_render::overlay::{AtlasId, LineView, Overlay, TexKind};
use wts_render::Renderer;

use super::map_icons as icons;

/// Cell size of one picture in the atlas, texels.
const CELL: usize = 32;
/// Cells per row: a 1024 px atlas holds 1024 pictures.
const PER_ROW: usize = 32;

/// One authored overlay item: index into the look list, the item flag word and the node's place.
#[derive(Clone, Debug, PartialEq)]
pub struct Shield {
    pub look: u16,
    pub flags: u32,
    pub x: f32,
    pub z: f32,
}

#[derive(Default)]
struct Pending {
    looks: Vec<String>,
    items: Vec<Shield>,
    /// The packed RGBA picture (`PER_ROW * CELL` square) and, per look, its cell.
    atlas: Option<Vec<u8>>,
    cells: Vec<Option<usize>>,
    done: bool,
}

pub struct Shields {
    pending: Arc<Mutex<Pending>>,
    ready: Option<Ready>,
}

struct Ready {
    atlas: Option<AtlasId>,
    items: Vec<Shield>,
    /// Per look, the cell's rectangle in the atlas (u0, v0, u1, v1).
    uv: Vec<Option<[f32; 4]>>,
}

fn parse(text: &str) -> (Vec<String>, Vec<Shield>) {
    let mut looks: Vec<String> = Vec::new();
    let mut index: HashMap<String, u16> = HashMap::new();
    let mut items = Vec::new();
    for l in text.lines() {
        let mut p = l.split('\t');
        let (Some(look), Some(flags), Some(x), Some(z)) = (p.next(), p.next(), p.next(), p.next()) else { continue };
        let (Ok(flags), Ok(x), Ok(z)) = (flags.parse::<u32>(), x.parse::<f32>(), z.parse::<f32>()) else { continue };
        let at = *index.entry(look.to_string()).or_insert_with(|| {
            looks.push(look.to_string());
            (looks.len() - 1) as u16
        });
        items.push(Shield { look: at, flags, x, z });
    }
    (looks, items)
}

/// The cell of look `i` in the atlas as texel-rectangle fractions.
fn cell_uv(cell: usize) -> [f32; 4] {
    let (cx, cy) = ((cell % PER_ROW) as f32, (cell / PER_ROW) as f32);
    let n = PER_ROW as f32;
    // Half a texel inside each edge so a neighbor's cell never bleeds in.
    let e = 0.5 / (PER_ROW * CELL) as f32;
    [cx / n + e, cy / n + e, (cx + 1.0) / n - e, (cy + 1.0) / n - e]
}

/// `pic` scaled to a `CELL` square by box averaging, straight alpha, into cell `cell` of `atlas`.
fn put(atlas: &mut [u8], cell: usize, pic: &crate::fly::play::cpu_ui::Pic) {
    if pic.w == 0 || pic.h == 0 {
        return;
    }
    let side = PER_ROW * CELL;
    let (ox, oy) = ((cell % PER_ROW) * CELL, (cell / PER_ROW) * CELL);
    for y in 0..CELL {
        let (y0, y1) = (y * pic.h / CELL, ((y + 1) * pic.h / CELL).max(y * pic.h / CELL + 1).min(pic.h));
        for x in 0..CELL {
            let (x0, x1) = (x * pic.w / CELL, ((x + 1) * pic.w / CELL).max(x * pic.w / CELL + 1).min(pic.w));
            let (mut a, mut rgb, mut n) = (0u32, [0u32; 3], 0u32);
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let p = pic.px[sy * pic.w + sx];
                    // Color weighted by alpha so transparent texels do not darken the edge.
                    a += u32::from(p[3]);
                    for c in 0..3 {
                        rgb[c] += u32::from(p[c]) * u32::from(p[3]);
                    }
                    n += 1;
                }
            }
            let at = ((oy + y) * side + ox + x) * 4;
            if a > 0 && n > 0 {
                for c in 0..3 {
                    atlas[at + c] = (rgb[c] / a) as u8;
                }
                atlas[at + 3] = (a / n) as u8;
            }
        }
    }
}

impl Shields {
    /// Starts the loader. `game` names the nav cache the overlay list is cached beside.
    pub fn load(vfs: Arc<Vfs>, game: PathBuf) -> Shields {
        let pending = Arc::new(Mutex::new(Pending::default()));
        let shared = pending.clone();
        let cache = wts_nav::cache::path_for(&game).ok().map(|p| p.with_extension("overlays1"));
        let _ = std::thread::Builder::new().name("ui-shields".into()).spawn(move || {
            let cached = cache.as_deref().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| parse(&t)).filter(|(_, i)| !i.is_empty());
            let (looks, items) = cached.unwrap_or_else(|| {
                let jobs = wts_jobs::Jobs::new(4);
                let list = wts_nav::build::map_overlays(&vfs, &jobs).unwrap_or_default();
                let text: String = list.iter().map(|o| format!("{}\t{}\t{}\t{}\n", o.look, o.flags, o.pos[0], o.pos[2])).collect();
                if let Some(p) = cache.as_deref().filter(|_| !list.is_empty()) {
                    if let Some(dir) = p.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let _ = std::fs::write(p, &text);
                }
                parse(&text)
            });
            // Only looks that a type 0 item uses and that have art get a cell.
            let mut atlas = vec![0u8; PER_ROW * CELL * PER_ROW * CELL * 4];
            let mut cells = vec![None; looks.len()];
            let mut next = 0;
            for (i, look) in looks.iter().enumerate() {
                if next >= PER_ROW * PER_ROW || !items.iter().any(|s| usize::from(s.look) == i && icons::is_road_shield(s.flags, look)) {
                    continue;
                }
                if let Some(pic) = crate::fly::play::cpu_ui::load_pic(&vfs, &icons::shield_material(look)) {
                    put(&mut atlas, next, &pic);
                    cells[i] = Some(next);
                    next += 1;
                }
            }
            let mut p = shared.lock().unwrap();
            *p = Pending { looks, items, atlas: (next > 0).then_some(atlas), cells, done: true };
        });
        Shields { pending, ready: None }
    }

    /// Takes the loader's result and uploads the atlas, once (render thread).
    pub fn sync(&mut self, o: &mut Overlay, r: &mut Renderer) {
        if self.ready.is_some() {
            return;
        }
        let Ok(mut p) = self.pending.try_lock() else { return };
        if !p.done {
            return;
        }
        let side = (PER_ROW * CELL) as u32;
        let atlas = p.atlas.take().and_then(|rgba| {
            let t = Texture { width: side, height: side, format: Format::Rgba8, srgb: true, mips: vec![rgba], repeat: [false, false], rg16: Vec::new() };
            o.add_texture(r, &t, TexKind::Color).ok()
        });
        let uv = p.cells.iter().map(|c| c.map(cell_uv)).collect();
        let n = p.items.len();
        self.ready = Some(Ready { atlas, items: std::mem::take(&mut p.items), uv });
        if std::env::var("OTS_UI_DEBUG").is_ok_and(|v| v == "1") {
            println!("ots ui: {n} map overlay items, {} shield pictures", p.cells.iter().flatten().count());
        }
    }

    /// Draws the shields of `mode` that lie inside `rect`, in the order the map files store them (RUN GPS-SHIELD-ORDER is
    /// open: this is the data order, not a rule of the game). `px` is pixels per layout unit.
    pub fn draw(&self, o: &mut Overlay, view: &LineView, rect: [f32; 4], mode: usize, px: f32) {
        let Some(ready) = self.ready.as_ref() else { return };
        let Some(atlas) = ready.atlas else { return };
        let alpha = icons::shield_alpha(mode);
        if alpha <= 0.0 {
            return;
        }
        let half = icons::icon_px(mode, icons::ItemKind::Overlay, px)[0] * 0.5;
        let tint = [255, 255, 255, (alpha.min(1.0) * 255.0) as u8];
        o.clip(Some(rect));
        for s in &ready.items {
            // Secret overlays stay hidden until discovery is tracked (RUN GPS-DISCOVERED).
            if icons::overlay_type(s.flags) != icons::OVERLAY_ROAD || !icons::overlay_queued(mode, 0, s.flags, 0, None) {
                continue;
            }
            let Some(uv) = ready.uv.get(usize::from(s.look)).copied().flatten() else { continue };
            let Some(at) = view.window(view.ground([s.x, s.z])) else { continue };
            if at[0] < rect[0] || at[1] < rect[1] || at[0] > rect[0] + rect[2] || at[1] > rect[1] + rect[3] {
                continue;
            }
            o.image_corners(atlas, [[at[0] - half, at[1] - half], [at[0] + half, at[1] - half], [at[0] - half, at[1] + half], [at[0] + half, at[1] + half]], uv, tint);
        }
        o.clip(None);
    }

    pub fn looks(&self) -> usize {
        self.pending.try_lock().map_or(0, |p| p.looks.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_text_round_trips_into_items_in_file_order() {
        let (looks, items) = parse("is80\t0\t10\t20\nca_r58\t131072\t-5.5\t7\nis80\t0\t1\t2\nbad line\n");
        assert_eq!(looks, ["is80", "ca_r58"]);
        assert_eq!(items.iter().map(|s| s.look).collect::<Vec<_>>(), [0, 1, 0]);
        assert_eq!(items[1], Shield { look: 1, flags: 131072, x: -5.5, z: 7.0 });
    }

    #[test]
    fn cells_do_not_overlap_and_stay_inside_the_atlas() {
        let a = cell_uv(0);
        let b = cell_uv(1);
        assert!(a[2] < b[0] && b[2] <= 2.0 / PER_ROW as f32);
        let last = cell_uv(PER_ROW * PER_ROW - 1);
        assert!(last[2] <= 1.0 && last[3] <= 1.0);
    }

    #[test]
    fn a_picture_fills_its_cell_and_leaves_the_rest_clear() {
        let pic = crate::fly::play::cpu_ui::Pic { w: 64, h: 64, px: vec![[200, 100, 50, 255]; 64 * 64] };
        let mut atlas = vec![0u8; PER_ROW * CELL * PER_ROW * CELL * 4];
        put(&mut atlas, 1, &pic);
        let side = PER_ROW * CELL;
        let at = |x: usize, y: usize| &atlas[(y * side + x) * 4..(y * side + x) * 4 + 4];
        assert_eq!(at(CELL + 5, 5), [200, 100, 50, 255]);
        assert_eq!(at(5, 5), [0, 0, 0, 0]);
    }
}
