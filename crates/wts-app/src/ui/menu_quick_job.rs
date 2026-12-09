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
    pub urgency: u8,
    /// Game minute the offer expires.
    pub expiry: u32,
}

/// `g_cargo_sort` 0 (the default): price high first, ties by destination city A-Z, then the soonest expiry (R21).
pub fn sort_by_price(offers: &mut [Offer]) {
    offers.sort_by(|a, b| b.pay.total_cmp(&a.pay).then_with(|| a.to_city.cmp(&b.to_city)).then_with(|| a.expiry.cmp(&b.expiry)));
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

/// Sorts by `g_cargo_sort` mode `mode` (desktop-jobs-complete.md R21; ties as `job-offers-answers.md` 2.2 lists them).
pub fn sort_offers(offers: &mut [Offer], mode: usize) {
    use std::cmp::Ordering;
    let per_km = |o: &Offer| (o.pay - FIXED_PAY) / o.km.max(0.001);
    let dest_exp = |a: &Offer, b: &Offer| a.to_city.cmp(&b.to_city).then(a.expiry.cmp(&b.expiry));
    let orig_exp = |a: &Offer, b: &Offer| a.from_city.cmp(&b.from_city).then(a.expiry.cmp(&b.expiry));
    let cargo_chain = |a: &Offer, b: &Offer| a.cargo.cmp(&b.cargo).then_with(|| orig_exp(a, b));
    let sender_chain = |a: &Offer, b: &Offer| a.from_city.cmp(&b.from_city).then_with(|| dest_exp(a, b));
    let flip = |o: Ordering, desc: bool| if desc { o.reverse() } else { o };
    let desc = SORTS.get(mode).is_some_and(|s| s.1);
    offers.sort_by(|a, b| match mode {
        0 | 1 => flip(a.pay.total_cmp(&b.pay), desc).then_with(|| dest_exp(a, b)),
        2 | 3 => flip(per_km(a).total_cmp(&per_km(b)), desc).then_with(|| dest_exp(a, b)),
        4 | 5 => flip(a.expiry.cmp(&b.expiry), desc).then_with(|| orig_exp(a, b)),
        6 | 7 => flip(a.from_city.cmp(&b.from_city), desc).then_with(|| dest_exp(a, b)),
        8 | 9 => flip(a.to_city.cmp(&b.to_city), desc).then_with(|| orig_exp(a, b)),
        10 | 11 => flip(a.km.total_cmp(&b.km), desc).then_with(|| cargo_chain(a, b)),
        12 | 13 => flip(a.mass_kg.total_cmp(&b.mass_kg), desc).then_with(|| cargo_chain(a, b)),
        14 | 15 => flip(a.from_company.cmp(&b.from_company), desc).then_with(|| sender_chain(a, b)),
        _ => flip(a.to_company.cmp(&b.to_company), desc).then_with(|| sender_chain(a, b)),
    });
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

/// "$6,621".
pub fn pay_text(pay: f64) -> String {
    format!("${}", grouped(pay.round().max(0.0) as u64))
}

/// "$26.49 / mi" = (pay - 350) / miles, two decimals (R22, WE2).
pub fn per_mile_text(pay: f64, km: f64) -> String {
    let mi = (km / KM_PER_MI).max(0.01);
    format!("${:.2} / mi", ((pay - FIXED_PAY) / mi).max(0.0))
}

/// "236 mi": the miles cut off (381 km -> 236, R23).
pub fn trip_miles_text(km: f64) -> String {
    format!("{} mi", (km / KM_PER_MI).floor() as u64)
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
        Guard::NoCancelFirstJob => "You cannot cancel the first job.",
        Guard::JobHeld => "You have got a delivery pending! You must finish it before starting another one.",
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

impl QuickJob {
    pub fn new(now: u32, bit3: bool, job_held: bool) -> QuickJob {
        QuickJob { offers: Vec::new(), page: 0, selected: None, now, bit3, job_held, loaded: false, sort: 0, drop_open: false }
    }
    /// Takes the job menu's offers once they are there, sorted (`g_cargo_sort` 0).
    pub fn poll(&mut self) {
        if !self.loaded && let Some(mut o) = offers() {
            sort_offers(&mut o, self.sort);
            self.offers = o;
            self.loaded = true;
        }
    }
    pub fn set_offers(&mut self, mut o: Vec<Offer>) {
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
            o.text(1, x, r[1] + 6.0 * u, TEXT, &format!("{} ({})", of.cargo, mass_text(of.mass_kg)));
            o.text(0, x, r[1] + 32.0 * u, DIM, &format!("{} > {}", of.from_city, of.to_city));
            o.text(0, x, r[1] + 52.0 * u, DIM, &format!("{} > {}", of.from_company, of.to_company));
            o.text(0, x, r[1] + 72.0 * u, DIM, &format!("Offer expires in {}", validity_text(of.expiry, self.now)));
            o.text_right(1, r[0] + r[2] - 20.0 * u, r[1] + 20.0 * u, AMBER, &pay_text(of.pay));
            o.text_right(0, r[0] + r[2] - 20.0 * u, r[1] + 52.0 * u, TEXT, &per_mile_text(of.pay, of.km));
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

    fn offer(id: usize, pay: f64, to: &str, expiry: u32) -> Offer {
        Offer { id, cargo: "Concrete Tubes".into(), mass_kg: 9.0 * 2766.91, from_company: "Plaster & Sons".into(), from_city: "St. George".into(), to_company: "Bitumen".into(), to_city: to.into(), km: 381.0, pay, urgency: 0, expiry }
    }

    /// WE2 (stock, measured): the first row's texts.
    #[test]
    fn row_texts_match_the_measured_first_row() {
        let o = offer(0, 6621.0, "Ely", 868);
        assert_eq!(mass_text(o.mass_kg), "54,899 lb");
        assert_eq!(validity_text(o.expiry, 607), "4 h 21 min");
        assert_eq!(trip_miles_text(o.km), "236 mi");
        assert_eq!(pay_text(o.pay), "$6,621");
        assert_eq!(per_mile_text(o.pay, o.km), "$26.49 / mi");
        assert_eq!(urgency_name(0), "Standard delivery");
    }

    /// R21 and `job-offers-answers.md` 2.2: mode 1 is price low first, 4 expiry soonest, 10 route length short first, 15 sender Z-A.
    #[test]
    fn every_sort_mode_orders_its_key() {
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
        assert_eq!(validity_text(640, 607), "33 min");
        assert_eq!(validity_text(607, 607), "0 min");
    }

    /// R21: the five prices of page 1 in falling order; ties by destination A-Z, then the soonest expiry.
    #[test]
    fn sort_is_price_then_destination_then_expiry() {
        let mut v = vec![offer(0, 1519.0, "Ely", 900), offer(1, 6621.0, "Ely", 868), offer(2, 2469.0, "Zion", 900), offer(3, 2469.0, "Alta", 950), offer(4, 2469.0, "Alta", 920)];
        sort_by_price(&mut v);
        assert_eq!(v.iter().map(|o| o.id).collect::<Vec<_>>(), vec![1, 4, 3, 2, 0]);
    }

    #[test]
    fn five_rows_a_page_and_the_pager_clears_the_selection() {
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
        assert_eq!(take_guard(false, false, true), Guard::Nothing);
        assert_eq!(take_guard(true, false, true), Guard::NoCancelFirstJob);
        assert_eq!(take_guard(true, true, true), Guard::JobHeld);
        assert_eq!(take_guard(true, true, false), Guard::Go);
    }

    #[test]
    fn take_is_off_until_a_row_is_selected_then_names_the_offer() {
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
