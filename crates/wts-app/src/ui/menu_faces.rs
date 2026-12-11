//! The driver pictures of New Career page 1: every `/material/ui/driver/<n>.mat` except `empty` and
//! `unknown` (new-game spec 2.2), packed into one atlas because the overlay holds few atlases.
//!
//! Which faces belong to which gender is a table the game loads per language and that is not in the game
//! files (open question 2 in the spec): until it is read, both genders list every face.

use wts_formats::texture::Format;
use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::{AtlasId, Overlay};

/// Edge of one face in the atlas, in texels.
const TILE: u32 = 96;
const COLUMNS: u32 = 20;

pub struct Faces {
    /// The picture numbers (file names), ascending.
    pub ids: Vec<u32>,
    /// Whether each face is a woman's: the "+" of its entry in `driver_names.sii`.
    pub female: Vec<Option<bool>>,
    atlas: Option<AtlasId>,
    rows: u32,
}

impl Faces {
    pub fn load(vfs: &Vfs, o: &mut Overlay, r: &mut Renderer) -> Faces {
        let (files, _) = vfs.list("/material/ui/driver");
        let mut ids: Vec<u32> = files.iter().filter_map(|f| f.strip_suffix(".mat")).filter_map(|n| n.parse().ok()).collect();
        // Plain string order of the file names ("10" < "100" < "11"), as stock sorts them (spec P4.2).
        ids.sort_unstable_by_key(|i| i.to_string());
        ids.dedup();
        // firstjob-complete B R47: a face outside the driver gender table shows under both genders (`None`).
        let table = driver_table(vfs);
        let female: Vec<Option<bool>> = ids.iter().map(|i| table.get(i).copied()).collect();
        let rows = (ids.len() as u32).div_ceil(COLUMNS).max(1);
        let (w, h) = (TILE * COLUMNS, TILE * rows);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for (n, id) in ids.iter().enumerate() {
            let n = n as u32;
            let (cx, cy) = (n % COLUMNS * TILE, n / COLUMNS * TILE);
            let tile = vfs.texture(&format!("/material/ui/driver/{id}.tobj"), 256).ok().and_then(|t| decode(&t));
            for y in 0..TILE {
                for x in 0..TILE {
                    let to = (((cy + y) * w + cx + x) * 4) as usize;
                    let px = match &tile {
                        Some((pixels, iw, ih)) => {
                            let from = (((y * ih / TILE) * iw + x * iw / TILE) * 4) as usize;
                            [pixels[from], pixels[from + 1], pixels[from + 2], pixels[from + 3]]
                        }
                        None => [90, 90, 90, 255],
                    };
                    rgba[to..to + 4].copy_from_slice(&px);
                }
            }
        }
        let atlas = o.add_atlas(r, &rgba, w, h).ok();
        Faces { ids, female, atlas, rows }
    }

    /// Draws face number `index` (position in `ids`) into a window rectangle.
    pub fn draw(&self, o: &mut Overlay, index: usize, rect: [f32; 4]) {
        let Some(atlas) = self.atlas else { return };
        let n = index as u32;
        let (cx, cy) = ((n % COLUMNS) as f32, (n / COLUMNS) as f32);
        let uv = [cx / COLUMNS as f32, cy / self.rows as f32, (cx + 1.0) / COLUMNS as f32, (cy + 1.0) / self.rows as f32];
        o.image(atlas, rect[0], rect[1], rect[2], rect[3], uv, [255; 4]);
    }
}

/// The top level as RGBA bytes with its size; `None` for a format this does not read.
pub(super) fn decode(t: &wts_formats::texture::Texture) -> Option<(Vec<u8>, u32, u32)> {
    let top = t.mips.first()?;
    let (w, h) = (t.width, t.height);
    let mut out = vec![255u8; (w * h * 4) as usize];
    match t.format {
        Format::Rgba8 => {
            let n = out.len();
            out.copy_from_slice(top.get(..n)?);
        }
        Format::Bgra8 => {
            for (o, p) in out.chunks_exact_mut(4).zip(top.chunks_exact(4)) {
                o.copy_from_slice(&[p[2], p[1], p[0], p[3]]);
            }
        }
        Format::Bc1 | Format::Bc3 => {
            let size = if t.format == Format::Bc1 { 8 } else { 16 };
            let bw = w.div_ceil(4) as usize;
            for (i, block) in top.chunks_exact(size).enumerate() {
                let colors = bc1_block(&block[size - 8..]);
                let (bx, by) = (i % bw * 4, i / bw * 4);
                for k in 0..16 {
                    let (x, y) = (bx + k % 4, by + k / 4);
                    if x < w as usize && y < h as usize {
                        let at = (y * w as usize + x) * 4;
                        out[at..at + 4].copy_from_slice(&colors[k]);
                    }
                }
            }
        }
        _ => return None,
    }
    Some((out, w, h))
}

