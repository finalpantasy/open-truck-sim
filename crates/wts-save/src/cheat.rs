//! Test cheats on a stock save: money, experience, skills, unlocks, loans, repair, fuel and
//! teleport. Dev tooling for getting a test profile to the state a check needs; nothing here is
//! a stock rule. Every edit keeps the field's stored type, so binary saves stay loadable.

use super::{GameSave, Placement};
use crate::bsii::{Block, Value};
use crate::game::Error;

/// The six skills in `economy` (ADR is a bitmask of six classes; the rest run 0 to 6).
pub const SKILLS: [&str; 6] = ["adr", "long_dist", "heavy", "fragile", "urgent", "mechanical"];

impl GameSave {
    /// Sets a numeric field to `n`, keeping its stored type. `Ok(false)` when the unit lacks it.
    pub fn set_number(&mut self, block: usize, field: &'static str, n: f64) -> Result<bool, Error> {
        if !self.has(block, field) {
            return Ok(false);
        }
        let v = match self.get(block, field)? {
            Value::U32(_) => Value::U32(n.max(0.0) as u32),
            Value::I32(_) => Value::I32(n as i32),
            Value::U64(_) => Value::U64(n.max(0.0) as u64),
            Value::I64(_) => Value::I64(n as i64),
            Value::U16(_) => Value::U16(n.max(0.0) as u16),
            Value::F32(_) => Value::F32((n as f32).to_bits()),
            _ if self.text => Value::I64(n as i64),
            _ => return Err(Error::Type("number".into(), field)),
        };
        self.set(block, field, v)?;
        Ok(true)
    }

    /// `economy.experience_points`.
    pub fn cheat_xp(&mut self, xp: u64) -> Result<(), Error> {
        let econ = self.first("economy")?;
        self.set_number(econ, "experience_points", xp as f64)?;
        Ok(())
    }

    /// Every skill at its top: all six ADR classes, 6 in the others.
    pub fn cheat_skills(&mut self) -> Result<(), Error> {
        let econ = self.first("economy")?;
        for s in SKILLS {
            self.set_number(econ, s, if s == "adr" { 63.0 } else { 6.0 })?;
        }
        Ok(())
    }

    /// Empties `economy.screen_access_list` (the list of screens still locked). Returns how many.
    pub fn cheat_unlock_screens(&mut self) -> Result<usize, Error> {
        let econ = self.first("economy")?;
        if !self.has(econ, "screen_access_list") {
            return Ok(0);
        }
        let n = match self.get(econ, "screen_access_list")? {
            Value::StrArr(l) => l.len(),
            _ => 0,
        };
        self.set(econ, "screen_access_list", Value::StrArr(vec![]))?;
        Ok(n)
    }

    /// Opens the bank: `loan_limit` and `app_enabled`.
    pub fn cheat_loans(&mut self, limit: i64) -> Result<(), Error> {
        let bank = self.bank()?;
        self.set_number(bank, "loan_limit", limit as f64)?;
        if self.has(bank, "app_enabled") {
            self.set(bank, "app_enabled", Value::Bool(1))?;
        }
        Ok(())
    }

    /// Adds to the bank account (negative takes away).
    pub fn cheat_add_money(&mut self, amount: i64) -> Result<i64, Error> {
        let bank = self.bank()?;
        let now = self.int(bank, "money_account")? + amount;
        self.set_money(now)?;
        Ok(now)
    }

