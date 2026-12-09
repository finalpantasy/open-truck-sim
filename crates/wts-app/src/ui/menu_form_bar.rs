//! The New Career form's top bar and its faces scroll bar (firstjob spec R20a). Positions are the spec's numbers
//! (`ui/launchpad_top_bar.sii`, `ui/profile_create.sii` slider 1301); nothing here is tuned to a picture.

/// Background `txt.window.bcg_rect4`, design units (left, right, top, bottom; y up).
pub const BAR_BG: [f32; 4] = [7.0, 1433.0, 893.0, 853.0];
/// Top and bottom of every item in the bar.
const BAR_TOP: f32 = 893.0;
const BAR_BOTTOM: f32 = 853.0;
/// The linear layout's left edge, the home button's width and the history group's left edge when home is shown.
const LAYOUT_LEFT: f32 = 17.0;
const HOME_RIGHT: f32 = 61.0;
const GROUP_LEFT: f32 = 62.0;
/// `txt.desktop.top_bar.separator` is 16 wide; the history texts have margin 5 each side.
const SEPARATOR_W: f32 = 16.0;
const MARGIN: f32 = 5.0;

/// Where each piece of the bar sits (design units, left and right edges).
#[derive(Clone, Debug, PartialEq)]
pub struct BarLayout {
    /// The home button 130: present when the form was opened from Career Selection.
    pub home: Option<[f32; 2]>,
    pub sep_first: [f32; 2],
    /// The previous screen ("Career Selection"), then the separator after it.
    pub prev: Option<[f32; 2]>,
    pub sep_second: Option<[f32; 2]>,
    pub current: [f32; 2],
}

/// The history group of the form's bar. `from_careers`: home, separator, "Career Selection", separator, "New Career"
/// (measured, `stock_shots/x1.png`); otherwise only a separator and "New Career" starting at the layout's left edge
/// (`y1.png`). `prev_w` and `cur_w` are the text widths in design units.
pub fn bar_layout(from_careers: bool, prev_w: f32, cur_w: f32) -> BarLayout {
    let left = if from_careers { GROUP_LEFT } else { LAYOUT_LEFT };
    let sep_first = [left, left + SEPARATOR_W];
    if from_careers {
        let prev = [sep_first[1], sep_first[1] + MARGIN + prev_w + MARGIN];
        let sep_second = [prev[1], prev[1] + SEPARATOR_W];
        BarLayout { home: Some([LAYOUT_LEFT, HOME_RIGHT]), sep_first, prev: Some(prev), sep_second: Some(sep_second), current: [sep_second[1], sep_second[1] + MARGIN + cur_w + MARGIN] }
    } else {
        BarLayout { home: None, sep_first, prev: None, sep_second: None, current: [sep_first[1], sep_first[1] + MARGIN + cur_w + MARGIN] }
    }
}

/// With top and bottom of the bar: the rectangle (left, right, top, bottom) of a piece.
pub fn bar_rect(x: [f32; 2]) -> [f32; 4] {
    [x[0], x[1], BAR_TOP, BAR_BOTTOM]
}

/// Slider 1301 (`sld.slider4`) beside the faces: x 1379..1397, y 87..653 (design units, y up).
pub const SLIDER: [f32; 4] = [1379.0, 1397.0, 653.0, 87.0];
/// The track is a 2-unit line centered in the slider, colored FF6E6E6E.
pub const TRACK_W: f32 = 2.0;
pub const TRACK_COLOR: [u8; 4] = [0x6E, 0x6E, 0x6E, 0xFF];
/// Handle margin (`margin: 2`) and size: 18 wide (the slider's width), 23 px tall at 0.8 = 28.75 units (measured, `x1.png`).
pub const HANDLE_MARGIN: f32 = 2.0;
pub const HANDLE_H: f32 = 28.75;

/// The slider draws only when the faces need scrolling (the enable test itself was not read: gap).
pub fn slider_shown(rows: usize, visible_rows: usize) -> bool {
    rows > visible_rows
}

/// The handle rectangle (left, right, top, bottom) for `scroll` of `last` rows: it travels from the top margin to the bottom
/// margin in equal steps, one per row (`tick: 190` is one face row; the mapping between the value and the position is the
/// slider's own and was not read: gap).
pub fn handle_rect(scroll: usize, last: usize) -> [f32; 4] {
    let frac = if last == 0 { 0.0 } else { scroll.min(last) as f32 / last as f32 };
    let travel = (SLIDER[2] - SLIDER[3]) - 2.0 * HANDLE_MARGIN - HANDLE_H;
    let top = SLIDER[2] - HANDLE_MARGIN - frac * travel;
    [SLIDER[0], SLIDER[1], top, top - HANDLE_H]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::screen::Fit;

    /// R20a: the bar background is px 69.6..1210.4 x 5.6..37.6 at 1280 x 720; the slider px 1167.2..1181.6 x 197.6..650.4.
    #[test]
    fn bar_and_slider_land_on_the_specs_pixels() {
        let fit = Fit::new((1280.0, 720.0));
        let r = fit.rect(BAR_BG);
        let near = |a: f32, b: f32| (a - b).abs() < 0.05;
        assert!(near(r[0], 69.6) && near(r[0] + r[2], 1210.4) && near(r[1], 5.6) && near(r[1] + r[3], 37.6), "{r:?}");
        let s = fit.rect(SLIDER);
        assert!(near(s[0], 1167.2) && near(s[0] + s[2], 1181.6) && near(s[1], 197.6) && near(s[1] + s[3], 650.4), "{s:?}");
        // The measured handle at the list top: rows 200..222 (23 px).
        let h = fit.rect(handle_rect(0, 5));
        assert!(near(h[3], 23.0) && (h[1] - 199.2).abs() < 0.5, "{h:?}");
    }

    /// R20a: from Career Selection the group starts at 62 after the 17..61 home button; the first-run form has no home.
    #[test]
    fn history_follows_the_return_screen() {
        let a = bar_layout(true, 96.0, 70.0);
        assert_eq!(a.home, Some([17.0, 61.0]));
        assert_eq!(a.sep_first, [62.0, 78.0]);
        assert_eq!(a.prev, Some([78.0, 184.0]));
        let b = bar_layout(false, 96.0, 70.0);
        assert!(b.home.is_none() && b.prev.is_none());
        assert_eq!(b.sep_first, [17.0, 33.0]);
    }

    #[test]
    fn slider_only_when_faces_scroll() {
        assert!(!slider_shown(3, 3));
        assert!(slider_shown(4, 3));
    }
}
