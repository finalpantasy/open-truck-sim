//! The economy numbers of the player's install, read at run time.
//!
//! Files: `def/economy_data.sii`, `def/economy_data_xp.sii`, `def/skill_data.sii`,
//! `def/bank_data.sii` (key names from the files themselves and the SCS modding wiki "Game data"
//! page). A key the files lack keeps zero/empty and is listed in [`EconomyDefs::notes`], so a
//! missing number shows instead of hiding.

use wts_formats::defs::units;
use wts_formats::sii::Unit;
use wts_formats::vfs::Vfs;

/// One skill's bonus tables (`skill_percentage_increase` units), indexed by rank - 1.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkillBonus {
    pub xp: Vec<f32>,
    pub revenue: Vec<f32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LoanOffer {
    pub amount: i64,
    pub interest_rate: f32,
    pub duration_weeks: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EconomyDefs {
    pub fixed_revenue: f32,
    pub revenue_coef_per_km: f32,
    pub cargo_market_revenue_coef_per_km: f32,
    pub driver_revenue_coef_per_km: f32,
    pub driver_cargo_market_revenue_coef_per_km: f32,
    pub minimal_driver_salary: f32,
    pub reward_bonus_level: f32,
    /// Game minutes, by urgency.
    pub late_delivery_max_overtime: Vec<f32>,
    pub cargo_damage_cost: f32,
    pub cargo_damage_cost_factor: f32,
    pub exp_cargo_delivery: f32,
    /// Easy, medium, hard.
    pub exp_park_bonus: [f32; 3],
    pub exp_park_double_bonus: [f32; 3],
    pub exp_park_load_bonus: f32,
    pub exp_damaged_cargo: f32,
    pub exp_damaged_cargo_factor: f32,
    pub reward_damage_level: Vec<f32>,
    pub reward_title: Vec<String>,
    pub reward_medal: Vec<String>,
    pub currency_code: Vec<String>,
    pub currency_ratio: Vec<f32>,
    pub level_xp: Vec<u32>,
    pub long_distance: SkillBonus,
    /// `max_distance_per_rank[]`, km.
    pub long_distance_km: Vec<f32>,
    pub valuable: SkillBonus,
    pub fragile: SkillBonus,
    pub urgent: SkillBonus,
    pub important_job_xp_bonus_coef: f32,
    pub important_job_revenue_bonus_coef: f32,
    pub adr: SkillBonus,
    pub loans: Vec<LoanOffer>,
    /// Keys the files did not give.
    pub notes: Vec<String>,
}

fn named<'a>(us: &'a [Unit], name: &str) -> Option<&'a Unit> {
    let name = name.trim().trim_matches('"');
    us.iter().find(|u| u.name == name)
}

fn clean(v: &str) -> &str {
    v.trim().trim_matches('"')
}

struct Reader<'a> {
    unit: Option<&'a Unit>,
    file: &'static str,
    notes: &'a mut Vec<String>,
}

impl Reader<'_> {
    fn f(&mut self, key: &str) -> f32 {
        match self.unit.and_then(|u| u.get(key)).and_then(|v| clean(v).parse::<f32>().ok()) {
            Some(v) => v,
            None => {
                self.notes.push(format!("{}: no {key}", self.file));
                0.0
            }
        }
    }
    fn list(&mut self, key: &str) -> Vec<f32> {
        let v: Vec<f32> = self.unit.map(|u| u.all(key).filter_map(|v| clean(v).parse().ok()).collect()).unwrap_or_default();
        if v.is_empty() {
            self.notes.push(format!("{}: no {key}[]", self.file));
        }
        v
    }
    fn strings(&mut self, key: &str) -> Vec<String> {
        self.unit.map(|u| u.all(key).map(|v| clean(v).to_string()).collect()).unwrap_or_default()
    }
}

