//! Rules: economy-complete.md A 4.9, A 4.10, A 4.11, A29, A30, A31, A32, A33, A35, A37.
//! Pure helpers of the offer generator: node flags, country and length validity of a trailer def, and the units
//! calculator. The data (nodes, defs, country limits) and the random draw are inputs.

/// Length code of a node flag word (economy-complete.md A29, A 4.9): `((flags >> 4) & 15) + 14`. 29 = any length.
pub fn node_length_code(flags: u32) -> u32 {
    ((flags >> 4) & 15) + 14
}

/// Trailer type of a node flag word (economy-complete.md A30, A 4.9): the high 16 bits.
pub fn node_trailer_type(flags: u32) -> u32 {
    flags >> 16
}

/// Node flag bit 2 (economy-complete.md A 4.10 step 3, A33): marks a source-side node.
pub const NODE_SOURCE: u32 = 4;

/// Does a node trailer type accept a body type (economy-complete.md A31, A 4.9 table)?
pub fn type_accepts_body(node_type: u32, body_type: &str) -> bool {
    let list: &[&str] = match node_type {
        0 => return true,
        1 => &["curtainside", "dryvan", "insulated", "refrigerated"],
        2 => &["chemtank", "foodtank", "fueltank", "gastank"],
        3 => &["bulkfeed", "dumper", "chipvan", "hopper", "silo"],
        4 => &["flatbed", "flatbed_brck", "flatbed_cont", "dropdeck", "inloader", "lowboy", "lowbed", "log", "container"],
        5 => &["livestock"],
        6 => &["log"],
        _ => return false,
    };
    list.contains(&body_type)
}

/// One node's length fit (A29, A 4.9).
pub fn length_fits(flags: u32, def_length: f32) -> bool {
    let code = node_length_code(flags);
    code == 29 || code as f32 >= def_length
}

/// Source node length fit (economy-complete.md A33, A 4.10 step 3): some node with bit 2 set has length code 29 or
/// at least the def length.
pub fn source_length_fits(node_flags: &[u32], def_length: f32) -> bool {
    node_flags.iter().any(|&f| f & NODE_SOURCE != 0 && length_fits(f, def_length))
}

/// Destination node length fit (economy-complete.md A 4.10 step 3): some node without bit 2 fits.
pub fn destination_length_fits(node_flags: &[u32], def_length: f32) -> bool {
    node_flags.iter().any(|&f| f & NODE_SOURCE == 0 && length_fits(f, def_length))
}

/// Country rules of a def's `country_validity` list (economy-complete.md A32, A 4.10 step 1). Empty list = no rule.
pub fn country_valid(list: &[&str], source: &str, dest: &str) -> bool {
    if list.is_empty() {
        return true;
    }
    let has = |c: &str| list.contains(&c);
    if !has(source) || !has(dest) {
        return false;
    }
    let both_or_neither = |set: &[&str]| set.contains(&source) == set.contains(&dest);
    if !both_or_neither(&["spain", "portugal"]) {
        return false;
    }
    if source != "germany" && dest != "germany" && !both_or_neither(&["denmark", "finland", "norway", "sweden"]) {
        return false;
    }
    both_or_neither(&["oklahoma"])
}

/// Trailer def validity (economy-complete.md A32, A 4.10): country rules, then def length <= 0 is valid, else the
/// source node check (skipped when `skip_source`) and the destination node check.
pub fn def_valid(
    list: &[&str],
    source: &str,
    dest: &str,
    def_length: f32,
    source_nodes: &[u32],
    dest_nodes: &[u32],
    skip_source: bool,
) -> bool {
    if !country_valid(list, source, dest) {
        return false;
    }
    if def_length <= 0.0 {
        return true;
    }
    (skip_source || source_length_fits(source_nodes, def_length)) && destination_length_fits(dest_nodes, def_length)
}

/// Country mass limit for an axle count (economy-complete.md A37, A 4.11 step 4): entry `clamp(axles - 2, 0, len - 1)`;
/// an empty list means no limit.
pub fn country_mass_limit(per_axle_count: &[f32], axles: i32) -> Option<f32> {
    if per_axle_count.is_empty() {
        return None;
    }
    Some(per_axle_count[(axles - 2).clamp(0, per_axle_count.len() as i32 - 1) as usize])
}

