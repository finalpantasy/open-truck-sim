//! Ferry and train boarding prompt (spec `tolls-borders-ferries.md` 3.2 and answer A11; tolls-enforcement-complete F2, A9).
//!
//! The prompt tests the Ferry map item's node position (no `unload_offset`) against the truck's own
//! local box in x and z. It can only start below 1.5 m/s, stays while the node is inside, and is
//! dropped when activation kind 8 is disabled. The trailer plays no part.

/// Speed below which the prompt may start (m/s; the unit is inferred in the spec).
pub const START_SPEED_MPS: f32 = 1.5;

/// The truck's local box in x and z (inclusive); y always passes.
#[derive(Clone, Copy, Debug)]
pub struct LocalBox {
    pub min_x: f32,
    pub max_x: f32,
    pub min_z: f32,
    pub max_z: f32,
}

/// Where the truck is: world xz of its origin and its local x and z axes in world xz.
#[derive(Clone, Copy, Debug)]
pub struct TruckFrame {
    pub pos: [f32; 2],
    pub axis_x: [f32; 2],
    pub axis_z: [f32; 2],
}

/// The node, taken into the truck's frame, lies inside the box (x and z, inclusive).
pub fn node_in_box(node: [f32; 2], truck: &TruckFrame, b: &LocalBox) -> bool {
    let d = [node[0] - truck.pos[0], node[1] - truck.pos[1]];
    let lx = d[0] * truck.axis_x[0] + d[1] * truck.axis_x[1];
    let lz = d[0] * truck.axis_z[0] + d[1] * truck.axis_z[1];
    lx >= b.min_x && lx <= b.max_x && lz >= b.min_z && lz <= b.max_z
}

/// What the key does while the prompt shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// `@@oversize_ferry_reason@@`: no ferry during a Special Transport job.
    RefuseSpecialTransport,
    /// Opens `screen.ferry`.
    OpenFerryScreen,
}

/// The prompt state of one port; the caller keeps one per Ferry item (or the nearest).
#[derive(Default, Debug)]
pub struct FerryPrompt {
    shown: bool,
}

impl FerryPrompt {
    /// One frame. `kind8_enabled` is the HUD's activation kind 8 flag.
    /// rules-complete.md A18 ferry prompt on the node axis.
    pub fn frame(
        &mut self,
        node: [f32; 2],
        truck: &TruckFrame,
        b: &LocalBox,
        speed_mps: f32,
        kind8_enabled: bool,
    ) -> bool {
        if !kind8_enabled {
            self.shown = false;
            return false;
        }
        let inside = node_in_box(node, truck, b);
        self.shown = if self.shown {
            inside
        } else {
            inside && speed_mps.abs() < START_SPEED_MPS
        };
        self.shown
    }

    pub fn shown(&self) -> bool {
        self.shown
    }

    /// The activation key; `None` when no prompt shows.
    pub fn press(&self, special_transport: bool) -> Option<Press> {
        self.shown.then_some(if special_transport {
            Press::RefuseSpecialTransport
        } else {
            Press::OpenFerryScreen
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: LocalBox = LocalBox { min_x: -1.3, max_x: 1.3, min_z: -3.0, max_z: 5.0 };
    const NODE: [f32; 2] = [6747.49, 53681.70];

    fn at(x: f32, z: f32) -> TruckFrame {
        TruckFrame { pos: [x, z], axis_x: [1.0, 0.0], axis_z: [0.0, 1.0] }
    }

    #[test]
    // tolls-enforcement-complete F2
    fn the_prompt_needs_the_node_inside_the_box_not_near_it() {
        let mut p = FerryPrompt::default();
        assert!(!p.frame(NODE, &at(NODE[0] + 13.0, NODE[1] + 16.0), &B, 0.5, true));
        assert!(!p.frame(NODE, &at(NODE[0] + 1.4, NODE[1]), &B, 0.5, true));
        assert!(p.frame(NODE, &at(NODE[0] + 1.2, NODE[1] + 2.0), &B, 0.5, true));
    }

    #[test]
    // tolls-enforcement-complete F2
    fn the_box_turns_with_the_truck() {
        let mut p = FerryPrompt::default();
        // truck turned 90 degrees: local z points along world x
        let t = TruckFrame { pos: [NODE[0] - 4.0, NODE[1]], axis_x: [0.0, 1.0], axis_z: [1.0, 0.0] };
        assert!(p.frame(NODE, &t, &B, 0.0, true));
        let t = TruckFrame { pos: [NODE[0] - 6.0, NODE[1]], ..t };
        assert!(!FerryPrompt::default().frame(NODE, &t, &B, 0.0, true));
    }

    #[test]
    // tolls-enforcement-complete F2, A9
    fn the_prompt_starts_only_below_one_and_a_half_and_then_stays() {
        // rules-complete.md A18 (starts below 1.5 m/s, not at 1.88 and above)
        let mut p = FerryPrompt::default();
        let t = at(NODE[0], NODE[1]);
        assert!(!p.frame(NODE, &t, &B, 1.5, true));
        assert!(!p.frame(NODE, &t, &B, 4.0, true));
        assert!(p.frame(NODE, &t, &B, 1.49, true));
        assert!(p.frame(NODE, &t, &B, 9.0, true), "stays at any speed while inside");
        assert!(!p.frame(NODE, &at(NODE[0] + 5.0, NODE[1]), &B, 0.0, true), "leaving ends it");
        assert!(!p.frame(NODE, &t, &B, 3.0, true), "re-entering fast does not start it");
    }

    #[test]
    // tolls-enforcement-complete F2
    fn kind_eight_off_drops_the_prompt_at_once() {
        let mut p = FerryPrompt::default();
        let t = at(NODE[0], NODE[1]);
        assert!(p.frame(NODE, &t, &B, 0.0, true));
        assert!(!p.frame(NODE, &t, &B, 0.0, false));
        assert!(!p.shown());
    }

    #[test]
    // tolls-enforcement-complete F2
    fn the_key_opens_the_screen_or_refuses_a_special_transport_job() {
        let mut p = FerryPrompt::default();
        assert_eq!(p.press(false), None);
        p.frame(NODE, &at(NODE[0], NODE[1]), &B, 0.0, true);
        assert_eq!(p.press(false), Some(Press::OpenFerryScreen));
        assert_eq!(p.press(true), Some(Press::RefuseSpecialTransport));
    }
}
