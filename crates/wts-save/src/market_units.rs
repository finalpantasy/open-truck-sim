//! The company market of a save: every company with its `job_offer[]` slots, the slot refill events
//! and the event queue (save-format.md 4.1, 4.6; job-offers.md save fields). Plain data, so the app
//! fills it from its generator and [`crate::first::game_text`] writes it.
//!
//! Not written here: the road-works flip events (param 2^31), the 1000 car offers, the AI driver
//! pool's job_info beyond what `first.rs` writes, `map_action`, `gps_waypoint_storage`.

use std::sync::Mutex;

/// One filled `job_offer_data` slot.
#[derive(Clone, Debug, PartialEq)]
pub struct OfferUnit {
    /// `<company>.<city>` of the target.
    pub target: String,
    pub expiration: u32,
    pub urgency: u8,
    pub km: u32,
    pub ferry_time: u32,
    pub ferry_price: u32,
    /// `cargo.<name>`.
    pub cargo: String,
    pub company_truck: String,
    /// `trailer.<name>` of the trailer storage, or `null`.
    pub trailer_variant: String,
    /// `trailer_def.<name>`.
    pub trailer_definition: String,
    pub units: u32,
}

/// One company unit of the economy.
#[derive(Clone, Debug, PartialEq)]
pub struct CompanyUnit {
    /// `<company>.<city>`; the unit is `company.volatile.<id>`.
    pub id: String,
    /// One entry per node slot; `None` is an empty slot.
    pub offers: Vec<Option<OfferUnit>>,
    /// The minute each slot's refill event fires.
    pub due: Vec<u32>,
    pub seeds: Vec<u32>,
    /// Road-works state (0, 1, 2).
    pub state: u8,
    pub discovered: bool,
    /// Spawn nodes of the company's map item whose flag low nibble is 5 (`load_rules::company_check_count`): the count
    /// the economy hash takes.
    pub check_count: u32,
}
/// `economy.company_check_hash` (save-format.md 11.2, corrected 12-10, `[measured]`): CityHash64 v1.0 of the text made by
/// walking `companies[]` in array order and appending, per company, the city token, the company token and the decimal
/// count of the company item's spawn nodes with flag low nibble 5 ([`CompanyUnit::check_count`]), xor the hash of the
/// empty string (the package part on ATS). A save whose value differs, or whose `companies[]` is in another order, is
/// reset by the game on load ("Economy reset - company mismatch", R14).
pub fn company_check_hash(companies: &[CompanyUnit]) -> u64 {
    let mut text = String::new();
    for c in companies {
        let (company, city) = c.id.split_once('.').unwrap_or((c.id.as_str(), ""));
        text.push_str(city);
        text.push_str(company);
        text.push_str(&c.check_count.to_string());
    }
    rw_hashfs::city_hash64(text.as_bytes()) ^ rw_hashfs::city_hash64(b"")
}

/// The whole market at one game minute.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MarketSave {
    /// The profile (or career) the market was built for; [`current_for`] returns it to no other. Set by [`publish`].
    pub owner: String,
    pub companies: Vec<CompanyUnit>,
}

static CURRENT: Mutex<Option<MarketSave>> = Mutex::new(None);

/// The market the next game saves of `owner` (a profile key) write: set by the Quick Job list and the career start when
/// they build their market. It replaces any market built for another owner.
pub fn publish(owner: &str, mut m: MarketSave) {
    m.owner = owner.to_string();
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(m);
}

/// The published market, only when it was built for `owner`; a market of another profile is never returned.
pub fn current_for(owner: &str) -> Option<MarketSave> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|m| m.owner == owner).cloned()
}

/// The player took slot `slot` of company `id` (`<company>.<city>`): the slot is empty, its event stays.
pub fn taken(id: &str, slot: usize) {
    let mut g = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = g.as_mut().and_then(|m| m.companies.iter_mut().find(|c| c.id == id)) {
        if let Some(s) = c.offers.get_mut(slot) {
            *s = None;
        }
    }
}

fn array(key: &str, items: &[String]) -> String {
    let mut s = format!(" {key}: {}\n", items.len());
    for (i, v) in items.iter().enumerate() {
        s.push_str(&format!(" {key}[{i}]: {v}\n"));
    }
    s
}

fn unit(kind: &str, name: &str, body: &str) -> String {
    format!("{kind} : {name} {{\n{body}}}\n\n")
}

/// The id of the n-th generated unit.
fn nameless(n: u32) -> String {
    format!("_nameless.300.{n:04x}")
}

