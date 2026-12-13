//! Spawn check step 10 for the junction conflict object (traffic-complete 6.9, RQ-T4; 27.57): a new vehicle whose body window
//! [rear - b, front + a] along its lane and the lanes ahead holds a slot of a conflict object is refused (plain failure). This is
//! what keeps a vehicle from being born at a merge that another vehicle is about to enter (RT-BORN-MERGE).
//!
//! Window by the object's mode and whether it has a live entry: modes 0, 1, 3, 5 with a live entry 5 m behind / 20 m ahead,
//! mode 4 with a live entry 5 / 50, otherwise 5 / 5; mode 2 with no entry of its own is tested (5 / 5) only when a participant
//! lane other than the new vehicle's holds a vehicle. A live entry is a vehicle registered on the object (27.34: path distance
//! from its front to the slot start below the 4 m horizon, kept until it has passed the slot).

use super::*;
use crate::attempt::{Danger, danger_window, in_window};

/// How far ahead of the new vehicle's front the walk looks: the widest window (mode 4 with a live entry, 6.9).
const REACH_AHEAD: f32 = 50.0;

/// 27.91 item 3 (TF7, open RT-BORN-SLOTPOS), owner decision 2026-12-13: unread features stay off. The slot's position along the lane at birth is unread,
/// so the danger refusal is off and a birth is never refused for a conflict object.
const SLOT_POSITION_READ: bool = false;

impl Sim {
    /// True when a junction conflict object's slot lies in the danger window of a body spanning [rear, front] on `edge`
    /// (positions along `edge` from its start) or on the lanes that continue from it. Without conflict objects: false.
    pub(super) fn conflict_danger(&self, edge: u32, rear: f32, front: f32) -> bool {
        let Some(map) = self.conflicts.as_deref().filter(|_| SLOT_POSITION_READ) else { return false };
        let g = &*self.graph;
        let mut stack = [(0u32, 0f32); 32];
        let (mut n, mut visits) = (1usize, 0);
        stack[0] = (edge, 0.0);
        while n > 0 && visits < 64 {
            visits += 1;
            n -= 1;
            let (e, off) = stack[n];
            for sl in map.slots_on(e) {
                // [inferred] (27.57 item 4, [OPEN] RT-BORN-SLOTPOS): the slot stands at its start along the lane; the distance field was not re-read.
                let pos = off + sl.start;
                if pos > front + REACH_AHEAD {
                    continue;
                }
                if danger_window(self.slot_danger(map, sl)).is_some_and(|w| in_window(pos, rear, front, w)) {
                    return true;
                }
            }
            let next = off + g.edges[e as usize].length;
            if next > front + REACH_AHEAD {
                continue;
            }
            for &l in g.successors(e) {
                if link::kind(l) == link::CONTINUE && n < stack.len() {
                    stack[n] = (link::edge(l), next);
                    n += 1;
                }
            }
        }
        false
    }

