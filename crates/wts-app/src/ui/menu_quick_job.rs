//! Rules: desktop-jobs-complete.md R15, R17, R18, R21, R21a, R21b, R22, R23, R24, QJ3, QJ4, QJ5, QJ7, QJ8, QJ10, QJ14.
//! The Quick Job offer screen (`jobs.quick`, spec `desktop-jobs-complete.md` section 3): "QUICK JOB OFFERS", the offers of the
//! discovered companies sorted by price (`g_cargo_sort` 0), five rows a page with a pager, a row's texts as R22 states them,
//! a selected row enables Take Job. Drawn with the overlay and its own font (the stock layout `ui/quick_job.sii` is not read).
//!
//! The offers come from the job menu (`job_menu.rs`, the companies' `job_offer[]` slots): it publishes them with [`publish`] once
//! they are read and takes one when [`request_take`] names it. The desktop (`menu_desktop.rs`) owns the screen's state.

use std::sync::Mutex;

use wts_render::overlay::Overlay;

/// Rows on one page (R18).
pub const PAGE: usize = 5;
/// The fixed part of the pay, left out of the pay per mile (R22).
pub const FIXED_PAY: f64 = 350.0;
const KM_PER_MI: f64 = 1.609_344;
const LB_PER_KG: f64 = 2.204_622_621_85;

/// The row texts of `quick_job_rows.rs`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extra {
    pub from_state: String,
    pub to_state: String,
    pub window: (u32, u32),
}

/// One offer as the screen shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    /// The job menu's offer number (what [`request_take`] names).
    pub id: usize,
    pub cargo: String,
    pub mass_kg: f64,
    pub from_company: String,
    pub from_city: String,
    pub to_company: String,
    pub to_city: String,
    pub km: f64,
    pub pay: f64,
    /// The row's own fixed part of the pay.
    pub fixed: f64,
    pub urgency: u8,
    /// Game minute the offer expires.
    pub expiry: u32,
    /// R22 lines 2 and 3 (ui/quick_job_rows.rs): state codes and the delivery window.
    pub extra: Extra,
}

/// The letter a character stands for with case and accent ignored (Latin-1 and Latin Extended-A letters).
fn base_letter(c: char) -> char {
    let l = c.to_lowercase().next().unwrap_or(c);
    match l {
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' => 's',
        'ţ' | 'ť' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ý' | 'ÿ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        _ => l,
    }
}

