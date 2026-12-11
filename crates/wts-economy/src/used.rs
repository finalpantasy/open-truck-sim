//! The used-truck stock built at Truck Preference Yes (firstjob-complete C 2.8, truck-dealer.md 2.5 steps 1-9).
//!
//! Pure: the candidates (their parts and prices) come from the caller, which reads them from the player's install. Numbers are the
//! stock `def/used_vehicle_config.sii` values (truck-dealer.md 2.5 table). Gap: the xorshift128 seed is a plain `u32` here (the stock
//! seed is SHA-1 of the Unix time, parity needs the ranges, not the values: C 2.8).

/// The xorshift128 generator of the assortment (state s0..s3 as C 2.8 seeds it).
#[derive(Clone, Debug)]
pub struct Rng([u32; 4]);

impl Rng {
    pub fn new(seed: u32) -> Self {
        let s0 = if seed == 0 { 775_280_127 } else { seed };
        Rng([s0, s0.wrapping_add(s0 >> 3), s0.wrapping_add(s0 >> 5), s0.wrapping_mul(129)])
    }
    pub fn next_u32(&mut self) -> u32 {
        let [x, y, z, w] = self.0;
        let t = x ^ (x << 11);
        let w2 = w ^ (w >> 19) ^ t ^ (t >> 8);
        self.0 = [y, z, w, w2];
        w2
    }
    /// Uniform whole number in `[lo, hi]`, both ends included (`lo + floor((hi - lo + 1) x r / 2^32)`).
    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        if hi <= lo {
            return hi;
        }
        lo + (((hi - lo + 1) * u64::from(self.next_u32())) >> 32)
    }
    /// Uniform float in `[0, 1]` (truck-dealer-complete.md 13.1, item 6): `floor(r x (2^24 + 1) / 2^32) / 2^24`.
    pub fn unit(&mut self) -> f64 {
        ((u64::from(self.next_u32()) * ((1 << 24) + 1)) >> 32) as f64 / f64::from(1u32 << 24)
    }
    /// The generator state (x, y, z, w).
    pub fn state(&self) -> [u32; 4] {
        self.0
    }
    /// A generator with the given state (oracle tables, tests).
    pub fn from_state(s: [u32; 4]) -> Self {
        Rng(s)
    }
}

/// `used_vehicle_config.sii` (stock values, truck-dealer.md 2.5).
pub struct Config {
    pub count_min: u64,
    pub count_max: u64,
    pub generation_min: u64,
    pub generation_max: u64,
    pub expiration_min: u64,
    pub expiration_max: u64,
    pub dealer_ratio: f64,
    pub dealer_odometer: (u64, u64),
    pub range_coef: f64,
    pub price_range_coef: f64,
    /// Level <= 3 caps: odometer km, unfixable wear scalar.
    pub odometer_cap: u64,
    pub unfixable_limit: f64,
    pub fuel: (f64, f64),
    /// Component wear (min, max): fixable, unfixable; stock 0/0 and 0/0.4.
    pub wear: (f64, f64),
    pub wear_unfixable: (f64, f64),
    /// Entries in `/def/car_colors.sii` (stock 20); 0 = list not loaded, no draw.
    pub color_count: u64,
}

impl Config {
    /// Stock values for a player at level 0 to 3.
    pub fn stock_low_level() -> Self {
        Config {
            count_min: 12,
            count_max: 18,
            generation_min: 1440,
            generation_max: 2160,
            expiration_min: 2880,
            expiration_max: 4320,
            dealer_ratio: 0.7,
            dealer_odometer: (1000, 100_000),
            range_coef: 0.9,
            price_range_coef: 0.2,
            odometer_cap: 100_000,
            unfixable_limit: 0.15,
            fuel: (0.1, 0.9),
            wear: (0.0, 0.0),
            wear_unfixable: (0.0, 0.4),
            color_count: 20,
        }
    }
}

/// Which wear a part uses (2.5 step 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Component {
    Chassis,
    Wheels,
    Engine,
    Transmission,
    Cabin,
    /// Everything else: wear 0, only the odometer term.
    Other,
}

#[derive(Clone, Copy, Debug)]
pub struct Part {
    pub price: u64,
    pub component: Component,
}

/// A truck the generator may copy: its parts and, for a regular used template, its `odometer` base B.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub name: String,
    /// Brand and model tokens of the truck (`<brand>.<model>` of its `/def/vehicle/truck/` data folder).
    pub brand: String,
    pub model: String,
    pub template_odometer: u64,
    pub parts: Vec<Part>,
    /// Sum of the part prices plus the hookup prices of addon parts (truck-dealer 2.5 step 2 sort key).
    pub list_price: u64,
    /// The paint-job part has `base_color_locked: false` (step 4). A file that leaves the field out counts as locked: the compiled default was not read.
    pub paint_unlocked: bool,
}