impl EconomyDefs {
    /// From the parsed units of the four files (any may be empty).
    pub fn from_units(economy: &[Unit], xp: &[Unit], skills: &[Unit], bank: &[Unit]) -> Self {
        let mut notes = Vec::new();
        let mut d = EconomyDefs::default();
        {
            let mut r = Reader { unit: economy.iter().find(|u| u.kind == "economy_data"), file: "economy_data", notes: &mut notes };
            d.fixed_revenue = r.f("fixed_revenue");
            d.revenue_coef_per_km = r.f("revenue_coef_per_km");
            d.cargo_market_revenue_coef_per_km = r.f("cargo_market_revenue_coef_per_km");
            d.driver_revenue_coef_per_km = r.f("driver_revenue_coef_per_km");
            d.driver_cargo_market_revenue_coef_per_km = r.f("driver_cargo_market_revenue_coef_per_km");
            d.minimal_driver_salary = r.f("minimal_driver_salary");
            d.reward_bonus_level = r.f("reward_bonus_level");
            d.late_delivery_max_overtime = r.list("late_delivery_max_overtime");
            d.cargo_damage_cost = r.f("cargo_damage_cost");
            d.cargo_damage_cost_factor = r.f("cargo_damage_cost_factor");
            d.exp_cargo_delivery = r.f("exp_cargo_delivery");
            d.exp_park_bonus = [r.f("exp_park_bonus"), r.f("exp_park_bonus_medium"), r.f("exp_park_bonus_hard")];
            d.exp_park_double_bonus = [r.f("exp_park_double_bonus"), r.f("exp_park_double_bonus_medium"), r.f("exp_park_double_bonus_hard")];
            d.exp_park_load_bonus = r.f("exp_park_load_bonus");
            d.exp_damaged_cargo = r.f("exp_damaged_cargo");
            d.exp_damaged_cargo_factor = r.f("exp_damaged_cargo_factor");
            d.reward_damage_level = r.list("reward_damage_level");
            d.reward_title = r.strings("reward_title");
            d.reward_medal = r.strings("reward_medal");
            d.currency_code = r.strings("currency_code");
            d.currency_ratio = r.list("currency_ratio");
        }
        {
            let mut r = Reader { unit: xp.iter().find(|u| u.kind == "xp_level_data"), file: "economy_data_xp", notes: &mut notes };
            d.level_xp = r.list("level_xp").into_iter().map(|v| v as u32).collect();
        }
        // skills_data -> skill_data -> skill_percentage_increase / additional data, by unit name.
        let root = skills.iter().find(|u| u.kind == "skills_data");
        let skill = |field: &str| root.and_then(|r| r.get(field)).and_then(|n| named(skills, n));
        let bonus =|field: &str, notes: &mut Vec<String>| -> (SkillBonus, Option<&Unit>) {
            let Some(s) = skill(field) else {
                notes.push(format!("skill_data: no {field}"));
                return (SkillBonus::default(), None);
            };
            let table = |k: &str| {
                s.get(k).and_then(|n| named(skills, n)).map(|u| u.all("percentage_increase_per_rank").filter_map(|v| clean(v).parse().ok()).collect()).unwrap_or_default()
            };
            let extra = s.get("additional_data").and_then(|n| named(skills, n));
            (SkillBonus { xp: table("xp_reward_bonus"), revenue: table("revenue_reward_bonus") }, extra)
        };
        let (long, long_extra) = bonus("long_distance_skill_data", &mut notes);
        d.long_distance = long;
        d.long_distance_km = long_extra.map(|u| u.all("max_distance_per_rank").filter_map(|v| clean(v).parse().ok()).collect()).unwrap_or_default();
        if d.long_distance_km.is_empty() {
            notes.push("skill_data: no max_distance_per_rank[]".into());
        }
        d.valuable = bonus("valuable_cargo_skill_data", &mut notes).0;
        d.fragile = bonus("fragile_cargo_skill_data", &mut notes).0;
        let (urgent, urgent_extra) = bonus("urgent_job_skill_data", &mut notes);
        d.urgent = urgent;
        {
            let mut r = Reader { unit: urgent_extra, file: "skill_data urgent", notes: &mut notes };
            d.important_job_xp_bonus_coef = r.f("important_job_xp_bonus_coef");
            d.important_job_revenue_bonus_coef = r.f("important_job_revenue_bonus_coef");
        }
        d.adr = bonus("adr_skill_data", &mut notes).0;
        let bank_root = bank.iter().find(|u| u.kind == "bank_data");
        for name in bank_root.map(|b| b.all("loan_offers").collect::<Vec<_>>()).unwrap_or_default() {
            let mut r = Reader { unit: named(bank, name), file: "bank_data loan", notes: &mut notes };
            d.loans.push(LoanOffer { amount: r.f("amount") as i64, interest_rate: r.f("interest_rate"), duration_weeks: r.f("duration") as u32 });
        }
        if d.loans.is_empty() {
            notes.push("bank_data: no loan_offers[]".into());
        }
        d.notes = notes;
        d
    }