/// City-name order of the job list (economy-complete 11.1, A-R13): one character at a time, first ignoring case and
/// accents, then by the lower-case code point; "ß" counts as "ss"; a name that is a prefix of another comes first.
pub fn city_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let chars = |s: &str| s.chars().flat_map(|c| if c == 'ß' { vec!['s', 's'] } else { vec![c] }).collect::<Vec<char>>();
    let (a, b) = (chars(a), chars(b));
    for (x, y) in a.iter().zip(&b) {
        let o = base_letter(*x).cmp(&base_letter(*y));
        if o.is_ne() {
            return o;
        }
        let o = x.to_lowercase().next().cmp(&y.to_lowercase().next());
        if o.is_ne() {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

/// The order of two offers in `g_cargo_sort` 0: price high first, then destination city, then the soonest expiry.
fn price_order(a: &Offer, b: &Offer) -> std::cmp::Ordering {
    b.pay.round().total_cmp(&a.pay.round()).then_with(|| city_cmp(&a.to_city, &b.to_city)).then_with(|| a.expiry.cmp(&b.expiry))
}

/// `g_cargo_sort` 0 (the default): price high first, ties by destination city A-Z, then the soonest expiry (R21).
pub fn sort_by_price(offers: &mut [Offer]) {
    offers.sort_by(price_order);
}

/// The 18 `g_cargo_sort` modes in droplist order (desktop-jobs-complete.md R21 / `job-offers-answers.md` 2.2): label and whether the arrow points down.
pub const SORTS: [(&str, bool); 18] = [
    ("Price", true),
    ("Price", false),
    ("Price per distance", true),
    ("Price per distance", false),
    ("Expiration", false),
    ("Expiration", true),
    ("Origin", false),
    ("Origin", true),
    ("Destination", false),
    ("Destination", true),
    ("Route length", false),
    ("Route length", true),
    ("Cargo weight", false),
    ("Cargo weight", true),
    ("Sender", false),
    ("Sender", true),
    ("Recipient", false),
    ("Recipient", true),
];

/// The row comparator of mode `mode` (desktop-jobs-complete.md R21a, QJ3): negative = `a` before `b`. Pay is the whole pay
/// field; per distance is `(pay - fixed) / km` in single precision; ties follow `job-offers-answers.md` 2.2.
pub fn compare_offers(a: &Offer, b: &Offer, mode: usize) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let per_km = |o: &Offer| (o.pay.round() as f32 - o.fixed as f32) / (o.km as f32).max(0.001);
    let dest_exp = |a: &Offer, b: &Offer| city_cmp(&a.to_city, &b.to_city).then(a.expiry.cmp(&b.expiry));
    let orig_exp = |a: &Offer, b: &Offer| city_cmp(&a.from_city, &b.from_city).then(a.expiry.cmp(&b.expiry));
    let cargo_chain = |a: &Offer, b: &Offer| a.cargo.cmp(&b.cargo).then_with(|| orig_exp(a, b));
    let sender_chain = |a: &Offer, b: &Offer| city_cmp(&a.from_city, &b.from_city).then_with(|| dest_exp(a, b));
    let flip = |o: Ordering, desc: bool| if desc { o.reverse() } else { o };
    let desc = SORTS.get(mode).is_some_and(|s| s.1);
    match mode {
        0 | 1 => flip(a.pay.round().total_cmp(&b.pay.round()), desc).then_with(|| dest_exp(a, b)),
        2 | 3 => flip(per_km(a).total_cmp(&per_km(b)), desc).then_with(|| dest_exp(a, b)),
        4 | 5 => flip(a.expiry.cmp(&b.expiry), desc).then_with(|| orig_exp(a, b)),
        6 | 7 => flip(city_cmp(&a.from_city, &b.from_city), desc).then_with(|| dest_exp(a, b)),
        8 | 9 => flip(city_cmp(&a.to_city, &b.to_city), desc).then_with(|| orig_exp(a, b)),
        10 | 11 => flip((a.km as f32).total_cmp(&(b.km as f32)), desc).then_with(|| cargo_chain(a, b)),
        12 | 13 => flip((a.mass_kg as f32).total_cmp(&(b.mass_kg as f32)), desc).then_with(|| cargo_chain(a, b)),
        14 | 15 => flip(a.from_company.cmp(&b.from_company), desc).then_with(|| sender_chain(a, b)),
        _ => flip(a.to_company.cmp(&b.to_company), desc).then_with(|| sender_chain(a, b)),
    }
}

/// Sorts by `g_cargo_sort` mode `mode` (desktop-jobs-complete.md R21, R21a).
pub fn sort_offers(offers: &mut [Offer], mode: usize) {
    offers.sort_by(|a, b| compare_offers(a, b, mode));
}

#[allow(dead_code)] // wired when the search box is drawn (R18 id 450)
/// Search box filter (desktop-jobs-complete.md R21b, QJ5): an empty text matches; otherwise the text must be found as a substring
/// of a field. Per character: case-blind; the sharp s counts as "ss" on both sides; a typed character without an accent matches
/// the accented one too, but a typed accented character must match that accent. Never across a field boundary.
pub fn search_matches(haystack: &str, needle: &str) -> bool {
    // (base letter, accent kept as the lower-case character when the letter carries one)
    let units = |s: &str| -> Vec<(char, Option<char>)> {
        s.chars()
            .flat_map(|c| if c == 'ß' { vec!['s', 's'] } else { vec![c] })
            .map(|c| {
                let l = c.to_lowercase().next().unwrap_or(c);
                let b = base_letter(c);
                (b, (b != l).then_some(l))
            })
            .collect()
    };
    let (h, n) = (units(haystack), units(needle));
    if n.is_empty() {
        return true;
    }
    h.windows(n.len()).any(|w| w.iter().zip(&n).all(|(hc, nc)| hc.0 == nc.0 && (nc.1.is_none() || nc.1 == hc.1)))
}

/// An offer passes the search box when the text is in its cargo, source company, source city, destination company or
/// destination city (desktop-jobs-complete.md R21b).
pub fn offer_matches(o: &Offer, text: &str) -> bool {
    [&o.cargo, &o.from_company, &o.from_city, &o.to_company, &o.to_city].iter().any(|f| search_matches(f, text))
}

 fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "54,899 lb": whole pounds, cut off (9 x 2766.91 kg = 54,899 lb, WE2).
pub fn mass_text(kg: f64) -> String {
    format!("{} lb", grouped((kg * LB_PER_KG).floor().max(0.0) as u64))
}

/// The row mass by weight-unit setting (desktop-jobs-complete.md R22 mass table `[code]`): `None` when the mass is below 0. Setting 0
/// (metric): under 1000 kg whole kg, else whole tonnes (kg x 0.001); 1 (`lb`): long tons (x 0.0009842064) from 1 up, else whole
/// pounds (x 2.2046225); 2: the same with short tons (x 0.0011023113); 3 (`lb_only`): always pounds. Single precision, cut off.
pub fn mass_in_setting(kg: f32, setting: u32) -> Option<(u64, &'static str)> {
    if kg < 0.0 {
        return None;
    }
    let pounds = (kg * 2.204_622_5) as u64;
    let tons = |per_kg: f32| (kg * per_kg) as u64;
    Some(match setting {
        0 if kg < 1000.0 => (kg as u64, "kg"),
        0 => (tons(0.001), "t"),
        1 if tons(0.000_984_206_4) >= 1 => (tons(0.000_984_206_4), "t"),
        2 if tons(0.001_102_311_3) >= 1 => (tons(0.001_102_311_3), "t"),
        _ => (pounds, "lb"),
    })
}

/// "$6,621".
pub fn pay_text(pay: f64) -> String {
    format!("${}", grouped(pay.round().max(0.0) as u64))
}

/// ((pay - the row's fixed part) / km) / the unit factor, every step in single precision (R22).
pub fn per_dist_value(pay: f64, fixed: f64, km: f64, dfac: f32) -> f32 {
    (((pay - fixed) as f32) / (km as f32)) / dfac
}

/// "$26.49 / mi": ((pay - the row's fixed part) / km) / the unit factor, every step in single precision, a "-" sign when
/// negative, then |x| + 0.005 cut to whole and cents (R22; oracle desktop-qjrow-perdist.tsv).
pub fn per_dist_text(pay: f64, fixed: f64, km: f64, dfac: f32) -> String {
    let x = per_dist_value(pay, fixed, km, dfac);
    let v = x.abs() + 0.005;
    let whole = v.trunc();
    let cents = (100.0 * (v - whole)).trunc();
    format!("{}{:.0}.{:02}", if x < 0.0 { "-" } else { "" }, whole, cents)
}

pub fn per_mile_text(pay: f64, fixed: f64, km: f64) -> String {
    format!("${} / mi", per_dist_text(pay, fixed, km, 0.621_371_2))
}

/// "236 mi": the miles cut off (381 km -> 236, R23).
pub fn trip_miles_text(km: f64) -> String {
    format!("{} mi", (km / KM_PER_MI).floor() as u64)
}

/// The row builder's numbers for the validity line (R22 line 4): `v = expiration - now` as an unsigned 32-bit count (an expired
/// offer wraps, no clamp in the builder); hours `Some(v / 60)` from 60 on, minutes `v % 60` (all of `v` below 60).
pub fn validity_parts(expiry: u32, now: u32) -> (Option<u32>, u32) {
    let v = expiry.wrapping_sub(now);
    if v >= 60 { (Some(v / 60), v % 60) } else { (None, v) }
}

/// "4 h 21 min" (hours only from 60 minutes on, R22 line 4).
pub fn validity_text(expiry: u32, now: u32) -> String {
    let m = expiry.saturating_sub(now);
    if m >= 60 { format!("{} h {} min", m / 60, m % 60) } else { format!("{m} min") }
}

/// The hover text of the row's arrow, by urgency (R22).
pub fn urgency_name(urgency: u8) -> &'static str {
    match urgency {
        0 => "Standard delivery",
        1 => "Urgent delivery",
        _ => "Rush delivery",
    }
}

