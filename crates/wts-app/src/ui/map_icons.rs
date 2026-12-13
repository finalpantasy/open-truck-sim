//! Map icons by zoom mode and the road shields (gps-map-draw.md sections 11.4, 11.5 and 12, rows GPS-SH1 to SH3, GPS-IC1 to IC4,
//! GPS-BM1 to BM3, GPS-CS1 and GPS-SO1).
//!
//! A shield is a MapOverlay item (type 0x12) with a `look` token; its art is `/material/ui/map/road/road_<look>.mat`, drawn
//! centred on the item's node, with no spacing, snapping, declutter or depth scaling. This file holds the rules that decide
//! whether an item is considered and how big its icon is; `map.rs` draws them on the mini-map and the world map and `gps.rs`
//! on the cab screen.
//!
//! Open (each named, none filled in):
//! - RUN GPS-ITEM-TREE-ORDER: draw order is the item-pass visit order (GPS-SO1) with no sort; how the two spatial trees order
//!   their children and leaf arrays is unread, so which of two overlapping shields lies on top is not reproducible. Shields
//!   are drawn in [`wts_nav::build::map_overlays`] order, the order the map files store them: the data order, not a rule.
//! - RUN GPS-DISCOVERED: the per-item discovered state is not tracked, so a secret overlay (flag bit 16) never draws.
//! - RUN GPS-CAB-SHIELD-PX: one capture of the cab target with a highway shield to confirm the 20 px square (GPS-CS1).
//! - Landmark overlays (type 4), company, city and service icons use their own art lists, not read; only the sizes and
//!   the gating bits are here.
//! - The 183 looks with no `road_<look>` material draw nothing (G-SH2).

/// `map_items_flags[mode]` of `/def/map_data.sii` (ATS), modes 0 to 7 (GPS-IC1).
pub const MAP_ITEMS_FLAGS: [u32; 8] = [0x0F68_5FFF, 0x0F68_5FFF, 0x0F68_5FFF, 0x0F68_5FFF, 0x0F68_5FAF, 0x0F68_5FAF, 0x0F68_5487, 0x0C48_1402];
/// `icon_size` per mode (both components equal), layout units.
pub const ICON_SIZE: [f32; 8] = [13.0, 10.0, 10.0, 8.0, 15.0, 12.0, 10.0, 10.0];
/// `city_icon_size` per mode; mode 7 differs from `icon_size`.
pub const CITY_ICON_SIZE: [f32; 8] = [13.0, 10.0, 10.0, 8.0, 15.0, 12.0, 10.0, 15.0];
/// `company_icon_size` (w, h) per mode; (0, 0) means no company icon.
pub const COMPANY_ICON_SIZE: [[f32; 2]; 8] = [[32.0, 8.0], [20.0, 5.0], [0.0, 0.0], [0.0, 0.0], [60.0, 15.0], [40.0, 10.0], [16.0, 4.0], [16.0, 4.0]];

/// Item flag word bit 16: secret overlay.
pub const FLAG_SECRET: u32 = 1 << 16;
/// Item state bit 25: hidden on the UI map. It is runtime state, clear for every item we have.
pub const STATE_UI_HIDDEN: u32 = 1 << 25;

/// Overlay types (the item flag word's low byte).
pub const OVERLAY_ROAD: u8 = 0;
pub const OVERLAY_PARKING: u8 = 1;
pub const OVERLAY_LANDMARK: u8 = 4;

/// Looks whose icon is not the plain `road_<look>` quad: the weigh station icon uses its own list (kind 0x13).
const OWN_LIST_LOOKS: [&str; 1] = ["weigh_ico"];

/// A kind of map item, by the item type the game uses (GPS-IC1, corrected by GPS-IC2 and IC3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// Item type 3.
    Road,
    /// Item type 4 (parking and special prefab icons).
    Prefab,
    Company,
    /// Service by type: gas 0, repair 1, dealer 2, recruitment 5, weigh and category scale 7 and 8.
    Service(u8),
    Overlay,
    /// Item type 0x13.
    Type13,
    /// A city: item type 0xc, queues kind 10 and uses `city_icon_size` (GPS-IC2).
    City,
    /// Item type 0x22, a midpoint marker whose name is unread: the mask 0x2800080 is its test (GPS-IC2), not the cities'.
    Midpoint,
    /// Item type 0x25.
    Type25,
    MapArea,
    /// Item type 0x2e.
    Type2e,
}

/// The second widget flag word that road items (bit 0) and prefab icons (bit 1) read. The constructor sets it to all ones and no
/// map-widget code changes it, so both always pass this gate at every mode (GPS-IC3).
pub const ROAD_PREFAB_WORD: u32 = u32::MAX;