    /// The danger kind of slot `own` (the slot on the new vehicle's path) from its object's mode and live state (6.9).
    fn slot_danger(&self, map: &crate::conflict::ConflictMap, own: &crate::conflict::Slot) -> Danger {
        let mode = map.mode(own.object);
        let entries = self.slot_walk(map, |sl| sl.object == own.object, |_, _| true);
        // `slot_walk` counts only registered entries (27.67 items 7a, 8: d < H), and the 6.9 live entry is that count, so the horizon applies here.
        // STUB (27.57 item 4, [OPEN] RT-BORN-COUNTS): mode 2 reads only its own count; ours keeps one count per object
        // (the registered entries), so own and participant counts are the same number here.
        let live = crate::attempt::live_entry(mode, entries, entries);
        let linked = mode == 2 && !live && map.slots_of(own.object).any(|sl| sl.edge != own.edge && self.cars.iter().any(|c| c.alive && c.edge == sl.edge));
        crate::attempt::danger_of(crate::attempt::KIND_JUNCTION_CONFLICT, mode, live, linked, 0.0, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lanes 0 and 1 (1000 m) both continue into lane 2: a merge.
    fn merge() -> Graph {
        let mk = |first_point: u32, succ_start: u32, succ_count: u8, lane: i16| wts_nav::Edge { first_point, succ_start, length: 1000.0, item: 7, curve_flags: 0, sector: 0, point_count: 2, flags: eflag::MAIN, def: 0, lane_type: u16::MAX, traffic_rule: u16::MAX, lane, succ_count, kind: kind::ROAD, speed_kph: 0, semaphore: -1, truck_kph: 0, country: 0, reserved: [0; 2] };
        let edges = vec![mk(0, 0, 1, 0), mk(2, 1, 1, 1), mk(4, 2, 0, 0)];
        let points = vec![[500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0], [500.0, 0.0, 2004.0], [1500.0, 0.0, 2000.0], [1500.0, 0.0, 2000.0], [2500.0, 0.0, 2000.0]];
        Graph { sectors: vec![wts_nav::SectorInfo { x: 0, z: 0, edge_start: 0, edge_count: 3, point_start: 0, point_count: 6 }].into(), points: points.into(), edges: edges.into(), succ: vec![2u32, 2u32].into(), ..Graph::default() }
    }

    /// A merge sim with one conflict object of `mode` (slots near the end of lanes 0 and 1) and, when `other` is set, a standing
    /// vehicle on lane 1 at that position.
    fn merge_sim(mode: u8, other: Option<f32>) -> (Sim, Player) {
        let mut sim = Sim::new(Arc::new(merge()), Arc::new(SignalSet::default()), vec![Kind::sized(2.3, 2.3, 1.0, false); 4], 4, None);
        let map = crate::conflict::ConflictMap::from_objects(3, &[(mode, &[(0, 995.0, 10.0, 5), (1, 995.0, 10.0, 12)])]);
        sim.set_conflicts(Some(Arc::new(map)));
        if let Some(s) = other {
            let mut path = [NONE; PATH];
            path[0] = 2;
            sim.cars[3] = Car { alive: true, edge: 1, s, speed: 0.0, age: 20.0, path, path_len: 1, position: [500.0 + f64::from(s), 0.0, 2004.0], forward: [1.0, 0.0, 0.0], ..NO_CAR };
        }
        let player = Player { position: [1000.0, 0.0, 2000.0], ..Player::default() };
        let truck = ([player.position[0], player.position[2]], player.parts[0].forward);
        sim.zones.update(truck, truck, 0.1);
        (sim, player)
    }

    fn born(mode: u8, other: Option<f32>, s: f32) -> bool {
        let (mut sim, player) = merge_sim(mode, other);
        sim.try_spawn_at_s(&player, 0, Some(s), Some(false), None) == Spawn::Created
    }

    /// 27.91 item 3: while the slot position is unread no birth is refused for a conflict object.
    #[test]
    fn no_birth_is_refused_for_a_conflict_object_while_unread_27_91() {
        assert!(born(3, None, 986.0) && born(4, Some(990.5), 940.0));
    }

    /// traffic-complete 6.9 rows (car: front 2.3 m, rear 2.3 m; slot at 995 m on both merging lanes). The other vehicle stands on
    /// lane 1 at 990.5 m, 2.2 m from the slot start (registered, 27.34: below the 4 m horizon), so the object has a live entry.
    #[test]
    #[ignore = "27.91 item 3 (RT-BORN-SLOTPOS): the birth danger refusal is OFF until the slot position is read"]
    fn a_birth_is_refused_inside_the_conflict_objects_danger_window_6_9() {
        let rows: [(u8, Option<f32>, f32, bool, &str); 12] = [
            (3, None, 960.0, true, "mode 3, no entry: 5 m ahead of the front (967.3) is short of the slot"),
            (3, None, 989.0, false, "mode 3, no entry: front 991.3 + 5 reaches the slot (default 5 / 5)"),
            (3, None, 986.0, true, "mode 3, no entry: front 988.3 + 5 = 993.3 stops short"),
            (3, Some(990.5), 986.0, false, "mode 3, live entry: 20 m ahead reaches the slot"),
            (3, Some(990.5), 970.0, true, "mode 3, live entry: front 972.3 + 20 = 992.3 stops short"),
            (4, Some(990.5), 950.0, false, "mode 4, live entry: 50 m ahead"),
            (4, Some(990.5), 940.0, true, "mode 4, live entry: front 942.3 + 50 = 992.3 stops short"),
            (2, None, 992.0, true, "mode 2, no own entry, no vehicle on the other lane: not tested"),
            (2, Some(900.0), 989.0, false, "mode 2, a vehicle on the other participant lane: 5 / 5"),
            (3, Some(900.0), 975.0, true, "mode 3, the other vehicle 92.7 m short of the slot is not registered: 5 / 5"),
            (4, Some(700.0), 950.0, false, "mode 4, the other vehicle 292.7 m short is registered (500 m horizon): live, 50 m ahead"),
            (4, Some(400.0), 950.0, true, "mode 4, the other vehicle 592.7 m short is past the 500 m horizon: 5 / 5 stops short"),
        ];
        let mut bad = Vec::new();
        for (mode, other, s, want, why) in rows {
            if born(mode, other, s) != want {
                bad.push(format!("mode {mode} other {other:?} s {s}: born {} ({why})", !want));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }
}