/// The 16 pixels of one BC1 color block (row by row).
fn bc1_block(b: &[u8]) -> [[u8; 4]; 16] {
    let c0 = u16::from_le_bytes([b[0], b[1]]);
    let c1 = u16::from_le_bytes([b[2], b[3]]);
    let rgb = |c: u16| [((c >> 11) & 31) as u32 * 255 / 31, ((c >> 5) & 63) as u32 * 255 / 63, (c & 31) as u32 * 255 / 31];
    let (a, b2) = (rgb(c0), rgb(c1));
    let mix = |x: u32, y: u32, wx: u32, wy: u32, d: u32| ((x * wx + y * wy) / d) as u8;
    let mut table = [[0u8; 4]; 4];
    table[0] = [a[0] as u8, a[1] as u8, a[2] as u8, 255];
    table[1] = [b2[0] as u8, b2[1] as u8, b2[2] as u8, 255];
    if c0 > c1 {
        table[2] = [mix(a[0], b2[0], 2, 1, 3), mix(a[1], b2[1], 2, 1, 3), mix(a[2], b2[2], 2, 1, 3), 255];
        table[3] = [mix(a[0], b2[0], 1, 2, 3), mix(a[1], b2[1], 1, 2, 3), mix(a[2], b2[2], 1, 2, 3), 255];
    } else {
        table[2] = [mix(a[0], b2[0], 1, 1, 2), mix(a[1], b2[1], 1, 1, 2), mix(a[2], b2[2], 1, 1, 2), 255];
        table[3] = [0, 0, 0, 0];
    }
    let bits = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    let mut out = [[0u8; 4]; 16];
    for (k, px) in out.iter_mut().enumerate() {
        *px = table[((bits >> (2 * k)) & 3) as usize];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bc1_block_endpoints_and_blend() {
        // red (565 0xF800) and blue (0x001F), four-color mode (c0 > c1), indices 0,1,2,3 repeating.
        let b = [0x00, 0xF8, 0x1F, 0x00, 0b1110_0100, 0b1110_0100, 0b1110_0100, 0b1110_0100];
        let px = bc1_block(&b);
        assert_eq!(px[0], [255, 0, 0, 255]);
        assert_eq!(px[1], [0, 0, 255, 255]);
        assert_eq!(px[2], [170, 0, 85, 255]);
        assert_eq!(px[3], [85, 0, 170, 255]);
    }
}

/// Face number -> is a woman, from `/locale/<language>/driver_names.sii` (`en_gb` when the language has none):
/// entries `name[N]: "+Sophie I."`, female names start with "+".
fn driver_table(vfs: &Vfs) -> std::collections::HashMap<u32, bool> {
    let text = vfs.read("/locale/en_gb/driver_names.sii").map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let mut out = std::collections::HashMap::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("name[") else { continue };
        let Some((n, value)) = rest.split_once("]:") else { continue };
        if let Ok(n) = n.parse::<u32>() {
            out.insert(n, value.trim().trim_start_matches('"').starts_with('+'));
        }
    }
    out
}

/// firstjob-complete B R47: a face shows under the current gender when the table's gender for its number matches, and
/// under both when its number is outside the table.
pub fn shown_for(table_female: Option<bool>, male: bool) -> bool {
    table_female.is_none_or(|f| f != male)
}

#[cfg(test)]
mod gender_tests {
    use super::shown_for;

    #[test]
    fn outside_the_table_shows_under_both() {
        assert!(shown_for(None, true) && shown_for(None, false));
        assert!(shown_for(Some(false), true) && !shown_for(Some(false), false));
        assert!(shown_for(Some(true), false) && !shown_for(Some(true), true));
    }
}