/// Stock `ui_map_always_draw_city` (GPS-IC4) [data].
pub const UI_MAP_ALWAYS_DRAW_CITY: bool = true;
/// Item flag bit 23 of a road item (GPS-IC4).
pub const ROAD_FLAG_23: u32 = 1 << 23;

/// The widget-flag bits that let an item of `kind` be considered at all, as a mask. `None` for a service type that is not listed.
/// The word the mask applies to is [`kind_word`].
pub fn kind_mask(kind: ItemKind) -> Option<u32> {
    Some(match kind {
        ItemKind::Road | ItemKind::Overlay | ItemKind::MapArea => 1 << 0,
        ItemKind::Prefab => 1 << 1,
        ItemKind::Company => 1 << 9,
        ItemKind::Service(0) => (1 << 2) | (1 << 24),
        ItemKind::Service(1) => 1 << 3,
        ItemKind::Service(2) => 1 << 5,
        ItemKind::Service(5) => 1 << 11,
        ItemKind::Service(7 | 8) => 1 << 14,
        ItemKind::Service(_) => return None,
        ItemKind::Type13 => 1 << 8,
        ItemKind::City => 1 << 1,
        ItemKind::Midpoint => 0x0280_0080,
        ItemKind::Type25 => 1 << 18,
        ItemKind::Type2e => 1 << 21,
    })
}

/// The flag word `kind` is tested against at `mode`: roads and prefab icons read the second word, which never changes (GPS-IC3);
/// every other kind reads `map_items_flags[mode] | runtime`.
pub fn kind_word(mode: usize, runtime: u32, kind: ItemKind) -> u32 {
    match kind {
        ItemKind::Road | ItemKind::Prefab => ROAD_PREFAB_WORD,
        _ => MAP_ITEMS_FLAGS[mode.min(7)] | runtime,
    }
}

/// Whether an item of `kind` is considered at `mode` (0 to 7). The always-show test of the game is driven only by debug console
/// variables that are 0 in play, so it is off here (GPS-IC3).
pub fn kind_on(mode: usize, runtime: u32, kind: ItemKind) -> bool {
    kind_mask(kind).is_some_and(|m| kind_word(mode, runtime, kind) & m != 0)
}

/// GPS-IC4: a road item whose own flag bit 23 is set is hidden when the widget byte "mode is not 7, or
/// `ui_map_always_draw_city`" is 0. Stock keeps that byte at 1, so nothing is hidden.
pub fn road_hidden_by_city_rule(mode: usize, item_flags: u32) -> bool {
    let byte = mode != 7 || UI_MAP_ALWAYS_DRAW_CITY;
    item_flags & ROAD_FLAG_23 != 0 && !byte
}

/// The world map's modes (GPS-BM1): an index into every per-mode array. The mini-map uses 0 to 3.
pub const WORLD_MODES: std::ops::RangeInclusive<usize> = 4..=7;

/// GPS-BM2: the mode the world map starts in: the saved `g_world_map_zoom` when it is 4 to 7, else 7 (the whole map). A new
/// profile stores 0.
pub fn world_start_mode(saved: i64) -> usize {
    match usize::try_from(saved) {
        Ok(m) if WORLD_MODES.contains(&m) => m,
        _ => 7,
    }
}

/// GPS-BM3: the zoom-in button (id 300) goes one mode down, only above mode 4.
pub fn world_zoom_in(mode: usize) -> usize {
    if mode > 4 { mode - 1 } else { mode }
}

/// GPS-BM3: the zoom-out button (id 310) goes one mode up, only below mode 7.
pub fn world_zoom_out(mode: usize) -> usize {
    if mode < 7 { mode + 1 } else { mode }
}

/// GPS-CS1: the cab screen shows map mode 1 in a 256 x 256 layout window at one target pixel per layout unit.
pub const CAB_MODE: usize = 1;
pub const CAB_PX_PER_UNIT: f32 = 1.0;

/// What the game's own item sizes say a kind uses at `mode`, layout units (w, h): cities the city size, companies the
/// company pair, every other icon `icon_size` (GPS-IC1).
pub fn icon_half_units(mode: usize, kind: ItemKind) -> [f32; 2] {
    let m = mode.min(7);
    match kind {
        ItemKind::City => [CITY_ICON_SIZE[m]; 2],
        ItemKind::Company => COMPANY_ICON_SIZE[m],
        _ => [ICON_SIZE[m]; 2],
    }
}

/// Pixel size (w, h) of an icon quad: twice the half extent times `px` pixels per layout unit (GPS-SH3). A company icon of
/// the zero pair has no size.
pub fn icon_px(mode: usize, kind: ItemKind, px: f32) -> [f32; 2] {
    let h = icon_half_units(mode, kind);
    [2.0 * h[0] * px, 2.0 * h[1] * px]
}

/// The overlay type of an item: the flag word's low byte.
pub fn overlay_type(flags: u32) -> u8 {
    (flags & 0xFF) as u8
}