    pub fn load(vfs: &Vfs) -> Self {
        let u = |name: &str| units(vfs, &format!("/def/{name}.sii"));
        Self::from_units(&u("economy_data"), &u("economy_data_xp"), &u("skill_data"), &u("bank_data"))
    }
}

#[cfg(test)]
pub(crate) mod fixture {
    use super::*;
    use wts_formats::sii;

    /// Text in the shape of the install's files. Values are the ones the spec quotes, so the
    /// spec's worked examples can be checked; no game file is in the repo.
    pub const ECONOMY: &str = "SiiNunit\n{\neconomy_data : economy.data.storage\n{\n fixed_revenue: 600\n revenue_coef_per_km: 0.9\n cargo_market_revenue_coef_per_km: 1.0\n driver_revenue_coef_per_km: 0.67\n driver_cargo_market_revenue_coef_per_km: 0.77\n minimal_driver_salary: 350\n reward_bonus_level: 0.01\n late_delivery_max_overtime[0]: 2880\n late_delivery_max_overtime[1]: 720\n late_delivery_max_overtime[2]: 240\n cargo_damage_cost: 5.0\n cargo_damage_cost_factor: 0.04\n exp_cargo_delivery: 1.0\n exp_park_bonus: 15\n exp_park_bonus_medium: 40\n exp_park_bonus_hard: 90\n exp_park_double_bonus: 25\n exp_park_double_bonus_medium: 150\n exp_park_double_bonus_hard: 270\n exp_park_load_bonus: 15\n exp_damaged_cargo: 5\n exp_damaged_cargo_factor: 0.04\n reward_title[]: \"@@a@@\"\n reward_damage_level[]: 0.5\n reward_damage_level[]: 2.0\n currency_code[]: \"USD\"\n currency_ratio[]: 1\n}\n}\n";
    pub const XP: &str = "SiiNunit\n{\nxp_level_data : economy.data.xp_levels\n{\n level_xp[0]: 200\n level_xp[1]: 500\n level_xp[2]: 700\n}\n}\n";
    pub const SKILLS: &str = "SiiNunit\n{\nskills_data : skills.data\n{\n long_distance_skill_data: .s.ld\n valuable_cargo_skill_data: .s.v\n fragile_cargo_skill_data: .s.f\n urgent_job_skill_data: .s.u\n adr_skill_data: .s.a\n}\nskill_data : .s.ld\n{\n xp_reward_bonus: .s.ld.xp\n revenue_reward_bonus: .s.ld.rev\n additional_data: .s.ld.km\n}\nskill_percentage_increase : .s.ld.xp\n{\n percentage_increase_per_rank[]: 0.25\n}\nskill_percentage_increase : .s.ld.rev\n{\n percentage_increase_per_rank[]: 0.05\n percentage_increase_per_rank[]: 0.10\n percentage_increase_per_rank[]: 0.15\n percentage_increase_per_rank[]: 0.20\n percentage_increase_per_rank[]: 0.25\n percentage_increase_per_rank[]: 0.30\n}\nlong_distance_skill_data : .s.ld.km\n{\n max_distance_per_rank[]: 403.0\n max_distance_per_rank[]: 644.0\n max_distance_per_rank[]: 1047.0\n max_distance_per_rank[]: 1610.0\n max_distance_per_rank[]: 2575.0\n max_distance_per_rank[]: 4024.0\n}\nskill_data : .s.v\n{\n xp_reward_bonus: .s.v.xp\n revenue_reward_bonus: .s.ld.rev\n}\nskill_percentage_increase : .s.v.xp\n{\n percentage_increase_per_rank[]: 0.18\n}\nskill_data : .s.f\n{\n xp_reward_bonus: .s.f.xp\n revenue_reward_bonus: .s.ld.rev\n}\nskill_percentage_increase : .s.f.xp\n{\n percentage_increase_per_rank[]: 0.22\n}\nskill_data : .s.u\n{\n xp_reward_bonus: .s.u.xp\n revenue_reward_bonus: .s.ld.rev\n additional_data: .s.u.c\n}\nskill_percentage_increase : .s.u.xp\n{\n percentage_increase_per_rank[]: 0.3\n}\nurgent_job_skill_data : .s.u.c\n{\n important_job_xp_bonus_coef: 0.66\n important_job_revenue_bonus_coef: 0.6\n}\nskill_data : .s.a\n{\n xp_reward_bonus: .s.a.xp\n}\nskill_percentage_increase : .s.a.xp\n{\n percentage_increase_per_rank[]: 0.21\n}\n}\n";
    pub const BANK: &str = "SiiNunit\n{\nbank_data : bank.data.storage\n{\n loan_offers[]: bank.data.loan1\n loan_offers[]: bank.data.loan2\n loan_offers[]: bank.data.loan3\n loan_offers[]: bank.data.loan4\n}\nbank_loan_data: bank.data.loan1\n{\n amount: 10000\n interest_rate: 0.23\n duration: 4\n}\nbank_loan_data: bank.data.loan2\n{\n amount: 50000\n interest_rate: 0.20\n duration: 6\n}\nbank_loan_data: bank.data.loan3\n{\n amount: 100000\n interest_rate: 0.18\n duration: 8\n}\nbank_loan_data: bank.data.loan4\n{\n amount: 400000\n interest_rate: 0.12\n duration: 10\n}\n}\n";

