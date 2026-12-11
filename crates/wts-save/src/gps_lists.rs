//! The saved route lists of the economy unit (firstjob-complete.md LR1, LR2, LR7; route-advisor.md 11.1):
//! `stored_gps_behind_waypoints`, `stored_gps_ahead_waypoints`, `stored_gps_avoid_waypoints` and
//! `stored_gps_waypoints_history`, each an array of `gps_waypoint_storage` units (`nav_node_position`, fixed point 1/256 m,
//! and `direction`).

use std::collections::HashMap;

use super::GameSave;
use super::take::TextUnit;
use crate::bsii::{Block, Id, Value};
use crate::game::Error;

/// A stored position of "none" in all three coordinates (LR2).
pub const NONE_POS: [i32; 3] = [i32::MAX; 3];

/// One saved route point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpsPoint {
    /// `nav_node_position`, 1/256 m.
    pub pos: [i32; 3],
    /// `direction`: `any`, `forward` or `backward` (the save's own word).
    pub direction: String,
}

impl GpsPoint {
    /// A point stock writes (LR7): direction `any`.
    pub fn any(pos: [i32; 3]) -> GpsPoint {
        GpsPoint {
            pos,
            direction: "any".into(),
        }
    }
}

/// The four lists as the save holds them, after the fallbacks of LR1 and the "none" rule of LR2.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpsLists {
    pub behind: Vec<GpsPoint>,
    pub ahead: Vec<GpsPoint>,
    pub avoid: Vec<GpsPoint>,
    pub history: Vec<GpsPoint>,
}

impl GameSave {
    /// The saved point of one `gps_waypoint_storage` unit (None for a unit that is not one).
    fn gps_point(&self, id: &Id) -> Option<GpsPoint> {
        let b = self.block_of(id).ok()?;
        let Value::V3i(pos) = self.get(b, "nav_node_position").ok()? else {
            return None;
        };
        let direction = match self.get(b, "direction").ok()? {
            Value::Ordinal(o) => {
                let Block::Unit(u) = &self.doc.blocks[b] else {
                    return None;
                };
                self.doc
                    .structs()
                    .find(|s| s.id == u.struct_id)?
                    .fields
                    .iter()
                    .find(|f| f.name == "direction")?
                    .ordinals
                    .iter()
                    .find(|x| x.0 == *o)?
                    .1
                    .clone()
            }
            _ => self.text(b, "direction").ok()?,
        };
        Some(GpsPoint {
            pos: *pos,
            direction,
        })
    }

    fn gps_array(&self, econ: usize, field: &'static str) -> Vec<GpsPoint> {
        if !self.has(econ, field) {
            return vec![];
        }
        self.ids(econ, field)
            .map(|v| v.iter().filter_map(|i| self.gps_point(i)).collect())
            .unwrap_or_default()
    }

    fn gps_position(&self, econ: usize, field: &'static str) -> Option<[i32; 3]> {
        match self
            .has(econ, field)
            .then(|| self.get(econ, field).ok())
            .flatten()?
        {
            Value::V3i(p) if *p != NONE_POS => Some(*p),
            _ => None,
        }
    }