/// GPS-SH1, the part of the queue test that reads the item and the widget (the map box test is the caller's): the widget's
/// bit 0 is set at `mode`, the item's own hide bit `17 + mode` is clear, the UI hides nothing, and a secret overlay shows
/// only once discovered. `discovered` is `None` while the state is not tracked: a secret overlay then stays hidden.
pub fn overlay_queued(mode: usize, runtime: u32, flags: u32, state: u32, discovered: Option<bool>) -> bool {
    let m = mode.min(7);
    if state & STATE_UI_HIDDEN != 0 || !kind_on(m, runtime, ItemKind::Overlay) || flags & (1 << (17 + m)) != 0 {
        return false;
    }
    flags & FLAG_SECRET == 0 || discovered == Some(true)
}

/// Whether the overlay draws the `road_<look>` quad: type 0 (road name or marker icon) whose look has no own list. Types
/// 1 to 4 (parking, queues, user text, landmark) and the weigh station icon use other art.
pub fn is_road_shield(flags: u32, look: &str) -> bool {
    overlay_type(flags) == OVERLAY_ROAD && !look.is_empty() && !OWN_LIST_LOOKS.contains(&look)
}

/// The material of a shield.
pub fn shield_material(look: &str) -> String {
    format!("/material/ui/map/road/road_{look}.mat")
}