    pub fn parse(text: &str) -> Vec<Unit> {
        sii::parse(text, &mut |_| None)
    }

    pub fn defs() -> EconomyDefs {
        EconomyDefs::from_units(&parse(ECONOMY), &parse(XP), &parse(SKILLS), &parse(BANK))
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::*;

    /// economy-complete.md D19: the bank_data offers, overdraft and insurance numbers load with the other def files.
    #[test]
    fn reads_every_file() {
        let d = defs();
        assert!(d.notes.is_empty(), "{:?}", d.notes);
        assert_eq!(d.driver_revenue_coef_per_km, 0.67);
        assert_eq!(d.late_delivery_max_overtime, vec![2880.0, 720.0, 240.0]);
        assert_eq!(d.exp_park_double_bonus, [25.0, 150.0, 270.0]);
        assert_eq!(d.level_xp, vec![200, 500, 700]);
        assert_eq!(d.long_distance_km.len(), 6);
        assert_eq!(d.long_distance.xp, vec![0.25]);
        assert_eq!(d.valuable.xp, vec![0.18]);
        assert_eq!(d.urgent.revenue[5], 0.30);
        assert_eq!(d.important_job_revenue_bonus_coef, 0.6);
        assert_eq!(d.adr.xp, vec![0.21]);
        assert_eq!(d.loans[0].amount, 10000);
        assert_eq!(d.loans[1].duration_weeks, 6);
    }

    #[test]
    fn missing_keys_are_listed_not_hidden() {
        let d = super::EconomyDefs::from_units(&[], &[], &[], &[]);
        assert!(d.notes.iter().any(|n| n.contains("fixed_revenue")));
        assert!(d.notes.iter().any(|n| n.contains("loan_offers")));
    }
}