/// What the Take Job button does first (R24, economy B07).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guard {
    Nothing,
    NoCancelFirstJob,
    JobHeld,
    Go,
}

pub fn take_guard(row_selected: bool, bit3: bool, job_held: bool) -> Guard {
    if !row_selected {
        Guard::Nothing
    } else if !bit3 {
        Guard::NoCancelFirstJob
    } else if job_held {
        Guard::JobHeld
    } else {
        Guard::Go
    }
}

/// The box text of a refused take.
pub fn guard_text(g: Guard) -> &'static str {
    match g {
        Guard::NoCancelFirstJob => crate::first_gate::NO_CANCEL_TEXT, // D R25 [data], first_gate.rs
        Guard::JobHeld => crate::first_gate::FINISH_FIRST_TEXT,
        _ => "",
    }
}

// ---- the mailbox with the job menu ---------------------------------------------------------

static OFFERS: Mutex<Option<Vec<Offer>>> = Mutex::new(None);
static WANT_LIST: Mutex<bool> = Mutex::new(false);
static TAKE: Mutex<Option<usize>> = Mutex::new(None);
static TAKEN: Mutex<Option<bool>> = Mutex::new(None);

/// The job menu has read the offers (called from `job_menu.rs`).
pub fn publish(offers: Vec<Offer>) {
    if let Ok(mut o) = OFFERS.lock() {
        *o = Some(offers);
    }
}
/// The desktop asks the job menu to read the offers (once).
pub fn want_list() {
    if let Ok(mut w) = WANT_LIST.lock() {
        *w = true;
    }
}
/// True once after [`want_list`] (called from `job_menu.rs`).
pub fn take_want_list() -> bool {
    WANT_LIST.lock().is_ok_and(|mut w| std::mem::take(&mut *w))
}
/// The offers published so far, if any.
pub fn offers() -> Option<Vec<Offer>> {
    OFFERS.lock().ok().and_then(|o| o.clone())
}
/// Forget the published offers (a new list is read after a take).
pub fn forget() {
    if let Ok(mut o) = OFFERS.lock() {
        *o = None;
    }
}
/// Take offer `id` (the job menu does it on its next frame).
pub fn request_take(id: usize) {
    if let Ok(mut t) = TAKE.lock() {
        *t = Some(id);
    }
}
/// The pending take request (called from `job_menu.rs`).
pub fn take_request() -> Option<usize> {
    TAKE.lock().ok().and_then(|mut t| t.take())
}
/// The job menu's answer to a take (true: taken).
pub fn answer(ok: bool) {
    if let Ok(mut t) = TAKEN.lock() {
        *t = Some(ok);
    }
}
/// The answer to the last take request, once.
pub fn take_answer() -> Option<bool> {
    TAKEN.lock().ok().and_then(|mut t| t.take())
}

// ---- the screen ----------------------------------------------------------------------------

/// What a click or key on the screen asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    None,
    /// Escape: back to the desktop (R15).
    Back,
    /// Take Job on offer `id` passed the guard.
    Take(usize),
    /// A refused take: the box text.
    Refused(Guard),
}

/// Rectangles in window pixels (the 1440 x 900 design scaled by height / 900).
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub u: f32,
    pub w: f32,
    pub h: f32,
}

impl Layout {
    pub fn new(window: (u32, u32)) -> Layout {
        Layout { u: window.1 as f32 / 900.0, w: window.0 as f32, h: window.1 as f32 }
    }
    fn x0(&self) -> f32 {
        (self.w * 0.5).round()
    }
    pub fn row(&self, i: usize) -> [f32; 4] {
        [self.x0(), (150.0 + 118.0 * i as f32) * self.u, self.w * 0.5 - 30.0 * self.u, 110.0 * self.u]
    }
    pub fn prev(&self) -> [f32; 4] {
        [self.x0(), 750.0 * self.u, 40.0 * self.u, 40.0 * self.u]
    }
    pub fn next(&self) -> [f32; 4] {
        [self.w - 70.0 * self.u, 750.0 * self.u, 40.0 * self.u, 40.0 * self.u]
    }
    /// Page cell `i` of `pages` in the strip between the arrows.
    pub fn cell(&self, i: usize, pages: usize) -> [f32; 4] {
        let (a, b) = (self.prev()[0] + 50.0 * self.u, self.next()[0] - 10.0 * self.u);
        let cw = ((b - a) / pages.max(1) as f32).min(40.0 * self.u);
        [a + cw * i as f32, 758.0 * self.u, cw - 4.0 * self.u, 24.0 * self.u]
    }
    pub fn drop_box(&self) -> [f32; 4] {
        [self.x0() + 80.0 * self.u, 90.0 * self.u, 230.0 * self.u, 30.0 * self.u]
    }
    /// Entry `m` of the open droplist, below its box.
    pub fn drop_item(&self, m: usize) -> [f32; 4] {
        [self.x0() + 80.0 * self.u, (122.0 + 24.0 * m as f32) * self.u, 230.0 * self.u, 24.0 * self.u]
    }
    pub fn take(&self) -> [f32; 4] {
        [self.w - 270.0 * self.u, 810.0 * self.u, 240.0 * self.u, 50.0 * self.u]
    }
}

fn inside(r: [f32; 4], p: [f32; 2]) -> bool {
    p[0] >= r[0] && p[0] < r[0] + r[2] && p[1] >= r[1] && p[1] < r[1] + r[3]
}

pub struct QuickJob {
    offers: Vec<Offer>,
    pub page: usize,
    /// Index into `offers`.
    pub selected: Option<usize>,
    pub now: u32,
    /// The profile has bit 3 (the first job is past) and holds no job.
    pub bit3: bool,
    pub job_held: bool,
    loaded: bool,
    /// `g_cargo_sort` (0 = Price, high first).
    pub sort: usize,
    pub drop_open: bool,
}