/// Fill-ratio entry of the economy for a body type (economy-complete.md A 4.11 step 5).
#[derive(Clone, Copy, Debug)]
pub struct FillRange {
    pub min: f32,
    pub max: f32,
}

/// Inputs of the units calculator (economy-complete.md A35, A 4.11).
pub struct UnitsIn<'a> {
    /// The cargo's `body_types` contains the def's body type.
    pub body_type_ok: bool,
    pub def_volume: f32,
    pub unit_volume: f32,
    pub gross_limit: f32,
    pub body_mass: f32,
    pub chassis_mass: f32,
    pub unit_mass: f32,
    /// Cargo is overweight, or a country is missing: the country limit does not apply.
    pub skip_country_limit: bool,
    /// Exemption flag set (cargo market) and units == 1.
    pub exempt_single: bool,
    pub def_axles: i32,
    pub context_axles: i32,
    pub context_extra_mass: f32,
    /// Mass-limit lists of the source and destination countries.
    pub limits: [&'a [f32]; 2],
    /// Fill from the context; > 0 is used as is.
    pub context_fill: f32,
    /// The economy's fill-ratio entry for the def's body type, if any.
    pub fill_range: Option<FillRange>,
}

/// Units calculator (economy-complete.md A35, A 4.11). `draw(min, max)` returns the stock draw in [min, max) from the
/// economy fill generator; it is called only when a range with min < max is looked up. Returns (units, fill ratio).
pub fn units_for(i: &UnitsIn, mut draw: impl FnMut(f32, f32) -> f32) -> (u32, f32) {
    if !i.body_type_ok {
        return (0, 0.0);
    }
    let uv = if i.unit_volume <= 0.0 { 1.0 } else { i.unit_volume };
    let by_volume = if i.def_volume < uv { 0.0 } else { (i.def_volume / uv).trunc() };
    let cap = i.gross_limit - (i.body_mass + i.chassis_mass);
    let um = if i.unit_mass <= 0.0 { 1.0 } else { i.unit_mass };
    let by_mass = if cap < um { 0.0 } else { (cap / um).trunc() };
    let mut units = by_volume.min(by_mass);
    if !(i.skip_country_limit || (i.exempt_single && units == 1.0)) {
        let axles = i.def_axles + i.context_axles;
        let limit = i.limits.iter().filter_map(|l| country_mass_limit(l, axles)).reduce(f32::min);
        if let Some(limit) = limit {
            let avail = limit - (i.body_mass + i.chassis_mass + i.context_extra_mass);
            // Divides by the raw cargo mass (owner correction 12-10, oracle table_econ2_jobs): a mass of 0 or less gives 0.
            let by_limit = if i.unit_mass <= 0.0 || um > avail { 0.0 } else { (avail / um).trunc() };
            units = units.min(by_limit);
        }
    }
    let fill = if i.context_fill > 0.0 {
        i.context_fill
    } else {
        match i.fill_range {
            Some(r) if r.min < r.max => draw(r.min, r.max),
            Some(r) => r.min,
            None => 1.0,
        }
    };
    ((units * fill).trunc() as u32, fill)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base<'a>() -> UnitsIn<'a> {
        UnitsIn {
            body_type_ok: true,
            def_volume: 100.0,
            unit_volume: 2.0,
            gross_limit: 30000.0,
            body_mass: 5000.0,
            chassis_mass: 5000.0,
            unit_mass: 1000.0,
            skip_country_limit: false,
            exempt_single: false,
            def_axles: 3,
            context_axles: 2,
            context_extra_mass: 10000.0,
            limits: [&[], &[]],
            context_fill: 1.0,
            fill_range: None,
        }
    }

    #[test]
    fn economy_complete_a29_a30_node_flags() {
        assert_eq!(node_length_code(0x0000_0000), 14);
        assert_eq!(node_length_code(0x0000_00F0), 29);
        assert_eq!(node_trailer_type(0x0003_00F4), 3);
    }

    #[test]
    fn economy_complete_a31_type_accepts_body() {
        assert!(type_accepts_body(0, "anything"));
        assert!(type_accepts_body(1, "dryvan") && !type_accepts_body(1, "flatbed"));
        assert!(type_accepts_body(4, "log") && type_accepts_body(6, "log") && !type_accepts_body(6, "flatbed"));
        assert!(!type_accepts_body(7, "dryvan"));
    }

    #[test]
    fn economy_complete_a33_a32_length_fits() {
        let src = 0x04 | (15 << 4); // bit 2, code 29
        let src_short = 0x04; // bit 2, code 14
        let dst = 0x00 | (2 << 4); // no bit 2, code 16
        assert!(source_length_fits(&[src], 40.0) && !source_length_fits(&[src_short], 15.0));
        assert!(!source_length_fits(&[dst], 10.0));
        assert!(destination_length_fits(&[dst], 16.0) && !destination_length_fits(&[dst], 17.0));
        assert!(!destination_length_fits(&[src], 1.0));
        assert!(def_valid(&[], "a", "b", 0.0, &[], &[], false));
        assert!(def_valid(&[], "a", "b", 16.0, &[], &[dst], true));
        assert!(!def_valid(&[], "a", "b", 16.0, &[], &[dst], false));
    }

    #[test]
    fn economy_complete_a32_country_rules() {
        assert!(country_valid(&[], "x", "y"));
        assert!(!country_valid(&["a"], "a", "b"));
        assert!(country_valid(&["oklahoma", "texas"], "oklahoma", "oklahoma"));
        assert!(!country_valid(&["oklahoma", "texas"], "oklahoma", "texas"));
        assert!(!country_valid(&["spain", "france"], "spain", "france"));
        assert!(!country_valid(&["norway", "france"], "norway", "france"));
        assert!(country_valid(&["norway", "germany"], "norway", "germany"));
    }

    #[test]
    fn economy_complete_a37_mass_limit_clamps() {
        assert_eq!(country_mass_limit(&[], 5), None);
        let l = [10.0, 20.0, 30.0];
        assert_eq!(country_mass_limit(&l, 1), Some(10.0));
        assert_eq!(country_mass_limit(&l, 3), Some(20.0));
        assert_eq!(country_mass_limit(&l, 9), Some(30.0));
    }

    #[test]
    fn economy_complete_a35_units_volume_mass() {
        // volume 100/2 = 50, mass (30000-10000)/1000 = 20
        assert_eq!(units_for(&base(), |_, _| unreachable!()), (20, 1.0));
        let mut i = base();
        i.body_type_ok = false;
        assert_eq!(units_for(&i, |_, _| 0.0).0, 0);
        let mut i = base();
        i.def_volume = 1.0;
        assert_eq!(units_for(&i, |_, _| 0.0).0, 0);
        let mut i = base();
        i.unit_volume = 0.0;
        i.unit_mass = 0.0;
        i.def_volume = 7.5;
        assert_eq!(units_for(&i, |_, _| 0.0).0, 7);
    }

    #[test]
    fn economy_complete_a35_country_limit_and_fill() {
        let lim = [40000.0f32, 25000.0];
        let mut i = base();
        i.limits = [&lim[..1], &lim[1..]];
        // axles 5 -> both lists clamp to their last entry; lower = 25000; avail 25000-20000 = 5000 -> 5
        assert_eq!(units_for(&i, |_, _| 0.0).0, 5);
        i.exempt_single = true; // units is 20, not 1: still applies
        assert_eq!(units_for(&i, |_, _| 0.0).0, 5);
        i.skip_country_limit = true;
        assert_eq!(units_for(&i, |_, _| 0.0).0, 20);
        // fill draw only when the context gives none
        let mut i = base();
        i.context_fill = 0.0;
        i.fill_range = Some(FillRange { min: 0.5, max: 1.0 });
        assert_eq!(units_for(&i, |a, b| (a + b) / 2.0), (15, 0.75));
        i.fill_range = Some(FillRange { min: 0.5, max: 0.5 });
        assert_eq!(units_for(&i, |_, _| unreachable!()), (10, 0.5));
        i.fill_range = None;
        assert_eq!(units_for(&i, |_, _| unreachable!()), (20, 1.0));
    }
}
