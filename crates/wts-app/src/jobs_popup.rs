//! The locked bottom-bar Jobs pop-up of the first job (firstjob-complete D R22, `ui/desktop_button_bar.sii`, measured at 1280 x 720).
//!
//! Layout is pure (design units, 1 unit = height / 900) so tests compare it with the measured pixels.

/// Items in data order (`def/ui_index_full_config.sui`, unit `.jobs`): name and the locale key of the lock's tooltip (D R22 table).
pub const ITEMS: [(&str, &str); 5] = [
    ("Freight Market", "link_locked_msg_company_jobs"),
    ("External Contracts", "link_locked_msg_online_jobs"),
    ("Cargo Market", "link_locked_msg_cargo_market"),
    ("External Market", "link_locked_msg_external_market"),
    ("Quick Job", "link_locked_msg_quick_jobs"),
];
/// The tooltip texts of [`ITEMS`], read from the install's localization at run time ([`init`]); empty until then.
static TEXTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
/// The pointer in window pixels once the window reported one.
static POINTER: std::sync::Mutex<Option<(f32, f32)>> = std::sync::Mutex::new(None);

/// Reads the five tooltip texts (once).
pub fn init(vfs: &wts_formats::vfs::Vfs) {
    let mut t = TEXTS.lock().unwrap_or_else(|e| e.into_inner());
    if t.is_empty() {
        let l = crate::ui::screen::Locale::load(vfs);
        *t = ITEMS.iter().map(|(_, k)| l.get(k).unwrap_or("").to_string()).collect();
    }
}

/// The window's pointer moved (pixels).
pub fn pointer(x: f32, y: f32) {
    *POINTER.lock().unwrap_or_else(|e| e.into_inner()) = Some((x, y));
}

/// The item under the pointer (design units), if any.
pub fn hovered(p: Rect, x: f32, y: f32) -> Option<usize> {
    (0..ITEMS.len()).find(|&i| {
        let c = cell(p, i);
        x >= c.x && x < c.x + c.w && y >= c.y && y < c.y + c.h
    })
}
pub const COLUMNS: usize = 2;
pub const CELL: [f32; 2] = [200.0, 60.0];
pub const MARGIN: f32 = 7.0;
pub const TIP_MARGIN: f32 = 20.0;
pub const TIP_WRAP: f32 = 310.0;
pub const GAP: f32 = 7.0;
/// `787878`: white at 25 % over the dark panel.
const GREY: [u8; 4] = [0x78, 0x78, 0x78, 255];
const PANEL: [u8; 4] = [8, 10, 14, 255];
/// The Jobs button: center x relative to the window center, and top, in design units. Measured at 1280 x 720
/// (button x 339..413, top 614 px, unit 0.8 px): the bar's own layout is not built.
const BUTTON_DX: f32 = (377.6 - 640.0) / 0.8;
const BUTTON_TOP: f32 = 614.0 / 0.8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The panel in design units for a window `w` units wide.
pub fn panel(w: f32) -> Rect {
    let pw = COLUMNS as f32 * CELL[0] + 2.0 * MARGIN;
    let rows = ITEMS.len().div_ceil(COLUMNS) as f32;
    let ph = rows * CELL[1] + 2.0 * MARGIN;
    let cx = w * 0.5 + BUTTON_DX;
    Rect { x: cx - pw * 0.5, y: BUTTON_TOP - GAP - ph, w: pw, h: ph }
}

/// Cell of item `i`: the list fills from the bottom row up, left to right.
pub fn cell(p: Rect, i: usize) -> Rect {
    let rows = ITEMS.len().div_ceil(COLUMNS);
    let (col, from_bottom) = (i % COLUMNS, i / COLUMNS);
    Rect { x: p.x + MARGIN + col as f32 * CELL[0], y: p.y + MARGIN + (rows - 1 - from_bottom) as f32 * CELL[1], w: CELL[0], h: CELL[1] }
}

/// The tooltip box for item `i` whose text block is `tw` x `th` units: margin 20, 7 above the panel, centered on the cell.
pub fn tooltip(p: Rect, i: usize, tw: f32, th: f32) -> Rect {
    let c = cell(p, i);
    let (w, h) = (tw + 2.0 * TIP_MARGIN, th + 2.0 * TIP_MARGIN);
    Rect { x: c.x + c.w * 0.5 - w * 0.5, y: p.y - GAP - h, w, h }
}