/// desktop-jobs-complete.md QJ-02, QJ-01, 3.2: only offers the list collector would show stay (cargo held, expiry after the
/// list's start minute, flag 0, destination not closed). Expiry 0 is a row from the lane-graph list that has no slot.
fn retain_listed(o: &mut Vec<Offer>, now: u32) {
    use super::desktop_rules::{offer_listed, OfferFacts};
    o.retain(|x| x.expiry == 0 || offer_listed(&OfferFacts { has_cargo: true, expiration: x.expiry, reserved_flag: 0, search_matches: true, destination_state: None }, now));
}

impl QuickJob {
    pub fn new(now: u32, bit3: bool, job_held: bool) -> QuickJob {
        QuickJob { offers: Vec::new(), page: 0, selected: None, now, bit3, job_held, loaded: false, sort: 0, drop_open: false }
    }
    /// Takes the job menu's offers once they are there, sorted (`g_cargo_sort` 0).
    pub fn poll(&mut self) {
        if !self.loaded && let Some(mut o) = offers() {
            retain_listed(&mut o, self.now);
            sort_offers(&mut o, self.sort);
            self.offers = o;
            self.loaded = true;
        }
    }
    pub fn set_offers(&mut self, mut o: Vec<Offer>) {
        retain_listed(&mut o, self.now);
        sort_offers(&mut o, self.sort);
        self.offers = o;
        self.loaded = true;
        self.page = 0;
        self.selected = None;
    }
    /// `g_cargo_sort` set from the droplist: the list is sorted again, page 1, nothing selected.
    pub fn set_sort(&mut self, mode: usize) {
        self.sort = mode.min(SORTS.len() - 1);
        sort_offers(&mut self.offers, self.sort);
        (self.page, self.selected) = (0, None);
    }
    pub fn offers(&self) -> &[Offer] {
        &self.offers
    }
    pub fn pages(&self) -> usize {
        self.offers.len().div_ceil(PAGE).max(1)
    }
    /// The offers on the current page (indices into `offers`).
    pub fn page_rows(&self) -> std::ops::Range<usize> {
        let a = (self.page * PAGE).min(self.offers.len());
        a..(a + PAGE).min(self.offers.len())
    }
    pub fn select(&mut self, i: usize) {
        if i < self.offers.len() {
            self.selected = Some(i);
        }
    }
    pub fn turn(&mut self, forward: bool) {
        let p = if forward { (self.page + 1).min(self.pages() - 1) } else { self.page.saturating_sub(1) };
        if p != self.page {
            self.page = p;
            self.selected = None;
        }
    }
    /// The Take Job button (the guard first, R24).
    pub fn take(&self) -> Event {
        match take_guard(self.selected.is_some(), self.bit3, self.job_held) {
            Guard::Go => Event::Take(self.offers[self.selected.unwrap_or(0)].id),
            Guard::Nothing => Event::None,
            g => Event::Refused(g),
        }
    }
    pub fn click(&mut self, window: (u32, u32), p: [f32; 2]) -> Event {
        let l = Layout::new(window);
        // The sort droplist (R18, id 400): a click opens it, a click on an entry sets `g_cargo_sort`.
        if self.drop_open {
            self.drop_open = false;
            if let Some(m) = (0..SORTS.len()).find(|m| inside(l.drop_item(*m), p)) {
                self.set_sort(m);
            }
            return Event::None;
        }
        if inside(l.drop_box(), p) {
            self.drop_open = true;
            return Event::None;
        }
        for (k, i) in self.page_rows().enumerate() {
            if inside(l.row(k), p) {
                self.select(i);
                return Event::None;
            }
        }
        if inside(l.prev(), p) {
            self.turn(false);
        } else if inside(l.next(), p) {
            self.turn(true);
        } else if inside(l.take(), p) {
            return self.take();
        } else {
            for c in 0..self.pages() {
                if inside(l.cell(c, self.pages()), p) {
                    (self.page, self.selected) = (c, None);
                }
            }
        }
        Event::None
    }

    /// The trip box text of the selected row: distance and time (R23).
    pub fn trip(&self, avg_kph: f64) -> Option<(String, String)> {
        let o = &self.offers[self.selected?];
        let m = (o.km / avg_kph.max(1.0) * 60.0).round() as u32;
        Some((format!("Trip distance: {}", trip_miles_text(o.km)), format!("Trip time: {} h {} min", m / 60, m % 60)))
    }

