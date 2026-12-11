//! The economy state of a stock save: bank, XP, skills, the current job and the job market.
//!
//! Field names are read from game-written saves (`bank`, `economy`, `company.job_offer[]` ->
//! `job_offer_data`, `player.current_job` -> `player_job`), the same way `wts-save` reads its
//! summary. `economy.heavy` is the valuable-cargo skill: an older name the save kept, per
//! leonlarsson/truck-save-editor's schema notes. Loans: `bank.loans[]` links `bank_loan` units
//! (spec `economy.md` 7.6, measured). Binary (BSII) and text saves both work.

use wts_save::bsii::{token_to_string, Block, Value};
use wts_save::game::GameSave;
use wts_save::text::TextDoc;

use crate::pay::{JobKind, Skills};

/// One offer of the job market, as stored.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedOffer {
    /// `company.volatile.<company>.<city>` of the source yard.
    pub source: String,
    /// `<company>.<city>` of the target.
    pub target: String,
    /// `cargo.<token>` without the prefix.
    pub cargo: String,
    pub kind: JobKind,
    pub units: u32,
    pub distance_km: u32,
    pub urgency: u32,
    pub ferry_price: i64,
    pub expiration_time: u32,
    pub trailer_definition: String,
}

/// The job the player is driving.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedJob {
    pub cargo: String,
    pub kind: JobKind,
    pub units: u32,
    pub distance_km: u32,
    pub urgency: u32,
    pub ferry_price: i64,
    pub start_time: u32,
    /// Deadline window, game minutes.
    pub time_lower_limit: u32,
    pub time_upper_limit: u32,
    pub total_fines: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EconomyState {
    pub money: i64,
    pub xp: u64,
    pub skills: Skills,
    pub game_time_min: u32,
    pub loans: Vec<SavedLoan>,
    /// `bank.loan_limit`; 0 when the save has none.
    pub loan_limit: i64,
    /// `bank.payment_timer`, game seconds to the next daily loan payment; `None` if absent.
    pub payment_timer_s: Option<f32>,
    /// `bank.overdraft`, `overdraft_timer` (seconds) and `overdraft_warn_count` (economy-complete D 3.9).
    pub overdraft: bool,
    pub overdraft_timer_s: f32,
    pub overdraft_warn_count: u32,
    /// `economy.screen_access_list`: the locked screen ids (spec `job-offers.md` 5a); empty when the save has none.
    pub screen_access: Vec<String>,
    /// `player.flags`; bit 3 (8) is set once the first job is past.
    pub flags: u32,
    pub job: Option<SavedJob>,
    pub offers: Vec<SavedOffer>,
    /// `player.driving_time`: the driving minutes the delivery window counts (economy-complete B 3.1).
    pub driving_time: u32,
    /// (`timestamp_day`, revenue - wage - maintenance - fuel) of the owned garages' profit logs.
    pub garage_log: Vec<(u32, i64)>,
}

/// One `bank_loan` unit (spec `economy.md` 7.6).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SavedLoan {
    /// Remaining principal.
    pub amount: i64,
    pub original_amount: i64,
    /// Game minute the loan was taken.
    pub time_stamp: u32,
    /// Yearly rate.
    pub interest_rate: f32,
    pub duration_weeks: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing(pub String);

impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "save: {}", self.0)
    }
}
impl std::error::Error for Missing {}

type R<T> = Result<T, Missing>;