    /// The route lists of the loaded save (LR1): each from the first source that has an entry. Behind: the waypoint
    /// array, else `stored_gps_behind`, else `stored_nav_start_pos`; ahead the same with `stored_nav_end_pos`, but the
    /// single-position fallback of ahead is taken only when `stored_nav_start_pos` is not "none" (LR2: the stock code
    /// tests the start position for both). Avoid and history have no fallback. A position of "none" gives no entry.
    /// The older array form `stored_gps_behind` / `stored_gps_ahead` is read as an array of positions, direction `any`
    /// (its element type is not in the spec: reader-questions.md FJ-5).
    pub fn gps_lists(&self) -> Result<GpsLists, Error> {
        let econ = self.first("economy")?;
        let old = |field: &'static str| -> Vec<GpsPoint> {
            if !self.has(econ, field) {
                return vec![];
            }
            match self.get(econ, field) {
                Ok(Value::V3iArr(a)) => a
                    .iter()
                    .filter(|p| **p != NONE_POS)
                    .map(|p| GpsPoint::any(*p))
                    .collect(),
                _ => vec![],
            }
        };
        let start = self.gps_position(econ, "stored_nav_start_pos");
        let first_of = |lists: [Vec<GpsPoint>; 2], single: Option<[i32; 3]>| {
            let [a, b] = lists;
            if !a.is_empty() {
                a
            } else if !b.is_empty() {
                b
            } else {
                single.map(GpsPoint::any).into_iter().collect()
            }
        };
        let behind = first_of(
            [
                self.gps_array(econ, "stored_gps_behind_waypoints"),
                old("stored_gps_behind"),
            ],
            start,
        );
        let ahead_single = start.and_then(|_| self.gps_position(econ, "stored_nav_end_pos"));
        let ahead = first_of(
            [
                self.gps_array(econ, "stored_gps_ahead_waypoints"),
                old("stored_gps_ahead"),
            ],
            ahead_single,
        );
        Ok(GpsLists {
            behind,
            ahead,
            avoid: self.gps_array(econ, "stored_gps_avoid_waypoints"),
            history: self.gps_array(econ, "stored_gps_waypoints_history"),
        })
    }

    /// Writes the route the way stock keeps it (LR7): `stored_nav_start_pos` and `stored_nav_end_pos` "none", the route in
    /// `stored_gps_behind_waypoints` and `stored_gps_ahead_waypoints` (`gps_waypoint_storage` units), `stored_gps_behind`
    /// and `stored_gps_ahead` empty. The units the two arrays pointed at are removed first. Avoid and history are left
    /// alone. Ok(false) without those economy fields, or in a binary save that defines no `gps_waypoint_storage`
    /// (its `direction` ordinal table is not in the spec: nothing is written, reader-questions.md FJ-5).
    pub fn set_gps_route(
        &mut self,
        behind: &[GpsPoint],
        ahead: &[GpsPoint],
    ) -> Result<bool, Error> {
        let econ = self.first("economy")?;
        let (fb, fa) = ("stored_gps_behind_waypoints", "stored_gps_ahead_waypoints");
        if !self.has(econ, fb) || !self.has(econ, fa) {
            return Ok(false);
        }
        if !self.text && !self.struct_ids.contains_key("gps_waypoint_storage") {
            return Ok(false);
        }
        let mut old: Vec<Id> = self.ids(econ, fb)?;
        old.extend(self.ids(econ, fa)?);
        // Units a second list also points at (avoid, history) stay.
        let kept: Vec<Id> = ["stored_gps_avoid_waypoints", "stored_gps_waypoints_history"]
            .iter()
            .filter(|f| self.has(econ, f))
            .flat_map(|f| self.ids(econ, f).unwrap_or_default())
            .collect();
        old.retain(|i| !kept.contains(i));
        let mut at: Vec<usize> = old.iter().filter_map(|i| self.block_of(i).ok()).collect();
        at.sort_unstable_by(|a, b| b.cmp(a));
        at.dedup();
        let anchor = at.last().copied();
        for b in &at {
            self.doc.blocks.remove(*b);
        }
        self.reindex();
        let unit = |name: String, p: &GpsPoint| {
            let mut u = TextUnit {
                kind: "gps_waypoint_storage".into(),
                name,
                fields: vec![],
            };
            u.set(
                "nav_node_position",
                format!("({}, {}, {})", p.pos[0], p.pos[1], p.pos[2]),
            );
            u.set("direction", p.direction.clone());
            u
        };
        let mut units: Vec<TextUnit> = vec![];
        for (i, p) in behind.iter().enumerate() {
            units.push(unit(format!("gps.behind.{i}"), p));
        }
        for (i, p) in ahead.iter().enumerate() {
            units.push(unit(format!("gps.ahead.{i}"), p));
        }
        // Stock writes them after the economy's map_action units' neighbours; keep the old place, else before the first
        // `map_action`, else at the end.
        let place = anchor
            .or_else(|| {
                self.doc.blocks.iter().position(
                    |b| matches!(b, Block::Unit(u) if self.kind_name(u.struct_id) == "map_action"),
                )
            })
            .unwrap_or(self.doc.blocks.len());
        let ids: HashMap<String, Id> = self.insert_units(&units, HashMap::new(), place)?;
        let list = |tag: &str, n: usize| {
            Value::IdArr(
                (0..n)
                    .map(|i| ids[&format!("gps.{tag}.{i}")].clone())
                    .collect(),
            )
        };
        self.set(econ, fb, list("behind", behind.len()))?;
        self.set(econ, fa, list("ahead", ahead.len()))?;
        for f in ["stored_nav_start_pos", "stored_nav_end_pos"] {
            if self.has(econ, f) {
                self.set(econ, f, Value::V3i(NONE_POS))?;
            }
        }
        for f in ["stored_gps_behind", "stored_gps_ahead"] {
            if self.has(econ, f) {
                self.clear_array(econ, f)
                    .or_else(|_| self.set(econ, f, Value::U32(0)))?;
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stock text save (1.62.2.2, LOADRT-M1 style: one behind and one ahead waypoint, both `any`), read from the
    /// coordinator's run folder; skipped when it is not there.
    fn stock() -> Option<GameSave> {
        let p = std::path::Path::new(
            "A:/dev/world-truck-sim/run/econ-checks/saves/v_late/save/5/game.sii",
        );
        let text = std::fs::read_to_string(p).ok()?;
        Some(GameSave::from_text(
            crate::from_text::to_document(&text).ok()?,
        ))
    }

    /// LR1, LR7: the stock lists read as one behind and one ahead entry, direction `any`; avoid and history are empty.
    #[test]
    fn lr1_reads_the_stock_waypoint_lists() {
        let Some(g) = stock() else { return };
        let l = g.gps_lists().unwrap();
        assert_eq!(l.behind, vec![GpsPoint::any([-25758572, 1016, 6111534])]);
        assert_eq!(l.ahead, vec![GpsPoint::any([-25758572, 1016, 6111534])]);
        assert!(l.avoid.is_empty() && l.history.is_empty());
    }

    /// LR7: a written route reads back, the old units are gone, and the single-position fields are "none".
    #[test]
    fn lr7_writes_the_two_arrays_and_none_positions() {
        let Some(mut g) = stock() else { return };
        let (b, a) = (
            [GpsPoint::any([-25459196, 2338, 5985634])],
            [
                GpsPoint::any([-25758572, 1016, 6111534]),
                GpsPoint::any([1, 2, 3]),
            ],
        );
        assert!(g.set_gps_route(&b, &a).unwrap());
        let l = g.gps_lists().unwrap();
        assert_eq!((l.behind.as_slice(), l.ahead.as_slice()), (&b[..], &a[..]));
        let again = GameSave::from_text(
            crate::from_text::to_document(&crate::text::to_text(&g.doc)).unwrap(),
        );
        assert_eq!(again.gps_lists().unwrap(), l, "survives a text round trip");
        let units = g.doc.blocks.iter().filter(|x| matches!(x, Block::Unit(u) if g.kind_name(u.struct_id) == "gps_waypoint_storage")).count();
        assert_eq!(units, 3);
    }

    /// LR16: key 2 of the registry is the route kind; the stock job save holds 1, a save without a job 0.
    #[test]
    fn lr16_route_kind_reads_registry_key_2() {
        let Some(mut g) = stock() else { return };
        g.set_registry(2, 1).unwrap();
        assert_eq!(g.route_kind(), 1);
        g.set_registry(2, 0).unwrap();
        assert_eq!(g.route_kind(), 0);
    }

    /// LR2: a position of "none" is no entry, and ahead's single-position fallback needs a real start position.
    #[test]
    fn lr2_none_positions_give_no_entry() {
        let Some(mut g) = stock() else { return };
        g.set_gps_route(&[], &[]).unwrap();
        let econ = g.first("economy").unwrap();
        g.set(econ, "stored_nav_end_pos", Value::V3i([5, 6, 7]))
            .unwrap();
        assert!(
            g.gps_lists().unwrap().ahead.is_empty(),
            "start is none: ahead stays empty"
        );
        g.set(econ, "stored_nav_start_pos", Value::V3i([1, 2, 3]))
            .unwrap();
        let l = g.gps_lists().unwrap();
        assert_eq!(
            (l.behind, l.ahead),
            (
                vec![GpsPoint::any([1, 2, 3])],
                vec![GpsPoint::any([5, 6, 7])]
            )
        );
    }
}

impl GameSave {
    /// The route kind of the career session (LR16): the registry entry with key 2; a save without a registry or without
    /// that key gives 0.
    pub fn route_kind(&self) -> i32 {
        let Ok(reg) = self.first("registry") else {
            return 0;
        };
        let ints = |f: &'static str| -> Vec<i64> {
            match self.get(reg, f) {
                Ok(Value::I32Arr(a)) => a.iter().map(|&x| i64::from(x)).collect(),
                Ok(Value::U32Arr(a)) => a.iter().map(|&x| i64::from(x)).collect(),
                Ok(Value::I64Arr(a)) => a.clone(),
                _ => vec![],
            }
        };
        let (data, keys, index) = (ints("data"), ints("keys"), ints("index"));
        keys.iter()
            .position(|&k| k == 2)
            .and_then(|i| index.get(i))
            .and_then(|&s| data.get(usize::try_from(s).ok()?))
            .map_or(0, |&v| v as i32)
    }
}
