//! Trailer Manager "Use": put an owned trailer on the player's own truck (`save-dealer.md` 8b, 8c).
//!
//! Stock wrote (8b, measured): the garage record of the truck (`my_vehicles[k]`) and the live
//! `player.assigned_vehicles` record both get `trailer`, one `stored_trailer_placements` entry and
//! `stored_trailer_attached: true`. The garage record's placement is the trailer's garage-slot
//! placement bit for bit; the live truck was moved 9.536 m straight ahead of the slot with the slot
//! heading, and the live trailer is the coupled rest pose behind it (8c hitch formula). `player.flags`
//! gains bit 17, five screens leave the lock list, and the trailer's wheel wear arrays become one
//! entry 0.

use super::{like, qrot, GameSave, Placement};
use crate::bsii::Value;
use crate::game::Error;

/// 8c: the live truck sat this far ahead of the trailer slot after Use (one sample, source not found).
pub const USE_APPROACH_M: f64 = 9.536;

/// 8c: settled hitch distance for chs_6x2_day + ch_28 (truck `hook_t_1` z - trailer `hook2` z).
pub const HITCH_6X2_CH28_M: f64 = 5.0308;

/// The screens stock dropped from `economy.screen_access_list` at Use (8b; the Trailer Manager visit
/// in the same step is not separated from Use).
pub const USE_UNLOCKS: [&str; 5] = [
    "jobs.cargo.market",
    "jobs.cargo.market.company_s",
    "jobs.external.market.online",
    "jobs.external.market.online_s",
    "trailer.config",
];

/// What the caller knows from the map and the models.
#[derive(Debug, Clone, Copy)]
pub struct UseTrailer {
    /// The trailer's garage-slot placement (the map's trailer slot it is parked in).
    pub slot: Placement,
    /// Truck `hook_t_1` z minus trailer `hook2` z from the chassis locators (8c).
    pub hitch_m: f64,
}

/// Where Use leaves the truck and the coupled trailer: the truck `USE_APPROACH_M` ahead of the
/// slot (local -z is forward), the trailer `hitch_m` behind the truck, both with the slot heading.
pub fn use_poses(u: &UseTrailer) -> (Placement, Placement) {
    let rot = u.slot.rot;
    let add = |p: [f64; 3], d: [f64; 3]| [p[0] + d[0], p[1] + d[1], p[2] + d[2]];
    let truck = add(u.slot.pos, qrot(rot, [0.0, 0.0, -USE_APPROACH_M]));
    let trailer = add(truck, qrot(rot, [0.0, 0.0, u.hitch_m]));
    (Placement { pos: truck, rot }, Placement { pos: trailer, rot })
}

impl GameSave {
    /// Puts the owned trailer `trailer` (a `trailer` unit id) on the assigned truck as stock Use did.
    /// Works on the stored-record layout (`assigned_vehicles`); older saves with `my_trailer` fields
    /// are refused.
    pub fn use_trailer(&mut self, trailer: &str, u: &UseTrailer) -> Result<(), Error> {
        let tid = crate::text::parse_id(trailer).ok_or_else(|| Error::Take(format!("bad trailer id {trailer}")))?;
        let tb = self.block_of(&tid)?;
        let player = self.first("player")?;
        if !self.has(player, "assigned_vehicles") {
            return Err(Error::Take("Use needs the assigned_vehicles layout".into()));
        }
        let live_id = self.id(player, "assigned_vehicles")?.ok_or_else(|| Error::Take("no assigned vehicle".into()))?;
        let live = self.block_of(&live_id)?;
        let truck = self.id(live, "vehicle")?.ok_or_else(|| Error::Take("no truck to put the trailer on".into()))?;
        // The garage record holding the same truck.
        let garage = match self.get(player, "my_vehicles")?.clone() {
            Value::IdArr(ids) => ids
                .iter()
                .filter(|i| **i != live_id)
                .map(|i| self.block_of(i))
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .find(|&b| self.id(b, "vehicle").ok().flatten().as_ref() == Some(&truck)),
            _ => None,
        };

        let (truck_pose, trailer_pose) = use_poses(u);
        if let Some(g) = garage {
            self.set(g, "trailer", Value::Id(tid.clone()))?;
            self.set(g, "stored_trailer_placements", Value::PlaceArr(vec![self.encode_place(u.slot.pos, u.slot.rot)]))?;
            self.set(g, "stored_trailer_attached", Value::Bool(1))?;
        }
        self.set(live, "trailer", Value::Id(tid))?;
        self.set(live, "stored_vehicle_placement", Value::Place(self.encode_place(truck_pose.pos, truck_pose.rot)))?;
        self.set(live, "stored_trailer_placements", Value::PlaceArr(vec![self.encode_place(trailer_pose.pos, trailer_pose.rot)]))?;
        self.set(live, "stored_trailer_attached", Value::Bool(1))?;

        if self.has(player, "flags") {
            let f = self.int(player, "flags")? | (1 << 17);
            let nv = like(self.get(player, "flags")?, f).ok_or(Error::Type("player".into(), "flags"))?;
            self.set(player, "flags", nv)?;
        }
        for s in USE_UNLOCKS {
            self.unlock_screen(s)?;
        }
        for f in ["wheels_wear", "wheels_wear_unfixable"] {
            if !self.has(tb, f) {
                continue;
            }
            let v = match self.get(tb, f)? {
                Value::F32Arr(_) => Value::F32Arr(vec![0f32.to_bits()]),
                _ if self.text => crate::from_text::text_value(f, &["0".to_string()], true),
                v => return Err(Error::Take(format!("trailer {f} is {v:?}"))),
            };
            self.set(tb, f, v)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn use_poses_put_the_truck_ahead_and_the_trailer_behind() {
        // The 8b slot: heading about -90 degrees about +Y.
        let slot = Placement { pos: [-46747.121, 104.211, -11672.289], rot: [-0.71116, 0.0, -0.70303, 0.0] };
        let (t, r) = use_poses(&UseTrailer { slot, hitch_m: HITCH_6X2_CH28_M });
        // Measured live truck (-46756.656, 104.203, -11672.398); settled trailer (-46751.629, ..., -11672.341).
        assert!((t.pos[0] + 46756.656).abs() < 0.02 && (t.pos[2] + 11672.398).abs() < 0.2, "{t:?}");
        assert!((r.pos[0] + 46751.629).abs() < 0.02 && (r.pos[2] + 11672.341).abs() < 0.2, "{r:?}");
    }
}