/// Greedy word wrap to `room` units.
pub fn wrap(text: &str, room: f32, width: impl Fn(&str) -> f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(l) if width(&format!("{l} {word}")) <= room => {
                l.push(' ');
                l.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    lines
}

/// Draw the pop-up (all items locked) with the tooltip of the Quick Job item (no pointer is read; Quick Job is the item the first job locks by the tutorial).
pub fn draw(o: &mut wts_render::overlay::Overlay, window: (u32, u32)) {
    let (w, h) = (window.0 as f32, window.1 as f32);
    if w < 1.0 || h < 1.0 {
        return;
    }
    let u = h / 900.0;
    let p = panel(w / u);
    let px = |r: Rect| (r.x * u, r.y * u, r.w * u, r.h * u);
    let (x, y, pw, ph) = px(p);
    o.rect(x.round(), y.round(), pw.round(), ph.round(), PANEL);
    let lh = o.line_height(1);
    for (i, (name, _)) in ITEMS.iter().enumerate() {
        let c = cell(p, i);
        // 40 x 40 icon centered in the left 68 units: icons are not loaded here (gap); the name at x 68, centered vertically.
        o.text(1, (c.x + 68.0) * u, (c.y + c.h * 0.5) * u - lh * 0.5, GREY, name);
    }
    // No pointer reported yet (a hidden run): Quick Job's, the item the tutorial locks. A pointer off every item: no tooltip.
    let ptr = *POINTER.lock().unwrap_or_else(|e| e.into_inner());
    let Some(q) = ptr.map_or(Some(ITEMS.len() - 1), |(a, b)| hovered(p, a / u, b / u)) else { return };
    let text = TEXTS.lock().unwrap_or_else(|e| e.into_inner()).get(q).cloned().unwrap_or_default();
    let lines = wrap(&text, TIP_WRAP * u, |s| o.text_width(0, s));
    let lh0 = o.line_height(0);
    let tw = lines.iter().map(|l| o.text_width(0, l)).fold(0.0, f32::max);
    let t = tooltip(p, q, tw / u, lh0 * lines.len() as f32 / u);
    let (tx, ty, tw2, th2) = px(t);
    o.rect(tx.round(), ty.round(), tw2.round(), th2.round(), PANEL);
    for (k, l) in lines.iter().enumerate() {
        let lw = o.text_width(0, l);
        o.text(0, tx + (tw2 - lw) * 0.5, ty + TIP_MARGIN * u + k as f32 * lh0, [240, 242, 245, 255], l);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The measured pixels at 1280 x 720 (unit 0.8): panel x 212..541, y 453..607; rows 482/530/578; text x 272/432.
    #[test]
    fn panel_matches_measured_pixels() {
        let u = 0.8;
        let p = panel(1280.0 / u);
        assert_eq!((p.w, p.h), (414.0, 194.0));
        let near = |a: f32, b: f32| assert!((a - b).abs() <= 2.5, "{a} vs {b}");
        near(p.x * u, 212.0);
        near((p.x + p.w) * u, 541.0);
        near(p.y * u, 453.0);
        near((p.y + p.h) * u, 607.0);
        let row_y = |i| { let c = cell(p, i); (c.y + c.h * 0.5) * u };
        near(row_y(4), 482.0);
        near(row_y(2), 530.0);
        near(row_y(0), 578.0);
        near((cell(p, 0).x + 68.0) * u, 272.0);
        near((cell(p, 1).x + 68.0) * u, 432.0);
        assert_eq!(cell(p, 4).x, cell(p, 0).x);
    }

    /// Tooltip for Quick Job: box 339 x 71 units (text 299 x 31), x 162..433, y 389..446 px.
    #[test]
    fn tooltip_matches_measured_pixels() {
        let u = 0.8;
        let p = panel(1280.0 / u);
        let t = tooltip(p, 4, 299.0, 31.0);
        assert_eq!((t.w, t.h), (339.0, 71.0));
        let near = |a: f32, b: f32| assert!((a - b).abs() <= 2.0, "{a} vs {b}");
        near(t.x * u, 162.0);
        near((t.x + t.w) * u, 433.0);
        near(t.y * u, 389.0);
        near((t.y + t.h) * u, 446.0);
    }

    /// R22: the tooltip's bottom edge is 7 above the panel whatever its height, it grows upward (2 lines 75 units, 3 lines 92.5), and it is
    /// centered on the hovered cell: left column 297.6 px, right column 457.6 px at 1280 x 720.
    #[test]
    fn tooltip_position_per_item() {
        let u = 0.8;
        let p = panel(1280.0 / u);
        for lines in [1.0f32, 2.0, 3.0] {
            for i in 0..ITEMS.len() {
                let t = tooltip(p, i, 299.0, 17.5 * lines);
                assert!((t.y + t.h - (p.y - GAP)).abs() < 1e-3, "bottom edge");
                assert!((t.x + t.w * 0.5 - (cell(p, i).x + 100.0)).abs() < 1e-3, "centered on the cell");
            }
        }
        assert_eq!(tooltip(p, 0, 299.0, 35.0).h, 75.0);
        assert_eq!(tooltip(p, 0, 299.0, 52.5).h, 92.5);
        let cx = |i| (tooltip(p, i, 100.0, 10.0).x + 70.0) * u;
        assert!((cx(1) - 457.6).abs() < 0.1, "right column {}", cx(1));
        assert!((cx(4) - 297.6).abs() < 0.1, "left column {}", cx(4));
        assert_eq!(hovered(p, cell(p, 3).x + 5.0, cell(p, 3).y + 5.0), Some(3));
    }

    #[test]
    fn wrap_breaks_at_room() {
        assert_eq!(wrap("aa bb cc", 5.0, |s| s.len() as f32), vec!["aa bb", "cc"]);
    }
}
