//! `ots worldmap`: the road maps of ATS and ETS2 drawn on one picture.
//!
//! ```text
//! ots worldmap --out FILE.png [--layout geo|side] [--proj plate|conic]
//!              [--width 7680] [--height N] [--ats DIR] [--ets2 DIR]
//!              [--caption-at FX,FY] [--no-caption] [--fit-report]
//!              [--coast DIR] [--no-coast] [--poster]
//!              [--design close|night|paper]
//! ```
//!
//! Everything drawn is read from the two installs: roads and ferries from the
//! lane graph (`wts-nav`, its cache), cities from the map's City items and
//! `/def/city.sii`, country and state names from `/def/country.sii`, the road
//! color from `/def/map_data.sii`, the letters from `/font/normal.font`. The
//! picture is made on the CPU, off the frame loop, so nothing here is on the
//! game's hot path.
//!
//! Layout `geo` places each game by real geography. A game's map is taken to
//! be a Lambert conformal conic projection of the sphere (Snyder, "Map
//! Projections: A Working Manual", USGS PP 1395, pages 104 to 110) followed
//! by a scale, turn and shift. The two standard parallels are searched and the
//! scale, turn and shift solved by least squares from the reference cities
//! in [`ATS_REFS`] and [`ETS2_REFS`] (latitude and longitude typed in from
//! public geography). Countries the game places off that grid (ETS2's United
//! Kingdom, Iceland) get their own scale, turn and shift. The report prints
//! the scale and the error of every fit in real miles.
//!
//! Layout `side` draws both maps in game metres at one scale with a gap.
//!
//! What the data does not hold, and how the picture says so: there is no
//! coastline and no border line in the files we read. Game land is drawn as
//! a tint that reaches a fixed distance from the nearest road, and a border
//! is drawn where the nearest road changes country or state. Both are exact
//! where a road crosses and approximate elsewhere.
//!
//! The coast comes from outside the games: Natural Earth 1:10m land and lake
//! polygons (public domain, naturalearthdata.com), read as GeoJSON from
//! `--coast DIR`. With them, real land is a dim shade, game land stops at the
//! coast, and the sea is open water. Without the files (or with `--no-coast`)
//! the picture falls back to the road reach alone.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail, ensure};
use wts_formats::texture::Format;
use wts_formats::vfs::Vfs;
use wts_nav::query::{Hit, RouteScratch};
use wts_nav::{Graph, eflag, kind, link};

const ATS_DIR: &str = "F:/Steam/steamapps/common/American Truck Simulator";
const ETS2_DIR: &str = "F:/Steam/steamapps/common/Euro Truck Simulator 2";
const EARTH: f64 = 6_371_008.8;
const MILE: f64 = 1609.344;

/// Reference cities: the game's city token, latitude north, longitude east.
const ATS_REFS: &[(&str, f64, f64)] = &[
    ("seattle", 47.606, -122.332),
    ("bellingham", 48.750, -122.478),
    ("portland", 45.515, -122.679),
    ("eureka", 40.802, -124.164),
    ("redding", 40.587, -122.392),
    ("sacramento", 38.582, -121.494),
    ("san_francisc", 37.775, -122.419),
    ("los_angeles", 34.052, -118.244),
    ("san_diego", 32.716, -117.161),
    ("el_centro", 32.792, -115.563),
    ("reno", 39.530, -119.814),
    ("las_vegas", 36.170, -115.140),
    ("phoenix", 33.448, -112.074),
    ("tucson", 32.222, -110.975),
    ("flagstaff", 35.198, -111.651),
    ("salt_lake", 40.761, -111.891),
    ("boise", 43.615, -116.202),
    ("spokane", 47.659, -117.426),
    ("missoula", 46.872, -113.994),
    ("great_falls", 47.500, -111.300),
    ("billings", 45.783, -108.501),
    ("glendive", 47.105, -104.712),
    ("casper", 42.867, -106.313),
    ("cheyenne", 41.140, -104.820),
    ("denver", 39.739, -104.990),
    ("grand_juncti", 39.064, -108.551),
    ("albuquerque", 35.084, -106.650),
    ("el_paso", 31.762, -106.485),
    ("amarillo", 35.222, -101.831),
    ("lubbock", 33.578, -101.855),
    ("dallas", 32.777, -96.797),
    ("houston", 29.760, -95.370),
    ("san_antonio", 29.424, -98.494),
    ("laredo", 27.506, -99.507),
    ("brownsville", 25.901, -97.497),
    ("oklahoma_cit", 35.468, -97.516),
    ("tulsa", 36.154, -95.993),
    ("wichita", 37.687, -97.330),
    ("omaha", 41.257, -95.935),
    ("rapid_city", 44.080, -103.231),
    ("sioux_falls", 43.545, -96.731),
    ("des_moines", 41.587, -93.625),
    ("kansas_ci_mo", 39.100, -94.579),
    ("st_louis", 38.627, -90.199),
    ("chicago", 41.878, -87.630),
    ("little_rock", 34.746, -92.290),
    ("shreveport", 32.525, -93.750),
    ("new_orleans", 29.951, -90.072),
];

const ETS2_REFS: &[(&str, f64, f64)] = &[
    ("reykjavik", 64.147, -21.940),
    ("akureyri", 65.683, -18.100),
    ("egilsstadir", 65.267, -14.400),
    ("hofn", 64.254, -15.208),
    ("isafjordur", 66.075, -23.124),
    ("london", 51.507, -0.128),
    ("edinburgh", 55.953, -3.189),
    ("aberdeen", 57.150, -2.094),
    ("cardiff", 51.481, -3.179),
    ("newcastle", 54.978, -1.618),
    ("plymouth", 50.376, -4.143),
    ("manchester", 53.481, -2.242),
    ("dover", 51.128, 1.313),
    ("paris", 48.857, 2.352),
    ("brest", 48.390, -4.486),
    ("calais", 50.951, 1.859),
    ("bordeaux", 44.838, -0.579),
    ("toulouse", 43.605, 1.444),
    ("marseille", 43.296, 5.370),
    ("lyon", 45.764, 4.836),
    ("strasbourg", 48.573, 7.752),
    ("amsterdam", 52.370, 4.895),
    ("brussel", 50.850, 4.352),
    ("berlin", 52.520, 13.405),
    ("hamburg", 53.551, 9.994),
    ("koln", 50.938, 6.960),
    ("frankfurt", 50.110, 8.682),
    ("munchen", 48.137, 11.575),
    ("kobenhavn", 55.676, 12.568),
    ("oslo", 59.914, 10.752),
    ("bergen", 60.392, 5.324),
    ("trondheim", 63.430, 10.395),
    ("tromso", 69.649, 18.956),
    ("honningsvag", 70.982, 25.971),
    ("stockholm", 59.329, 18.069),
    ("goteborg", 57.709, 11.975),
    ("lulea", 65.584, 22.155),
    ("kiruna", 67.856, 20.225),
    ("helsinki", 60.170, 24.938),
    ("oulu", 65.012, 25.465),
    ("rovaniemi", 66.503, 25.727),
    ("tallinn", 59.437, 24.754),
    ("riga", 56.949, 24.105),
    ("vilnius", 54.687, 25.280),
    ("petersburg", 59.934, 30.335),
    ("kaliningrad", 54.710, 20.510),
    ("warszawa", 52.230, 21.012),
    ("gdansk", 54.352, 18.646),
    ("krakow", 50.065, 19.945),
    ("prague", 50.076, 14.438),
    ("wien", 48.208, 16.373),
    ("bratislava", 48.149, 17.107),
    ("budapest", 47.498, 19.040),
    ("zurich", 47.377, 8.541),
    ("geneve", 46.204, 6.143),
    ("milano", 45.464, 9.190),
    ("torino", 45.070, 7.687),
    ("venezia", 45.440, 12.316),
    ("roma", 41.903, 12.496),
    ("napoli", 40.852, 14.268),
    ("bari", 41.117, 16.872),
    ("palermo", 38.116, 13.361),
    ("cagliari", 39.223, 9.122),
    ("ljubljana", 46.056, 14.506),
    ("zagreb", 45.815, 15.982),
    ("split", 43.508, 16.440),
    ("sarajevo", 43.856, 18.413),
    ("beograd", 44.787, 20.457),
    ("bucuresti", 44.427, 26.103),
    ("cluj_napoca", 46.771, 23.624),
    ("constanta", 44.159, 28.635),
    ("sofia", 42.698, 23.322),
    ("varna", 43.214, 27.915),
    ("istanbul", 41.008, 28.978),
    ("skopje", 41.997, 21.428),
    ("tirana", 41.328, 19.819),
    ("thessaloniki", 40.640, 22.944),
    ("athens", 37.984, 23.728),
    ("patras", 38.246, 21.735),
    ("heraklion", 35.339, 25.144),
];

// ---- projection and fit --------------------------------------------------------

/// Lambert conformal conic of the unit sphere.
#[derive(Clone, Copy)]
struct Lcc {
    n: f64,
    f: f64,
    rho0: f64,
    lon0: f64,
}

impl Lcc {
    fn new(lat1: f64, lat2: f64, lat0: f64, lon0: f64) -> Lcc {
        let t = |lat: f64| (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0).tan();
        let (c1, c2) = (lat1.to_radians().cos(), lat2.to_radians().cos());
        let n = if (lat1 - lat2).abs() < 1e-9 { lat1.to_radians().sin() } else { (c1 / c2).ln() / (t(lat2) / t(lat1)).ln() };
        let f = c1 * t(lat1).powf(n) / n;
        Lcc { n, f, rho0: f / t(lat0).powf(n), lon0 }
    }
    /// East and north on the unit sphere's cone.
    fn forward(&self, lat: f64, lon: f64) -> [f64; 2] {
        let rho = self.f / (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0).tan().powf(self.n);
        let th = self.n * (lon - self.lon0).to_radians();
        [rho * th.sin(), self.rho0 - rho * th.cos()]
    }
    /// Local scale at a latitude (1 on the tangent parallel).
    fn k(&self, lat: f64) -> f64 {
        self.n * self.f / (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0).tan().powf(self.n) / lat.to_radians().cos()
    }
    fn inverse(&self, p: [f64; 2]) -> [f64; 2] {
        let dy = self.rho0 - p[1];
        let rho = (p[0] * p[0] + dy * dy).sqrt() * self.n.signum();
        let th = (p[0] * self.n.signum()).atan2(dy * self.n.signum());
        let lat = 2.0 * (self.f / rho).powf(1.0 / self.n).atan() - std::f64::consts::FRAC_PI_2;
        [lat.to_degrees(), self.lon0 + (th / self.n).to_degrees()]
    }
}

/// Scale, turn and shift as one complex multiply and add: `g = c * p + t`,
/// where `p` is (east, north) in metres and `g` is the game's (x, -z).
#[derive(Clone, Copy)]
struct Sim {
    c: [f64; 2],
    t: [f64; 2],
}

