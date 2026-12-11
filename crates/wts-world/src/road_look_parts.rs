//! Which template parts of a road side are drawn (roads-complete.md R5.1-R5.3), as pure functions over part names.
//!
//! R5.1 the current variant's visibility table; R5.2 plus the parts named in the item's own add list (the look's
//! `add_parts_*` lists are the editor menu only and never reach here); R5.3 never a collision part.
//!
//! Stubs (open rules, each with its RUN id):
//! - O4 (R5.4, RUN RL-2 in `road-template-parts.md`): the overlay scheme pick is open, so no overlay part is drawn,
//!   whether the variant table or the add list names it.
//! - O13 (R5.5, RUN RD-3): an add-list name the model lacks is skipped silently.
//! - O8 (R6.2): the collision name test is the editor's list; for road templates that is `coll`, `coll_*`, `collpart*`,
//!   `collp*`, all of which start with `coll`. The curve-only names (`*_c`, `*col`, `col5`, `col15`, `*_col`) belong to
//!   curve items (batch 4/5) and are not tested here.

/// Whether a road template part is a collision part (R6.2 road-template names; O8 open for the engine's own test).
pub fn is_collision_part(name: &str) -> bool {
    name.starts_with("coll")
}

/// Whether a part is an overlay part (`_a`..`_z`, `_a0`.., `_aa0`.., `_bb*`, `_cc*`, `_d0`..`_d9`, `_f*`, `_n*`: one or
/// two lowercase letters after an underscore, then digits; R5.4 list). Switched on only by the open O4 scheme.
pub fn is_overlay_part(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('_') else { return false };
    let letters = rest.trim_end_matches(|c: char| c.is_ascii_digit());
    (1..=2).contains(&letters.len()) && letters.bytes().all(|b| b.is_ascii_lowercase())
}

/// The part indices drawn for one side (R5.1-R5.3), in part order.
/// `visible` is the current variant's visibility row (a part past its end shows, as `Model::shows`); `names` are the
/// model's part names; `add` are the item's own add-list names. Add names the model lacks are skipped (O13 stub).
pub fn drawn_parts(visible: &[bool], names: &[&str], add: &[&str]) -> Vec<usize> {
    names
        .iter()
        .enumerate()
        .filter(|(i, n)| {
            let shown = visible.get(*i).copied().unwrap_or(true) || add.contains(n);
            shown && !is_collision_part(n) && !is_overlay_part(n)
        })
        .map(|(i, _)| i)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collision_names_never_drawn_even_when_added_or_visible() {
        let names = ["vis", "coll", "coll_rmb", "collpart1", "collp2"];
        assert_eq!(drawn_parts(&[true; 5], &names, &["coll_rmb", "coll"]), vec![0]);
    }

    #[test]
    fn variant_row_picks_parts_and_add_list_adds_more() {
        // us_1-1_country_1 example: `rmb` and `rmb_c` show only on items that list them (R5.2).
        let names = ["vis", "rmb", "rmb_c", "tran"];
        let row = [true, false, false, true];
        assert_eq!(drawn_parts(&row, &names, &[]), vec![0, 3]);
        assert_eq!(drawn_parts(&row, &names, &["rmb", "rmb_c"]), vec![0, 1, 2, 3]);
    }

    #[test]
    fn missing_add_name_is_skipped_silently() {
        let names = ["vis", "rmb"];
        assert_eq!(drawn_parts(&[true, false], &names, &["nosuch"]), vec![0]);
    }

    #[test]
    fn overlay_parts_draw_none_until_o4() {
        for n in ["_a", "_z", "_a0", "_aa0", "_bb1", "_cc2", "_d9", "_f", "_n3"] {
            assert!(is_overlay_part(n), "{n}");
        }
        for n in ["vis", "tran", "_abc", "_", "rmb_c", "_A"] {
            assert!(!is_overlay_part(n), "{n}");
        }
        let names = ["vis", "_a0", "_bb1"];
        assert_eq!(drawn_parts(&[true; 3], &names, &["_a0"]), vec![0]);
    }

    #[test]
    fn row_shorter_than_parts_shows_the_rest() {
        assert_eq!(drawn_parts(&[false], &["a", "b"], &[]), vec![1]);
    }
}