/// Alpha of a shield: the widget's bit 0 gives value 1, mapped by (v - 0.3) x 1.4286 to 1.0 (hud-complete.md 4.8), 0 when clear.
pub fn shield_alpha(mode: usize) -> f32 {
    if MAP_ITEMS_FLAGS[mode.min(7)] & 1 != 0 { (1.0 - 0.3) * 1.4286 } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_and_sizes_per_mode_match_the_spec_rows() {
        assert_eq!(MAP_ITEMS_FLAGS, [0x0F685FFF, 0x0F685FFF, 0x0F685FFF, 0x0F685FFF, 0x0F685FAF, 0x0F685FAF, 0x0F685487, 0x0C481402]);
        assert_eq!(ICON_SIZE, [13.0, 10.0, 10.0, 8.0, 15.0, 12.0, 10.0, 10.0]);
        assert_eq!(CITY_ICON_SIZE[7], 15.0);
        assert_eq!(COMPANY_ICON_SIZE[2], [0.0, 0.0]);
        assert_eq!(COMPANY_ICON_SIZE[4], [60.0, 15.0]);
    }

    #[test]
    fn shield_size_is_twice_icon_size_times_px_per_unit() {
        // 15.9 px at mode 1 and 23.8 px at mode 4 at 0.794 px per unit (hud-complete.md 4.8).
        assert!((icon_px(1, ItemKind::Overlay, 0.794)[0] - 15.88).abs() < 0.01);
        assert!((icon_px(4, ItemKind::Overlay, 0.794)[1] - 23.82).abs() < 0.01);
        assert_eq!(icon_px(2, ItemKind::Company, 1.0), [0.0, 0.0]);
        assert_eq!(icon_px(7, ItemKind::City, 1.0), [30.0, 30.0]);
        assert_eq!(icon_px(7, ItemKind::Prefab, 1.0), [20.0, 20.0]);
    }

    #[test]
    fn kind_bits_gate_by_mode() {
        // Mode 6 turns bit 0 on (roads) but not bit 9 (companies) or 3 (repair); bits 4 and 6 are off at modes 4 and 5.
        assert!(kind_on(6, 0, ItemKind::Road));
        assert!(!kind_on(6, 0, ItemKind::Company));
        assert!(!kind_on(6, 0, ItemKind::Service(1)));
        assert!(kind_on(0, 0, ItemKind::Company));
        // Gas takes bit 2 or 24: on at mode 6 through bit 2.
        assert!(kind_on(6, 0, ItemKind::Service(0)));
        // A city is type 0xc, gated by bit 1, set in all eight words (GPS-IC2): on at every mode including 7.
        assert!((0..8).all(|m| kind_on(m, 0, ItemKind::City)));
        assert_eq!(kind_mask(ItemKind::City), Some(1 << 1));
        // The mask 0x2800080 (bits 7, 23, 25) is the midpoint marker's, type 0x22: on at modes 0 to 6, none at mode 7.
        assert_eq!(kind_mask(ItemKind::Midpoint), Some(0x0280_0080));
        assert!((0..7).all(|m| kind_on(m, 0, ItemKind::Midpoint)));
        assert!(!kind_on(7, 0, ItemKind::Midpoint));
        // Roads and prefab icons read the second word, which no mode changes (GPS-IC3), so they pass at mode 7 too.
        assert!((0..8).all(|m| kind_on(m, 0, ItemKind::Road) && kind_on(m, 0, ItemKind::Prefab)));
        // Mode 7 (0x0C481402): bit 0 is clear, so no overlay or map area; a runtime flag adds the bit.
        assert!(!kind_on(7, 0, ItemKind::Overlay));
        assert!(!kind_on(7, 0, ItemKind::MapArea));
        assert!(kind_on(7, 1, ItemKind::Overlay), "a runtime flag adds the bit");
        assert_eq!(kind_mask(ItemKind::Service(3)), None);
        assert!(!kind_on(0, 0, ItemKind::Service(3)));
    }

    #[test]
    fn an_overlay_hides_by_its_own_zoom_bit() {
        for mode in 0..7 {
            assert!(overlay_queued(mode, 0, 0, 0, None), "mode {mode}");
            assert!(!overlay_queued(mode, 0, 1 << (17 + mode), 0, None), "mode {mode} hide bit");
            // Another mode's bit does not hide it here.
            assert!(overlay_queued(mode, 0, 1 << (17 + (mode + 1) % 7), 0, None) || (mode + 1) % 7 == mode);
        }
    }

    #[test]
    fn nothing_queues_at_mode_7_and_ui_hidden_never_does() {
        assert!(!overlay_queued(7, 0, 0, 0, None));
        assert!(!overlay_queued(1, 0, 0, STATE_UI_HIDDEN, None));
    }

    #[test]
    fn a_secret_overlay_needs_discovery_and_is_hidden_while_untracked() {
        assert!(!overlay_queued(1, 0, FLAG_SECRET, 0, None));
        assert!(!overlay_queued(1, 0, FLAG_SECRET, 0, Some(false)));
        assert!(overlay_queued(1, 0, FLAG_SECRET, 0, Some(true)));
        // The low byte (type) does not disturb the secret bit.
        assert!(!overlay_queued(1, 0, FLAG_SECRET | 4, 0, None));
    }

    #[test]
    fn only_type_0_with_a_plain_look_draws_the_road_quad() {
        assert!(is_road_shield(0, "ca_r58"));
        assert!(is_road_shield(0x0002_0000, "is80"));
        assert!(!is_road_shield(OVERLAY_LANDMARK as u32, "ca_r58"));
        assert!(!is_road_shield(OVERLAY_PARKING as u32, "ca_r58"));
        assert!(!is_road_shield(0, "weigh_ico"));
        assert!(!is_road_shield(0, ""));
        assert_eq!(overlay_type(0x0003_0004), 4);
        assert_eq!(shield_material("ca_r58"), "/material/ui/map/road/road_ca_r58.mat");
    }

    #[test]
    fn the_city_rule_never_hides_a_road_with_the_stock_variable() {
        // GPS-IC4: the byte is 1 at every mode while ui_map_always_draw_city is true.
        assert!(UI_MAP_ALWAYS_DRAW_CITY);
        for m in 0..8 {
            assert!(!road_hidden_by_city_rule(m, ROAD_FLAG_23), "mode {m}");
            assert!(!road_hidden_by_city_rule(m, 0));
        }
    }

    #[test]
    fn the_world_map_starts_at_the_saved_mode_or_the_whole_map() {
        // GPS-BM2.
        for m in 4..=7 {
            assert_eq!(world_start_mode(m), m as usize);
        }
        for bad in [0, 1, 3, 8, -1, 100] {
            assert_eq!(world_start_mode(bad), 7, "saved {bad}");
        }
    }

    #[test]
    fn the_zoom_buttons_step_one_mode_within_4_to_7() {
        // GPS-BM3: zoom in is mode - 1 above 4, zoom out is mode + 1 below 7.
        assert_eq!([4, 5, 6, 7].map(world_zoom_in), [4, 4, 5, 6]);
        assert_eq!([4, 5, 6, 7].map(world_zoom_out), [5, 6, 7, 7]);
        // Mode 4 to 7 pick icon_size 15, 12, 10, 10 (GPS-BM1).
        assert_eq!(WORLD_MODES.map(|m| ICON_SIZE[m]).collect::<Vec<_>>(), [15.0, 12.0, 10.0, 10.0]);
    }

    #[test]
    fn a_cab_shield_is_twice_the_mode_1_icon_size_at_one_pixel_per_unit() {
        // GPS-CS1: 2 x 10 x 1.0 = 20 px square on the 256 px target.
        assert_eq!(CAB_MODE, 1);
        assert_eq!(icon_px(CAB_MODE, ItemKind::Overlay, CAB_PX_PER_UNIT), [20.0, 20.0]);
    }

    #[test]
    fn shield_alpha_follows_bit_zero() {
        assert!((shield_alpha(0) - 1.0).abs() < 1e-3);
        assert!((shield_alpha(6) - 1.0).abs() < 1e-3);
        assert_eq!(shield_alpha(7), 0.0);
    }
}