impl Sim {
    fn fit(pairs: &[([f64; 2], [f64; 2])]) -> Sim {
        let n = pairs.len() as f64;
        let (mut pm, mut gm) = ([0.0; 2], [0.0; 2]);
        for (p, g) in pairs {
            pm = [pm[0] + p[0] / n, pm[1] + p[1] / n];
            gm = [gm[0] + g[0] / n, gm[1] + g[1] / n];
        }
        let (mut re, mut im, mut den) = (0.0, 0.0, 0.0);
        for (p, g) in pairs {
            let (px, py, gx, gy) = (p[0] - pm[0], p[1] - pm[1], g[0] - gm[0], g[1] - gm[1]);
            // g * conj(p)
            re += gx * px + gy * py;
            im += gy * px - gx * py;
            den += px * px + py * py;
        }
        let c = [re / den, im / den];
        Sim { c, t: [gm[0] - (c[0] * pm[0] - c[1] * pm[1]), gm[1] - (c[1] * pm[0] + c[0] * pm[1])] }
    }
    fn apply(&self, p: [f64; 2]) -> [f64; 2] {
        [self.c[0] * p[0] - self.c[1] * p[1] + self.t[0], self.c[1] * p[0] + self.c[0] * p[1] + self.t[1]]
    }
    fn invert(&self, g: [f64; 2]) -> [f64; 2] {
        let (x, y) = (g[0] - self.t[0], g[1] - self.t[1]);
        let d = self.c[0] * self.c[0] + self.c[1] * self.c[1];
        [(x * self.c[0] + y * self.c[1]) / d, (y * self.c[0] - x * self.c[1]) / d]
    }
    fn scale(&self) -> f64 {
        self.c[0].hypot(self.c[1])
    }
}

struct Zone {
    name: String,
    countries: Vec<u8>,
    sim: Sim,
}

struct Fit {
    lcc: Lcc,
    /// Latitude of the cone's tangent parallel, degrees.
    tangent: f64,
    /// Scale denominator of the main grid at the middle latitude of its reference cities.
    den: f64,
    main: Sim,
    zones: Vec<Zone>,
}

impl Fit {
    fn sim(&self, country: u8) -> &Sim {
        self.zones.iter().find(|z| z.countries.contains(&country)).map_or(&self.main, |z| &z.sim)
    }
    /// Latitude and longitude of a game position.
    fn lat_lon(&self, country: u8, x: f64, z: f64) -> [f64; 2] {
        let p = self.sim(country).invert([x, -z]);
        self.lcc.inverse([p[0] / EARTH, p[1] / EARTH])
    }
}

struct City {
    token: String,
    name: String,
    country: u8,
    population: f64,
    x: f64,
    z: f64,
}

struct Country {
    name: String,
}

struct Game {
    tag: &'static str,
    title: &'static str,
    graph: Graph,
    cities: Vec<City>,
    countries: HashMap<u8, Country>,
    /// Road class of every edge: 0 not drawn, 1 local, 2 main, 3 highway, 4 ferry.
    class: Vec<u8>,
    fit: Fit,
    report: String,
    road_items: usize,
    road_km: f64,
    drawn_edges: usize,
}