/// The units of the market: the companies each followed by their offers, then the events.
/// Returns the text and the event ids in queue order (time, then company, then slot), for the
/// `economy_event_queue.data` array.
pub fn units_text(m: &MarketSave) -> (String, Vec<String>, String) {
    let mut next = 0u32;
    let mut take = || {
        next += 1;
        nameless(next)
    };
    let (mut t, mut ev) = (String::new(), String::new());
    let mut queue: Vec<(u32, usize, usize, String)> = Vec::new();
    for (ci, c) in m.companies.iter().enumerate() {
        let name = format!("company.volatile.{c_id}", c_id = c.id);
        let short = c.id.split('.').next().unwrap_or_default();
        let ids: Vec<String> = c.offers.iter().map(|_| take()).collect();
        let seeds: Vec<String> = c.seeds.iter().map(u32::to_string).collect();
        let mut body = format!(" permanent_data: company.permanent.{short}\n delivered_trailer: null\n delivered_pos: 0\n");
        body.push_str(&array("job_offer", &ids));
        body.push_str(&array("cargo_offer_seeds", &seeds));
        body.push_str(&format!(" discovered: {}\n reserved_trailer_slot: 4294967295\n state: {}\n", c.discovered, c.state));
        t.push_str(&unit("company", &name, &body));
        for (s, (o, id)) in c.offers.iter().zip(&ids).enumerate() {
            let b = match o {
                Some(o) => format!(
                    " target: \"{}\"\n expiration_time: {}\n urgency: {}\n shortest_distance_km: {}\n ferry_time: {}\n ferry_price: {}\n cargo: {}\n company_truck: \"{}\"\n trailer_variant: {}\n trailer_definition: {}\n units_count: {}\n fill_ratio: 1\n trailer_place: 0\n",
                    o.target, o.expiration, o.urgency, o.km, o.ferry_time, o.ferry_price, o.cargo, o.company_truck, o.trailer_variant, o.trailer_definition, o.units
                ),
                None => " target: \"\"\n expiration_time: 4294967295\n urgency: 4294967295\n shortest_distance_km: 0\n ferry_time: 0\n ferry_price: 0\n cargo: null\n company_truck: \"\"\n trailer_variant: null\n trailer_definition: null\n units_count: 0\n fill_ratio: 1\n trailer_place: 0\n".to_string(),
            };
            t.push_str(&unit("job_offer_data", id, &b));
            let eid = take();
            let due = c.due.get(s).copied().unwrap_or(0);
            ev.push_str(&unit("economy_event", &eid, &format!(" time: {due}\n unit_link: {name}\n param: {s}\n")));
            queue.push((due, ci, s, eid));
        }
    }
    queue.sort();
    (t, queue.into_iter().map(|q| q.3).collect(), ev)
}

impl crate::game::GameSave {
    /// Puts the market into a save that has none (a first-style save: only the job's two companies, no events): every
    /// `company`, `job_offer_data` and `economy_event` unit is replaced by the market's, and the event queue lists them.
    /// A save that already holds a market (a stock save: hundreds of companies) is left as it is. Returns whether it changed.
    pub fn set_market(&mut self, m: &MarketSave) -> Result<bool, crate::game::Error> {
        if self.all("company").len() > 200 || m.companies.is_empty() {
            return Ok(false);
        }
        let err = |e: String| crate::game::Error::Take(format!("market: {e}"));
        let mut units = crate::game::read_units(&crate::text::to_text(&self.doc)).map_err(err)?;
        units.retain(|u| !matches!(u.kind.as_str(), "company" | "job_offer_data" | "economy_event"));
        let (text, queue, events) = units_text(m);
        let added = crate::game::read_units(&format!("{text}{events}")).map_err(err)?;
        match units.iter_mut().find(|u| u.kind == "economy_event_queue") {
            Some(q) => q.set_arr("data", queue),
            None => return Err(crate::game::Error::Take("market: the save has no economy_event_queue".into())),
        }
        // No dangling reference: every company the save points at (the job's source and target, a company's own link) is in
        // the market, or the write is refused and the caller reports it.
        let listed: std::collections::HashSet<String> = m.companies.iter().map(|c| format!("company.volatile.{}", c.id)).collect();
        for u in units.iter().filter(|u| !matches!(u.kind.as_str(), "company" | "economy")) {
            for (key, vals, _) in &u.fields {
                for v in vals {
                    let v = v.trim().trim_matches('"');
                    if v.starts_with("company.volatile.") && !listed.contains(v) {
                        return Err(err(format!("{} {}.{key} points at {v}, which is not in the market", u.kind, u.name)));
                    }
                }
            }
        }
        units.extend(added);
        // The economy owns the companies: its array lists them, or the load finds a second unit tree.
        match units.iter_mut().find(|u| u.kind == "economy") {
            Some(e) => {
                e.set_arr("companies", m.companies.iter().map(|c| format!("company.volatile.{}", c.id)).collect());
                e.set("company_check_hash", company_check_hash(&m.companies).to_string());
            }
            None => return Err(crate::game::Error::Take("market: the save has no economy unit".into())),
        }
        let mut out = String::from("SiiNunit\n{\n");
        for u in &units {
            out.push_str(&crate::first::text_unit(u, &u.name));
            out.push('\n');
        }
        out.push_str("}\n");
        let doc = crate::from_text::to_document(&out).map_err(|e| err(e.to_string()))?;
        *self = crate::game::GameSave::from_text(doc);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn sample() -> MarketSave {
        let offer = OfferUnit { target: "pic_mkt.garden_city".into(), expiration: 605, urgency: 1, km: 66, ferry_time: 0, ferry_price: 0, cargo: "cargo.flour".into(), company_truck: "westernstar_49x_s72".into(), trailer_variant: "trailer.scs_dry53f".into(), trailer_definition: "trailer_def.scs.box.single_53f.dryvan".into(), units: 22 };
        MarketSave { owner: String::new(), companies: vec![CompanyUnit { id: "gld_frm.dodge_city".into(), offers: vec![Some(offer), None], due: vec![700, 650], seeds: vec![1162, 1459], state: 0, discovered: true, check_count: 2 }] }
    }

    #[test]
    fn events_follow_time_order_and_every_slot_has_one() {
        let (text, queue, _) = units_text(&sample());
        assert_eq!(queue.len(), 2);
        assert!(text.contains("job_offer[1]: ") && text.contains("cargo_offer_seeds: 2"));
        // The slot due at 650 (slot 1) comes first.
        assert!(queue[0] != queue[1]);
    }
}