/// What the reader needs from a save, binary or text. Units are indices.
trait Src {
    fn first(&self, kind: &str) -> R<usize>;
    fn all(&self, kind: &str) -> Vec<usize>;
    fn name(&self, u: usize) -> String;
    /// Text of a scalar field: numbers, strings without quotes, ids, `true`/`false`; `None` if absent.
    fn field(&self, u: usize, f: &'static str) -> Option<String>;
    /// Unit indices of an id array.
    fn ids(&self, u: usize, f: &'static str) -> Vec<usize>;
    /// A string array field, empty when absent.
    fn strs(&self, u: usize, f: &'static str) -> Vec<String>;
    fn id(&self, u: usize, f: &'static str) -> Option<usize>;

    fn int(&self, u: usize, f: &'static str) -> R<i64> {
        let v = self.field(u, f).ok_or_else(|| Missing(format!("{}.{f}", self.name(u))))?;
        v.parse().map_err(|_| Missing(format!("{}.{f} = {v}", self.name(u))))
    }
    /// A float field: `&` and eight hex digits (the bits) or a decimal number.
    fn flt(&self, u: usize, f: &'static str) -> R<f32> {
        let v = self.text(u, f)?;
        let bad = || Missing(format!("{}.{f} = {v}", self.name(u)));
        match v.strip_prefix('&') {
            Some(h) => u32::from_str_radix(h, 16).map(f32::from_bits).map_err(|_| bad()),
            None => v.parse().map_err(|_| bad()),
        }
    }
    fn text(&self, u: usize, f: &'static str) -> R<String> {
        self.field(u, f).ok_or_else(|| Missing(format!("{}.{f}", self.name(u))))
    }
}

impl Src for GameSave {
    fn first(&self, kind: &str) -> R<usize> {
        self.all(kind).first().copied().ok_or_else(|| Missing(format!("no {kind} unit")))
    }
    fn all(&self, kind: &str) -> Vec<usize> {
        GameSave::all(self, kind)
    }
    fn name(&self, u: usize) -> String {
        match &self.doc.blocks[u] {
            Block::Unit(x) => x.id.to_string(),
            _ => String::new(),
        }
    }
    fn field(&self, u: usize, f: &'static str) -> Option<String> {
        Some(match self.get(u, f).ok()? {
            Value::I32(x) => x.to_string(),
            Value::U32(x) => x.to_string(),
            Value::I64(x) => x.to_string(),
            Value::U64(x) => x.to_string(),
            Value::U16(x) => x.to_string(),
            Value::F32(b) => format!("&{b:08x}"),
            Value::Ordinal(x) => x.to_string(),
            Value::Bool(b) => (*b != 0).to_string(),
            Value::Str(s) => s.clone(),
            Value::Token(t) => token_to_string(*t),
            Value::Id(id) if id.is_null() => String::new(),
            Value::Id(id) => id.to_string(),
            _ => return None,
        })
    }
    fn strs(&self, u: usize, f: &'static str) -> Vec<String> {
        match self.get(u, f) {
            Ok(Value::StrArr(a)) => a.clone(),
            _ => Vec::new(),
        }
    }
    fn ids(&self, u: usize, f: &'static str) -> Vec<usize> {
        match self.get(u, f) {
            Ok(Value::IdArr(a)) => a.iter().filter(|i| !i.is_null()).filter_map(|i| self.block_of(i).ok()).collect(),
            _ => Vec::new(),
        }
    }
    fn id(&self, u: usize, f: &'static str) -> Option<usize> {
        match self.get(u, f).ok()? {
            Value::Id(id) if !id.is_null() => self.block_of(id).ok(),
            _ => None,
        }
    }
}

fn unquote(v: &str) -> String {
    let v = v.trim();
    if v == "null" {
        return String::new();
    }
    v.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(v).to_string()
}

impl Src for TextDoc {
    fn first(&self, kind: &str) -> R<usize> {
        self.units.iter().position(|u| u.kind == kind).ok_or_else(|| Missing(format!("no {kind} unit")))
    }
    fn all(&self, kind: &str) -> Vec<usize> {
        (0..self.units.len()).filter(|&i| self.units[i].kind == kind).collect()
    }
    fn name(&self, u: usize) -> String {
        self.units[u].id.clone()
    }
    fn field(&self, u: usize, f: &'static str) -> Option<String> {
        self.units[u].get(f).map(unquote)
    }
    fn strs(&self, u: usize, f: &'static str) -> Vec<String> {
        self.units[u].array(f).into_iter().map(unquote).collect()
    }
    fn ids(&self, u: usize, f: &'static str) -> Vec<usize> {
        self.units[u].array(f).into_iter().filter_map(|id| self.units.iter().position(|x| x.id == id.trim())).collect()
    }
    fn id(&self, u: usize, f: &'static str) -> Option<usize> {
        let id = self.field(u, f)?;
        if id.is_empty() {
            return None;
        }
        self.units.iter().position(|x| x.id == id)
    }
}

fn cargo_token(s: &str) -> String {
    s.strip_prefix("cargo.").unwrap_or(s).to_string()
}

fn read(s: &dyn Src) -> R<EconomyState> {
    let econ = s.first("economy")?;
    let bank = s.first("bank")?;
    let player = s.first("player")?;
    let skill = |f| s.int(econ, f).unwrap_or(0).max(0) as u32;
    let skills = Skills { long_distance: skill("long_dist"), valuable: skill("heavy"), fragile: skill("fragile"), urgent: skill("urgent"), adr: skill("adr") };
    let job = match s.id(player, "current_job") {
        Some(j) => {
            let kind = if s.id(j, "company_truck").is_some() {
                JobKind::Quick
            } else if s.field(j, "is_cargo_market_job").as_deref() == Some("true") {
                JobKind::CargoMarket
            } else {
                JobKind::FreightMarket
            };
            Some(SavedJob {
                cargo: cargo_token(&s.text(j, "cargo")?),
                kind,
                units: s.int(j, "units_count")? as u32,
                distance_km: s.int(j, "planned_distance_km")? as u32,
                urgency: s.int(j, "urgency")? as u32,
                ferry_price: s.int(j, "ferry_price")?,
                start_time: s.int(j, "start_time")? as u32,
                time_lower_limit: s.int(j, "time_lower_limit")? as u32,
                time_upper_limit: s.int(j, "time_upper_limit")? as u32,
                total_fines: s.int(j, "total_fines")?,
            })
        }
        None => None,
    };
    let mut offers = Vec::new();
    for c in s.all("company") {
        let source = s.name(c);
        for o in s.ids(c, "job_offer") {
            let cargo = s.text(o, "cargo").unwrap_or_default();
            if cargo.is_empty() {
                continue;
            }
            let truck = s.field(o, "company_truck").unwrap_or_default();
            offers.push(SavedOffer {
                source: source.clone(),
                target: s.text(o, "target")?,
                cargo: cargo_token(&cargo),
                kind: if truck.is_empty() { JobKind::FreightMarket } else { JobKind::Quick },
                units: s.int(o, "units_count")? as u32,
                distance_km: s.int(o, "shortest_distance_km")? as u32,
                urgency: s.int(o, "urgency")? as u32,
                ferry_price: s.int(o, "ferry_price")?,
                expiration_time: s.int(o, "expiration_time")? as u32,
                trailer_definition: s.text(o, "trailer_definition").unwrap_or_default(),
            });
        }
    }
    Ok(EconomyState {
        money: s.int(bank, "money_account")?,
        xp: s.int(econ, "experience_points")?.max(0) as u64,
        skills,
        game_time_min: s.int(econ, "game_time")? as u32,
        loans: s
            .ids(bank, "loans")
            .into_iter()
            .map(|l| {
                Ok(SavedLoan {
                    amount: s.int(l, "amount")?,
                    original_amount: s.int(l, "original_amount")?,
                    time_stamp: s.int(l, "time_stamp")? as u32,
                    interest_rate: s.flt(l, "interest_rate")?,
                    duration_weeks: s.int(l, "duration")? as u32,
                })
            })
            .collect::<R<_>>()?,
        loan_limit: s.int(bank, "loan_limit").unwrap_or(0),
        payment_timer_s: s.flt(bank, "payment_timer").ok(),
        overdraft: s.field(bank, "overdraft").as_deref() == Some("true"),
        overdraft_timer_s: s.flt(bank, "overdraft_timer").unwrap_or(0.0),
        overdraft_warn_count: s.int(bank, "overdraft_warn_count").unwrap_or(0).max(0) as u32,
        screen_access: s.strs(econ, "screen_access_list"),
        flags: s.int(player, "flags").unwrap_or(0).max(0) as u32,
        job,
        offers,
        driving_time: s.int(player, "driving_time").unwrap_or(0).max(0) as u32,
        garage_log: garage_log(s),
    })
}

/// The profit entries of the owned garages (`status` bit 1; hud-complete 6.1 R11).
fn garage_log(s: &dyn Src) -> Vec<(u32, i64)> {
    let int = |u, f| s.int(u, f).unwrap_or(0);
    s.all("garage")
        .into_iter()
        .filter(|&g| int(g, "status") & 2 != 0)
        .filter_map(|g| s.id(g, "profit_log"))
        .flat_map(|log| s.ids(log, "stats_data"))
        .map(|e| (int(e, "timestamp_day").max(0) as u32, int(e, "revenue") - int(e, "wage") - int(e, "maintenance") - int(e, "fuel")))
        .collect()
}

impl EconomyState {
    pub fn read(save: &GameSave) -> R<Self> {
        read(save)
    }

    pub fn read_text(save: &TextDoc) -> R<Self> {
        read(save)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text save in the shape the game writes (values ours).
    const SAVE: &str = "SiiNunit\r\n{\r\neconomy : _nameless.1 {\r\n bank: _nameless.2\r\n player: _nameless.3\r\n game_time: 628\r\n experience_points: 900\r\n adr: 3\r\n long_dist: 2\r\n heavy: 1\r\n fragile: 0\r\n urgent: 4\r\n}\r\n\r\nbank : _nameless.2 {\r\n money_account: 123456\r\n loans: 2\r\n loans[0]: _nameless.7\r\n loans[1]: _nameless.8\r\n loan_limit: 130000\r\n payment_timer: &45daf2b0\r\n}\r\n\r\nbank_loan : _nameless.7 {\r\n amount: 10000\r\n original_amount: 10000\r\n time_stamp: 603\r\n interest_rate: &3e6b851f\r\n duration: 4\r\n}\r\n\r\nbank_loan : _nameless.8 {\r\n amount: 48000\r\n original_amount: 50000\r\n time_stamp: 603\r\n interest_rate: 0.15\r\n duration: 6\r\n}\r\n\r\nplayer : _nameless.3 {\r\n current_job: _nameless.4\r\n}\r\n\r\nplayer_job : _nameless.4 {\r\n company_truck: _nameless.9\r\n time_lower_limit: 539\r\n time_upper_limit: 939\r\n total_fines: 0\r\n cargo: cargo.stones\r\n is_cargo_market_job: false\r\n start_time: 600\r\n planned_distance_km: 41\r\n ferry_price: 0\r\n urgency: 0\r\n units_count: 7\r\n}\r\n\r\nvehicle : _nameless.9 {\r\n}\r\n\r\ncompany : company.volatile.gld_frm.dodge_city {\r\n job_offer: 2\r\n job_offer[0]: _nameless.5\r\n job_offer[1]: _nameless.6\r\n}\r\n\r\njob_offer_data : _nameless.5 {\r\n target: \"pic_mkt.garden_city\"\r\n expiration_time: 605\r\n urgency: 1\r\n shortest_distance_km: 66\r\n ferry_price: 0\r\n cargo: cargo.flour\r\n company_truck: \"westernstar_49x_s72\"\r\n trailer_definition: trailer_def.scs.box.single_53f.dryvan\r\n units_count: 22\r\n}\r\n\r\njob_offer_data : _nameless.6 {\r\n target: \"\"\r\n cargo: null\r\n}\r\n}\r\n";

    /// economy-complete.md D 3.9, D20, D23: the bank and bank_loan fields and the six economy skill fields read from a save.
    #[test]
    fn reads_a_text_save() {
        let st = EconomyState::read_text(&TextDoc::parse(SAVE)).unwrap();
        assert_eq!((st.money, st.xp, st.game_time_min, st.loans.len(), st.loan_limit), (123456, 900, 628, 2, 130000));
        assert_eq!(st.loans[0], SavedLoan { amount: 10000, original_amount: 10000, time_stamp: 603, interest_rate: 0.23, duration_weeks: 4 });
        assert_eq!((st.loans[1].amount, st.loans[1].original_amount, st.loans[1].interest_rate), (48000, 50000, 0.15));
        assert!((st.payment_timer_s.unwrap() - 7006.336).abs() < 0.01);
        // Restored into the bank: the next run is 628 + 117 min. Both loans (taken at 603) are
        // 142 min old then and skip it; they pay at the run after (spec 7.5).
        let e = crate::Economy::from_save(&st);
        assert_eq!(e.bank.loans.len(), 2);
        assert_eq!((e.bank.loans[0].remaining, e.bank.loans[0].time_stamp, e.bank.next_run_min), (10000, 603, Some(745)));
        let mut b = e.bank.clone();
        b.advance(745 + 1439);
        assert_eq!(b.balance, 123456);
        b.advance(745 + 1440);
        assert_eq!(b.balance, 123456 - 362 - b.loans[1].daily());
        assert_eq!(e.bank.loans[0].weekly(), 2528);
        assert_eq!(st.skills, Skills { long_distance: 2, valuable: 1, fragile: 0, urgent: 4, adr: 3 });
        let j = st.job.unwrap();
        assert_eq!((j.cargo.as_str(), j.kind, j.units, j.distance_km), ("stones", JobKind::Quick, 7, 41));
        assert_eq!(st.offers.len(), 1);
        let o = &st.offers[0];
        assert_eq!((o.cargo.as_str(), o.kind, o.units, o.distance_km, o.urgency), ("flour", JobKind::Quick, 22, 66, 1));
        assert_eq!(o.target, "pic_mkt.garden_city");
        assert_eq!(o.source, "company.volatile.gld_frm.dodge_city");
    }

    /// economy-complete.md D 3.9: the overdraft fields default to off when the save has none, and read when present.
    #[test]
    fn d3_9_overdraft_fields() {
        let st = EconomyState::read_text(&TextDoc::parse(SAVE)).unwrap();
        assert_eq!((st.overdraft, st.overdraft_timer_s, st.overdraft_warn_count), (false, 0.0, 0));
        let with = SAVE.replace(" money_account: 123456\r\n", " money_account: -5\r\n overdraft: true\r\n overdraft_timer: 60\r\n overdraft_warn_count: 2\r\n");
        let st = EconomyState::read_text(&TextDoc::parse(&with)).unwrap();
        assert_eq!((st.money, st.overdraft, st.overdraft_timer_s, st.overdraft_warn_count), (-5, true, 60.0, 2));
    }

    /// The first save of a new career with a first job (our writer, `first.rs`) reads back with this reader: the
    /// `--econ` failure `_nameless.100.000f.ferry_price` was a job unit without the fields stock writes.
    #[test]
    fn new_career_first_job_save_reads_back() {
        use wts_save::first::{CareerStart, FirstJob};
        use wts_save::game::Placement;
        let at = Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
        let job = FirstJob { cargo: "scaffolding".into(), source: ("gld_frm".into(), "san_diego".into()), target: ("pic_mkt".into(), "san_diego".into()), cargo_kg: 9000.0, planned_km: 31, target_at: [1.0, 2.0, 3.0] };
        let start = CareerStart { hq_city: "san_diego".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: Some(("prestige.force_flat.single_53_3.flatbed_f".into(), at, true)), job: Some(job), face: 10, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] };
        let text = wts_save::first::game_text(&start);
        let st = EconomyState::read_text(&wts_save::text::TextDoc::parse(&text)).unwrap();
        let j = st.job.unwrap();
        assert_eq!((j.cargo.as_str(), j.kind, j.units, j.distance_km, j.ferry_price), ("scaffolding", JobKind::Quick, 1, 31, 0));
        assert_eq!((j.start_time, j.time_lower_limit, j.time_upper_limit), (600, 539, 2040));
        assert_eq!(st.money, 1500);
    }
}