fn fit_game(tag: &str, cities: &[City], refs: &[(&str, f64, f64)], lon0: f64, zone_sets: &[(&str, Vec<u8>)], list: bool) -> Result<(Fit, String)> {
    let by_token: HashMap<&str, &City> = cities.iter().map(|c| (c.token.as_str(), c)).collect();
    let found: Vec<(&City, f64, f64)> = refs.iter().filter_map(|(t, lat, lon)| Some((*by_token.get(t)?, *lat, *lon))).collect();
    let in_zone = |c: &City| zone_sets.iter().position(|(_, ids)| ids.contains(&c.country));
    let pairs = |lcc: &Lcc, zone: Option<usize>| -> Vec<([f64; 2], [f64; 2])> {
        found
            .iter()
            .filter(|(c, _, _)| in_zone(c) == zone)
            .map(|(c, lat, lon)| {
                let p = lcc.forward(*lat, *lon);
                ([p[0] * EARTH, p[1] * EARTH], [c.x, -c.z])
            })
            .collect()
    };
    let rms = |sim: &Sim, pairs: &[([f64; 2], [f64; 2])]| -> f64 {
        let s: f64 = pairs.iter().map(|(p, g)| { let q = sim.apply(*p); (q[0] - g[0]).powi(2) + (q[1] - g[1]).powi(2) }).sum();
        (s / pairs.len() as f64).sqrt() / sim.scale()
    };
    ensure!(pairs(&Lcc::new(30.0, 50.0, 40.0, lon0), None).len() >= 6, "{tag}: fewer than 6 reference cities on the map");
    // One tangent parallel is searched: with a free scale the picture depends on the cone constant alone.
    let mut best = (f64::MAX, 0.0);
    for q in 80..=280 {
        let lat = f64::from(q) / 4.0;
        let lcc = Lcc::new(lat, lat, lat, lon0);
        let ps = pairs(&lcc, None);
        let e = rms(&Sim::fit(&ps), &ps);
        if e < best.0 {
            best = (e, lat);
        }
    }
    let lcc = Lcc::new(best.1, best.1, best.1, lon0);
    let mid = |zone: Option<usize>| -> f64 { let v: Vec<f64> = found.iter().filter(|(c, _, _)| in_zone(c) == zone).map(|(_, lat, _)| *lat).collect(); v.iter().sum::<f64>() / v.len().max(1) as f64 };
    let main_pairs = pairs(&lcc, None);
    let main = Sim::fit(&main_pairs);
    let mut report = String::new();
    let line = |report: &mut String, name: &str, k: f64, sim: &Sim, ps: &[([f64; 2], [f64; 2])], names: Vec<&str>| {
        let mut worst = (0.0f64, "");
        for ((p, g), n) in ps.iter().zip(&names) {
            let q = sim.apply(*p);
            let e = (q[0] - g[0]).hypot(q[1] - g[1]) / (sim.scale() * k) / MILE;
            if e > worst.0 {
                worst = (e, n);
            }
            if list {
                report.push_str(&format!("    {n:<14} {e:6.1} mi\n"));
            }
        }
        report.push_str(&format!(
            "  {name}: scale 1:{:.2}, turned {:+.2} deg, {} cities, error rms {:.1} mi, worst {:.1} mi ({})\n",
            1.0 / (sim.scale() * k),
            sim.c[1].atan2(sim.c[0]).to_degrees(),
            ps.len(),
            rms(sim, ps) / k / MILE,
            worst.0,
            worst.1
        ));
    };
    let names = |zone: Option<usize>| -> Vec<&str> { found.iter().filter(|(c, _, _)| in_zone(c) == zone).map(|(c, _, _)| c.token.as_str()).collect() };
    report.push_str(&format!("{tag} projection: Lambert conformal conic with one tangent parallel at {:.2} N (searched in quarter degrees; cone constant {:.4}), central meridian {lon0} E (fixed; the turn absorbs it). Scales are at the middle latitude of the cities used.
", best.1, lcc.n));
    line(&mut report, "main grid", lcc.k(mid(None)), &main, &main_pairs, names(None));
    let mut zones = Vec::new();
    for (i, (name, ids)) in zone_sets.iter().enumerate() {
        let ps = pairs(&lcc, Some(i));
        if ps.len() < 3 {
            report.push_str(&format!("  {name}: {} reference cities on the map, drawn on the main grid\n", ps.len()));
            continue;
        }
        let sim = Sim::fit(&ps);
        // What the main grid would have made of this zone.
        let off = rms(&main, &ps) / lcc.k(mid(Some(i))) / MILE;
        line(&mut report, name, lcc.k(mid(Some(i))), &sim, &ps, names(Some(i)));
        report.push_str(&format!("    (on the main grid these cities would be {off:.0} mi rms from their places)\n"));
        zones.push(Zone { name: (*name).to_string(), countries: ids.clone(), sim });
    }
    Ok((Fit { lcc, tangent: best.1, den: 1.0 / (main.scale() * lcc.k(mid(None))), main, zones }, report))
}

// ---- loading -------------------------------------------------------------------

fn load_game(tag: &'static str, title: &'static str, dir: &Path, map: &str, refs: &[(&str, f64, f64)], lon0: f64, zone_tokens: &[(&str, &[&str])], list: bool) -> Result<(Game, Vfs)> {
    let vfs = Vfs::open(dir).with_context(|| dir.display().to_string())?;
    let nav = wts_nav::cache::path_for(dir)?;
    let graph = wts_nav::cache::load(&nav).with_context(|| format!("{}: no lane graph; run `wts-nav build --game \"{}\"` first", nav.display(), dir.display()))?;
    let places = match crate::fly::play::start::cached_cities(&nav, map) {
        Some(p) => p,
        None => crate::fly::play::start::read_cities(&vfs, &wts_jobs::Jobs::new(0), map, &nav)?,
    };
    let mut ids: HashMap<String, u8> = HashMap::new();
    let mut countries = HashMap::new();
    for u in wts_formats::defs::definitions(&vfs, "/def", "country").into_values() {
        let token = u.short_name().rsplit('.').next().unwrap_or("").to_string();
        let Some(id) = u.get("country_id").and_then(|v| v.trim().parse::<u8>().ok()) else { continue };
        ids.insert(token.clone(), id);
        countries.insert(id, Country { name: u.get("name").unwrap_or(&token).to_string() });
    }
    let defs: HashMap<String, (String, String, f64)> = wts_formats::defs::definitions(&vfs, "/def", "city")
        .into_values()
        .map(|u| {
            let token = u.short_name().rsplit('.').next().unwrap_or("").to_string();
            (token, (u.get("city_name").unwrap_or("").to_string(), u.get("country").unwrap_or("").trim().to_string(), u.get("population").and_then(|p| p.trim().parse().ok()).unwrap_or(0.0)))
        })
        .collect();
    let cities: Vec<City> = places
        .into_iter()
        .map(|p| {
            let d = defs.get(&p.name);
            City {
                name: d.map(|d| d.0.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| p.name.clone()),
                country: d.and_then(|d| ids.get(&d.1)).copied().unwrap_or(0),
                population: d.map_or(0.0, |d| d.2),
                x: p.position[0],
                z: p.position[2],
                token: p.name,
            }
        })
        .collect();
    let zone_sets: Vec<(&str, Vec<u8>)> = zone_tokens.iter().map(|(n, ts)| (*n, ts.iter().filter_map(|t| ids.get(*t).copied()).collect())).collect();
    let (fit, mut report) = fit_game(tag, &cities, refs, lon0, &zone_sets, list)?;

    // Road classes.
    let n = graph.edges.len();
    let mut class = vec![0u8; n];
    let mut items = HashSet::new();
    let mut km = 0.0f64;
    for (i, e) in graph.edges.iter().enumerate() {
        if e.flags & eflag::NOT_ROAD_LANE != 0 {
            continue;
        }
        if e.kind == kind::FERRY {
            class[i] = 4;
            continue;
        }
        if e.kind != kind::ROAD || e.lane != 0 || e.flags & (eflag::MAIN | eflag::FROM_MAIN | eflag::TO_MAIN) == 0 {
            continue;
        }
        let look = graph.looks.get(usize::from(e.def));
        let (same, other) = look.map_or((1, 1), |l| if e.flags & eflag::REVERSE != 0 { (l.lanes_left, l.lanes_right) } else { (l.lanes_right, l.lanes_left) });
        let divided = look.is_some_and(|l| l.offset > 0.5) || e.flags & eflag::ONE_WAY != 0;
        let limit = e.speed_kph.max(e.truck_kph);
        class[i] = if same >= 2 && (divided || other >= 2) && limit >= 80 {
            3
        } else if limit >= 80 || same >= 2 {
            2
        } else {
            1
        };
        items.insert(e.item);
        km += f64::from(e.length) / 1000.0 * if e.flags & eflag::ONE_WAY != 0 { 1.0 } else { 0.5 };
    }
    // A prefab lane gets the lower of the best road class that leads into it and
    // the best it leads out to, so a highway stays one line through its junctions.
    let prefab = |e: &wts_nav::Edge| e.kind == kind::PREFAB && e.flags & eflag::NOT_ROAD_LANE == 0 && e.flags & (eflag::MAIN | eflag::FROM_MAIN | eflag::TO_MAIN) != 0;
    let mut fwd = vec![0u8; n];
    let mut bwd = vec![0u8; n];
    for _ in 0..8 {
        for i in 0..n {
            let e = &graph.edges[i];
            let is_prefab = prefab(e);
            if !is_prefab && e.kind != kind::ROAD {
                continue;
            }
            let out = if is_prefab { fwd[i] } else { class[i] };
            for &s in graph.successors(i as u32) {
                let s = link::edge(s) as usize;
                let se = &graph.edges[s];
                if prefab(se) {
                    fwd[s] = fwd[s].max(out);
                }
                if is_prefab {
                    let back = if prefab(se) { bwd[s] } else if se.kind == kind::ROAD { class[s] } else { 0 };
                    bwd[i] = bwd[i].max(back);
                }
            }
        }
    }
    let mut prefab_items = HashSet::new();
    for i in 0..n {
        if prefab(&graph.edges[i]) {
            class[i] = fwd[i].min(bwd[i]).clamp(1, 3);
            prefab_items.insert(graph.edges[i].item);
        }
    }
    let drawn_edges = class.iter().filter(|c| **c != 0).count();
    let with_city: HashSet<u8> = cities.iter().map(|c| c.country).collect();
    let mut absent: Vec<&str> = countries.iter().filter(|(id, _)| !with_city.contains(id)).map(|(_, c)| c.name.as_str()).collect();
    absent.sort_unstable();
    let ferries = class.iter().filter(|c| **c == 4).count();
    let scale = fit.den;
    report.push_str(&format!(
        "  {} road items, {} junction prefabs, {} ferry and train links, {} cities, {} of {} countries or states with a city\n  road centerline {:.0} km in the game ({:.0} mi), which stands for about {:.0} mi of real road at the main scale\n",
        items.len(),
        prefab_items.len(),
        ferries,
        cities.len(),
        countries.len() - absent.len(),
        countries.len(),
        km,
        km * 1000.0 / MILE,
        km * 1000.0 * scale / MILE
    ));
    if !absent.is_empty() {
        report.push_str(&format!("  defined in the game's files but with no city on this install's map (left blank): {}\n", absent.join(", ")));
    }
    Ok((Game { tag, title, road_items: items.len(), road_km: km, drawn_edges, graph, cities, countries, class, fit, report }, vfs))
}

// ---- the game's font on the CPU ------------------------------------------------

struct Atlas {
    mat: String,
    scale: f32,
    pad: f32,
    /// Mip levels: width, height, 4 bytes a texel. Empty until first used.
    levels: Vec<(usize, usize, Vec<u8>)>,
}

#[derive(Clone, Copy)]
struct Glyph {
    image: usize,
    rect: [f32; 4],
    off: [f32; 2],
    advance: f32,
}

/// A `.font` of the game (its header comments give the table's columns; see
/// `ui/mod.rs`), sampled on the CPU: every glyph it has, not only ASCII.
struct CpuFont {
    atlases: Vec<Atlas>,
    glyphs: HashMap<u32, Glyph>,
}

impl CpuFont {
    fn load(vfs: &Vfs, path: &str) -> Result<CpuFont> {
        let bytes = vfs.read(path)?;
        let text = String::from_utf8_lossy(&bytes);
        let number = |s: &str| -> f32 { s.split('#').next().unwrap_or("").trim().parse().unwrap_or(0.0) };
        let mut font = CpuFont { atlases: Vec::new(), glyphs: HashMap::new() };
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("image:") {
                let p: Vec<&str> = v.split(',').map(str::trim).collect();
                ensure!(p.len() >= 6, "image line: {line}");
                font.atlases.push(Atlas { mat: p[0].to_string(), scale: number(p[3]), pad: number(p[5]), levels: Vec::new() });
            } else if let Some(v) = line.strip_prefix('x') {
                let p: Vec<&str> = v.split(',').map(str::trim).collect();
                if p.len() < 9 {
                    continue;
                }
                let Ok(code) = u32::from_str_radix(p[0], 16) else { continue };
                let f = |i: usize| number(p[i]);
                font.glyphs.insert(code, Glyph { image: f(8) as usize, rect: [f(1), f(2), f(3), f(4)], off: [f(5), f(6)], advance: f(7) });
            }
        }
        ensure!(!font.glyphs.is_empty(), "{path}: no glyphs");
        Ok(font)
    }

    /// Loads the atlases the letters of `s` live in.
    fn prepare(&mut self, vfs: &Vfs, s: &str) -> Result<()> {
        for c in s.chars() {
            let Some(g) = self.glyphs.get(&(c as u32)) else { continue };
            let Some(a) = self.atlases.get_mut(g.image) else { continue };
            if !a.levels.is_empty() || g.rect[2] <= 0.0 {
                continue;
            }
            let mat = String::from_utf8_lossy(&vfs.read(&a.mat)?).into_owned();
            let source = mat.split("source").nth(1).and_then(|s| s.split('"').nth(1)).context("font material without a texture")?;
            let tobj = if source.starts_with('/') { source.to_string() } else { format!("{}/{source}", a.mat.rsplit_once('/').map_or("", |(d, _)| d)) };
            let tex = vfs.texture(&tobj, 8192).with_context(|| tobj.clone())?;
            ensure!(matches!(tex.format, Format::Rgba8 | Format::Bgra8), "{tobj}: font atlas is {:?}, not 8-bit color", tex.format);
            let (mut w, mut h) = (tex.width as usize, tex.height as usize);
            let mut top = tex.mips.into_iter().next().context("font atlas without pixels")?;
            for _ in 0..4 {
                let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
                let mut next = vec![0u8; nw * nh * 4];
                for y in 0..nh {
                    for x in 0..nw {
                        for k in 0..4 {
                            let at = |dx: usize, dy: usize| u32::from(top[((y * 2 + dy).min(h - 1) * w + (x * 2 + dx).min(w - 1)) * 4 + k]);
                            next[(y * nw + x) * 4 + k] = ((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8;
                        }
                    }
                }
                a.levels.push((w, h, std::mem::replace(&mut top, next)));
                (w, h) = (nw, nh);
            }
            a.levels.push((w, h, top));
        }
        Ok(())
    }

    fn glyph(&self, c: char) -> Option<(&Glyph, &Atlas)> {
        let g = self.glyphs.get(&(c as u32))?;
        Some((g, self.atlases.get(g.image)?))
    }

    /// Width of `s` at `px` pixels per font unit with `gap` pixels between letters.
    fn width(&self, px: f32, gap: f32, s: &str) -> f32 {
        s.chars().filter_map(|c| self.glyph(c)).map(|(g, a)| g.advance * a.scale * px + gap).sum()
    }

    /// Draws `s` with the top of its line at `y`. `grow` moves the edge
    /// outward by that many pixels (for the dark rim under the letters).
    fn draw(&self, img: &mut Picture, x: f32, y: f32, px: f32, gap: f32, color: [u8; 3], alpha: f32, grow: f32, s: &str) {
        let mut pen = x;
        for c in s.chars() {
            let Some((g, a)) = self.glyph(c) else { continue };
            let per_texel = a.scale * px;
            if g.rect[2] > 0.0 && !a.levels.is_empty() {
                // The level whose texels are closest to one pixel, never finer than needed.
                let level = ((1.0 / per_texel).log2().floor().max(0.0) as usize).min(a.levels.len() - 1);
                let (lw, lh, data) = &a.levels[level];
                let shrink = (1usize << level) as f32;
                let (x0, y0) = (pen + (g.off[0] - a.pad) * per_texel, y + (g.off[1] - a.pad) * per_texel);
                let (w, h) = ((g.rect[2] + 2.0 * a.pad) * per_texel, (g.rect[3] + 2.0 * a.pad) * per_texel);
                let (ix0, ix1) = ((x0.floor() as i32).max(0), ((x0 + w).ceil() as i32).min(img.w as i32));
                let (iy0, iy1) = ((y0.floor() as i32).max(0), ((y0 + h).ceil() as i32).min(img.h as i32));
                for iy in iy0..iy1 {
                    for ix in ix0..ix1 {
                        let u = ((ix as f32 + 0.5 - x0) / per_texel + g.rect[0] - a.pad) / shrink - 0.5;
                        let v = ((iy as f32 + 0.5 - y0) / per_texel + g.rect[1] - a.pad) / shrink - 0.5;
                        let (u0, v0) = (u.floor(), v.floor());
                        let (fu, fv) = (u - u0, v - v0);
                        let texel = |dx: i32, dy: i32, k: usize| -> f32 {
                            let tx = (u0 as i32 + dx).clamp(0, *lw as i32 - 1) as usize;
                            let ty = (v0 as i32 + dy).clamp(0, *lh as i32 - 1) as usize;
                            f32::from(data[(ty * lw + tx) * 4 + k])
                        };
                        let mut ch = [0.0f32; 3];
                        for (k, out) in ch.iter_mut().enumerate() {
                            *out = (texel(0, 0, k) * (1.0 - fu) + texel(1, 0, k) * fu) * (1.0 - fv) + (texel(0, 1, k) * (1.0 - fu) + texel(1, 1, k) * fu) * fv;
                        }
                        let d = ch[0].min(ch[1]).max(ch[0].max(ch[1]).min(ch[2])) / 255.0;
                        // The field runs from 0 to 1 over twice the padding, in top-level texels.
                        let dist = (d - 0.5) * 2.0 * a.pad * per_texel;
                        let cov = (dist + grow + 0.5).clamp(0.0, 1.0);
                        if cov > 0.0 {
                            img.blend(ix as usize, iy as usize, color, cov * alpha);
                        }
                    }
                }
            }
            pen += g.advance * per_texel + gap;
        }
    }

    /// Letters with a dark rim.
    fn label(&self, img: &mut Picture, x: f32, y: f32, px: f32, gap: f32, color: [u8; 3], alpha: f32, rim: [u8; 3], s: &str) {
        self.draw(img, x, y, px, gap, rim, alpha * 0.85, 1.6, s);
        self.draw(img, x, y, px, gap, color, alpha, 0.0, s);
    }
}

// ---- the picture ---------------------------------------------------------------

struct Picture {
    w: usize,
    h: usize,
    rgb: Vec<u8>,
}

impl Picture {
    #[inline]
    fn blend(&mut self, x: usize, y: usize, c: [u8; 3], a: f32) {
        let i = (y * self.w + x) * 3;
        for k in 0..3 {
            let old = f32::from(self.rgb[i + k]);
            self.rgb[i + k] = (old + (f32::from(c[k]) - old) * a + 0.5) as u8;
        }
    }
    fn disc(&mut self, cx: f32, cy: f32, r: f32, c: [u8; 3], a: f32) {
        let (x0, x1) = (((cx - r - 1.0).floor() as i32).max(0), ((cx + r + 2.0) as i32).min(self.w as i32));
        let (y0, y1) = (((cy - r - 1.0).floor() as i32).max(0), ((cy + r + 2.0) as i32).min(self.h as i32));
        for y in y0..y1 {
            for x in x0..x1 {
                let d = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
                let cov = (r + 0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(x as usize, y as usize, c, cov * a);
                }
            }
        }
    }
    fn layer(&mut self, cov: &[u8], c: [u8; 3], a: f32) {
        for (i, &v) in cov.iter().enumerate() {
            if v != 0 {
                let k = f32::from(v) / 255.0 * a;
                for j in 0..3 {
                    let old = f32::from(self.rgb[i * 3 + j]);
                    self.rgb[i * 3 + j] = (old + (f32::from(c[j]) - old) * k + 0.5) as u8;
                }
            }
        }
    }
}

/// A coverage plane: lines keep the highest coverage a pixel has seen, so
/// lanes drawn over each other do not add up.
struct Plane {
    w: usize,
    h: usize,
    v: Vec<u8>,
}

impl Plane {
    fn new(w: usize, h: usize) -> Plane {
        Plane { w, h, v: vec![0; w * h] }
    }
    /// Even-odd fill of one polygon (outer ring and holes), sampled at pixel
    /// centers. `rows` is scratch, one list per picture row. False when the
    /// polygon is off the picture.
    fn fill(&mut self, rings: &[Vec<[f32; 2]>], rows: &mut [Vec<f32>]) -> bool {
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for p in rings.iter().flatten() {
            b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
        }
        if !(b[2] >= 0.0 && b[0] <= self.w as f32 && b[3] >= 0.0 && b[1] <= self.h as f32) {
            return false;
        }
        let (y0, y1) = ((b[1].floor() as i32).max(0), ((b[3].ceil() as i32) + 1).min(self.h as i32));
        for ring in rings {
            for i in 0..ring.len() {
                let (mut lo, mut hi) = (ring[i], ring[(i + 1) % ring.len()]);
                if lo[1] > hi[1] {
                    std::mem::swap(&mut lo, &mut hi);
                }
                if !(hi[1] > lo[1]) {
                    continue;
                }
                let (ys, ye) = ((((lo[1] - 0.5).ceil()).max(y0 as f32)) as i32, (((hi[1] - 0.5).ceil()).min(y1 as f32)) as i32);
                let slope = (hi[0] - lo[0]) / (hi[1] - lo[1]);
                for y in ys..ye {
                    rows[y as usize].push(lo[0] + (y as f32 + 0.5 - lo[1]) * slope);
                }
            }
        }
        for y in y0..y1 {
            let row = &mut rows[y as usize];
            row.sort_unstable_by(f32::total_cmp);
            for pair in row.chunks_exact(2) {
                let xa = ((pair[0] - 0.5).ceil().max(0.0) as usize).min(self.w);
                let xb = ((pair[1] - 0.5).ceil().max(0.0) as usize).min(self.w);
                if xa < xb {
                    self.v[y as usize * self.w + xa..y as usize * self.w + xb].fill(255);
                }
            }
            row.clear();
        }
        true
    }
    fn line(&mut self, a: [f32; 2], b: [f32; 2], r: f32) {
        let x0 = ((a[0].min(b[0]) - r - 1.0).floor() as i32).max(0);
        let x1 = ((a[0].max(b[0]) + r + 2.0) as i32).min(self.w as i32);
        let y0 = ((a[1].min(b[1]) - r - 1.0).floor() as i32).max(0);
        let y1 = ((a[1].max(b[1]) + r + 2.0) as i32).min(self.h as i32);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len2 = (dx * dx + dy * dy).max(1e-12);
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5 - a[0], y as f32 + 0.5 - a[1]);
                let t = ((px * dx + py * dy) / len2).clamp(0.0, 1.0);
                let d = (px - dx * t).hypot(py - dy * t);
                let cov = ((r + 0.5 - d).clamp(0.0, 1.0) * 255.0) as u8;
                let at = &mut self.v[y as usize * self.w + x as usize];
                if cov > *at {
                    *at = cov;
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Layout {
    Geo,
    Side,
}

#[derive(Clone, Copy, PartialEq)]
enum Proj {
    Plate,
    Conic,
}

/// Where a game's points go before the fit to the canvas: map units, y down.
struct Placement<'a> {
    layout: Layout,
    proj: Proj,
    fit: &'a Fit,
    shift: [f64; 2],
    conic: Lcc,
}

impl Placement<'_> {
    fn globe(&self, lat: f64, lon: f64) -> [f64; 2] {
        match self.proj {
            // Equirectangular, true to scale along 45 N; one unit is one degree of latitude.
            Proj::Plate => [lon * 45f64.to_radians().cos(), -lat],
            Proj::Conic => {
                let p = self.conic.forward(lat, lon);
                [p[0].to_degrees(), -p[1].to_degrees()]
            }
        }
    }
    fn place(&self, country: u8, x: f64, z: f64) -> [f64; 2] {
        match self.layout {
            Layout::Geo => {
                let ll = self.fit.lat_lon(country, x, z);
                self.globe(ll[0], ll[1])
            }
            Layout::Side => [x + self.shift[0], z + self.shift[1]],
        }
    }
}

fn take(args: &mut Vec<String>, flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn flag(args: &mut Vec<String>, name: &str) -> bool {
    args.iter().position(|a| a == name).map(|i| args.remove(i)).is_some()
}

fn write_png(path: &Path, img: &Picture) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::io::BufWriter::new(std::fs::File::create(path).with_context(|| path.display().to_string())?);
    let mut enc = png::Encoder::new(file, img.w as u32, img.h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header()?;
    w.write_image_data(&img.rgb)?;
    Ok(())
}
// ---- coastlines ------------------------------------------------------------------

/// One polygon of a GeoJSON file: rings of (longitude, latitude), the outer
/// ring first, and the box of the outer ring (west, south, east, north).
struct Shape {
    rings: Vec<Vec<[f64; 2]>>,
    bbox: [f64; 4],
}

/// Polygons and multipolygons of a GeoJSON feature collection (RFC 7946).
fn read_shapes(path: &Path) -> Result<Vec<Shape>> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).with_context(|| path.display().to_string())?).with_context(|| path.display().to_string())?;
    let mut out = Vec::new();
    let mut poly = |p: &serde_json::Value| {
        let rings: Vec<Vec<[f64; 2]>> = p.as_array().into_iter().flatten().map(|r| r.as_array().into_iter().flatten().filter_map(|c| Some([c.get(0)?.as_f64()?, c.get(1)?.as_f64()?])).collect()).collect();
        let Some(outer) = rings.first().filter(|r| r.len() >= 3) else { return };
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for p in outer {
            b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
        }
        out.push(Shape { rings, bbox: b });
    };
    for f in v["features"].as_array().into_iter().flatten() {
        let g = &f["geometry"];
        match g["type"].as_str() {
            Some("Polygon") => poly(&g["coordinates"]),
            Some("MultiPolygon") => g["coordinates"].as_array().into_iter().flatten().for_each(&mut poly),
            _ => {}
        }
    }
    Ok(out)
}

/// Fills each shape `pick` keeps into `mask` and strokes its rings into `stroke`.
/// `pick` chooses the projection of a whole shape, `proj` places one (lon, lat).
fn raster<K>(shapes: &[Shape], mask: &mut Plane, stroke: &mut Plane, r: f32, pick: impl Fn(&Shape) -> Option<K>, proj: impl Fn(&K, f64, f64) -> [f32; 2]) {
    let mut rows = vec![Vec::new(); mask.h];
    let mut rings: Vec<Vec<[f32; 2]>> = Vec::new();
    for s in shapes {
        let Some(k) = pick(s) else { continue };
        rings.clear();
        for ring in &s.rings {
            rings.push(ring.iter().map(|p| proj(&k, p[0], p[1].max(-60.0))).collect());
        }
        if !mask.fill(&rings, &mut rows) {
            continue;
        }
        for ring in &rings {
            for i in 0..ring.len() {
                stroke.line(ring[i], ring[(i + 1) % ring.len()], r);
            }
        }
    }
}


// Colors: dark like the stock map screen; the road color is read from the game.
const WATER: [u8; 3] = [22, 30, 40];
const GRID: [u8; 3] = [44, 58, 74];
const LAND: [u8; 3] = [50, 56, 60];
const BORDER: [u8; 3] = [132, 142, 150];
const FERRY: [u8; 3] = [110, 160, 205];
const INK: [u8; 3] = [8, 10, 12];
const TEXT: [u8; 3] = [236, 236, 232];
const COUNTRY: [u8; 3] = [150, 160, 168];
const SEA: [u8; 3] = [120, 205, 235];
/// Real land that has no game roads near it.
const DRY: [u8; 3] = [33, 40, 47];
const COAST: [u8; 3] = [84, 102, 118];
/// Where the Natural Earth files are looked for: `ne_10m_land.geojson` and
/// `ne_10m_lakes.geojson` from <https://github.com/nvkelso/natural-earth-vector>
/// (public domain). They are not game data and are kept outside the repo.
const COAST_DIR: &str = "A:/dev/cache/natural-earth";

/// Sea links between the two games: an ATS port city and an ETS2 port city
/// (city tokens). These are ours: neither game has them. They are drawn as
/// great circles and the trip planner may cross on any of them.
const SEA_LINKS: &[(&str, &str)] = &[("new_orleans", "brest"), ("galveston", "southampton"), ("port_fourcho", "reykjavik"), ("houston", "lehavre")];

pub fn worldmap(mut args: Vec<String>) -> Result<()> {
    let t_all = Instant::now();
    let out = PathBuf::from(take(&mut args, "--out").context("worldmap --out FILE.png [--layout geo|side] [--proj plate|conic] [--width N] [--height N]")?);
    let layout = match take(&mut args, "--layout").as_deref() {
        None | Some("geo") => Layout::Geo,
        Some("side") => Layout::Side,
        Some(o) => bail!("--layout {o}: geo or side"),
    };
    let proj = match take(&mut args, "--proj").as_deref() {
        None | Some("plate") => Proj::Plate,
        Some("conic") => Proj::Conic,
        Some(o) => bail!("--proj {o}: plate or conic"),
    };
    let width: usize = take(&mut args, "--width").map_or(Ok(7680), |v| v.parse()).context("--width")?;
    let height: Option<usize> = take(&mut args, "--height").map(|v| v.parse()).transpose().context("--height")?;
    let ats_dir = PathBuf::from(take(&mut args, "--ats").unwrap_or_else(|| ATS_DIR.into()));
    let ets_dir = PathBuf::from(take(&mut args, "--ets2").unwrap_or_else(|| ETS2_DIR.into()));
    let caption_at = take(&mut args, "--caption-at").map(|v| crate::floats(&v, 2, "--caption-at")).transpose()?;
    let no_caption = flag(&mut args, "--no-caption");
    let route_arg = take(&mut args, "--route").unwrap_or_else(|| "los_angeles,berlin".into());
    let no_route = flag(&mut args, "--no-route");
    let coast_dir = PathBuf::from(take(&mut args, "--coast").unwrap_or_else(|| COAST_DIR.into()));
    let no_coast = flag(&mut args, "--no-coast");
    let poster = flag(&mut args, "--poster");
    // A design is a whole look: both maps close together at one scale, heavy marks, a band of large type.
    let design = take(&mut args, "--design");
    let th = Theme::of(design.as_deref())?;
    let (layout, poster) = if design.is_some() { (Layout::Side, true) } else { (layout, poster) };
    let height = height.or(design.is_some().then_some(width * 9 / 16));
    let band = if design.is_some() { 0.24 } else { 0.0 };
    let list = flag(&mut args, "--fit-report");
    ensure!(args.is_empty(), "worldmap: unknown arguments {args:?}");

    let t = Instant::now();
    let (ats, ets) = std::thread::scope(|s| {
        let a = s.spawn(|| load_game("ATS", "American Truck Simulator", &ats_dir, "usa", ATS_REFS, -96.0, &[], list));
        let e = s.spawn(|| load_game("ETS2", "Euro Truck Simulator 2", &ets_dir, "europe", ETS2_REFS, 15.0, &[("United Kingdom", &["uk"]), ("Iceland", &["iceland"])], list));
        (a.join().expect("ATS loader"), e.join().expect("ETS2 loader"))
    });
    let ((ats, ats_vfs), (ets, _ets_vfs)) = (ats?, ets?);
    let t_load = t.elapsed();
    let games = [&ats, &ets];
    let mut report = String::new();
    for g in games {
        report.push_str(&g.report);
    }

    // Placement of each game in map units.
    let t = Instant::now();
    let conic = Lcc::new(35.0, 60.0, 45.0, -40.0);
    let bounds = |g: &Game, p: &Placement| -> [f64; 4] {
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for (i, e) in g.graph.edges.iter().enumerate() {
            if g.class[i] == 0 || g.class[i] == 4 {
                continue;
            }
            let w = g.graph.point(i as u32, 0);
            let q = p.place(e.country, w[0], w[2]);
            b = [b[0].min(q[0]), b[1].min(q[1]), b[2].max(q[0]), b[3].max(q[1])];
        }
        b
    };
    let mut places: Vec<Placement> = games.iter().map(|g| Placement { layout, proj, fit: &g.fit, shift: [0.0; 2], conic }).collect();
    let mut boxes: Vec<[f64; 4]> = games.iter().zip(&places).map(|(g, p)| bounds(g, p)).collect();
    if layout == Layout::Side {
        // Same scale, centers on one line, an ocean gap of a fifth of the wider map.
        let gap = (boxes[0][2] - boxes[0][0]).max(boxes[1][2] - boxes[1][0]) * if design.is_some() { 0.06 } else { 0.2 };
        places[1].shift = [boxes[0][2] + gap - boxes[1][0], (boxes[0][1] + boxes[0][3]) / 2.0 - (boxes[1][1] + boxes[1][3]) / 2.0];
        boxes[1] = [boxes[1][0] + places[1].shift[0], boxes[1][1] + places[1].shift[1], boxes[1][2] + places[1].shift[0], boxes[1][3] + places[1].shift[1]];
    }
    let all = [boxes[0][0].min(boxes[1][0]), boxes[0][1].min(boxes[1][1]), boxes[0][2].max(boxes[1][2]), boxes[0][3].max(boxes[1][3])];
    let margin = width as f64 * if design.is_some() { 0.02 } else { 0.035 };
    let (bw, bh) = (all[2] - all[0], all[3] - all[1]);
    let (w, h, scale) = match height {
        Some(h) => (width, h, ((width as f64 - 2.0 * margin) / bw).min((h as f64 * (1.0 - band) - 2.0 * margin) / bh)),
        None => {
            let s = (width as f64 - 2.0 * margin) / bw;
            (width, (bh * s + 2.0 * margin).ceil() as usize, s)
        }
    };
    let origin = [(w as f64 - bw * scale) / 2.0 - all[0] * scale, (h as f64 * (1.0 - band) - bh * scale) / 2.0 - all[1] * scale];
    let to_px = |q: [f64; 2]| -> [f32; 2] { [(q[0] * scale + origin[0]) as f32, (q[1] * scale + origin[1]) as f32] };
    // Line widths and letters are sized for 7680 across and shrink slowly below that.
    let s = (w as f32 / 7680.0).max(0.6);

    // Roads into coverage planes; road pixels seed the country field.
    let mut planes: Vec<Plane> = (0..8).map(|_| Plane::new(w, h)).collect(); // local, main, highway, highway rim, ferry, sea links, trip, trip rim
    let mut label = vec![0u8; w * h];
    // The poster look: fewer, heavier marks that still read when the picture is shown small.
    let half = if poster { [0.3 * s, 0.7 * s, 1.8 * s] } else { [0.5 * s, 0.75 * s, 1.25 * s] };
    let (sea_w, trip_w, port_k) = if poster { (1.5 * s, 3.4 * s, 1.6) } else { (0.7 * s, 1.7 * s, 1.0) };
    let mut sums = vec![[0.0f64; 3]; 256];
    let mut spans = vec![[f32::MAX, f32::MAX, f32::MIN, f32::MIN]; 256];
    for (gi, g) in games.iter().enumerate() {
        let p = &places[gi];
        for (i, e) in g.graph.edges.iter().enumerate() {
            let class = g.class[i];
            if class == 0 {
                continue;
            }
            let pts = g.graph.local_points(i as u32);
            let o = g.graph.origin(e.sector);
            if class == 4 {
                if pts.len() < 2 {
                    continue;
                }
                // Each end of a crossing is placed by its own port's country.
                let far = g.graph.successors(i as u32).first().map_or(e.country, |s| g.graph.edges[link::edge(*s) as usize].country);
                let (pa, pb) = (pts[0], pts[pts.len() - 1]);
                let a = to_px(p.place(e.country, o[0] + f64::from(pa[0]), o[1] + f64::from(pa[2])));
                let b = to_px(p.place(far, o[0] + f64::from(pb[0]), o[1] + f64::from(pb[2])));
                let len = (b[0] - a[0]).hypot(b[1] - a[1]);
                let (on, off) = (5.0 * s, 4.0 * s);
                let mut at = 0.0;
                while at < len {
                    let end = (at + on).min(len);
                    let mix = |t: f32| [a[0] + (b[0] - a[0]) * t / len, a[1] + (b[1] - a[1]) * t / len];
                    planes[4].line(mix(at), mix(end), 0.45 * s);
                    at = end + off;
                }
                continue;
            }
            let lab = if e.country == 0 || e.country > 127 { 0 } else { e.country | (gi as u8) << 7 };
            let mut last: Option<[f32; 2]> = None;
            for (k, pt) in pts.iter().enumerate() {
                let q = to_px(p.place(e.country, o[0] + f64::from(pt[0]), o[1] + f64::from(pt[2])));
                if let Some(a) = last {
                    if (q[0] - a[0]).abs() + (q[1] - a[1]).abs() < 0.35 && k + 1 < pts.len() {
                        continue;
                    }
                    planes[usize::from(class) - 1].line(a, q, half[usize::from(class) - 1]);
                    if class == 3 {
                        planes[3].line(a, q, half[2] + 1.1 * s);
                    }
                }
                last = Some(q);
                if lab != 0 && q[0] >= 0.0 && q[1] >= 0.0 && (q[0] as usize) < w && (q[1] as usize) < h {
                    label[q[1] as usize * w + q[0] as usize] = lab;
                    let sum = &mut sums[usize::from(lab)];
                    *sum = [sum[0] + f64::from(q[0]), sum[1] + f64::from(q[1]), sum[2] + 1.0];
                    let sp = &mut spans[usize::from(lab)];
                    *sp = [sp[0].min(q[0]), sp[1].min(q[1]), sp[2].max(q[0]), sp[3].max(q[1])];
                }
            }
        }
    }
    // Sea links that join the two games, and one trip routed across them.
    let city = |g: &'_ Game, token: &str| -> Option<usize> { g.cities.iter().position(|c| c.token == token) };
    let on_globe = |g: &Game, c: &City| g.fit.lat_lon(c.country, c.x, c.z);
    let mut sea_report = String::new();
    // Per link: the two cities, the sea distance on the globe in metres, the line in pixels.
    let mut sea: Vec<(usize, usize, f64, Vec<[f32; 2]>)> = Vec::new();
    for (a, b) in SEA_LINKS {
        let (Some(ia), Some(ib)) = (city(&ats, a), city(&ets, b)) else {
            sea_report.push_str(&format!("  sea link {a} - {b}: a port city is not on this install's map, link left out\n"));
            continue;
        };
        let (ca, cb) = (&ats.cities[ia], &ets.cities[ib]);
        let (ua, ub) = (unit(on_globe(&ats, ca)), unit(on_globe(&ets, cb)));
        let angle = (ua[0] * ub[0] + ua[1] * ub[1] + ua[2] * ub[2]).clamp(-1.0, 1.0).acos();
        let (pa, pb) = (to_px(places[0].place(ca.country, ca.x, ca.z)), to_px(places[1].place(cb.country, cb.x, cb.z)));
        let steps = 120;
        let line: Vec<[f32; 2]> = (0..=steps)
            .map(|k| {
                let t = f64::from(k) / f64::from(steps);
                match layout {
                    // The great circle between the two ports.
                    Layout::Geo => {
                        let (wa, wb) = (((1.0 - t) * angle).sin() / angle.sin(), (t * angle).sin() / angle.sin());
                        let v = [ua[0] * wa + ub[0] * wb, ua[1] * wa + ub[1] * wb, ua[2] * wa + ub[2] * wb];
                        to_px(places[0].globe(v[2].asin().to_degrees(), v[1].atan2(v[0]).to_degrees()))
                    }
                    Layout::Side => [pa[0] + (pb[0] - pa[0]) * t as f32, pa[1] + (pb[1] - pa[1]) * t as f32],
                }
            })
            .collect();
        for (k, pair) in line.windows(2).enumerate() {
            if k % 3 != 2 {
                planes[5].line(pair[0], pair[1], sea_w);
            }
        }
        sea_report.push_str(&format!("  sea link {} - {}: {:.0} nautical miles on the globe\n", ca.name, cb.name, angle * EARTH / 1852.0));
        sea.push((ia, ib, angle * EARTH, line));
    }
    let mut trip_text: Option<String> = None;
    if !no_route && !sea.is_empty() {
        let (from, to) = route_arg.split_once(',').context("--route FROM,TO: an ATS city token and an ETS2 city token")?;
        let (fi, ti) = (city(&ats, from).with_context(|| format!("--route: no ATS city {from}"))?, city(&ets, to).with_context(|| format!("--route: no ETS2 city {to}"))?);
        let drive = |g: &Game, a: &City, b: &City, path: &mut Vec<u32>| -> Option<f64> {
            let at = |c: &City| g.graph.nearest_with([c.x, 0.0, c.z], 0.0, eflag::MAIN);
            let (ha, hb) = (at(a)?, at(b)?);
            let mut scratch = RouteScratch::default();
            // A city's place can sit on a road's middle line: try the lanes beside too.
            let with = |h: Hit| std::iter::once(h).chain(g.graph.beside(h, 0.0).into_iter().flatten()).collect::<Vec<Hit>>();
            for f in with(ha) {
                for t in with(hb) {
                    if let Some(info) = g.graph.route(f, t, &mut scratch, path) {
                        return Some(info.length);
                    }
                }
            }
            None
        };
        let t_route = Instant::now();
        let mut best: Option<(f64, f64, usize, Vec<u32>, Vec<u32>)> = None;
        for (li, (ia, ib, sea_m, _)) in sea.iter().enumerate() {
            let (mut pa, mut pb) = (Vec::new(), Vec::new());
            let (Some(da), Some(db)) = (drive(&ats, &ats.cities[fi], &ats.cities[*ia], &mut pa), drive(&ets, &ets.cities[*ib], &ets.cities[ti], &mut pb)) else {
                sea_report.push_str(&format!("  trip over {} - {}: no road route to or from a port\n", ats.cities[*ia].name, ets.cities[*ib].name));
                continue;
            };
            sea_report.push_str(&format!("  trip over {} - {}: {:.1} km of ATS road, {:.0} nmi of sea, {:.1} km of ETS2 road\n", ats.cities[*ia].name, ets.cities[*ib].name, da / 1000.0, sea_m / 1852.0, db / 1000.0));
            // Compare as real distance: game road at each game's scale plus the sea.
            let total = da * ats.fit.den + db * ets.fit.den + sea_m;
            if best.as_ref().is_none_or(|b| total < b.0 + b.1) {
                best = Some((da * ats.fit.den + db * ets.fit.den, *sea_m, li, pa, pb));
                best.as_mut().expect("just set").0 = total - sea_m;
                trip_text = Some(format!(
                    "ferry trip shown: {} to {}    {:.0} mi of road in ATS, {} to {} by sea ({:.0} nautical miles), {:.0} mi of road in ETS2",
                    ats.cities[fi].name,
                    ets.cities[ti].name,
                    da / MILE,
                    ats.cities[*ia].name,
                    ets.cities[*ib].name,
                    sea_m / 1852.0,
                    db / MILE
                ));
            }
        }
        if let Some((_, _, li, pa, pb)) = &best {
            for (gi, path) in [pa, pb].into_iter().enumerate() {
                let g = games[gi];
                for &ei in path {
                    let e = &g.graph.edges[ei as usize];
                    let o = g.graph.origin(e.sector);
                    let pts = g.graph.local_points(ei);
                    let far = if e.kind >= kind::FERRY { g.graph.successors(ei).first().map_or(e.country, |v| g.graph.edges[link::edge(*v) as usize].country) } else { e.country };
                    let mut last: Option<[f32; 2]> = None;
                    for (k, pt) in pts.iter().enumerate() {
                        let country = if k + 1 == pts.len() { far } else { e.country };
                        let q = to_px(places[gi].place(country, o[0] + f64::from(pt[0]), o[1] + f64::from(pt[2])));
                        if let Some(a) = last {
                            if (q[0] - a[0]).abs() + (q[1] - a[1]).abs() < 0.35 && k + 1 < pts.len() {
                                continue;
                            }
                            planes[6].line(a, q, trip_w);
                            planes[7].line(a, q, trip_w + 1.4 * s);
                        }
                        last = Some(q);
                    }
                }
            }
            for pair in sea[*li].3.windows(2) {
                planes[6].line(pair[0], pair[1], trip_w);
                planes[7].line(pair[0], pair[1], trip_w + 1.4 * s);
            }
            sea_report.push_str(&format!("  {}\n  trip search: {:.0} ms for {} road routes\n", trip_text.as_deref().unwrap_or(""), t_route.elapsed().as_secs_f64() * 1e3, sea.len() * 2));
        }
    }
    let t_roads = t.elapsed();

    // Coast: land and lake polygons from Natural Earth, when the files are there.
    let t = Instant::now();
    let mut coast_note = String::new();
    let coast: Option<(Plane, Plane)> = if no_coast || !th.landfill {
        None
    } else {
        match read_shapes(&coast_dir.join("ne_10m_land.geojson")) {
            Err(e) => {
                coast_note = format!("  coast: not drawn ({e:#}); land is a reach from the nearest road\n");
                None
            }
            Ok(land) => {
                // Lakes under a fifth of a degree across are specks at this size.
                let lakes: Vec<Shape> = read_shapes(&coast_dir.join("ne_10m_lakes.geojson")).unwrap_or_default().into_iter().filter(|s| (s.bbox[2] - s.bbox[0]).max(s.bbox[3] - s.bbox[1]) >= if poster { 0.6 } else { 0.2 }).collect();
                let (mut mask, mut line) = (Plane::new(w, h), Plane::new(w, h));
                let r = 0.3 * s;
                let dry = |mask: &mut Plane, lake: &Plane| {
                    for (m, l) in mask.v.iter_mut().zip(&lake.v) {
                        if *l != 0 {
                            *m = 0;
                        }
                    }
                };
                if layout == Layout::Geo {
                    let p = &places[0];
                    let mut lake = Plane::new(w, h);
                    let pick = |s: &Shape| (s.bbox[3] > -60.0).then_some(());
                    raster(&land, &mut mask, &mut line, r, pick, |_, lon, lat| to_px(p.globe(lat, lon)));
                    raster(&lakes, &mut lake, &mut line, r, pick, |_, lon, lat| to_px(p.globe(lat, lon)));
                    dry(&mut mask, &lake);
                } else {
                    // Each game's own projection carries the coast into its map; the
                    // United Kingdom and Iceland go through their own zones.
                    let windows = [[-168.0, 10.0, -50.0, 75.0], [-30.0, 25.0, 70.0, 75.0]];
                    let zone_boxes = [("United Kingdom", [-11.0, 49.8, 2.5, 61.0]), ("Iceland", [-25.5, 62.5, -12.5, 67.5])];
                    let gap = (boxes[1][0] - boxes[0][2]) * scale;
                    for gi in 0..2 {
                        let fit = &games[gi].fit;
                        let shift = places[gi].shift;
                        let win = windows[gi];
                        let pick = |s: &Shape| -> Option<Sim> {
                            let b = s.bbox;
                            if b[2] < win[0] || b[0] > win[2] || b[3] < win[1] || b[1] > win[3] {
                                return None;
                            }
                            let zone = zone_boxes.iter().find(|(_, z)| b[0] >= z[0] && b[1] >= z[1] && b[2] <= z[2] && b[3] <= z[3]).and_then(|(name, _)| fit.zones.iter().find(|z| z.name == *name));
                            Some(zone.map_or(fit.main, |z| z.sim))
                        };
                        let proj = |sim: &Sim, lon: f64, lat: f64| {
                            let p = fit.lcc.forward(lat, lon);
                            let g = sim.apply([p[0] * EARTH, p[1] * EARTH]);
                            to_px([g[0] + shift[0], -g[1] + shift[1]])
                        };
                        let (mut m, mut l, mut lake) = (Plane::new(w, h), Plane::new(w, h), Plane::new(w, h));
                        raster(&land, &mut m, &mut l, r, pick, proj);
                        raster(&lakes, &mut lake, &mut l, r, pick, proj);
                        dry(&mut m, &lake);
                        // Fade out across the half of the gap that faces the other game.
                        let (full, none) = if gi == 0 { (boxes[0][2] * scale + origin[0], boxes[0][2] * scale + origin[0] + gap * 0.5) } else { (boxes[1][0] * scale + origin[0], boxes[1][0] * scale + origin[0] - gap * 0.5) };
                        for y in 0..h {
                            for x in 0..w {
                                let i = y * w + x;
                                if m.v[i] == 0 && l.v[i] == 0 {
                                    continue;
                                }
                                let f = (((x as f64 + 0.5) - none) / (full - none)).clamp(0.0, 1.0);
                                mask.v[i] = mask.v[i].max((f64::from(m.v[i]) * f) as u8);
                                line.v[i] = line.v[i].max((f64::from(l.v[i]) * f) as u8);
                            }
                        }
                    }
                }
                coast_note = format!("  coast: {} land and {} lake polygons from Natural Earth 1:10m (public domain), read from {}\n", land.len(), lakes.len(), coast_dir.display());
                Some((mask, line))
            }
        }
    };
    let t_coast = t.elapsed();

    // Nearest road's country for every pixel (3-4 chamfer distance, two sweeps).
    let t = Instant::now();
    let mut dist = vec![u16::MAX; w * h];
    for (d, l) in dist.iter_mut().zip(&label) {
        if *l != 0 {
            *d = 0;
        }
    }
    let relax = |dist: &mut [u16], label: &mut [u8], i: usize, j: usize, cost: u16| {
        let v = dist[j].saturating_add(cost);
        if v < dist[i] {
            dist[i] = v;
            label[i] = label[j];
        }
    };
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if x > 0 {
                relax(&mut dist, &mut label, i, i - 1, 3);
            }
            if y > 0 {
                relax(&mut dist, &mut label, i, i - w, 3);
                if x > 0 {
                    relax(&mut dist, &mut label, i, i - w - 1, 4);
                }
                if x + 1 < w {
                    relax(&mut dist, &mut label, i, i - w + 1, 4);
                }
            }
        }
    }
    for y in (0..h).rev() {
        for x in (0..w).rev() {
            let i = y * w + x;
            if x + 1 < w {
                relax(&mut dist, &mut label, i, i + 1, 3);
            }
            if y + 1 < h {
                relax(&mut dist, &mut label, i, i + w, 3);
                if x + 1 < w {
                    relax(&mut dist, &mut label, i, i + w + 1, 4);
                }
                if x > 0 {
                    relax(&mut dist, &mut label, i, i + w - 1, 4);
                }
            }
        }
    }

    // Background: water, the grid of the globe, land, borders.
    let mut img = Picture { w, h, rgb: vec![0; w * h * 3] };
    for px in img.rgb.chunks_exact_mut(3) {
        px.copy_from_slice(&th.water);
    }
    if layout == Layout::Geo {
        let mut grid = Plane::new(w, h);
        let p = &places[0];
        for lon in (-180..=180).step_by(10) {
            for lat in 0..85 {
                grid.line(to_px(p.globe(f64::from(lat), f64::from(lon))), to_px(p.globe(f64::from(lat + 1), f64::from(lon))), 0.3 * s);
            }
        }
        for lat in (0..=80).step_by(10) {
            for lon in -180..180 {
                grid.line(to_px(p.globe(f64::from(lat), f64::from(lon))), to_px(p.globe(f64::from(lat), f64::from(lon + 1))), 0.3 * s);
            }
        }
        img.layer(&grid.v, th.grid, if poster { 0.45 } else { 0.8 });
    }
    // Land reaches this far from a road, in pixels: about 65 real miles in the geo layout at full width.
    let reach = if layout == Layout::Geo { 48.0 * s } else { 60.0 * s };
    let land_at = |d: u16| -> f32 {
        let d = f32::from(d) / 3.0;
        let t = ((d - reach * 0.7) / (reach * 0.3)).clamp(0.0, 1.0);
        1.0 - t * t * (3.0 - 2.0 * t)
    };
    for y in 0..if th.landfill { h } else { 0 } {
        for x in 0..w {
            let i = y * w + x;
            let mut a = land_at(dist[i]);
            if let Some((mask, _)) = &coast {
                // Real land with no game roads near it is a dimmer shade. Game land
                // stops at the coast, but a road that sits off the coast (a bridge,
                // or a spot where the fit is off) keeps a thin sleeve of land.
                let m = f32::from(mask.v[i]) / 255.0;
                if m > 0.0 {
                    // Side by side, land with no game roads fades out away from the maps, so the two sheets do not meet in a seam.
                    let d = f32::from(dist[i]) / 3.0;
                    let far = if layout == Layout::Side { 1.0 - ((d - 2.5 * reach) / (3.5 * reach)).clamp(0.0, 1.0) } else { 1.0 };
                    img.blend(x, y, th.dry, m * far);
                }
                a *= m.max((2.0 - f32::from(dist[i]) / 3.0 / (5.0 * s)).clamp(0.0, 1.0));
            }
            if a <= 0.0 {
                continue;
            }
            // A slight change of shade from one country or state to the next.
            let tone = (i32::from(label[i] & 127) * 5 % 4 - 1) * 3;
            let lift = if poster { 9 } else { 0 } + tone;
            let c = [(i32::from(th.land[0]) + lift).clamp(0, 255) as u8, (i32::from(th.land[1]) + lift).clamp(0, 255) as u8, (i32::from(th.land[2]) + lift).clamp(0, 255) as u8];
            img.blend(x, y, c, a);
            let edge = (x + 1 < w && label[i + 1] != label[i] && land_at(dist[i + 1]) > 0.0) || (y + 1 < h && label[i + w] != label[i] && land_at(dist[i + w]) > 0.0);
            if edge {
                img.blend(x, y, th.border, if poster { 0.4 } else { 0.75 } * a);
            }
        }
    }
    if let Some((_, line)) = &coast {
        let faded: Vec<u8> = line.v.iter().zip(&dist).map(|(v, d)| if layout == Layout::Side { (f32::from(*v) * (1.0 - ((f32::from(*d) / 3.0 - 2.5 * reach) / (3.5 * reach)).clamp(0.0, 1.0))) as u8 } else { *v }).collect();
        img.layer(&faded, th.coast, 0.7);
    }
    let t_land = t.elapsed();

    // Letters.
    let t = Instant::now();
    let mut font = CpuFont::load(&ats_vfs, "/font/normal.font")?;
    let mut caption = vec![
        "OPEN TRUCK SIM".to_string(),
        "American Truck Simulator and Euro Truck Simulator 2 on one map".to_string(),
        format!("drawn by the engine from the game files: {} road segments, {} cities", group(ats.road_items + ets.road_items), ats.cities.len() + ets.cities.len()),
        if layout == Layout::Geo {
            format!("placed by latitude and longitude    ATS scale 1:{:.1}    ETS2 scale 1:{:.1}", ats.fit.den, ets.fit.den)
        } else {
            "both maps at the same in-game scale".to_string()
        },
    ];
    if design.is_some() {
        caption = vec![
            "OPEN TRUCK SIM".to_string(),
            "ETS2 and ATS together in one world, on a new engine".to_string(),
            "Better performance. More features.".to_string(),
            "IN PROGRESS NOW".to_string(),
        ];
    } else if let Some(t) = &trip_text {
        caption.push(t.clone());
    }
    for g in games {
        for c in &g.cities {
            font.prepare(&ats_vfs, &c.name)?;
        }
        for c in g.countries.values() {
            font.prepare(&ats_vfs, &c.name.to_uppercase())?;
        }
    }
    for line in &caption {
        font.prepare(&ats_vfs, line)?;
    }

    // Country and state names under the roads, at the middle of their roads.
    let mut skipped_countries = Vec::new();
    for (gi, g) in games.iter().enumerate() {
        for (id, c) in &g.countries {
            let lab = usize::from(*id | (gi as u8) << 7);
            if poster || *id > 127 || sums[lab][2] < 1.0 {
                continue;
            }
            let name = c.name.to_uppercase();
            let px = if poster { 2.3 } else { 1.5 } * s;
            let gap = 3.0 * s;
            let tw = font.width(px, gap, &name);
            let sp = spans[lab];
            if tw > (sp[2] - sp[0]).max(sp[3] - sp[1]) * 1.1 {
                skipped_countries.push(c.name.clone());
                continue;
            }
            let (cx, cy) = ((sums[lab][0] / sums[lab][2]) as f32, (sums[lab][1] / sums[lab][2]) as f32);
            font.draw(&mut img, cx - tw / 2.0, cy - 10.7 * px, px, gap, th.country, 0.55, 0.0, &name);
        }
    }

    // Roads: the road color of the game's own map, dimmer for the lower classes.
    let style = crate::ui::map::MapStyle::load(&ats_vfs);
    let road = th.road.unwrap_or([style.road[0], style.road[1], style.road[2]]);
    // The trip uses the color of the game's own navigation line.
    let navigation = wts_formats::defs::units(&ats_vfs, "/def/map_data.sii").iter().find_map(|u| u.get("navigation_color").and_then(crate::ui::hex_color)).map_or([207, 12, 12], |c| [c[0], c[1], c[2]]);
    let navigation = th.trip.unwrap_or(navigation);
    // Lower road classes fade toward black on the dark looks and toward the land on the light one.
    let dim = |k: f32| -> [u8; 3] { std::array::from_fn(|i| if th.road.is_some() { (f32::from(th.land[i]) + (f32::from(road[i]) - f32::from(th.land[i])) * k) as u8 } else { (f32::from(road[i]) * k) as u8 }) };
    img.layer(&planes[4].v, th.ferry, 0.5);
    if poster && th.glow {
        // A soft light around the highways and the trip.
        img.layer(&blur(&planes[2].v, w, h, (5.0 * s) as usize, 2.6), road, 0.5);
    }
    img.layer(&planes[0].v, dim(0.62), if poster { 0.55 } else { 0.85 });
    img.layer(&planes[1].v, dim(0.82), 1.0);
    img.layer(&planes[3].v, th.ink, 0.7);
    img.layer(&planes[2].v, road, 1.0);
    img.layer(&planes[5].v, th.sea, 0.95);
    if poster && th.glow {
        img.layer(&blur(&planes[6].v, w, h, (9.0 * s) as usize, 2.2), navigation, 0.7);
    }
    img.layer(&planes[7].v, th.ink, 0.85);
    img.layer(&planes[6].v, navigation, 1.0);
    let t_paint = t.elapsed();

    // Cities: dots first, then names, the largest cities first, each at the
    // first free place around its dot.
    let t = Instant::now();
    struct Dot {
        at: [f32; 2],
        r: f32,
        px: f32,
        name: String,
        population: f64,
    }
    let mut dots: Vec<Dot> = Vec::new();
    for (gi, g) in games.iter().enumerate() {
        for c in &g.cities {
            let at = to_px(places[gi].place(c.country, c.x, c.z));
            let u = h as f32 / 2160.0 / s;
            let (r, px) = if c.population >= 500_000.0 { (4.2, 1.05) } else if c.population >= 100_000.0 { (3.3, 0.88) } else { (2.6, 0.74) };
            if poster {
                // Names for the ends of the trip, the ports, and the largest cities of each game; a small dot for the rest.
                let ends = route_arg.split(',').any(|t| t == c.token) || SEA_LINKS.iter().any(|(a, b)| *a == c.token || *b == c.token);
                let rank = g.cities.iter().filter(|o| o.population > c.population).count();
                let named = ends || rank < if design.is_some() { 9 } else { 24 };
                let (r, px) = if !named { (1.5, 0.0) } else if design.is_some() { (6.0 * u, 3.1 * u) } else { (4.6, 2.2) };
                dots.push(Dot { at, r: r * s, px: px * s, name: c.name.clone(), population: if ends { f64::MAX } else { c.population } });
                continue;
            }
            dots.push(Dot { at, r: r * s, px: px * s, name: c.name.clone(), population: c.population });
        }
    }
    dots.sort_by(|a, b| b.population.total_cmp(&a.population).then(a.name.cmp(&b.name)));
    let mut taken: Vec<[f32; 4]> = dots.iter().map(|d| if d.px == 0.0 { [f32::MAX, f32::MAX, f32::MIN, f32::MIN] } else { [d.at[0] - d.r - 1.0, d.at[1] - d.r - 1.0, d.at[0] + d.r + 1.0, d.at[1] + d.r + 1.0] }).collect();
    for d in &dots {
        img.disc(d.at[0], d.at[1], d.r + 1.3 * s, th.ink, if d.px == 0.0 { 0.5 } else { 0.9 });
        img.disc(d.at[0], d.at[1], d.r, th.text, if d.px == 0.0 { 0.8 } else { 1.0 });
    }
    // Ports of the sea links.
    for (_, _, _, line) in &sea {
        for p in [line[0], line[line.len() - 1]] {
            img.disc(p[0], p[1], 7.0 * s * port_k, th.ink, 0.9);
            img.disc(p[0], p[1], 5.6 * s * port_k, th.sea, 1.0);
            img.disc(p[0], p[1], 2.6 * s * port_k, th.ink, 1.0);
        }
    }
    let names = design.is_some().then(crate::logo::Face::semi);
    let mut unnamed: Vec<String> = Vec::new();
    for (di, d) in dots.iter().enumerate() {
        if d.px == 0.0 {
            continue;
        }
        // Designs set names in the project's typeface when it has the letters; the game's font covers the rest.
        let face = design.as_ref().and(names.as_ref()).filter(|f| f.has(&d.name));
        let tw = face.map_or_else(|| font.width(d.px, 0.0, &d.name), |f| f.width(d.px * 21.0, 0.0, &d.name));
        let tall = 15.0 * d.px;
        let off = d.r + 3.0 * s;
        // Right, left, above, below, then the four corners.
        let spots = [
            [d.at[0] + off, d.at[1] - tall / 2.0],
            [d.at[0] - off - tw, d.at[1] - tall / 2.0],
            [d.at[0] - tw / 2.0, d.at[1] - off - tall],
            [d.at[0] - tw / 2.0, d.at[1] + off],
            [d.at[0] + off * 0.7, d.at[1] - off * 0.7 - tall],
            [d.at[0] + off * 0.7, d.at[1] + off * 0.7],
            [d.at[0] - off * 0.7 - tw, d.at[1] - off * 0.7 - tall],
            [d.at[0] - off * 0.7 - tw, d.at[1] + off * 0.7],
        ];
        let free = spots.iter().find(|p| {
            let b = [p[0], p[1], p[0] + tw, p[1] + tall];
            b[0] >= 2.0 && b[1] >= 2.0 && b[2] <= w as f32 - 2.0 && b[3] <= h as f32 - 2.0 && taken.iter().enumerate().all(|(ti, t)| ti == di || b[2] < t[0] || b[0] > t[2] || b[3] < t[1] || b[1] > t[3])
        });
        match free {
            Some(p) => {
                // The box is centered on the capital letters: their middle is 10.7 font units under the line's top.
                match face {
                    Some(f) => f.label(&mut img.rgb, w, h, p[0], p[1] + tall / 2.0 + 0.35 * 21.0 * d.px, d.px * 21.0, 0.0, th.text, th.ink, &d.name),
                    None => font.label(&mut img, p[0], p[1] + tall / 2.0 - 10.7 * d.px, d.px, 0.0, th.text, 1.0, th.ink, &d.name),
                }
                taken.push([p[0], p[1], p[0] + tw, p[1] + tall]);
            }
            None => unnamed.push(d.name.clone()),
        }
    }

    // The caption.
    if design.is_some() && !no_caption {
        // The band under the maps: the mark, the name, one claim, one line of promise, a status tag.
        let u = h as f32 / 2160.0;
        let (left, right, top) = (w as f32 * 0.03, w as f32 * 0.97, h as f32 * (1.0 - band as f32));
        // The map fades into the band so the type sits on a calm ground.
        for y in (top - 90.0 * u).max(0.0) as usize..h {
            let a = ((y as f32 - (top - 90.0 * u)) / (150.0 * u)).clamp(0.0, 1.0) * 0.9;
            for x in 0..w {
                img.blend(x, y, th.water, a);
            }
        }
        let (bold, semi, text) = (crate::logo::Face::bold(), crate::logo::Face::semi(), crate::logo::Face::text());
        let accent = if th.road.is_some() { [200, 120, 0] } else { crate::logo::AMBER };
        let size = (350.0 * u) as usize;
        crate::logo::draw_mark(&mut img.rgb, w, h, left, top + 60.0 * u, size, true);
        let x = left + size as f32 + 56.0 * u;
        bold.draw(&mut img.rgb, w, h, x, top + 218.0 * u, 215.0 * u, 7.0 * u, th.text, 1.0, &caption[0]);
        semi.draw(&mut img.rgb, w, h, x, top + 322.0 * u, 92.0 * u, 1.0 * u, accent, 1.0, &caption[1]);
        text.draw(&mut img.rgb, w, h, x, top + 400.0 * u, 54.0 * u, 0.0, th.soft, 1.0, &caption[2]);
        // The status tag, top right of the band.
        let (px, track, pad) = (58.0 * u, 5.0 * u, 34.0 * u);
        let tw = semi.width(px, track, &caption[3]);
        let b = [right - tw - 2.0 * pad, top + 84.0 * u, right, top + 84.0 * u + 104.0 * u];
        crate::logo::round_box(&mut img.rgb, w, h, b, 52.0 * u, accent, 1.0);
        semi.draw(&mut img.rgb, w, h, b[0] + pad, b[1] + 72.0 * u, px, track, crate::logo::NIGHT, 1.0, &caption[3]);
    } else if !no_caption {
        let (fx, fy) = match (&caption_at, layout) {
            (Some(v), _) => (v[0] as f32, v[1] as f32),
            // The middle of the ocean between the two maps.
            (None, Layout::Geo) => (((boxes[0][2] + boxes[1][0]) / 2.0 * scale + origin[0]) as f32 / w as f32, if poster { 0.6 } else { 0.66 }),
            (None, Layout::Side) => (((boxes[0][2] + boxes[1][0]) / 2.0 * scale + origin[0]) as f32 / w as f32, 0.9),
        };
        let sizes: Vec<f32> = (0..caption.len()).map(|i| match (i, poster) { (0, false) => 4.6 * s, (1, false) => 1.5 * s, (_, false) => 1.25 * s, (0, true) => 8.5 * s, (1, true) => 2.7 * s, (_, true) => 2.0 * s }).collect();
        let gaps: Vec<f32> = (0..caption.len()).map(|i| if i == 0 { s * if poster { 17.0 } else { 9.0 } } else { 0.0 }).collect();
        let mut y = fy * h as f32;
        for (i, line) in caption.iter().enumerate() {
            let tw = font.width(sizes[i], gaps[i], line) - gaps[i];
            let color = if i == 0 { th.text } else { th.soft };
            font.label(&mut img, fx * w as f32 - tw / 2.0, y, sizes[i], gaps[i], color, 1.0, th.water, line);
            y += 21.4 * sizes[i] * if i == 0 { 1.15 } else { 1.25 };
        }
    }
    let t_text = t.elapsed();

    let t = Instant::now();
    write_png(&out, &img)?;
    let t_png = t.elapsed();

    report.push_str(&format!(
        "picture {}: {w} x {h}, layout {}, {}\n",
        out.display(),
        if layout == Layout::Geo { "geo" } else { "side" },
        match (layout, proj) {
            (Layout::Side, _) => format!("{:.1} game metres a pixel for both maps", 1.0 / scale),
            (Layout::Geo, Proj::Plate) => format!("equirectangular true to scale along 45 N, {:.1} pixels a degree of latitude ({:.2} real miles a pixel)", scale, 69.09 / scale),
            (Layout::Geo, Proj::Conic) => format!("Lambert conformal conic, parallels 35 and 60 N, middle 40 W, {:.1} pixels a degree at the parallels", scale),
        }
    ));
    for g in games {
        report.push_str(&format!("  {} ({}): {} lanes and junction curves drawn, {} road items, {:.0} km of road, {} cities, tangent parallel {} N, scale 1:{:.2}, {} extra zones ({})\n", g.tag, g.title, g.drawn_edges, g.road_items, g.road_km, g.cities.len(), g.fit.tangent, g.fit.den, g.fit.zones.len(), g.fit.zones.iter().map(|z| z.name.as_str()).collect::<Vec<_>>().join(", ")));
    }
    unnamed.sort();
    skipped_countries.sort();
    report.push_str(&sea_report);
    report.push_str(&coast_note);
    report.push_str(&format!("  city names with no free place (dot only), {}: {}\n", unnamed.len(), unnamed.join(", ")));
    report.push_str(&format!("  country or state names too wide for their roads (not written), {}: {}\n", skipped_countries.len(), skipped_countries.join(", ")));
    report.push_str(&format!(
        "  time: load {:.2} s, roads {:.2} s, coast {:.2} s, land and borders {:.2} s, road paint and names {:.2} s, cities and caption {:.2} s, png {:.2} s, total {:.2} s\n",
        t_load.as_secs_f64(),
        t_roads.as_secs_f64(),
        t_coast.as_secs_f64(),
        t_land.as_secs_f64(),
        t_paint.as_secs_f64(),
        t_text.as_secs_f64(),
        t_png.as_secs_f64(),
        t_all.elapsed().as_secs_f64()
    ));
    print!("{report}");
    std::fs::write(out.with_extension("txt"), &report)?;
    Ok(())
}

