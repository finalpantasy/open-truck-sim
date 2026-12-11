//! The title screen's side widgets 1088 (profile), 1032 (offline notice), 1030, stacked top-down (firstjob A 2.1 step 3.3).

use super::menu_main::{MainAction, MainMenu};

/// The gap between the stacked side widgets (A 2.1 step 3.3: only the first of -10, -12, -14 is used, for all three).
pub const WIDGET_GAP: f32 = 10.0;
/// Height of widget 1088: 100 design units, 128 for an invalid profile (A 2.4).
pub const WIDGET_H: f32 = 100.0;
pub const WIDGET_H_INVALID: f32 = 128.0;

/// Tops (y up) of widgets stacked top-down from `first_top`: each visible one sits below the previous with a gap of
/// 10; an invisible one takes no room. `items` are (height, visible).
pub fn stack_tops(first_top: f32, items: &[(f32, bool)]) -> Vec<f32> {
    let mut top = first_top;
    items
        .iter()
        .map(|&(h, vis)| {
            let at = top;
            if vis {
                top = at - h - WIDGET_GAP;
            }
            at
        })
        .collect()
}

impl MainMenu {
    /// Stacks 1088, 1032, 1030 from the top of 1088.
    pub fn stack_widgets(&mut self, invalid: bool) {
        let ids = [1088, 1032, 1030];
        let top = self.screen.item_mut(1088).map_or(0.0, |i| i.coords[2]);
        let items: Vec<(f32, bool)> = ids
            .iter()
            .map(|&id| self.screen.item_mut(id).map_or((0.0, false), |i| (if id == 1088 { if invalid { WIDGET_H_INVALID } else { WIDGET_H } } else { i.coords[2] - i.coords[3] }, i.visible)))
            .collect();
        for (k, id) in ids.iter().enumerate() {
            let t = stack_tops(top, &items)[k];
            if let Some(i) = self.screen.item_mut(*id) {
                i.coords[2] = t;
                i.coords[3] = t - items[k].0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2.1 step 3.3: 1088 at the top, 1032 below it with a gap of 10, a hidden widget takes no room.
    /// firstjob-complete A 2.1.
    #[test]
    fn side_widgets_stack_with_a_gap_of_ten() {
        let t = stack_tops(880.0, &[(WIDGET_H, true), (60.0, true), (40.0, true)]);
        assert_eq!(t, [880.0, 770.0, 700.0]);
        let t = stack_tops(880.0, &[(WIDGET_H_INVALID, true), (60.0, false), (40.0, true)]);
        assert_eq!(t, [880.0, 742.0, 742.0]);
    }

    /// A 2.4: the widget column is 325 units wide at x 1085..1410, which is 932..1192 px at 1280 x 720 (measured), 130 units each way.
    #[test]
    fn widget_spans_932_to_1192_px() {
        let fit = super::super::screen::Fit::new((1280.0, 720.0));
        let r = fit.rect([1085.0, 1410.0, 880.0, 780.0]);
        assert_eq!((r[0].round(), (r[0] + r[2]).round()), (932.0, 1192.0));
    }

    /// A 2.3: 1088 opens Career Selection (as 1004), 1032 dismisses.
    #[test]
    fn widget_buttons() {
        assert_eq!(MainMenu::act(1088), Some(MainAction::Careers));
        assert_eq!(MainMenu::act(1032), Some(MainAction::Dismiss));
    }
}