#[derive(Clone, Debug)]
pub struct Offer {
    pub dealer: bool,
    pub candidate: usize,
    pub odometer: u64,
    /// Fixable then unfixable wear of chassis, wheels, engine, transmission, cabin.
    pub wear: [f64; 5],
    pub wear_unfixable: [f64; 5],
    /// Index into the color list drawn for the paint (step 4); `None` when locked or no list.
    pub color: Option<usize>,
    pub fuel_relative: f64,
    pub value: u64,
    pub price: u64,
    pub expiration: u64,
}

fn comp_index(c: Component) -> Option<usize> {
    match c {
        Component::Chassis => Some(0),
        Component::Wheels => Some(1),
        Component::Engine => Some(2),
        Component::Transmission => Some(3),
        Component::Cabin => Some(4),
        Component::Other => None,
    }
}

/// One wear draw (truck-dealer-complete.md 13.2 item 6): `a = min + (max - min) clamp(s - 0.2, 0, 1)`, `b` the same with `s + 0.2`,
/// value `a + (b - a) v` with `v` from [`Rng::unit`].
pub fn wear_value(s: f64, min: f64, max: f64, v: f64) -> f64 {
    let a = min + (max - min) * (s - 0.2).clamp(0.0, 1.0);
    let b = min + (max - min) * (s + 0.2).clamp(0.0, 1.0);
    a + (b - a) * v
}

/// Step 7: the sale value V over all parts.
pub fn value(parts: &[Part], odometer: u64, wear: &[f64; 5], unfixable: &[f64; 5]) -> u64 {
    let a = odometer as f64 * 2e-7;
    parts
        .iter()
        .map(|p| {
            let (f, uf) = comp_index(p.component).map_or((0.0, 0.0), |i| (wear[i], unfixable[i]));
            let u = uf.min(1.0 - a);
            let d = f.min(1.0 - (u + a));
            let pr = p.price as f64;
            let v = p.price as i64 - (d * pr).trunc() as i64 - (2.0 * u * pr).trunc() as i64 - (4.0 * a * pr).trunc() as i64;
            (v.max((0.1 * pr).trunc() as i64)) as u64
        })
        .sum()
}

/// truck-dealer-complete.md 4.5, 13.2, R14 (generation, kinds, wear, price range).
/// Steps 1-9 for one offer. `dealer` and `used` are the eligible candidate pools; `now` is the game minute.
pub fn generate_offer(cfg: &Config, rng: &mut Rng, dealer: &[Candidate], used: &[Candidate], now: u64) -> Option<Offer> {
    // 1 kind
    let u = f64::from(rng.next_u32() >> 8) / f64::from(1u32 << 24);
    let mut is_dealer = u < cfg.dealer_ratio;
    if (is_dealer && dealer.is_empty()) || (!is_dealer && used.is_empty()) {
        is_dealer = !is_dealer;
    }
    let pool = if is_dealer { dealer } else { used };
    if pool.is_empty() {
        return None;
    }
    // 2 pick
    let pick = ((pool.len() as u64 * u64::from(rng.next_u32())) >> 32) as usize;
    let c = &pool[pick];
    // 3 odometer
    let (lo, hi) = if is_dealer {
        (cfg.dealer_odometer.0, cfg.dealer_odometer.1.min(cfg.odometer_cap))
    } else {
        let b = c.template_odometer as f64;
        (((1.0 - cfg.range_coef) * b).trunc() as u64, cfg.odometer_cap.min(((1.0 + cfg.range_coef) * b).trunc() as u64))
    };
    let odometer = rng.range(lo, hi);
    // 4 paint color: one draw, only when the paint part is unlocked and the list is loaded; with no draw every later draw moves up by one
    let color = if c.paint_unlocked && cfg.color_count > 0 { Some(((cfg.color_count * u64::from(rng.next_u32())) >> 32) as usize) } else { None };
    // 5 wear scalar and ten draws (step 4 above)
    let s = rng.unit() * (2e-6 * odometer as f64).min(cfg.unfixable_limit);
    let mut draw = |min: f64, max: f64| wear_value(s, min, max, rng.unit());
    let mut wear = [0.0; 5];
    let mut wear_unfixable = [0.0; 5];
    for w in &mut wear {
        *w = draw(cfg.wear.0, cfg.wear.1);
    }
    for w in &mut wear_unfixable {
        *w = draw(cfg.wear_unfixable.0, cfg.wear_unfixable.1);
    }
    // 6 fuel
    let fuel_relative = cfg.fuel.0 + (cfg.fuel.1 - cfg.fuel.0) * rng.unit();
    // 7 value, 8 price
    let v = value(&c.parts, odometer, &wear, &wear_unfixable);
    let price = rng.range(((1.0 - cfg.price_range_coef) * v as f64).trunc() as u64, ((1.0 + cfg.price_range_coef) * v as f64).trunc() as u64);
    // 9 expiry
    let expiration = now + rng.range(cfg.expiration_min, cfg.expiration_max);
    Some(Offer { dealer: is_dealer, candidate: pick, odometer, color, wear, wear_unfixable, fuel_relative, value: v, price, expiration })
}