/// 1234567 as "1,234,567".
fn group(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Unit vector of a latitude and longitude in degrees.
fn unit(ll: [f64; 2]) -> [f64; 3] {
    let (lat, lon) = (ll[0].to_radians(), ll[1].to_radians());
    [lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin()]
}

/// Two box blurs of a coverage plane, each `r` pixels to either side, then a gain.
fn blur(src: &[u8], w: usize, h: usize, r: usize, gain: f32) -> Vec<u8> {
    let r = r.max(1);
    let n = (2 * r + 1) as u32;
    let pass = |src: &[u32], len: usize, lines: usize, step: usize, stride: usize| -> Vec<u32> {
        let mut out = vec![0u32; src.len()];
        for l in 0..lines {
            let at = |k: usize| src[l * stride + k * step];
            let mut sum: u32 = (0..=r.min(len - 1)).map(at).sum();
            for k in 0..len {
                out[l * stride + k * step] = sum / n;
                if k + r + 1 < len {
                    sum += at(k + r + 1);
                }
                if k >= r {
                    sum -= at(k - r);
                }
            }
        }
        out
    };
    let mut v: Vec<u32> = src.iter().map(|&x| u32::from(x) * 256).collect();
    for _ in 0..2 {
        v = pass(&v, w, h, 1, w);
        v = pass(&v, h, w, w, 1);
    }
    v.iter().map(|&x| ((x as f32 / 256.0) * gain).min(255.0) as u8).collect()
}

/// The colors of a look.
struct Theme {
    water: [u8; 3],
    grid: [u8; 3],
    dry: [u8; 3],
    land: [u8; 3],
    border: [u8; 3],
    coast: [u8; 3],
    ferry: [u8; 3],
    /// Rims of roads, dots and letters.
    ink: [u8; 3],
    text: [u8; 3],
    soft: [u8; 3],
    country: [u8; 3],
    sea: [u8; 3],
    /// None: the road color of the game's own map.
    road: Option<[u8; 3]>,
    /// None: the color of the game's navigation line.
    trip: Option<[u8; 3]>,
    glow: bool,
    /// Whether land, coast and borders are drawn at all.
    landfill: bool,
}

impl Theme {
    fn of(design: Option<&str>) -> Result<Theme> {
        let dark = Theme { water: WATER, grid: GRID, dry: DRY, land: LAND, border: BORDER, coast: COAST, ferry: FERRY, ink: INK, text: TEXT, soft: [176, 186, 194], country: COUNTRY, sea: SEA, road: None, trip: None, glow: true, landfill: true };
        Ok(match design {
            None | Some("close") => dark,
            // Roads as lights on black: no land, no coast.
            Some("night") => Theme { water: [4, 6, 10], ink: [0, 0, 0], text: [248, 242, 226], soft: [150, 152, 156], sea: [90, 170, 215], landfill: false, ..dark },
            // A printed map: light land, dark roads, red trip.
            Some("paper") => Theme {
                water: [200, 213, 221],
                grid: [186, 200, 209],
                dry: [226, 223, 212],
                land: [248, 245, 237],
                border: [168, 164, 156],
                coast: [118, 134, 146],
                ferry: [70, 112, 150],
                ink: [248, 245, 237],
                text: [26, 28, 32],
                soft: [72, 78, 86],
                country: [150, 146, 138],
                sea: [22, 100, 150],
                road: Some([44, 46, 52]),
                trip: Some([216, 36, 28]),
                glow: false,
                landfill: true,
            },
            Some(o) => bail!("--design {o}: close, night or paper"),
        })
    }
}