    pub fn draw(&self, o: &mut Overlay, window: (u32, u32)) {
        const TEXT: [u8; 4] = [240, 242, 245, 255];
        const DIM: [u8; 4] = [176, 182, 192, 255];
        const PANEL: [u8; 4] = [8, 10, 14, 255];
        const ROW: [u8; 4] = [26, 29, 36, 255];
        const AMBER: [u8; 4] = [255, 176, 0, 255];
        let l = Layout::new(window);
        let u = l.u;
        o.rect(0.0, 0.0, l.w, l.h, PANEL);
        o.rect(0.0, 0.0, l.w, 5.0 * u, AMBER);
        o.text(2, 30.0 * u, 30.0 * u, TEXT, "QUICK JOB OFFERS");
        // The left half is the map in stock; here a note box (the map is not drawn on this screen).
        o.rect(30.0 * u, 150.0 * u, l.w * 0.5 - 70.0 * u, 590.0 * u, ROW);
        o.text(0, 44.0 * u, 160.0 * u, DIM, if self.selected.is_some() { "Route: see the line in the world" } else { "Select offer to see route details" });
        if let Some((a, b)) = self.trip(62.0) {
            let bx = l.w * 0.5 - 330.0 * u;
            o.rect(bx, 190.0 * u, 270.0 * u, 70.0 * u, PANEL);
            o.text(1, bx + 14.0 * u, 198.0 * u, TEXT, &a);
            o.text(1, bx + 14.0 * u, 226.0 * u, TEXT, &b);
        }
        o.text(0, l.x0(), 100.0 * u, DIM, "Sort by");
        let d = l.drop_box();
        o.rect(d[0], d[1], d[2], d[3], ROW);
        let (name, down) = SORTS[self.sort];
        o.text(1, d[0] + 8.0 * u, d[1] + 4.0 * u, TEXT, name);
        o.text(0, d[0] + d[2] - 22.0 * u, d[1] + 8.0 * u, AMBER, if down { "v" } else { "^" });
        if !self.loaded {
            o.text(1, l.x0() + 20.0 * u, 160.0 * u, DIM, "Reading the offers ...");
        } else if self.offers.is_empty() {
            o.text(1, l.x0() + 20.0 * u, 160.0 * u, DIM, "No offers");
        }
        for (k, i) in self.page_rows().enumerate() {
            let (of, r) = (&self.offers[i], l.row(k));
            let sel = self.selected == Some(i);
            o.rect(r[0], r[1], r[2], r[3], if sel { [58, 44, 10, 255] } else { ROW });
            if sel {
                o.rect(r[0], r[1], 5.0 * u, r[3], AMBER);
            }
            let x = r[0] + 16.0 * u;
            let head = format!("{} ({})", of.cargo, mass_text(of.mass_kg));
            o.text(1, x, r[1] + 6.0 * u, TEXT, &head);
            o.text(0, x + o.text_width(1, &head) + 14.0 * u, r[1] + 10.0 * u, DIM, &format!("{} > {}", of.from_company, of.to_company)); // stand-in for the two logos (not specified)
            o.text(0, x, r[1] + 32.0 * u, DIM, &format!("{} > {}", super::quick_job_rows::place_text(&of.from_city, &of.extra.from_state), super::quick_job_rows::place_text(&of.to_city, &of.extra.to_state)));
            o.text(0, x, r[1] + 52.0 * u, DIM, &super::quick_job_rows::expected_text(of.extra.window.0, of.extra.window.1));
            o.text(0, x, r[1] + 72.0 * u, DIM, &format!("Offer expires in {}", validity_text(of.expiry, self.now)));
            o.text_right(1, r[0] + r[2] - 20.0 * u, r[1] + 20.0 * u, AMBER, &pay_text(of.pay));
            o.text_right(0, r[0] + r[2] - 20.0 * u, r[1] + 52.0 * u, TEXT, &per_mile_text(of.pay, of.fixed, of.km));
            o.text_right(0, r[0] + r[2] - 20.0 * u, r[1] + 76.0 * u, DIM, urgency_name(of.urgency));
        }
        let (p, n) = (l.prev(), l.next());
        o.rect(p[0], p[1], p[2], p[3], ROW);
        o.text(1, p[0] + 12.0 * u, p[1] + 8.0 * u, TEXT, "<");
        o.rect(n[0], n[1], n[2], n[3], ROW);
        o.text(1, n[0] + 12.0 * u, n[1] + 8.0 * u, TEXT, ">");
        for c in 0..self.pages() {
            let r = l.cell(c, self.pages());
            o.rect(r[0], r[1], r[2], r[3], if c == self.page { AMBER } else { ROW });
        }
        let t = l.take();
        let on = self.selected.is_some();
        o.rect(t[0], t[1], t[2], t[3], if on { AMBER } else { ROW });
        let tw = o.text_width(1, "Take Job");
        o.text(1, t[0] + (t[2] - tw) * 0.5, t[1] + 12.0 * u, if on { [8, 10, 14, 255] } else { DIM }, "Take Job");
        if self.drop_open {
            for (m, (name, down)) in SORTS.iter().enumerate() {
                let r = l.drop_item(m);
                o.rect(r[0], r[1], r[2], r[3], if m == self.sort { [58, 44, 10, 255] } else { PANEL });
                o.text(0, r[0] + 8.0 * u, r[1] + 4.0 * u, TEXT, name);
                o.text(0, r[0] + r[2] - 22.0 * u, r[1] + 4.0 * u, AMBER, if *down { "v" } else { "^" });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The oracle table of the stock row comparator (economy-sort.tsv): pay a and b, the name words (8 bytes each, low byte first), expiries, result sign.
    #[test]
    fn expired_offers_are_not_listed() {
        // desktop-jobs-complete.md QJ-02: expiration must be after the list start minute; expiry 0 is a slotless row.
        let mut q = QuickJob::new(100, true, false);
        q.set_offers(vec![offer(0, 1.0, "A", 99), offer(1, 2.0, "B", 100), offer(2, 3.0, "C", 101), offer(3, 4.0, "D", 0)]);
        let ids: Vec<_> = q.offers().iter().map(|o| o.id).collect();
        assert_eq!(ids, vec![3, 2]);
    }

    #[test]
    fn the_price_sort_matches_the_stock_comparator_oracle_rows() {
        // desktop-jobs-complete.md R21, R21a, QJ3: mode 0 on the stock comparator's rows.
        let name = |lo: u64, hi: u64| -> String {
            let bytes: Vec<u8> = lo.to_le_bytes().into_iter().chain(hi.to_le_bytes()).take_while(|&b| b != 0).collect();
            String::from_utf8(bytes).unwrap()
        };
        let rows: [(f64, f64, u64, u64, u64, u64, u32, u32, i64); 22] = [
        (728.0, 728.0, 7306930146428284748, 7562604, 1634563417, 0, 835, 1046, -13),
        (728.0, 728.0, 1634563417, 0, 7306930146428284748, 7562604, 1046, 835, 13),
        (728.0, 728.0, 1634563417, 0, 7306930146428284748, 7562604, 835, 1046, 13),
        (728.0, 728.0, 1634563417, 0, 1634563417, 0, 900, 800, 1),
        (728.0, 728.0, 1634563417, 0, 1634563417, 0, 800, 900, -1),
        (728.0, 728.0, 1634563417, 0, 1634563417, 0, 800, 800, 0),
        (729.0, 728.0, 1634563417, 0, 33618068172333378, 0, 2000, 800, -1),
        (727.0, 728.0, 33618068172333378, 0, 1634563417, 0, 800, 2000, 1),
        (728.0, 728.0, 6513249, 0, 4473409, 0, 800, 800, -1),
        (728.0, 728.0, 1634563449, 0, 1634563417, 0, 800, 800, 0),
        (728.0, 728.0, 8247338198819171397, 111, 31370584208206917, 0, 800, 800, -13),
        (728.0, 728.0, 7018689964866232652, 115, 7166760014662820172, 29541, 800, 800, 19),
        (728.0, 728.0, 7173465, 0, 1634563417, 0, 800, 800, -97),
        (4166.0, 728.0, 33618068172333378, 0, 33618068172333378, 0, 800, 800, -1),
        (728.0, 728.0, 31322, 0, 97, 0, 800, 800, 25),
        (-5.0, 3.0, 65, 0, 65, 0, 800, 800, 1),
        (728.0, 728.0, 28604634150106195, 0, 28555912041100371, 0, 800, 900, -1),
        (728.0, 728.0, 111516399667651, 0, 435610936133, 0, 800, 800, 132),
        (728.0, 728.0, 521611413955, 0, 31302, 0, 800, 800, -1),
        (728.0, 728.0, 1634563449, 0, 1634563417, 0, 900, 800, 1),
        (728.0, 728.0, 7705027, 0, 31310, 0, 800, 800, 131),
        (728.0, 728.0, 7450476899877151059, 111, 7450477037316104531, 111, 800, 800, 0),
        ];
        for (n, &(pa, pb, a0, a1, b0, b1, ea, eb, r)) in rows.iter().enumerate() {
            let (a, b) = (offer(0, pa, &name(a0, a1), ea), offer(1, pb, &name(b0, b1), eb));
            assert_eq!(price_order(&a, &b), 0.cmp(&r).reverse(), "oracle row {}", n + 1);
        }
    }

    #[test]
    fn city_names_compare_without_case_or_accents() {
        // desktop-jobs-complete.md R21a: the city compare (case, accent, sharp s).
        use std::cmp::Ordering::*;
        assert_eq!(city_cmp("Straße", "Strasse"), Equal);
        assert_eq!(city_cmp("É", "F"), Less);
        assert_eq!(city_cmp("É", "E"), Greater);
        assert_eq!(city_cmp("Ñu", "Nz"), Greater);
        assert_eq!(city_cmp("abc", "ABD"), Less);
        assert_eq!(city_cmp("Zz", "a"), Greater);
        assert_eq!(city_cmp("Yum", "Yuma"), Less);
    }


    /// desktop-jobs-complete.md R21a, QJ3: 900 rows of the stock comparator (50 of every 500 in each of the 18 sort modes,
    /// `oracle/proof/ocv-desk-sort0..17`): the sign of our comparator equals the stock result. Rows whose result is the
    /// stub's fixed 7 (the cargo-name step, read from code only) are skipped.
    #[test]
    fn every_sort_mode_matches_the_stock_row_comparator() {
        let text = |lo: &str, hi: &str| -> String {
            let (lo, hi): (u64, u64) = (lo.parse().unwrap(), hi.parse().unwrap());
            String::from_utf8(lo.to_le_bytes().into_iter().chain(hi.to_le_bytes()).take_while(|&b| b != 0).collect()).unwrap_or_default()
        };
        let (mut checked, mut skipped) = (0, 0);
        for line in include_str!("data/oracle_sort.tsv").lines().skip(1) {
            let c: Vec<&str> = line.split('\t').collect();
            let mode: usize = c[0].parse().unwrap();
            let r: i64 = c[24].parse().unwrap();
            if r == 7 {
                skipped += 1;
                continue;
            }
            let row = |o: usize, d: usize, co: usize, pay: usize, fixed: usize, km: usize, w: usize, e: usize| Offer {
                id: 0,
                cargo: text(c[co], c[co + 1]),
                mass_kg: c[w].parse::<f32>().unwrap() as f64,
                from_company: text(c[co], c[co + 1]),
                from_city: text(c[o], c[o + 1]),
                to_company: text(c[co], c[co + 1]),
                to_city: text(c[d], c[d + 1]),
                km: c[km].parse::<f32>().unwrap() as f64,
                pay: c[pay].parse().unwrap(),
                fixed: c[fixed].parse().unwrap(),
                urgency: 0,
                expiry: c[e].parse().unwrap(),
                extra: Extra::default(),
            };
            // Columns: 2.. oa0 oa1 ob0 ob1 da0 da1 db0 db1 ca0 ca1 cb0 cb1 pa pb fa fb ka kb wa wb ea eb.
            let a = row(2, 6, 10, 14, 16, 18, 20, 22);
            let b = row(4, 8, 12, 15, 17, 19, 21, 23);
            assert_eq!(compare_offers(&a, &b, mode), 0.cmp(&r).reverse(), "mode {mode} row {line}");
            checked += 1;
        }
        assert_eq!((checked + skipped, checked > 700), (900, true));
    }

    /// desktop-jobs-complete.md R21b, QJ5: all 275 cases of the stock search filter (case, sharp s, accents, field boundaries).
    #[test]
    fn the_search_filter_matches_the_stock_table() {
        let mut n = 0;
        for line in include_str!("data/oracle_search.tsv").lines().skip(1) {
            let c: Vec<&str> = line.split('\t').collect();
            assert_eq!(search_matches(c[1], c[2]), c[3] == "1", "row {line:?}");
            n += 1;
        }
        assert_eq!(n, 275);
    }

    fn offer(id: usize, pay: f64, to: &str, expiry: u32) -> Offer {
        Offer { id, cargo: "Concrete Tubes".into(), mass_kg: 9.0 * 2766.91, from_company: "Plaster & Sons".into(), from_city: "St. George".into(), to_company: "Bitumen".into(), to_city: to.into(), km: 381.0, pay, fixed: FIXED_PAY, urgency: 0, expiry, extra: Extra::default() }
    }

    /// Oracle rows of the stock pay-per-distance text (desktop-qjrow-perdist.tsv): pay, fixed, km, unit factor, text shown.
    #[test]
    fn pay_per_distance_matches_the_oracle_rows() {
        // desktop-jobs-complete.md R22, QJ4: pay per distance on the oracle rows.
        let rows: [(f64, f64, f64, f32, &str); 96] = [
        (0.0, 0.0, 1.0, 1.0, "0.00"),
        (0.0, 0.0, 1.0, 0.6213712, "0.00"),
        (0.0, 0.0, 41.0, 1.0, "0.00"),
        (0.0, 0.0, 41.0, 0.6213712, "0.00"),
        (0.0, 0.0, 381.0, 1.0, "0.00"),
        (0.0, 0.0, 381.0, 0.6213712, "0.00"),
        (0.0, 0.0, 1000.0, 1.0, "0.00"),
        (0.0, 0.0, 1000.0, 0.6213712, "0.00"),
        (0.0, 350.0, 1.0, 1.0, "-350.00"),
        (0.0, 350.0, 1.0, 0.6213712, "-563.27"),
        (0.0, 350.0, 41.0, 1.0, "-8.54"),
        (0.0, 350.0, 41.0, 0.6213712, "-13.74"),
        (0.0, 350.0, 381.0, 1.0, "-0.92"),
        (0.0, 350.0, 381.0, 0.6213712, "-1.48"),
        (0.0, 350.0, 1000.0, 1.0, "-0.35"),
        (0.0, 350.0, 1000.0, 0.6213712, "-0.56"),
        (350.0, 0.0, 1.0, 1.0, "350.00"),
        (350.0, 0.0, 1.0, 0.6213712, "563.27"),
        (350.0, 0.0, 41.0, 1.0, "8.54"),
        (350.0, 0.0, 41.0, 0.6213712, "13.74"),
        (350.0, 0.0, 381.0, 1.0, "0.92"),
        (350.0, 0.0, 381.0, 0.6213712, "1.48"),
        (350.0, 0.0, 1000.0, 1.0, "0.35"),
        (350.0, 0.0, 1000.0, 0.6213712, "0.56"),
        (350.0, 350.0, 1.0, 1.0, "0.00"),
        (350.0, 350.0, 1.0, 0.6213712, "0.00"),
        (350.0, 350.0, 41.0, 1.0, "0.00"),
        (350.0, 350.0, 41.0, 0.6213712, "0.00"),
        (350.0, 350.0, 381.0, 1.0, "0.00"),
        (350.0, 350.0, 381.0, 0.6213712, "0.00"),
        (350.0, 350.0, 1000.0, 1.0, "0.00"),
        (350.0, 350.0, 1000.0, 0.6213712, "0.00"),
        (351.0, 0.0, 1.0, 1.0, "351.00"),
        (351.0, 0.0, 1.0, 0.6213712, "564.88"),
        (351.0, 0.0, 41.0, 1.0, "8.56"),
        (351.0, 0.0, 41.0, 0.6213712, "13.78"),
        (351.0, 0.0, 381.0, 1.0, "0.92"),
        (351.0, 0.0, 381.0, 0.6213712, "1.48"),
        (351.0, 0.0, 1000.0, 1.0, "0.35"),
        (351.0, 0.0, 1000.0, 0.6213712, "0.56"),
        (351.0, 350.0, 1.0, 1.0, "1.00"),
        (351.0, 350.0, 1.0, 0.6213712, "1.61"),
        (351.0, 350.0, 41.0, 1.0, "0.02"),
        (351.0, 350.0, 41.0, 0.6213712, "0.04"),
        (351.0, 350.0, 381.0, 1.0, "0.00"),
        (351.0, 350.0, 381.0, 0.6213712, "0.00"),
        (351.0, 350.0, 1000.0, 1.0, "0.00"),
        (351.0, 350.0, 1000.0, 0.6213712, "0.00"),
        (494.0, 0.0, 1.0, 1.0, "494.00"),
        (494.0, 0.0, 1.0, 0.6213712, "795.02"),
        (494.0, 0.0, 41.0, 1.0, "12.05"),
        (494.0, 0.0, 41.0, 0.6213712, "19.39"),
        (494.0, 0.0, 381.0, 1.0, "1.30"),
        (494.0, 0.0, 381.0, 0.6213712, "2.09"),
        (494.0, 0.0, 1000.0, 1.0, "0.49"),
        (494.0, 0.0, 1000.0, 0.6213712, "0.80"),
        (494.0, 350.0, 1.0, 1.0, "144.00"),
        (494.0, 350.0, 1.0, 0.6213712, "231.75"),
        (494.0, 350.0, 41.0, 1.0, "3.51"),
        (494.0, 350.0, 41.0, 0.6213712, "5.65"),
        (494.0, 350.0, 381.0, 1.0, "0.38"),
        (494.0, 350.0, 381.0, 0.6213712, "0.61"),
        (494.0, 350.0, 1000.0, 1.0, "0.14"),
        (494.0, 350.0, 1000.0, 0.6213712, "0.23"),
        (6621.0, 0.0, 1.0, 1.0, "6621.00"),
        (6621.0, 0.0, 1.0, 0.6213712, "10655.47"),
        (6621.0, 0.0, 41.0, 1.0, "161.49"),
        (6621.0, 0.0, 41.0, 0.6213712, "259.89"),
        (6621.0, 0.0, 381.0, 1.0, "17.38"),
        (6621.0, 0.0, 381.0, 0.6213712, "27.97"),
        (6621.0, 0.0, 1000.0, 1.0, "6.62"),
        (6621.0, 0.0, 1000.0, 0.6213712, "10.66"),
        (6621.0, 350.0, 1.0, 1.0, "6271.00"),
        (6621.0, 350.0, 1.0, 0.6213712, "10092.20"),
        (6621.0, 350.0, 41.0, 1.0, "152.95"),
        (6621.0, 350.0, 41.0, 0.6213712, "246.15"),
        (6621.0, 350.0, 381.0, 1.0, "16.46"),
        (6621.0, 350.0, 381.0, 0.6213712, "26.49"),
        (6621.0, 350.0, 1000.0, 1.0, "6.27"),
        (6621.0, 350.0, 1000.0, 0.6213712, "10.09"),
        (100000.0, 0.0, 1.0, 1.0, "100000.00"),
        (100000.0, 0.0, 1.0, 0.6213712, "160934.39"),
        (100000.0, 0.0, 41.0, 1.0, "2439.02"),
        (100000.0, 0.0, 41.0, 0.6213712, "3925.23"),
        (100000.0, 0.0, 381.0, 1.0, "262.47"),
        (100000.0, 0.0, 381.0, 0.6213712, "422.40"),
        (100000.0, 0.0, 1000.0, 1.0, "100.00"),
        (100000.0, 0.0, 1000.0, 0.6213712, "160.93"),
        (100000.0, 350.0, 1.0, 1.0, "99650.00"),
        (100000.0, 350.0, 1.0, 0.6213712, "160371.12"),
        (100000.0, 350.0, 41.0, 1.0, "2430.49"),
        (100000.0, 350.0, 41.0, 0.6213712, "3911.49"),
        (100000.0, 350.0, 381.0, 1.0, "261.55"),
        (100000.0, 350.0, 381.0, 0.6213712, "420.92"),
        (100000.0, 350.0, 1000.0, 1.0, "99.65"),
        (100000.0, 350.0, 1000.0, 0.6213712, "160.37"),
        ];
        for (pay, fixed, km, dfac, shown) in rows {
            assert_eq!(per_dist_text(pay, fixed, km, dfac), shown, "pay {pay} fixed {fixed} km {km} factor {dfac}");
        }
    }

    /// WE2 (stock, measured): the first row's texts.
    #[test]
    fn row_texts_match_the_measured_first_row() {
        // desktop-jobs-complete.md R22, QJ4, R23: the texts of the measured first row.
        let o = offer(0, 6621.0, "Ely", 868);
        assert_eq!(mass_text(o.mass_kg), "54,899 lb");
        assert_eq!(validity_text(o.expiry, 607), "4 h 21 min");
        assert_eq!(trip_miles_text(o.km), "236 mi");
        assert_eq!(pay_text(o.pay), "$6,621");
        assert_eq!(per_mile_text(o.pay, o.fixed, o.km), "$26.49 / mi");
        assert_eq!(urgency_name(0), "Standard delivery");
    }

    /// R21 and `job-offers-answers.md` 2.2: mode 1 is price low first, 4 expiry soonest, 10 route length short first, 15 sender Z-A.
    #[test]
    fn every_sort_mode_orders_its_key() {
        // desktop-jobs-complete.md R21, R21a: modes 1, 4, 10 and 15 order their key.
        let mut v = vec![offer(0, 1519.0, "Ely", 900), offer(1, 6621.0, "Ely", 868), offer(2, 2469.0, "Zion", 700)];
        v[2].km = 100.0;
        let ids = |m: usize, v: &mut Vec<Offer>| {
            sort_offers(v, m);
            v.iter().map(|o| o.id).collect::<Vec<_>>()
        };
        assert_eq!(ids(0, &mut v), vec![1, 2, 0]);
        assert_eq!(ids(1, &mut v), vec![0, 2, 1]);
        assert_eq!(ids(4, &mut v), vec![2, 1, 0]);
        assert_eq!(ids(5, &mut v), vec![0, 1, 2]);
        assert_eq!(ids(10, &mut v), vec![2, 1, 0]);
        assert_eq!(SORTS.len(), 18);
    }

    #[test]
    fn validity_below_an_hour_has_no_hours() {
        // desktop-jobs-complete.md R22, QJ4: line 4, hours only from 60 minutes.
        assert_eq!(validity_text(640, 607), "33 min");
        assert_eq!(validity_text(607, 607), "0 min");
    }

    /// R21: the five prices of page 1 in falling order; ties by destination A-Z, then the soonest expiry.
    #[test]
    fn sort_is_price_then_destination_then_expiry() {
        // desktop-jobs-complete.md R21, QJ3: the five prices of page 1, ties by destination then expiry.
        let mut v = vec![offer(0, 1519.0, "Ely", 900), offer(1, 6621.0, "Ely", 868), offer(2, 2469.0, "Zion", 900), offer(3, 2469.0, "Alta", 950), offer(4, 2469.0, "Alta", 920)];
        sort_by_price(&mut v);
        assert_eq!(v.iter().map(|o| o.id).collect::<Vec<_>>(), vec![1, 4, 3, 2, 0]);
    }

    #[test]
    fn five_rows_a_page_and_the_pager_clears_the_selection() {
        // desktop-jobs-complete.md R18, QJ7: five rows a page.
        let mut q = QuickJob::new(607, true, false);
        q.set_offers((0..12).map(|i| offer(i, 1000.0 + i as f64, "Ely", 900)).collect());
        assert_eq!((q.pages(), q.page_rows().len()), (3, 5));
        q.select(2);
        q.turn(true);
        assert_eq!((q.page, q.selected, q.page_rows()), (1, None, 5..10));
        q.turn(true);
        q.turn(true);
        assert_eq!((q.page, q.page_rows().len()), (2, 2));
    }

    /// R24 / economy B07: no row -> nothing; bit 3 clear -> no_cancel_first_job; a held job -> finish it first.
    #[test]
    fn the_take_guard_runs_in_the_spec_order() {
        // desktop-jobs-complete.md R24, QJ10: guard order.
        assert_eq!(take_guard(false, false, true), Guard::Nothing);
        assert_eq!(take_guard(true, false, true), Guard::NoCancelFirstJob);
        assert_eq!(take_guard(true, true, true), Guard::JobHeld);
        assert_eq!(take_guard(true, true, false), Guard::Go);
    }

    #[test]
    fn take_is_off_until_a_row_is_selected_then_names_the_offer() {
        // desktop-jobs-complete.md R23, R24, QJ8, QJ10: take needs a selected row.
        let mut q = QuickJob::new(607, true, false);
        q.set_offers(vec![offer(7, 3000.0, "Ely", 900), offer(9, 2000.0, "Ely", 900)]);
        assert_eq!(q.take(), Event::None);
        let w = (1440, 900);
        let r = Layout::new(w).row(1);
        assert_eq!(q.click(w, [r[0] + 10.0, r[1] + 10.0]), Event::None);
        assert_eq!(q.selected, Some(1));
        let t = Layout::new(w).take();
        assert_eq!(q.click(w, [t[0] + 5.0, t[1] + 5.0]), Event::Take(9));
    }
}

/// A site's city token as a name: "los_angeles" -> "Los Angeles" (the state is not in the site data yet).
pub fn city_title(token: &str) -> String {
    let mut up = true;
    token.chars().map(|c| { let c = if c == '_' { ' ' } else { c }; let r = if up { c.to_ascii_uppercase() } else { c }; up = c == ' '; r }).collect()
}