    /// Zeroes every `*wear*` field on the player's trucks and trailers and their parts. Returns
    /// the number of fields changed.
    pub fn cheat_repair(&mut self) -> Result<usize, Error> {
        let player = self.first("player")?;
        let mut owners = vec![];
        for f in ["trucks", "trailers"] {
            if self.has(player, f) {
                owners.extend(self.ids(player, f)?);
            }
        }
        let mut blocks = vec![];
        for id in owners {
            let Ok(b) = self.block_of(&id) else { continue };
            blocks.push(b);
            if self.has(b, "accessories") {
                blocks.extend(self.ids(b, "accessories")?.iter().filter_map(|a| self.block_of(a).ok()));
            }
        }
        let names: std::collections::HashMap<u32, Vec<String>> = self.doc.structs().map(|s| (s.id, s.fields.iter().map(|f| f.name.clone()).collect())).collect();
        let mut n = 0;
        for b in blocks {
            let Block::Unit(u) = &mut self.doc.blocks[b] else { continue };
            let Some(fields) = names.get(&u.struct_id) else { continue };
            for (name, v) in fields.iter().zip(u.values.iter_mut()) {
                if !name.contains("wear") {
                    continue;
                }
                match v {
                    Value::F32(x) if *x != 0 => *x = 0,
                    Value::F32Arr(a) if a.iter().any(|x| *x != 0) => a.iter_mut().for_each(|x| *x = 0),
                    Value::U32(x) if *x != 0 => *x = 0,
                    Value::I32(x) if *x != 0 => *x = 0,
                    Value::I64(x) if *x != 0 => *x = 0,
                    _ => continue,
                }
                n += 1;
            }
        }
        Ok(n)
    }

    /// Fills the driven truck's tank (`fuel_relative` = 1). `false` with no driven truck.
    pub fn cheat_fuel(&mut self) -> Result<bool, Error> {
        let Some(t) = self.driven_truck()? else { return Ok(false) };
        self.set_number(t, "fuel_relative", 1.0)
    }

    /// Puts the player's truck (and an attached or stored trailer with it) at `to`.
    pub fn cheat_teleport(&mut self, to: Placement) -> Result<(), Error> {
        self.move_truck(to)
    }

    /// Puts the first owned trailer (`player.trailers[0]`) on the assigned truck with the Use writes
    /// (`use_trailer.rs`). The slot is taken as `USE_APPROACH_M` behind the truck, so the truck stays
    /// where it is; the trailer gets the 6x2 + ch_28 hitch rest pose and the joint pulls in any rest.
    /// Returns the trailer id.
    pub fn cheat_attach_trailer(&mut self) -> Result<String, Error> {
        let player = self.first("player")?;
        let first = match self.get(player, "trailers")? {
            Value::IdArr(a) => a.first().cloned(),
            _ => None,
        }
        .ok_or(Error::NoUnit("owned trailer"))?;
        let truck = self.summary()?.truck.ok_or(Error::NoUnit("player_vehicles"))?;
        let back = super::qrot(truck.rot, [0.0, 0.0, super::USE_APPROACH_M]);
        let slot = Placement { pos: [truck.pos[0] + back[0], truck.pos[1] + back[1], truck.pos[2] + back[2]], rot: truck.rot };
        let id = first.to_string();
        self.use_trailer(&id, &super::UseTrailer { slot, hitch_m: super::HITCH_6X2_CH28_M })?;
        Ok(id)
    }
}

/// A truck pose standing at `pos` with its nose along `dir` (x, z). Stock's forward is -Z.
pub fn facing(pos: [f64; 3], dir: [f64; 2]) -> Placement {
    let a = (-dir[0]).atan2(-dir[1]);
    let h = (a / 2.0) as f32;
    Placement { pos, rot: [h.cos(), 0.0, h.sin(), 0.0] }
}

#[cfg(test)]
mod tests {
    use super::facing;

    #[test]
    fn facing_points_the_nose() {
        for dir in [[1.0, 0.0], [0.0, 1.0], [-0.6, 0.8], [0.0, -1.0]] {
            let p = facing([0.0; 3], dir);
            let [w, x, y, z] = p.rot.map(f64::from);
            // The save editor's nose vector: -Z rotated by the quaternion.
            let f = [-2.0 * (x * z + w * y), -(1.0 - 2.0 * (x * x + y * y))];
            assert!((f[0] - dir[0]).abs() < 1e-5 && (f[1] - dir[1]).abs() < 1e-5, "{dir:?} -> {f:?}");
        }
    }
}
