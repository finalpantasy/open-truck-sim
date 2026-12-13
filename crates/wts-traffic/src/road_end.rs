//! Second-source points at free road ends (traffic-complete 2.2 item 5g, spec 27.50 item 7).
//!
//! A road item with a free end (nothing joined at its node) can give a spawn point there, but only when its flag words allow it:
//! the second flag word's bit 25, and the item header's bits 22 and 25, decide. The header word is the one every map item
//! starts with (SCS map format wiki, item header, read the same way by ts-map and the SCS Blender Tools importers); the wiki does
//! not name these bits, so they are called by number here and the rule rests on the measured rows (27.48 P1, 27.49 item 5).

/// Header flag bit 22 (0x400000): the item gives no second-source point.
pub const HEADER_BIT_22: u32 = 1 << 22;
/// Header flag bit 25 (0x2000000): with bit 22 it forbids the point; alone it changes nothing here.
pub const HEADER_BIT_25: u32 = 1 << 25;
/// Road-flag word bit 25: the item gives no second-source point.
pub const ROAD_BIT_25: u32 = 1 << 25;

/// Whether a road item with these flag words and lane counts may give a point at a free end.
pub fn point_allowed(header: u32, road: u32, lanes_left: u32, lanes_right: u32) -> bool {
    // Spec 27.50 item 7 (a, b, c, d in order); (b) is inside (d): bit 22 alone already blocks.
    road & ROAD_BIT_25 == 0 && header & HEADER_BIT_22 == 0 && (lanes_left | lanes_right) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROWS: &str = include_str!("oracle_rows/road_end_point_gate_rows.tsv");

    fn hex(s: &str) -> u32 {
        s.strip_prefix("0x").map_or(0, |h| u32::from_str_radix(h, 16).unwrap())
    }

    /// The 15 free road ends around spot 2 (27.49 item 5, 27.50): the derived "point allowed" column of every row is reproduced from
    /// the header flags, the road flags and the lane counts. Rows are behavior only (flags, counts, stock's observation).
    #[test]
    fn the_free_end_gate_reproduces_the_27_50_rows() {
        let mut n = 0;
        for line in ROWS.lines().skip(1) {
            let c: Vec<&str> = line.split('\t').collect();
            let (left, right) = (c[4].parse().unwrap(), c[5].parse().unwrap());
            let got = point_allowed(hex(c[6]), hex(c[7]), left, right);
            assert_eq!(got, c[9] == "1", "item {} ({} end, stock {}): flags {} / {}", c[0], c[1], c[10], c[6], c[7]);
            n += 1;
        }
        assert_eq!(n, 15);
    }

    /// Bit 25 of the header alone does not block (items 15587 and 15173 carry it and are allowed); bit 22 alone does.
    #[test]
    fn header_bit_25_alone_does_not_block_but_bit_22_does() {
        assert!(point_allowed(HEADER_BIT_25, 0, 1, 1));
        assert!(!point_allowed(HEADER_BIT_22, 0, 1, 1));
        assert!(!point_allowed(0, ROAD_BIT_25, 1, 1));
        assert!(!point_allowed(0, 0, 0, 0));
    }
}