/// The game's truck brand order for the top-up (truck-dealer.md 2.5 "Assortment and refresh", measured on a 13-offer save;
/// once every brand has an offer, offers are made with no brand filter). Gap: the list itself is only measured, not read from a def.
pub const BRAND_ORDER: [&str; 7] = ["volvo", "freightliner", "mack", "kenworth", "westernstar", "intnational", "peterbilt"];

/// `generate_offer` over the candidates of one brand (and model, when named). `None` when none is eligible.
fn generate_filtered(cfg: &Config, rng: &mut Rng, dealer: &[Candidate], used: &[Candidate], now: u64, brand: &str, model: Option<&str>) -> Option<Offer> {
    let keep = |c: &Candidate| c.brand == brand && model.is_none_or(|m| c.model == m);
    let pick = |pool: &[Candidate]| -> (Vec<Candidate>, Vec<usize>) {
        let idx: Vec<usize> = (0..pool.len()).filter(|&i| keep(&pool[i])).collect();
        (idx.iter().map(|&i| pool[i].clone()).collect(), idx)
    };
    let (d, di) = pick(dealer);
    let (u, ui) = pick(used);
    let o = generate_offer(cfg, rng, &d, &u, now)?;
    let original = if o.dealer { di[o.candidate] } else { ui[o.candidate] };
    Some(Offer { candidate: original, ..o })
}

/// The stock built at Yes (C 2.8 steps 2-5): N offers (one traffic side) and the next top-up time.
pub struct Stock {
    pub target: u64,
    pub offers: Vec<Offer>,
    pub next_generation: u64,
    /// Slots that made no offer (each one is a lost slot, logged "Failed to generate used truck offer").
    pub failures: u64,
    /// The preferred model had no eligible candidate ("... for preferred truck model").
    pub preferred_failed: bool,
}

