//! Readers for the player's own game files. Nothing here writes into the game
//! folder or copies game data into this repository.
//!
//! - [`vfs`]: HashFS v2 archives, memory-mapped, including packed textures.
//! - [`model`]: `.pmd` (model descriptor) and `.pmg` (geometry).
//! - [`locator`]: attachment points of a `.pmg`.
//! - [`material`]: `.mat` text materials.
//! - [`texture`]: `.tobj` + `.dds` and packed archive textures.
//! - [`defs`]: the `.sii` world definitions the map refers to.
//! - [`stock`]: runs the map readers over a whole stock map (a check, no output files).
//! - Map sectors come from `rw_scsmap` (re-exported as [`map`]), `.sii`
//!   units and prefab descriptors from `rw_catalog` ([`sii`], [`ppd`]).

pub mod anim;
pub mod cache_root;
pub mod collision;
pub mod defs;
pub mod locator;
pub mod material;
pub mod material_clamps;
pub mod mod_conflicts;
pub mod modpack;
pub mod stock;
pub mod mod_mount;
pub mod model;
pub mod texture;
pub mod vfs;

pub use rw_catalog::ppd;
pub use rw_catalog::sii;
pub use rw_scsmap as map;

/// Packs a token (up to 12 characters of `0-9a-z_`) the way the game's files
/// store names: base 38, first character in the lowest digit.
pub fn token(text: &str) -> u64 {
    const CHARS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz_";
    let mut value = 0u64;
    let mut scale = 1u64;
    for c in text.bytes() {
        let digit = CHARS.iter().position(|&x| x == c).map_or(0, |p| p as u64 + 1);
        value = value.wrapping_add(digit.wrapping_mul(scale));
        scale = scale.wrapping_mul(38);
    }
    value
}

/// Item flag bit 16 on a model item, bit 4 on a prefab item: optional `_` part names are reduced before they are
/// looked up in the item's part list (`A:/dev/wts-re/specs/prefab-vegetation.md` 2.2 and 2.5, `format-unknowns.md` A.8).
pub const MODEL_REDUCE_PARTS: u32 = 1 << 16;
pub const PREFAB_REDUCE_PARTS: u32 = 1 << 4;

/// A part name as the part list is matched against it when the reduce bit is set: a first-four-characters `_col`
/// becomes `_`, otherwise a trailing `_c<digit>` is dropped, otherwise the name is unchanged.
pub fn reduced_part_name(name: &str) -> String {
    if let Some(rest) = name.strip_prefix("_col") {
        return format!("_{rest}");
    }
    match name.as_bytes() {
        [.., b'_', b'c', d] if d.is_ascii_digit() => name[..name.len() - 3].to_string(),
        _ => name.to_string(),
    }
}

/// What an item's part list switches on. With the reduce bit clear: the list as it is. With it set: every optional part
/// name that reduces to a listed name, so `_stand` also brings `_colstand` and `_stand_c1`; a listed name that does
/// not reduce to itself (`_colfence`) matches nothing. Matching against the result is then a plain `contains`.
/// Collision parts are in the result; drawing skips them.
pub fn optional_parts(list: &[u64], reduce: bool) -> Vec<u64> {
    if !reduce {
        return list.to_vec();
    }
    let mut out = Vec::new();
    for &t in list {
        let text = token_text(t);
        if !text.starts_with('_') {
            out.push(t);
            continue;
        }
        if reduced_part_name(&text) == text {
            out.push(t);
        }
        if !text.starts_with("_col") {
            out.extend((0..10).map(|d| token(&format!("{text}_c{d}"))));
            out.push(token(&format!("_col{}", &text[1..])));
        }
    }
    out
}

/// The text of a packed token.
pub fn token_text(value: u64) -> String {
    rw_catalog::token_text(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduced_names_follow_the_spec() {
        for (name, want) in [("_colstand", "_stand"), ("_colmount1", "_mount1"), ("_logo_c1", "_logo"), ("_coll_awning", "_l_awning"), ("_front", "_front"), ("part2", "part2"), ("_colx_c1", "_x_c1")] {
            assert_eq!(reduced_part_name(name), want, "{name}");
        }
    }

    #[test]
    fn a_listed_name_brings_its_collision_part_and_colour_copies_only_with_the_bit() {
        let list = [token("_ldrleg"), token("_colfence")];
        assert_eq!(optional_parts(&list, false), list);
        let on = optional_parts(&list, true);
        for name in ["_ldrleg", "_colldrleg", "_ldrleg_c1", "_ldrleg_c9"] {
            assert!(on.contains(&token(name)), "{name}");
        }
        // `_colfence` reduces to `_fence`, which is not itself listed.
        assert!(!on.contains(&token("_colfence")) && !on.contains(&token("_fence")));
    }

    #[test]
    fn token_round_trip() {
        for t in ["visible", "us_tmpl11", "coll", "a_b_9"] {
            assert_eq!(super::token_text(super::token(t)), t);
        }
    }
}