/// truck-dealer-complete.md 4.5, R14 (12 to 18 offers; refresh and expiry, R15, are not built here).
/// Target N = 12 + floor(7 x r / 2^32); fills N slots. With a `preferred` (brand, model) its slot goes first, then each slot goes to the next brand of
/// [`BRAND_ORDER`] with no offer yet, then to any brand (C 2.8 step 3, truck-dealer.md 2.5). A slot that finds no candidate is lost.
pub fn build_at_yes(cfg: &Config, rng: &mut Rng, dealer: &[Candidate], used: &[Candidate], now: u64, preferred: Option<(&str, &str)>) -> Stock {
    let target = cfg.count_min + (((cfg.count_max - cfg.count_min + 1) * u64::from(rng.next_u32())) >> 32);
    let mut offers: Vec<Offer> = Vec::new();
    let (mut failures, mut preferred_failed) = (0, false);
    let brand_of = |o: &Offer| if o.dealer { dealer[o.candidate].brand.clone() } else { used[o.candidate].brand.clone() };
    for slot in 0..target {
        let made = if let (0, Some((brand, model))) = (slot, preferred) {
            let o = generate_filtered(cfg, rng, dealer, used, now, brand, Some(model));
            preferred_failed = o.is_none();
            o
        } else if let Some(brand) = BRAND_ORDER.iter().find(|b| dealer.iter().chain(used).any(|c| c.brand == **b) && !offers.iter().any(|o| brand_of(o) == **b)) {
            generate_filtered(cfg, rng, dealer, used, now, brand, None)
        } else {
            generate_offer(cfg, rng, dealer, used, now)
        };
        match made {
            Some(o) => offers.push(o),
            None => failures += 1,
        }
    }
    let next_generation = now + cfg.generation_min + (((cfg.generation_max - cfg.generation_min) * u64::from(rng.next_u32())) >> 32);
    Stock { target, offers, next_generation, failures, preferred_failed }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pools() -> (Vec<Candidate>, Vec<Candidate>) {
        let parts = vec![Part { price: 60_000, component: Component::Engine }, Part { price: 50_000, component: Component::Other }, Part { price: 20_000, component: Component::Wheels }];
        let d = Candidate { name: "d".into(), brand: "b".into(), model: "m".into(), template_odometer: 0, parts: parts.clone(), list_price: 0, paint_unlocked: false };
        let u = Candidate { name: "u".into(), brand: "b".into(), model: "m".into(), template_odometer: 500_000, parts, list_price: 0, paint_unlocked: false };
        (vec![d.clone(), d], vec![u])
    }

    /// C 2.8 step 2 and 4, 2.5 step 8-9: N in [12, 18], price in [0.8 V, 1.2 V], expiry in [2880, 4320], next time in [1440, 2160).
    #[test]
    fn stock_at_yes_follows_the_ranges() {
        let cfg = Config::stock_low_level();
        let (d, u) = pools();
        for seed in 1..200u32 {
            let mut rng = Rng::new(seed);
            let s = build_at_yes(&cfg, &mut rng, &d, &u, 600, None);
            assert!((12..=18).contains(&s.target), "N {}", s.target);
            assert_eq!(s.offers.len() as u64 + s.failures, s.target);
            assert!((600 + 1440..600 + 2160).contains(&s.next_generation));
            for o in &s.offers {
                assert!((o.value as f64 * 0.8).trunc() as u64 <= o.price && o.price <= (o.value as f64 * 1.2).trunc() as u64);
                assert!((600 + 2880..=600 + 4320).contains(&o.expiration));
                assert!((0.1..=0.9).contains(&o.fuel_relative));
                assert!(o.odometer <= 100_000 && o.odometer >= if o.dealer { 1000 } else { 50_000 }, "odometer {}", o.odometer);
                assert!(o.wear_unfixable.iter().all(|w| *w <= 0.14 + 1e-9) && o.wear.iter().all(|w| *w == 0.0));
            }
        }
    }

    /// Step 7: o = 100,000 km gives a = 0.02, 8 % off a part with no wear.
    #[test]
    fn value_formula() {
        let p = [Part { price: 1000, component: Component::Other }];
        assert_eq!(value(&p, 100_000, &[0.0; 5], &[0.0; 5]), 1000 - 80);
        let e = [Part { price: 1000, component: Component::Engine }];
        assert_eq!(value(&e, 0, &[0.0; 5], &[0.0, 0.0, 0.1, 0.0, 0.0]), 1000 - 200);
    }

    /// Step 4: an unlocked paint draws one color index (`floor(count x r / 2^32)`); a locked one does not, and every later draw moves up by one.
    #[test]
    fn paint_draw_and_shift() {
        let cfg = Config::stock_low_level();
        let (mut d, _) = pools();
        d.truncate(1);
        d[0].paint_unlocked = true;
        let free = generate_offer(&cfg, &mut Rng::new(5), &d, &[], 0).unwrap();
        d[0].paint_unlocked = false;
        let locked = generate_offer(&cfg, &mut Rng::new(5), &d, &[], 0).unwrap();
        assert!(free.color.is_some_and(|i| i < 20) && locked.color.is_none());
        // the same r as the draw: kind, pick, odometer, then the color
        let mut r = Rng::new(5);
        for _ in 0..3 {
            r.next_u32();
        }
        assert_eq!(free.color, Some(((20 * u64::from(r.next_u32())) >> 32) as usize));
        // later draws move up by one: locked uses 17 draws (kind, pick, odometer, scalar, ten wears, fuel, price, expiry), unlocked 18
        let seq: Vec<u32> = { let mut s = Rng::new(5); (0..20).map(|_| s.next_u32()).collect() };
        let (mut lr, mut fr) = (Rng::new(5), Rng::new(5));
        d[0].paint_unlocked = false;
        generate_offer(&cfg, &mut lr, &d, &[], 0).unwrap();
        d[0].paint_unlocked = true;
        generate_offer(&cfg, &mut fr, &d, &[], 0).unwrap();
        assert_eq!((lr.next_u32(), fr.next_u32()), (seq[17], seq[18]));
        assert_ne!(free.fuel_relative, locked.fuel_relative);
        // no color list: no draw even when unlocked
        d[0].paint_unlocked = true;
        let none = generate_offer(&Config { color_count: 0, ..cfg }, &mut Rng::new(5), &d, &[], 0).unwrap();
        assert!(none.color.is_none());
    }

    /// Both pools empty: no offer; one empty: the other is used.
    #[test]
    fn empty_pools() {
        let cfg = Config::stock_low_level();
        let (d, u) = pools();
        assert!(generate_offer(&cfg, &mut Rng::new(1), &[], &[], 0).is_none());
        assert!(generate_offer(&cfg, &mut Rng::new(1), &d, &[], 0).unwrap().dealer);
        assert!(!generate_offer(&cfg, &mut Rng::new(1), &[], &u, 0).unwrap().dealer);
    }
}
