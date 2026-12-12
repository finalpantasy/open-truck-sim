//! A stock take from the game's own files (spec `save-job-take.md`): reads the offer slot out of
//! the save, finds the company truck def and the trailer variant in the install, and fills a
//! [`Take`] for [`GameSave::take_job`]. Map facts (the unload spots, where the truck and trailer
//! stand) come from the caller, which knows the yard.

// Nothing calls this until the job menu (the menu lane's job_menu.rs) hooks a take.
#![allow(dead_code)]

use anyhow::{bail, Context, Result};
use wts_formats::vfs::Vfs;
use wts_freight::market::{earliest_start, Rules};
use wts_save::game::{chain_members, fill_chain, flatten_chain, read_units, take_seed, GameSave, MemberJob, Placement, Take, TextUnit, TruckWear};

/// What the caller knows that the save does not.
#[derive(Clone)]
pub struct TakeIn<'a> {
    /// The company holding the offer, `company.volatile.<company>.<city>`.
    pub company: &'a str,
    /// Index in its `job_offer[]`.
    pub slot: usize,
    /// The economy minute of the take.
    pub now: u32,
    /// The first job's truck (`/def/vehicle/truck_desktop/<name>.sii`, the Truck Preference);
    /// `None` takes the offer's `company_truck` as a quick job.
    pub first_job_truck: Option<&'a str>,
    /// Unload spots easy, medium, hard of the target company.
    pub targets: [Option<Placement>; 3],
    pub truck_pose: Option<Placement>,
    pub trailer_pose: Placement,
    pub trailer_attached: bool,
    /// Litres the truck's tank holds when its parts name no tank (`fuel_tank_size`); `last_reported_fuel`
    /// = tank x `fuel_relative`.
    pub tank_liters: f32,
    /// 12.2 Freight Market: the player's own truck pulls the offer's trailer; no truck is built,
    /// the trailer stays uncoupled where it stands.
    pub freight_market: bool,
}

/// The offer a take copies (save-job-take.md 2): read from its `job_offer_data` slot, or, for a market
/// generated at run time, passed in ([`build_runtime`]).
#[derive(Clone, Debug)]
pub struct OfferIn {
    /// `cargo.<name>`.
    pub cargo: String,
    /// `<company>.<city>` of the target.
    pub target: String,
    pub units: u32,
    pub km: u32,
    pub ferry: u32,
    pub urgency: u8,
    /// `trailer.<name>` of the trailer_storage files.
    pub variant: String,
    pub trailer_definition: String,
    pub company_truck: String,
    /// The offer's unclamped expiry minute (11.2 rule 5).
    pub expiration: u32,
}

impl OfferIn {
    fn from_save(g: &GameSave, t: &TakeIn) -> Result<Self> {
        let cb = g.block_of(&wts_save::text::parse_id(t.company).with_context(|| format!("bad company id {}", t.company))?)?;
        let offer = g.ids(cb, "job_offer")?.get(t.slot).cloned().with_context(|| format!("{} has no offer slot {}", t.company, t.slot))?;
        let ob = g.block_of(&offer)?;
        if g.text(ob, "target")?.is_empty() {
            bail!("{} slot {} is empty", t.company, t.slot);
        }
        Ok(Self {
            cargo: g.text(ob, "cargo")?,
            target: g.text(ob, "target")?,
            units: g.int(ob, "units_count")? as u32,
            km: g.int(ob, "shortest_distance_km")? as u32,
            ferry: g.int(ob, "ferry_time").unwrap_or(0) as u32,
            urgency: g.int(ob, "urgency").unwrap_or(0).clamp(0, 2) as u8,
            variant: g.text(ob, "trailer_variant")?,
            trailer_definition: g.text(ob, "trailer_definition")?,
            company_truck: g.text(ob, "company_truck").unwrap_or_default(),
            expiration: if t.first_job_truck.is_none() { g.int(ob, "expiration_time")? as u32 } else { 0 },
        })
    }
}

/// The first `trailer.<name>` variant of the trailer_storage files whose `trailer_definition` is `def`.
/// Open: which variant stock picks for a generated offer is not in a spec (reader-questions.md).
pub fn variant_of_def(vfs: &Vfs, def: &str) -> Result<String> {
    let want = def.strip_prefix("trailer_def.").unwrap_or(def);
    let (files, _) = vfs.list("def/vehicle");
    for f in files.iter().filter(|f| f.starts_with("trailer_storage") && f.ends_with(".sii")) {
        let storage = read_text(vfs, &format!("def/vehicle/{f}"))?;
        for inc in storage.lines().filter_map(|l| l.trim().strip_prefix("@include")) {
            let rel = inc.trim().trim_matches('"');
            let path = match rel.strip_prefix('/') {
                Some(a) => a.to_string(),
                None => format!("def/vehicle/{rel}"),
            };
            let Ok(units) = read_def(vfs, &path) else { continue };
            if let Some(u) = units.iter().find(|u| u.kind == "trailer" && field(u, "trailer_definition").is_some_and(|d| d.strip_prefix("trailer_def.").unwrap_or(d) == want)) {
                return Ok(u.name.clone());
            }
        }
    }
    bail!("no trailer variant with the definition {def}")
}

/// Builds the take of `t.slot` of `t.company` from the save's offer slot.
pub fn build(vfs: &Vfs, rules: &Rules, g: &GameSave, t: &TakeIn) -> Result<Take> {
    let o = OfferIn::from_save(g, t)?;
    build_runtime(vfs, rules, g, t, o)
}

/// [`variant_of_def`] for every definition at once: the first variant of each (one pass over the storage files).
pub fn variants_by_def(vfs: &Vfs) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let (files, _) = vfs.list("def/vehicle");
    for f in files.iter().filter(|f| f.starts_with("trailer_storage") && f.ends_with(".sii")) {
        let Ok(storage) = read_text(vfs, &format!("def/vehicle/{f}")) else { continue };
        for inc in storage.lines().filter_map(|l| l.trim().strip_prefix("@include")) {
            let rel = inc.trim().trim_matches('"');
            let path = match rel.strip_prefix('/') {
                Some(a) => a.to_string(),
                None => format!("def/vehicle/{rel}"),
            };
            let Ok(units) = read_def(vfs, &path) else { continue };
            for u in units.iter().filter(|u| u.kind == "trailer") {
                if let Some(d) = field(u, "trailer_definition") {
                    out.entry(d.strip_prefix("trailer_def.").unwrap_or(d).to_string()).or_insert_with(|| u.name.clone());
                }
            }
        }
    }
    out
}

/// Builds the take of an offer the save has no record of.
pub fn build_runtime(vfs: &Vfs, rules: &Rules, g: &GameSave, t: &TakeIn, o: OfferIn) -> Result<Take> {
    let (cargo, units, km, ferry, urgency, variant) = (o.cargo.clone(), o.units, o.km, o.ferry, o.urgency, o.variant.clone());
    let city = t.company.rsplit('.').next().unwrap_or_default();
    let state = country_of(vfs, city).with_context(|| format!("no country for city {city}"))?;
    // 4: the quick-job seed strings (take_parts::seed); the plates reuse it.
    let source = t.company.strip_prefix("company.volatile.").unwrap_or(t.company);
    let h = take_seed(&[cargo.strip_prefix("cargo.").unwrap_or(&cargo), &o.company_truck, source, &o.target]);

    // 2: the delivery window, with the driving minutes before the take resets them.
    let player = g.first("player")?;
    let driving = g.int(player, "driving_time").unwrap_or(0).max(0) as u32;
    let lower = earliest_start(rules, t.now, km, ferry, urgency, driving).max(0) as u32;
    let upper = lower + rules.delivery_window[usize::from(urgency)];

    // 3, 7.2, 7.3: the trailer variant's chain, each member loaded, plated and given its load model.
    // 11.2: the offer's unclamped expiry minute. The save keeps only the clamped `expiration_time`,
    // exact whenever the clamp did not lower it. The first job takes an existing HQ offer the same way
    // (13.5), but offers filled at career start are clamped, so the save cannot give it: a value in
    // the slot fill's range, now + validity (p2: 2377 at minute 600), from h.
    let seed = match t.first_job_truck {
        None => o.expiration,
        Some(_) => t.now + rules.validity.0 + h % (rules.validity.1 - rules.validity.0).max(1),
    };
    // 13.3: stock plates the slot trailer when it builds the slot, before the take; ots builds no slot
    // trailers, so they are drawn here, still before the truck's plate. A plate differs from the
    // player's own trailer plate in the same country.
    let own = g.driven_trailer_plate()?.and_then(|p| p.split_once('|').filter(|(_, c)| *c == state).map(|(t, _)| t.to_string()));
    let (mut trailer, is_articulated) = job_chain(vfs, &variant, &o.trailer_definition, &cargo, units, seed, &state, own.as_deref())?;
    let base = |c: &str| c.rsplit('.').nth(1).unwrap_or(c).to_string();
    apply_look(vfs, &mut trailer, &base(t.company), &base(&o.target));

    // 12.2: a Freight Market take builds no truck; the player keeps driving their own.
    let truck = if t.freight_market { None } else { Some(company_truck(vfs, g, &o, t, h, &state)?) };

    // Litres in the truck the player drives after the take: tank x `fuel_relative` (6 step 5).
    let last_reported_fuel = match &truck {
        Some((units, rel)) => tank_size(vfs, units.iter().filter_map(|u| field(u, "data_path"))).unwrap_or(t.tank_liters) * rel,
        None => match g.driven_truck_fuel()? {
            Some((rel, paths)) => tank_size(vfs, paths.iter().map(String::as_str)).unwrap_or(t.tank_liters) * rel,
            None => 0.0,
        },
    };
    Ok(Take {
        company: t.company.to_string(),
        slot: t.slot,
        now: t.now,
        time_lower_limit: lower,
        time_upper_limit: upper,
        cargo_model_index: seed,
        is_articulated,
        truck: truck.map(|(u, _)| u),
        trailer,
        last_reported_fuel,
        targets: t.targets,
        truck_pose: if t.freight_market { None } else { t.truck_pose },
        trailer_pose: t.trailer_pose,
        // 12.2: the truck step that couples the trailer does not run.
        trailer_attached: t.trailer_attached && !t.freight_market,
    })
}

/// 4: the company truck's units (the `vehicle` first) and its `fuel_relative`.
fn company_truck(vfs: &Vfs, g: &GameSave, o: &OfferIn, t: &TakeIn, h: u32, state: &str) -> Result<(Vec<TextUnit>, f32)> {
    let _ = g;
    let quick = t.first_job_truck.is_none();
    let path = match t.first_job_truck {
        Some(name) => format!("def/vehicle/truck_desktop/{name}.sii"),
        None => format!("def/vehicle/truck_company/{}.sii", o.company_truck),
    };
    build_truck(vfs, path, quick, h, state)
}

/// The player's first-job truck as the first save holds it (`truck_desktop/<brand>.sii`, new wear, a plate of the
/// HQ city's country): the `vehicle` first, then every accessory, and its `fuel_relative`.
pub(crate) fn first_job_truck_units(vfs: &Vfs, brand: &str, hq_city: &str) -> Result<(Vec<TextUnit>, f32)> {
    let state = country_of(vfs, hq_city).with_context(|| format!("no country for city {hq_city}"))?;
    build_truck(vfs, format!("def/vehicle/truck_desktop/{brand}.sii"), false, 0, &state)
}

/// The first-job truck's tank in litres; the job's `last_reported_fuel` is this x `fuel_relative` (firstjob-complete D 2.9 step 6, [code]).
pub(crate) fn first_job_tank_liters(vfs: &Vfs, units: &[TextUnit]) -> Option<f32> {
    let paths: Vec<&str> = units.iter().filter_map(|u| field(u, "data_path")).collect();
    // The chassis `tank_size`, replaced by the sum of `fuel_tank_size` over the tank accessories when that is above 0 (the truck screen's rule).
    let sum: f32 = paths.iter().filter_map(|p| read_def(vfs, p).ok()?.iter().find_map(|d| num(d, "fuel_tank_size"))).sum();
    if sum > 0.0 {
        return Some(sum);
    }
    paths.iter().filter(|p| p.contains("/chassis/")).find_map(|p| read_def(vfs, p).ok()?.iter().find_map(|d| num(d, "tank_size")))
}

fn build_truck(vfs: &Vfs, path: String, quick: bool, h: u32, state: &str) -> Result<(Vec<TextUnit>, f32)> {
    let mut truck = read_units(&read_text(vfs, &path)?).map_err(anyhow::Error::msg).with_context(|| path.clone())?;
    // 7.5: an engine def of `type: electric` makes the truck electric.
    let electric = truck.iter().filter_map(|u| def_unit(vfs, u)).any(|d| d.kind == "accessory_engine_data" && d.get("type").is_some_and(|v| v.first().is_some_and(|t| t.trim().trim_matches('"') == "electric")));
    let wear = if quick { TruckWear::quick_job(h, electric) } else { TruckWear::NEW };
    if quick {
        paint_from_list(vfs, &mut truck, h);
    }
    let wheels = wheel_count(vfs, &truck);
    let Some(root) = truck.first_mut().filter(|u| u.kind == "vehicle") else { bail!("{path}: no vehicle unit first") };
    wear.apply(root);
    // 13.4: drawn after the truck is built. ots keeps no traffic plates in the save path, so there is
    // no live plate to avoid.
    root.set("license_plate", format!("\"{}|{state}\"", plate(vfs, state, "truck", |_| false)));
    root.set("license_plate_type", "truck");
    root.set_arr("wheels_wear", vec!["0".into(); wheels]);
    root.set_arr("wheels_wear_unfixable", vec!["0".into(); wheels]);
    Ok((truck, wear.fuel_relative))
}

/// The first job's trailer as the first save holds it: the variant of `def` (a `trailer_def.` name), its chain in save order with
/// plates, wheels, paint and the visible load, the `trailer` unit first. Units of cargo = cargo_kg / the cargo's unit mass.
pub(crate) fn first_job_trailer_units(vfs: &Vfs, def: &str, cargo: &str, cargo_kg: f32, hq_city: &str) -> Result<Vec<TextUnit>> {
    let state = country_of(vfs, hq_city).with_context(|| format!("no country for city {hq_city}"))?;
    let def = def.strip_prefix("trailer_def.").unwrap_or(def);
    let variant = variant_of_def(vfs, def)?;
    let cargo = format!("cargo.{}", cargo.strip_prefix("cargo.").unwrap_or(cargo));
    let unit_mass = num(&cargo_def(vfs, &cargo).with_context(|| format!("no def for {cargo}"))?, "mass").unwrap_or(1.0).max(f32::EPSILON);
    let units = ((cargo_kg / unit_mass).round() as u32).max(1);
    let (chain, _) = job_chain(vfs, &variant, &format!("trailer_def.{def}"), &cargo, units, 0, &state, None)?;
    Ok(chain)
}

/// 3, 7.2, 7.3: the variant's chain in save order, each member loaded, plated and given its load
/// model; and whether the job is articulated (the trailer def has more than one mass ratio).
fn job_chain(vfs: &Vfs, variant: &str, tdef_name: &str, cargo: &str, units: u32, seed: u32, state: &str, own_plate: Option<&str>) -> Result<(Vec<TextUnit>, bool)> {
    let cdef = cargo_def(vfs, cargo).with_context(|| format!("no def for {cargo}"))?;
    let mass = num(&cdef, "mass").with_context(|| format!("no mass for {cargo}"))?;
    let (def_volume, ratios) = trailer_def(vfs, tdef_name)?;
    let mut members = chain_members(&variant_units(vfs, variant)?, variant).map_err(anyhow::Error::msg)?;
    let ratios = if ratios.is_empty() { vec![1.0] } else { ratios };
    if ratios.len() != members.len() {
        bail!("{variant}: {} trailers, {tdef_name} has {} mass ratios", members.len(), ratios.len());
    }
    let jobs: Vec<MemberJob> = members
        .iter()
        .zip(&ratios)
        .map(|(m, r)| MemberJob { cargo_mass: units as f32 * mass * r, plate: format!("{}|{state}", plate(vfs, state, "trailer", |p| Some(p) == own_plate)), wheels: wheel_count(vfs, m) })
        .collect();
    fill_chain(&mut members, tdef_name, &jobs).map_err(anyhow::Error::msg)?;
    for (i, m) in members.iter_mut().enumerate() {
        m.retain(|u| u.kind != "vehicle_cargo_accessory");
        let mut accs: Vec<String> = m[0].get("accessories").map(<[String]>::to_vec).unwrap_or_default();
        accs.retain(|a| m.iter().any(|u| &u.name == a));
        if let Some(acc) = cargo_accessory(vfs, m, &cdef, units, def_volume, seed, format!(".ots.cargo{i}")) {
            accs.push(acc.name.clone());
            m.push(acc);
        }
        m[0].set_arr("accessories", accs);
    }
    let is_articulated = ratios.len() > 1;
    Ok((flatten_chain(members), is_articulated))
}

/// 12.5: what each member of the player's own chain gets when loading at the pickup finishes:
/// `cargo_mass` = head def `mass_ratio[i]` x units x cargo `mass` (0 on every member when the head has
/// no `trailer_definition`) and the 7.3 load model with `model_seed` = the job's `cargo_model_index`.
/// Pass the result to [`GameSave::load_own_trailer`].
pub fn pickup_loads(vfs: &Vfs, g: &GameSave, cargo: &str, units: u32, cargo_model_index: u32) -> Result<Vec<(f32, Option<TextUnit>)>> {
    let members = g.driven_trailer_parts()?;
    let Some(def) = members.first().and_then(|m| field(&m[0], "trailer_definition")).filter(|d| *d != "null").map(|s| s.to_string()) else {
        return Ok(vec![(0.0, None); members.len()]);
    };
    let cdef = cargo_def(vfs, cargo).with_context(|| format!("no def for {cargo}"))?;
    let mass = num(&cdef, "mass").with_context(|| format!("no mass for {cargo}"))?;
    let (def_volume, ratios) = trailer_def(vfs, &def)?;
    let ratios = if ratios.is_empty() { vec![1.0] } else { ratios };
    Ok(members
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let r = ratios.get(i).copied().unwrap_or(0.0);
            (units as f32 * mass * r, cargo_accessory(vfs, m, &cdef, units, def_volume, cargo_model_index, format!(".ots.cargo{i}")))
        })
        .collect())
}

/// A company's trailer look: `trailer_look` of `/def/company/<base>[.<pack>].sui`, or the company's
/// own base name when unset (`job-offers-answers.md` 10.4).
fn company_look(vfs: &Vfs, base: &str) -> String {
    let (files, _) = vfs.list("def/company");
    let mut names: Vec<&String> = files.iter().filter(|f| f.strip_prefix(base).is_some_and(|r| r == ".sui" || (r.starts_with('.') && r.ends_with(".sui")))).collect();
    names.sort_by_key(|f| f.len());
    names
        .into_iter()
        .find_map(|f| read_def(vfs, &format!("def/company/{f}")).ok()?.into_iter().find(|u| u.kind == "company_permanent").and_then(|u| field(&u, "trailer_look").map(str::to_string)))
        .unwrap_or_else(|| base.to_string())
}

/// The job trailer's livery (`save-job-take.md` 3, measured on five p1/p2 takes): every member's paint
/// accessory that points into a family's `company_paint_job/` gets the source company's look; a
/// `plain` source takes the destination's look. A family without that look's file takes its
/// `default.sii`; a family with neither keeps the variant's own file. Other paint stays as it is.
fn apply_look(vfs: &Vfs, units: &mut [TextUnit], source: &str, target: &str) {
    let mut look = company_look(vfs, source);
    if look == "plain" {
        look = company_look(vfs, target);
    }
    for u in units.iter_mut().filter(|u| u.kind == "vehicle_paint_job_accessory") {
        let Some(path) = field(u, "data_path").map(str::to_string) else { continue };
        let Some((dir, _)) = path.rsplit_once("/company_paint_job/") else { continue };
        let pick = [look.as_str(), "default"].iter().map(|l| format!("{dir}/company_paint_job/{l}.sii")).find(|p| vfs.read(p.trim_start_matches('/')).is_ok());
        if let Some(p) = pick {
            u.set("data_path", format!("\"{p}\""));
        }
    }
}

fn read_text(vfs: &Vfs, path: &str) -> Result<String> {
    Ok(String::from_utf8_lossy(&vfs.read(path).with_context(|| path.to_string())?).into_owned())
}

/// The units of a def file, its `@include` lines left out (they bring in shared parts such as
/// lashing gear the take does not read).
fn read_def(vfs: &Vfs, path: &str) -> Result<Vec<TextUnit>> {
    let text = read_text(vfs, path.trim_start_matches('/'))?;
    let kept: String = text.lines().filter(|l| !l.trim_start().starts_with('@')).flat_map(|l| [l, "\n"]).collect();
    read_units(&kept).map_err(anyhow::Error::msg).with_context(|| path.to_string())
}

fn field<'a>(u: &'a TextUnit, key: &str) -> Option<&'a str> {
    u.get(key).and_then(|v| v.first()).map(|s| s.trim().trim_matches('"'))
}

fn num(u: &TextUnit, key: &str) -> Option<f32> {
    field(u, key).and_then(float)
}

/// An SII number: decimal, or `&xxxxxxxx`, the bits of an f32 as save files write them.
fn float(s: &str) -> Option<f32> {
    let s = s.trim();
    match s.strip_prefix('&') {
        Some(hex) => u32::from_str_radix(hex, 16).ok().map(f32::from_bits),
        None => s.parse().ok(),
    }
}

/// `(a, b, ...)` as numbers.
fn tuple(s: &str) -> Vec<f32> {
    s.trim().trim_start_matches('(').trim_end_matches(')').split(',').filter_map(float).collect()
}

/// The first unit of the def an accessory's `data_path` names (`None` when it has none or the
/// file does not read).
fn def_unit(vfs: &Vfs, acc: &TextUnit) -> Option<TextUnit> {
    read_def(vfs, field(acc, "data_path")?).ok()?.into_iter().next()
}

/// 7.1: one `wheels_wear` entry per wheel accessory whose def is a tire or wheel
/// (`accessory_wheel_data`); discs, hubs, nuts, covers and rims do not count.
fn wheel_count(vfs: &Vfs, units: &[TextUnit]) -> usize {
    units.iter().filter(|u| u.kind == "vehicle_wheel_accessory").filter(|u| def_unit(vfs, u).is_some_and(|d| d.kind == "accessory_wheel_data")).count()
}

/// 7.4: a quick-job truck's paint takes `color[h mod len]` of `/def/car_colors.sii`, unless the
/// paint def locks its colour (`base_color_locked: true` keeps the def colour).
fn paint_from_list(vfs: &Vfs, truck: &mut [TextUnit], h: u32) {
    let Some(colors) = read_text(vfs, "def/car_colors.sii").ok().and_then(|t| read_units(&t).ok()).and_then(|u| u.into_iter().find(|u| u.kind == "color_array")).and_then(|u| u.get("color").map(<[String]>::to_vec)) else { return };
    if colors.is_empty() {
        return;
    }
    for acc in truck.iter_mut().filter(|u| u.kind == "vehicle_paint_job_accessory") {
        let locked = def_unit(vfs, acc).is_some_and(|d| d.get("base_color_locked").is_some_and(|v| v.first().is_some_and(|l| l.trim() == "true")));
        if !locked {
            acc.set("base_color", colors[h as usize % colors.len()].clone());
        }
    }
}
/// The units of the variant's file: one of the files the `def/vehicle/trailer_storage*.sii`
/// lists include.
fn variant_units(vfs: &Vfs, variant: &str) -> Result<Vec<TextUnit>> {
    let (files, _) = vfs.list("def/vehicle");
    let header = |l: &str| l.split(['#', '{']).next().and_then(|h| h.split_once(':')).is_some_and(|(k, v)| k.trim() == "trailer" && v.split("//").next().unwrap_or("").trim() == variant);
    for f in files.iter().filter(|f| f.starts_with("trailer_storage") && f.ends_with(".sii")) {
        let storage = read_text(vfs, &format!("def/vehicle/{f}"))?;
        for inc in storage.lines().filter_map(|l| l.trim().strip_prefix("@include")) {
            let rel = inc.trim().trim_matches('"');
            let path = match rel.strip_prefix('/') {
                Some(a) => a.to_string(),
                None => format!("def/vehicle/{rel}"),
            };
            let Ok(text) = read_text(vfs, &path) else { continue };
            if text.lines().any(header) {
                return read_def(vfs, &path);
            }
        }
    }
    bail!("trailer variant {variant} is in no trailer_storage include")
}

/// The offer's trailer def (`def/vehicle/trailer_defs/<name>[.<pack>].sii`): `volume` and
/// `mass_ratio[]` (empty for a single trailer).
fn trailer_def(vfs: &Vfs, name: &str) -> Result<(f32, Vec<f32>)> {
    let u = trailer_def_unit(vfs, name)?;
    let ratios = u.get("mass_ratio").map(|r| r.iter().filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default();
    Ok((num(&u, "volume").unwrap_or(0.0), ratios))
}

/// The `trailer_def` unit called `name`, from `def/vehicle/trailer_defs` or a cargo folder.
fn trailer_def_unit(vfs: &Vfs, name: &str) -> Result<TextUnit> {
    let stem = name.strip_prefix("trailer_def.").unwrap_or(name);
    let (files, _) = vfs.list("def/vehicle/trailer_defs");
    let mut paths: Vec<String> = files.iter().filter(|f| f.strip_prefix(stem).is_some_and(|r| r == ".sii" || (r.starts_with('.') && r.ends_with(".sii")))).map(|f| format!("def/vehicle/trailer_defs/{f}")).collect();
    // A cargo with its own trailers (frac_tank, cars_*, boat ...) keeps their defs in
    // `def/cargo/<cargo>/`: `trailer_def.frac_tank.frac_tank_g` is in `def/cargo/frac_tank/frac_tank_g.sii`.
    if let Some((cargo, _)) = stem.split_once('.') {
        let dir = format!("def/cargo/{cargo}");
        paths.extend(vfs.list(&dir).0.iter().filter(|f| f.ends_with(".sii")).map(|f| format!("{dir}/{f}")));
    }
    for path in paths {
        if let Some(u) = read_def(vfs, &path)?.into_iter().find(|u| u.name == name) {
            return Ok(u);
        }
    }
    bail!("trailer def {name} not found")
}

/// The cargo's def unit: `/def/cargo/<name>[.<pack>].sui`, included by `/def/cargo[.<pack>].sii`.
fn cargo_def(vfs: &Vfs, cargo: &str) -> Option<TextUnit> {
    let short = cargo.strip_prefix("cargo.").unwrap_or(cargo);
    let (files, _) = vfs.list("def/cargo");
    let mut names: Vec<&String> = files.iter().filter(|f| f.strip_prefix(short).is_some_and(|r| r == ".sui" || (r.starts_with('.') && r.ends_with(".sui")))).collect();
    names.sort_by_key(|f| f.len()); // the base file first
    names.into_iter().find_map(|f| read_def(vfs, &format!("def/cargo/{f}")).ok()?.into_iter().find(|u| u.name == cargo))
}

/// 7.3a: how many round pieces (diameter `d`, length `dz`) a cylinder-loaded body holds, counted
/// in hexagonal rows up to the body's height, stopping at `wanted`. `areas` are (w, l), `cyl` are
/// (top width, height) per area. The degenerate rows the spec lists (fewer than two pieces in an
/// even row) count as no fit.
fn cylinder_capacity(areas: &[(f32, f32)], cyl: &[(f32, f32)], d: f32, dz: f32, wanted: u32) -> u32 {
    if d <= 0.0 || dz <= 0.0 || cyl.len() < areas.len() {
        return 0;
    }
    let r = 0.5 * d;
    let (mut count, mut y) = (0u32, r);
    for (&(w, l), &(wt, h)) in areas.iter().zip(cyl) {
        let k = (l / dz).trunc() as u32;
        if k == 0 || y >= h {
            continue;
        }
        let (mut j, mut n, mut gap) = (0u32, 0u32, 0.0f32);
        while y < h {
            if j % 2 == 0 {
                let wy = (1.0 / h) * y.min(h) * (wt - w) + w;
                n = (wy / d).trunc() as u32;
                if n < 2 {
                    return 0;
                }
                gap = (wy - n as f32 * d) / (n - 1) as f32;
            } else {
                n -= 1;
            }
            count += n * k;
            j += 1;
            y += (d * d - (gap * 0.5 + r).powi(2)).sqrt();
            if count >= wanted {
                return count;
            }
        }
    }
    count
}
/// 7.3: the visible-load accessory of one chain member, or `None` when stock writes none (no body,
/// no loading methods, nothing to show, no cargo models, nothing fits).
fn cargo_accessory(vfs: &Vfs, member: &[TextUnit], cargo: &TextUnit, units: u32, def_volume: f32, seed: u32, name: String) -> Option<TextUnit> {
    let body = member.iter().filter(|u| u.kind == "vehicle_accessory").filter_map(|u| def_unit(vfs, u)).find(|d| d.kind == "accessory_trailer_body_data")?;
    let methods: Vec<String> = body.get("cargo_loading_methods").map(|m| m.iter().map(|s| s.trim().to_string()).collect()).unwrap_or_default();
    if methods.is_empty() || def_volume <= 1e-5 {
        return None;
    }
    let show = units as f32 * num(&body, "volume").unwrap_or(0.0) / def_volume;
    if show <= 0.0 {
        return None;
    }
    let short = cargo.name.strip_prefix("cargo.").unwrap_or(&cargo.name);
    let dir = format!("def/vehicle/cargo/{short}");
    let (mut files, _) = vfs.list(&dir);
    files.sort();
    let candidates: Vec<TextUnit> = files
        .iter()
        .filter(|f| f.starts_with("model") && f.ends_with(".sii"))
        .filter_map(|f| read_def(vfs, &format!("{dir}/{f}")).ok())
        .flatten()
        .filter(|u| u.kind == "cargo_model_match")
        .filter(|u| field(u, "loading_method").is_some_and(|m| m != "none" && methods.iter().any(|x| x == m)))
        .collect();
    let areas: Vec<Vec<f32>> = body.get("cargo_areas").map(|a| a.iter().map(|s| tuple(s)).collect()).unwrap_or_default();
    // 5: how many models each candidate shows.
    let fits: Vec<(usize, u32, u32)> = candidates
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let wanted = ((show * num(c, "unit_volume_factor").unwrap_or(1.0) + 0.5).floor() as u32).max(1);
            let dim = tuple(field(c, "dimensions")?);
            let capacity = match field(c, "loading_method")? {
                "area" | "area_cont_20ft" | "area_cont_40ft" | "area_cont_45ft" | "area_cont_53ft" | "area_logger" => {
                    let (dx, dz) = (*dim.first()?, *dim.get(2)?);
                    let mut n = 0u32;
                    for a in &areas {
                        let (w, l) = (*a.first()?, *a.get(1)?);
                        n += ((l / dz + 1e-5).floor() * (w.max(dx) / dx + 1e-5).floor()) as u32;
                        if n >= wanted {
                            break;
                        }
                    }
                    n
                }
                "auxiliary_only" | "bulk" => wanted,
                "custom" => 1,
                "area_cylinder" => {
                    let pairs = |k: &str| -> Vec<(f32, f32)> { body.get(k).map(|a| a.iter().map(|s| tuple(s)).filter(|t| t.len() >= 2).map(|t| (t[0], t[1])).collect()).unwrap_or_default() };
                    cylinder_capacity(&pairs("cargo_areas"), &pairs("cargo_areas_cylinder_data"), *dim.first()?, *dim.get(2)?, wanted)
                }
                _ => 0,
            };
            let count = capacity.min(wanted);
            (count > 0).then_some((i, count, wanted))
        })
        .collect();
    // 6: a full fit by seed, else the nearest volume.
    let full: Vec<&(usize, u32, u32)> = fits.iter().filter(|f| f.1 == f.2).collect();
    let cargo_volume = num(cargo, "volume").unwrap_or(0.0);
    let &(i, count, _) = if full.is_empty() {
        fits.iter().min_by(|a, b| {
            let off = |f: &(usize, u32, u32)| {
                let d = tuple(field(&candidates[f.0], "dimensions").unwrap_or("()"));
                (d.iter().product::<f32>() * f.1 as f32 - cargo_volume * show).abs()
            };
            off(a).total_cmp(&off(b))
        })?
    } else {
        full[seed as usize % full.len()]
    };
    let c = &candidates[i];
    let paths = c.get("data_path")?;
    let mut acc = TextUnit { kind: "vehicle_cargo_accessory".into(), name, fields: vec![] };
    acc.set("data_path", paths[seed as usize % paths.len()].trim().to_string());
    acc.set("cargo_data", cargo.name.clone());
    acc.set("model_seed", seed.to_string());
    acc.set("units_to_visualize", format!("{show}"));
    acc.set("models_count", count.to_string());
    acc.set("loading_method", field(c, "loading_method")?.to_string());
    for k in ["lashing_method", "lashing_gear_type"] {
        if let Some(v) = field(c, k) {
            acc.set(k, v.to_string());
        }
    }
    acc.set("lashing_hook_angle_constraints", c.get("lashing_hook_angle_constraints").and_then(|v| v.first()).cloned().unwrap_or_else(|| "(90, 90, 90)".into()));
    acc.set("model_dimensions", c.get("dimensions")?.first()?.clone());
    Some(acc)
}
/// The truck's tank in litres: `fuel_tank_size` of its tank part (kenworth t680 `short_165`: 624.6).
fn tank_size<'a>(vfs: &Vfs, paths: impl Iterator<Item = &'a str>) -> Option<f32> {
    paths.filter(|p| p.contains("/tank/")).find_map(|p| read_def(vfs, p).ok()?.iter().find_map(|d| num(d, "fuel_tank_size")))
}
/// Every unit of `/def/city.sii` and the DLC `city.<dlc>.sii` files: the cities and their
/// city-level `license_plate_data`.
fn city_units(vfs: &Vfs) -> Vec<wts_formats::sii::Unit> {
    let (files, _) = vfs.list("def");
    let mut out = vec![];
    for f in files {
        if f.strip_prefix("city").is_some_and(|r| r.starts_with('.') && r.ends_with(".sii")) {
            out.extend(wts_formats::defs::units(vfs, &format!("def/{f}")));
        }
    }
    out
}

/// The city's `country` (the plate state). DLC cities live in `city.<dlc>.sii`, not `city.sii`.
fn country_of(vfs: &Vfs, city: &str) -> Option<String> {
    let name = format!("city.{city}");
    city_units(vfs).into_iter().find(|u| u.name == name).and_then(|u| u.get("country").map(|c| c.trim().to_string()))
}

/// The program-wide plate generator (save-job-take.md 13.2): the 128-bit xorshift of traffic.md
/// 18.14.3, seeded once and advanced by every company trailer and truck plate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlateRng([u32; 4]);

impl PlateRng {
    /// x = s, y = s + s/8, z = s + s/32, w = 129 s; a seed of 0 becomes 0x2E35D5FF.
    pub fn seeded(s: u32) -> Self {
        let s = if s == 0 { 0x2E35_D5FF } else { s };
        Self([s, s.wrapping_add(s >> 3), s.wrapping_add(s >> 5), s.wrapping_mul(129)])
    }
    /// Stock's seed: the first 4 bytes (little-endian) of SHA-1 over the start time's 4 bytes (little-endian Unix seconds).
    pub fn from_start_time(unix_s: u32) -> Self {
        use sha1::Digest;
        let d = sha1::Sha1::digest(unix_s.to_le_bytes());
        Self::seeded(u32::from_le_bytes([d[0], d[1], d[2], d[3]]))
    }
    pub fn next(&mut self) -> u32 {
        let [x, y, z, w] = self.0;
        let t = x ^ (x << 11);
        let w2 = w ^ (w >> 19) ^ t ^ (t >> 8);
        self.0 = [y, z, w, w2];
        w2
    }
    /// An index into a list of `k`: floor(k x w / 2^32).
    fn pick(&mut self, k: usize) -> usize {
        ((k as u64 * u64::from(self.next())) >> 32) as usize
    }
}

/// The generator for this run, seeded from the clock at its first plate (stock seeds at program start;
/// either way a stock plate cannot be rebuilt from a save, 13.2).
fn with_plate_rng<R>(f: impl FnOnce(&mut PlateRng) -> R) -> R {
    static RNG: std::sync::Mutex<Option<PlateRng>> = std::sync::Mutex::new(None);
    let mut g = RNG.lock().unwrap_or_else(|e| e.into_inner());
    let rng = g.get_or_insert_with(|| {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(0);
        PlateRng::from_start_time(now)
    });
    f(rng)
}

/// One `license_plate_data` unit (traffic.md 18.14.3): its templates, `def0[]`..`def5[]` and blacklist.
struct PlateUnit {
    templates: Vec<String>,
    defs: [Vec<String>; 6],
    blacklist: Vec<String>,
}

impl PlateUnit {
    /// The first unit of `country` with `type` = `kind`, else the country's first unit.
    fn of(vfs: &Vfs, country: &str, kind: &str) -> Option<Self> {
        let units = wts_formats::defs::units(vfs, &format!("/def/country/{country}/license_plates.sii"));
        let u = units.iter().find(|u| is_type(u, kind)).or(units.first())?;
        Some(Self::from_def(u))
    }

    /// save-dealer.md 5: the city-level unit of `kind` for `city`; else the country-level one of
    /// `kind`; else the city's first; else the country's first.
    fn for_city(vfs: &Vfs, city: &str, kind: &str) -> Option<Self> {
        let all = city_units(vfs);
        let name = format!("city.{city}");
        let c = all.iter().find(|u| u.name == name)?;
        let local: Vec<&wts_formats::sii::Unit> = c.all("license_plate").filter_map(|n| all.iter().find(|u| u.name == n.trim())).collect();
        let country = c.get("country").map(|s| s.trim().to_string()).unwrap_or_default();
        let national = wts_formats::defs::units(vfs, &format!("/def/country/{country}/license_plates.sii"));
        let u = local
            .iter()
            .copied()
            .find(|u| is_type(u, kind))
            .or_else(|| national.iter().find(|u| is_type(u, kind)))
            .or_else(|| local.first().copied())
            .or_else(|| national.first())?;
        Some(Self::from_def(u))
    }

    fn from_def(u: &wts_formats::sii::Unit) -> Self {
        let list = |k: &str| u.all(k).map(|s| s.trim().trim_matches('"').to_string()).collect::<Vec<_>>();
        Self { templates: list("templates"), defs: std::array::from_fn(|i| list(&format!("def{i}"))), blacklist: list("blacklist") }
    }

    /// 18.14.3 "Text from a unit": a template draw only with 2 or more; '0'..'5' draw from their list
    /// (an empty list adds nothing); a blacklisted text redraws the characters, at most 4 tries.
    fn text(&self, rng: &mut PlateRng) -> String {
        let template = match self.templates.len() {
            0 => return String::new(),
            1 => &self.templates[0],
            k => &self.templates[rng.pick(k)],
        };
        let mut out = String::new();
        for _ in 0..4 {
            out.clear();
            for c in template.chars() {
                match c {
                    '0'..='5' => {
                        let list = &self.defs[c as usize - '0' as usize];
                        if !list.is_empty() {
                            out.push_str(&list[rng.pick(list.len())]);
                        }
                    }
                    _ => out.push(c),
                }
            }
            if !self.blacklist.iter().any(|b| !b.is_empty() && out.contains(b.as_str())) {
                break;
            }
        }
        out
    }
}

/// A plate text of `kind` (`trailer` or `truck`) for `country` from the run's generator, redrawn whole
/// while `taken` says another plate in that country has it (13.3, 13.4).
fn plate(vfs: &Vfs, country: &str, kind: &str, taken: impl Fn(&str) -> bool) -> String {
    let Some(unit) = PlateUnit::of(vfs, country, kind) else { return String::new() };
    with_plate_rng(|rng| plate_from(&unit, rng, taken))
}

fn is_type(u: &wts_formats::sii::Unit, kind: &str) -> bool {
    u.get("type").is_some_and(|t| t.trim().trim_matches('"') == kind)
}

/// save-dealer.md 5: a bought vehicle's plate for its garage city, drawn from a second generator
/// (stock keeps one apart from the job plates; how it is seeded is not in the spec, so this one is
/// seeded like the job generator, from the clock at its first plate). Stored as `text|<country>`.
fn dealer_plate(vfs: &Vfs, city: &str, kind: &str, taken: impl Fn(&str) -> bool) -> Option<String> {
    static RNG: std::sync::Mutex<Option<PlateRng>> = std::sync::Mutex::new(None);
    let unit = PlateUnit::for_city(vfs, city, kind)?;
    let country = country_of(vfs, city)?;
    let mut g = RNG.lock().unwrap_or_else(|e| e.into_inner());
    let rng = g.get_or_insert_with(|| {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(0);
        PlateRng::from_start_time(now)
    });
    Some(format!("{}|{country}", plate_from(&unit, rng, taken)))
}

fn plate_from(unit: &PlateUnit, rng: &mut PlateRng, taken: impl Fn(&str) -> bool) -> String {
    // Stock has no try limit; a list too small to give a free text would loop forever.
    let mut text = unit.text(rng);
    for _ in 0..10_000 {
        if !taken(&text) {
            break;
        }
        text = unit.text(rng);
    }
    text
}

/// z_rear of one trailer of a chain (save-job-take.md 14.1 step 2): the largest model-space z of the
/// trailer's collision box, the union of the box corners of every collision shape. `member` is the
/// trailer as [`GameSave::driven_trailer_parts`] gives it (its accessories with their `data_path`).
/// Shapes come from an accessory def's `collision:` file (the chassis, `[inferred]` in the spec) and
/// from the `.pmc` next to an `accessory_trailer_body_data` model; all variants of a file count (they
/// share the rear on the stock trailers read). The cargo shape is left out: whether an unloaded
/// trailer has one is open (14.6), and the parked test runs before loading.
pub fn trailer_rear_z(vfs: &Vfs, member: &[TextUnit]) -> Option<f32> {
    use wts_formats::collision::{self, Form};
    let mut rear: Option<f32> = None;
    for acc in member.iter().skip(1) {
        let Some(d) = def_unit(vfs, acc) else { continue };
        let pmc = match (field(&d, "collision"), field(&d, "model")) {
            (Some(c), _) if !c.is_empty() => vfs.read(c.trim_start_matches('/')).ok().and_then(|b| collision::parse(&b).ok()),
            (_, Some(m)) if d.kind == "accessory_trailer_body_data" && !m.is_empty() => collision::load(vfs, m).ok().flatten(),
            _ => None,
        };
        let Some(pmc) = pmc else { continue };
        for shape in pmc.variants.iter().flat_map(|(_, s)| s) {
            let corners: Vec<[f32; 3]> = match &shape.form {
                Form::Box { size } => box_corners([size[0] / 2.0, size[1] / 2.0, size[2] / 2.0]),
                Form::Sphere { radius } => box_corners([*radius; 3]),
                Form::Cylinder { radius, depth } => box_corners([*radius, *radius, depth / 2.0]),
                Form::Capsule { radius, depth } => box_corners([*radius, *radius, depth / 2.0 + radius]),
                Form::Convex { piece } => pmc.pieces.get(*piece).map(|p| p.vertices.clone()).unwrap_or_default(),
            };
            for c in corners {
                let z = rotate_xyzw(shape.rotation, c)[2] + shape.position[2];
                rear = Some(rear.map_or(z, |r: f32| r.max(z)));
            }
        }
    }
    rear
}

fn box_corners(h: [f32; 3]) -> Vec<[f32; 3]> {
    (0..8).map(|i| [if i & 1 == 0 { -h[0] } else { h[0] }, if i & 2 == 0 { -h[1] } else { h[1] }, if i & 4 == 0 { -h[2] } else { h[2] }]).collect()
}

/// `v` turned by the (x, y, z, w) quaternion `q`.
fn rotate_xyzw([x, y, z, w]: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let u = [x, y, z];
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let t = cross(u, v).map(|c| 2.0 * c);
    let ut = cross(u, t);
    [v[0] + w * t[0] + ut[0], v[1] + w * t[1] + ut[1], v[2] + w * t[2] + ut[2]]
}

#[path = "save_buy.rs"]
pub mod buy; // a dealer truck from a stock offer file (save-dealer.md)

#[cfg(test)]
mod tests {
    use super::*;
    use wts_save::bsii::Value;
    use wts_save::profile::Profile;

    const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";

    /// p2's first job (OTS_TEST_PROFILE): stock took stones from aml_rail_str at Bakersfield on a
    /// `trailer.bottom_dump` with the desktop `volvo_vnl`; ours from the same slot must give the
    /// same window, load and parts.
    #[test]
    fn first_job_take_from_the_install_matches_stock() {
        let Ok(dir) = std::env::var("OTS_TEST_PROFILE") else { return };
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        let p = Profile::open(std::path::Path::new(&dir)).unwrap();
        let (Ok(mut g), Ok(after)) = (p.load_game("autosave_job"), p.load_game("autosave_drive")) else { return };
        let player = after.first("player").unwrap();
        let job = after.id(player, "current_job").unwrap().unwrap();
        let jb = after.block_of(&job).unwrap();
        let company = after.text(jb, "source_company").unwrap();
        let target = after.text(jb, "target_company").unwrap();
        let cargo = after.text(jb, "cargo").unwrap();
        let cb = g.block_of(&wts_save::text::parse_id(&company).unwrap()).unwrap();
        let slot = g
            .ids(cb, "job_offer")
            .unwrap()
            .iter()
            .position(|o| {
                let ob = g.block_of(o).unwrap();
                format!("company.volatile.{}", g.text(ob, "target").unwrap()) == target && g.text(ob, "cargo").unwrap() == cargo
            })
            .unwrap();
        // Stock's own spots and poses for this job, so the result can be loaded in the real game.
        let a = after.id(player, "assigned_vehicles").unwrap().unwrap();
        let ab = after.block_of(&a).unwrap();
        let Value::PlaceArr(tps) = after.get(ab, "stored_trailer_placements").unwrap().clone() else { panic!() };
        let (pos, rot) = wts_save::bsii::placement(&tps[0]);
        let medium = after.place(jb, "target_placement_medium").ok().filter(|p| p.pos[1] < 1e19);
        let t = TakeIn { company: &company, slot, now: after.int(jb, "start_time").unwrap() as u32, first_job_truck: Some("volvo_vnl"), targets: [Some(after.place(jb, "target_placement").unwrap()), medium, None], truck_pose: Some(after.place(ab, "stored_vehicle_placement").unwrap()), trailer_pose: Placement { pos, rot }, trailer_attached: true, tank_liters: 831.77, freight_market: false };
        let take = build(&vfs, &Rules::default(), &g, &t).unwrap();
        assert_eq!((take.time_lower_limit, take.time_upper_limit), (after.int(jb, "time_lower_limit").unwrap() as u32, after.int(jb, "time_upper_limit").unwrap() as u32));
        assert_eq!(take.trailer.len(), 6, "{:?}", take.trailer.iter().map(|u| (&u.kind, u.get("data_path"))).collect::<Vec<_>>());
        assert_eq!(take.trailer[0].get("cargo_mass").unwrap(), &["16100".to_string()]);
        let plate = &take.trailer[0].get("license_plate").unwrap()[0];
        assert!(plate.ends_with("|california\""), "{plate}");
        assert_eq!(take.truck.as_ref().unwrap()[0].get("odometer").unwrap(), &["0".to_string()]);
        assert_eq!(take.truck.as_ref().unwrap()[0].get("wheels_wear").unwrap().len(), 3, "7.1: volvo_vnl has 3 tires");
        assert_eq!(take.trailer[0].get("wheels_wear").unwrap().len(), 3);
        // The same slot as a quick job: the offer's company truck, used, with the 7.4 paint.
        let q = build(&vfs, &Rules::default(), &g, &TakeIn { first_job_truck: None, ..t.clone() }).unwrap();
        let qt = q.truck.as_ref().unwrap();
        let odo: u32 = qt[0].get("odometer").unwrap()[0].parse().unwrap();
        assert!((60_000..960_000).contains(&odo), "{odo}");
        assert!(!qt[0].get("wheels_wear").unwrap().is_empty());
        let id = g.take_job(&take).unwrap();
        assert!(matches!(g.get(g.first("player").unwrap(), "current_job").unwrap(), Value::Id(i) if *i == id));
        // OTS_TAKE_OUT=<dir>: a copy of the profile whose `quicksave` is this take, for the real game.
        if let Ok(w) = std::env::var("OTS_TAKE_OUT") {
            let w = std::path::PathBuf::from(w);
            let _ = std::fs::remove_dir_all(&w);
            copy_dir(std::path::Path::new(&dir), &w);
            Profile::open(&w).unwrap().write_game("quicksave", "autosave_job", &g, "ots take", 1796700000).unwrap();
        }
    }

    /// The livery stock wrote on five p1/p2 takes: the source's look when the family has it
    /// (ven_whs -> venture, though the target's gallon exists too), else the family default
    /// (bit_rd_grg's bitumen), else the variant's own (aml_rail_str's amlines on bottom_dump);
    /// paint outside `company_paint_job/` stays.
    #[test]
    fn trailer_look_matches_stock_takes() {
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        let paint = |p: &str| {
            let mut u = read_units(&format!("vehicle_paint_job_accessory : .p {{\n data_path: \"{p}\"\n}}\n")).unwrap();
            u.pop().unwrap()
        };
        let cases = [
            ("ven_whs", "gal_oil_ref", "/def/vehicle/trailer/scs_box/company_paint_job/default.sii", "/def/vehicle/trailer/scs_box/company_paint_job/venture.sii"),
            ("bit_rd_grg", "sg_whs", "/def/vehicle/trailer/scs_box/company_paint_job/default.sii", "/def/vehicle/trailer/scs_box/company_paint_job/default.sii"),
            ("aml_rail_str", "re_train", "/def/vehicle/trailer/bottom_dump/company_paint_job/white.sii", "/def/vehicle/trailer/bottom_dump/company_paint_job/white.sii"),
            ("frd_epw_svc", "tay_con_sit1", "/def/vehicle/trailer_owned/scs.gooseneck/paint_job/color.sii", "/def/vehicle/trailer_owned/scs.gooseneck/paint_job/color.sii"),
        ];
        for (src, dst, from, want) in cases {
            let mut units = vec![paint(from)];
            apply_look(&vfs, &mut units, src, dst);
            assert_eq!(field(&units[0], "data_path"), Some(want), "{src} -> {dst}");
        }
    }

    /// A log job on the stock log trailer gets its logs model, all units shown (7.3a).
    #[test]
    fn log_trailer_shows_its_logs() {
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        let (units, _) = job_chain(&vfs, "trailer.scs_log", "trailer_def.scs.log.single_40r.log_4", "cargo.logs", 20, 5, "california", None).unwrap();
        let acc = units.iter().find(|u| u.kind == "vehicle_cargo_accessory").expect("a load model");
        assert_eq!(field(acc, "loading_method"), Some("area_cylinder"));
        assert_eq!(field(acc, "models_count"), field(acc, "units_to_visualize"));
    }

    /// 7.3a worked capacities on the stock log bodies (one area 2.28 x 13.0, cylinder data 2.28, 2.2).
    #[test]
    fn cylinder_capacity_matches_the_worked_numbers() {
        let (a, c) = ([(2.28, 13.0)], [(2.28, 2.2)]);
        assert_eq!(cylinder_capacity(&a, &c, 0.4, 12.9, 1000), 32); // logs
        assert_eq!(cylinder_capacity(&a, &c, 0.3, 12.9, 1000), 59); // util_pole
        assert_eq!(cylinder_capacity(&a, &c, 1.0, 12.9, 1000), 5); // largetubes
        assert_eq!(cylinder_capacity(&a, &c, 0.4, 12.9, 7), 9); // stops after the row that reaches wanted
        assert_eq!(cylinder_capacity(&a, &c, 2.0, 12.9, 3), 0); // one piece per row: no fit
    }

    /// p1 save `1` keeps its triple's dollies and rear trailers in `player.slave_trailer_placements`:
    /// moving the truck (or setting the head trailer) must carry them along, layout unchanged.
    #[test]
    fn chain_poses_move_with_the_truck() {
        let Ok(dir) = std::env::var("OTS_TEST_PROFILE_P1") else { return };
        let Ok(mut g) = Profile::open(std::path::Path::new(&dir)).unwrap().load_game("1") else { return };
        let player = g.first("player").unwrap();
        let slaves = |g: &GameSave| match g.get(g.first("player").unwrap(), "slave_trailer_placements").unwrap() {
            Value::PlaceArr(a) => a.iter().map(|p| wts_save::bsii::placement(p).0).collect::<Vec<_>>(),
            _ => panic!(),
        };
        let before = slaves(&g);
        assert_eq!(before.len(), 4);
        let truck = g.place(player, "truck_placement").unwrap();
        let shift = [100.0, 0.0, -50.0];
        g.move_truck(Placement { pos: [truck.pos[0] + shift[0], truck.pos[1], truck.pos[2] + shift[2]], rot: truck.rot }).unwrap();
        for (a, b) in before.iter().zip(slaves(&g)) {
            assert!((b[0] - a[0] - shift[0]).abs() < 0.01 && (b[2] - a[2] - shift[2]).abs() < 0.01, "{a:?} -> {b:?}");
        }
        let head = g.place(player, "trailer_placement").unwrap();
        let moved = slaves(&g);
        g.set_trailer(Placement { pos: [head.pos[0] - shift[0], head.pos[1], head.pos[2] - shift[2]], rot: head.rot }, true).unwrap();
        for (a, b) in moved.iter().zip(slaves(&g)) {
            assert!((a[0] - b[0] - shift[0]).abs() < 0.01 && (a[2] - b[2] - shift[2]).abs() < 0.01, "{a:?} -> {b:?}");
        }
    }

    /// p1's job in save `1` (OTS_TEST_PROFILE_P1): 8 ins_panel on the flatbed triple
    /// `trailer.scs_flat_3`, `cargo_model_index` 1088. Our chain from the variant must give the same
    /// members, parts, loads and load models (7.2, 7.3).
    #[test]
    fn flatbed_triple_chain_matches_stock() {
        let Ok(dir) = std::env::var("OTS_TEST_PROFILE_P1") else { return };
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        let Ok(g) = Profile::open(std::path::Path::new(&dir)).unwrap().load_game("1") else { return };
        let all = read_units(&wts_save::text::to_text(&g.doc)).unwrap();
        let unit = |n: &str| all.iter().find(|u| u.name == n).unwrap().clone();
        // The summary ots loads from counts the whole chain's load: 8 x 3039.07 kg.
        let kg = g.summary().unwrap().job.unwrap().cargo_mass_kg;
        assert!((kg - 8.0 * 3039.07).abs() < 1.0, "chain load {kg}");
        let job = g.id(g.first("player").unwrap(), "current_job").unwrap().unwrap();
        let jb = g.block_of(&job).unwrap();
        let mut stock: Vec<Vec<TextUnit>> = vec![];
        let mut next = Some(g.text(jb, "company_trailer").unwrap());
        while let Some(n) = next.filter(|n| n != "null") {
            let t = unit(&n);
            let mut m = vec![t.clone()];
            m.extend(t.get("accessories").unwrap_or(&[]).iter().map(|a| unit(a)));
            next = field(&t, "slave_trailer").map(str::to_string);
            stock.push(m);
        }
        let (ours, articulated) = job_chain(&vfs, "trailer.scs_flat_3", "trailer_def.scs.flatbed.triple.flatbed", "cargo.ins_panel", 8, 1088, "montana", None).unwrap();
        assert!(articulated);
        assert_eq!(stock.len(), 5);
        let heads: Vec<&TextUnit> = ours.iter().filter(|u| u.kind == "trailer").collect();
        assert_eq!(heads.len(), 5);
        for (i, (o, s)) in heads.iter().zip(&stock).enumerate() {
            let ms = |u: &TextUnit| num(u, "cargo_mass").unwrap();
            assert!((ms(o) - ms(&s[0])).abs() < 0.1, "member {i} mass {} vs {}", ms(o), ms(&s[0]));
            assert_eq!(o.get("wheels_wear").map(|v| v.len()), s[0].get("wheels_wear").map(|v| v.len()), "member {i} wheels");
            let parts: Vec<&TextUnit> = o.get("accessories").unwrap().iter().map(|a| ours.iter().find(|u| &u.name == a).unwrap()).collect();
            assert_eq!(parts.len(), s.len() - 1, "member {i} parts");
            for (p, q) in parts.iter().zip(&s[1..]) {
                assert_eq!(p.kind, q.kind, "member {i}");
                assert_eq!(field(p, "data_path"), field(q, "data_path"), "member {i}");
                if p.kind == "vehicle_cargo_accessory" {
                    for k in ["models_count", "model_seed", "loading_method", "lashing_method", "lashing_gear_type"] {
                        assert_eq!(field(p, k), field(q, k), "member {i} {k}");
                    }
                    assert!((num(p, "units_to_visualize").unwrap() - num(q, "units_to_visualize").unwrap()).abs() < 1e-3);
                    assert_eq!(tuple(field(p, "model_dimensions").unwrap()), tuple(field(q, "model_dimensions").unwrap()));
                }
            }
        }
    }

    /// Writes OTS_TAKE_OUT (a copy of OTS_TEST_PROFILE, p2) whose `quicksave` takes the other
    /// Bakersfield offer as a quick job: the offer's company truck, used, and its trailer, at
    /// stock's first-job poses. For a real-game load check.
    #[test]
    #[ignore]
    fn quick_job_check_profile() {
        let (Ok(dir), Ok(out)) = (std::env::var("OTS_TEST_PROFILE"), std::env::var("OTS_TAKE_OUT")) else { return };
        let vfs = Vfs::open(std::path::Path::new(GAME)).unwrap();
        let p = Profile::open(std::path::Path::new(&dir)).unwrap();
        let (mut g, after) = (p.load_game("autosave_job").unwrap(), p.load_game("autosave_drive").unwrap());
        let player = after.first("player").unwrap();
        let jb = after.block_of(&after.id(player, "current_job").unwrap().unwrap()).unwrap();
        let company = after.text(jb, "source_company").unwrap();
        let cargo = after.text(jb, "cargo").unwrap();
        let cb = g.block_of(&wts_save::text::parse_id(&company).unwrap()).unwrap();
        let slot = g.ids(cb, "job_offer").unwrap().iter().position(|o| {
            let ob = g.block_of(o).unwrap();
            let t = g.text(ob, "target").unwrap();
            !t.is_empty() && g.text(ob, "cargo").unwrap() != cargo
        }).expect("another offer");
        let ab = after.block_of(&after.id(player, "assigned_vehicles").unwrap().unwrap()).unwrap();
        let Value::PlaceArr(tps) = after.get(ab, "stored_trailer_placements").unwrap().clone() else { panic!() };
        let (pos, rot) = wts_save::bsii::placement(&tps[0]);
        let t = TakeIn { company: &company, slot, now: after.int(jb, "start_time").unwrap() as u32, first_job_truck: None, targets: [None, None, None], truck_pose: Some(after.place(ab, "stored_vehicle_placement").unwrap()), trailer_pose: Placement { pos, rot }, trailer_attached: true, tank_liters: 800.0, freight_market: false };
        let take = build(&vfs, &Rules::default(), &g, &t).unwrap();
        println!("quick job: {} trailer units, articulated {}, truck units {}", take.trailer.len(), take.is_articulated, take.truck.as_ref().unwrap().len());
        g.take_job(&take).unwrap();
        let w = std::path::PathBuf::from(out);
        let _ = std::fs::remove_dir_all(&w);
        copy_dir(std::path::Path::new(&dir), &w);
        Profile::open(&w).unwrap().write_game("quicksave", "autosave_job", &g, "ots quick take", 1796700000).unwrap();
    }

    /// 14.1 step 2 [data]: the 53 ft dry van chassis (`collision: .../ch_53_f.pmc`) has z_rear 11.994 m.
    #[test]
    fn dry_van_rear_is_its_collision_box_end() {
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        fn find(vfs: &Vfs, dir: &str, name: &str) -> Option<String> {
            let (files, dirs) = vfs.list(dir);
            files.iter().find(|f| f.as_str() == name).map(|f| format!("{dir}/{f}")).or_else(|| dirs.iter().find_map(|d| find(vfs, &format!("{dir}/{d}"), name)))
        }
        let path = find(&vfs, "def/vehicle/trailer/scs_box", "dry_53_f.sii").expect("dry_53_f.sii in the install");
        let member = read_units(&format!("trailer : .t {{\n}}\nvehicle_accessory : .c {{\n data_path: \"/{path}\"\n}}\n")).unwrap();
        let z = trailer_rear_z(&vfs, &member).expect("a collision box");
        assert!((z - 11.994).abs() < 0.002, "{z}");
        // The test point is that far behind the origin along the trailer's back (+z).
        let p = wts_save::game::rear_point([10.0, 0.0, 20.0], [1.0, 0.0, 0.0, 0.0], z);
        assert!((p[2] - (20.0 + f64::from(z))).abs() < 1e-3 && (p[0] - 10.0).abs() < 1e-6);
    }

    /// 13.2: stock qj1 started at Unix second 1796724322 (seed 0xB362C1C0). Its generator made 12
    /// California trailer plates, then the job trailer `1GL8722`, two more trailers, then the company
    /// truck `VP07621`. Needs the install (`GAME`).
    #[test]
    fn plate_stream_matches_stock_qj1() {
        assert_eq!(PlateRng::from_start_time(1_796_724_322), PlateRng::seeded(0xB362_C1C0));
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        let trailer = PlateUnit::of(&vfs, "california", "trailer").unwrap();
        let truck = PlateUnit::of(&vfs, "california", "truck").unwrap();
        let mut rng = PlateRng::from_start_time(1_796_724_322);
        let trailers: Vec<String> = (0..15).map(|_| plate_from(&trailer, &mut rng, |_| false)).collect();
        assert_eq!(trailers[12], "1GL8722", "{trailers:?}");
        assert_eq!(plate_from(&truck, &mut rng, |_| false), "VP07621");
        // A clash redraws the whole text from the continuing stream.
        let mut a = PlateRng::seeded(7);
        let first = plate_from(&trailer, &mut a.clone(), |_| false);
        assert_ne!(plate_from(&trailer, &mut a, |p| p == first), first);
    }

    /// OTS_TEST_QJ1 (the qj1 check profile): stock took the Bakersfield gal_oil_svc frac_tank
    /// quick job to gal_oil_ref Los Angeles at minute 693 (`autosave`); `autosave_job_1` is the
    /// save just before. Our take of the same slot must match stock's window, load model, truck and
    /// trailer parts.
    #[test]
    fn quick_take_matches_stock_qj1() {
        let Ok(dir) = std::env::var("OTS_TEST_QJ1") else { return };
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        let p = Profile::open(std::path::Path::new(&dir)).unwrap();
        let (mut g, after) = (p.load_game("autosave_job_1").unwrap(), p.load_game("autosave").unwrap());
        let all = read_units(&wts_save::text::to_text(&after.doc)).unwrap();
        let unit = |n: &str| all.iter().find(|u| u.name == n).unwrap().clone();
        let pj = all.iter().find(|u| u.kind == "player_job").expect("stock player_job");
        let company = field(pj, "source_company").unwrap().to_string();
        let target = field(pj, "target_company").unwrap().to_string();
        let cargo = field(pj, "cargo").unwrap().to_string();
        let cb = g.block_of(&wts_save::text::parse_id(&company).unwrap()).unwrap();
        let slot = g.ids(cb, "job_offer").unwrap().iter().position(|o| {
            let ob = g.block_of(o).unwrap();
            format!("company.volatile.{}", g.text(ob, "target").unwrap()) == target && g.text(ob, "cargo").unwrap() == cargo
        }).expect("the stock slot");
        let player = after.first("player").unwrap();
        // Stock's poses for this take: this save keeps them in the assigned record (stored layout).
        let ab = after.block_of(&after.id(player, "assigned_vehicles").unwrap().unwrap()).unwrap();
        let Value::PlaceArr(tps) = after.get(ab, "stored_trailer_placements").unwrap().clone() else { panic!() };
        let (pos, rot) = wts_save::bsii::placement(&tps[0]);
        let t = TakeIn { company: &company, slot, now: num(pj, "start_time").unwrap() as u32, first_job_truck: None, targets: [None, None, None], truck_pose: Some(after.place(ab, "stored_vehicle_placement").unwrap()), trailer_pose: Placement { pos, rot }, trailer_attached: true, tank_liters: 800.0, freight_market: false };
        let take = build(&vfs, &Rules::default(), &g, &t).unwrap();
        let stock_truck = unit(field(pj, "company_truck").unwrap());
        let stock_trailer = unit(field(pj, "company_trailer").unwrap());
        let parts = |u: &TextUnit| -> Vec<(String, Option<String>)> { u.get("accessories").unwrap_or(&[]).iter().map(|a| { let x = unit(a); (x.kind.clone(), field(&x, "data_path").map(str::to_string)) }).collect() };
        let ours_parts = |units: &[TextUnit]| -> Vec<(String, Option<String>)> { units[0].get("accessories").unwrap_or(&[]).iter().map(|a| { let x = units.iter().find(|u| &u.name == a).unwrap(); (x.kind.clone(), field(x, "data_path").map(str::to_string)) }).collect() };
        let qt = take.truck.as_ref().unwrap();
        // Text saves write some floats as `&<bits>`.
        let fl = |u: &TextUnit, k: &str| -> f32 {
            let s = field(u, k).unwrap();
            s.strip_prefix('&').map_or_else(|| s.parse().unwrap(), |h| f32::from_bits(u32::from_str_radix(h, 16).unwrap()))
        };
        assert_eq!((take.time_lower_limit, take.time_upper_limit), (fl(pj, "time_lower_limit") as u32, fl(pj, "time_upper_limit") as u32));
        assert_eq!(take.cargo_model_index, fl(pj, "cargo_model_index") as u32);
        assert!((take.last_reported_fuel - fl(pj, "last_reported_fuel")).abs() < 0.1, "fuel {} vs {}", take.last_reported_fuel, fl(pj, "last_reported_fuel"));
        for k in ["odometer", "integrity_odometer"] {
            assert_eq!(field(&qt[0], k), field(&stock_truck, k), "truck {k}");
        }
        assert!((fl(&qt[0], "fuel_relative") - fl(&stock_truck, "fuel_relative")).abs() < 1e-5);
        assert_eq!(qt[0].get("wheels_wear").map(<[String]>::len), stock_truck.get("wheels_wear").map(<[String]>::len));
        assert!((fl(&take.trailer[0], "cargo_mass") - fl(&stock_trailer, "cargo_mass")).abs() < 0.01);
        assert_eq!(field(&take.trailer[0], "trailer_definition"), field(&stock_trailer, "trailer_definition"));
        assert_eq!(ours_parts(qt), parts(&stock_truck), "truck parts");
        assert_eq!(ours_parts(&take.trailer), parts(&stock_trailer), "trailer parts");
        // 11.3 A: the company-truck paint (11.1, h = take_seed of the four strings).
        let ours_paint = qt.iter().find(|u| u.kind == "vehicle_paint_job_accessory").unwrap();
        let stock_paint = stock_truck.get("accessories").unwrap().iter().map(|a| unit(a)).find(|u| u.kind == "vehicle_paint_job_accessory").unwrap();
        for k in ["base_color", "base_color_locked", "flake_color", "flip_color"] {
            println!("paint {k}: ours {:?} stock {:?}", ours_paint.get(k), stock_paint.get(k));
        }
        let rgb = |u: &TextUnit| -> Vec<f32> {
            field(u, "base_color").unwrap().trim_matches(|c| c == '(' || c == ')').split(',').map(|s| {
                let s = s.trim();
                s.strip_prefix('&').map_or_else(|| s.parse().unwrap(), |h| f32::from_bits(u32::from_str_radix(h, 16).unwrap()))
            }).collect()
        };
        assert_eq!(rgb(ours_paint), rgb(&stock_paint), "11.3 A paint");
        // In the save, every paint part reads as stock's: flake and flip never zero.
        g.take_job(&take).unwrap();
        let saved = read_units(&wts_save::text::to_text(&g.doc)).unwrap();
        let zero = saved.iter().filter(|u| u.kind == "vehicle_paint_job_accessory").filter(|u| field(u, "flake_color") == Some("(0, 0, 0)") || field(u, "flip_color") == Some("(0, 0, 0)")).count();
        assert_eq!(zero, 0, "paint parts with no flake or flip colour");
        // OTS_TAKE_OUT=<dir>: a copy of qj1 whose `quicksave` is our take, for the real game.
        if let Ok(w) = std::env::var("OTS_TAKE_OUT") {
            let w = std::path::PathBuf::from(w);
            let _ = std::fs::remove_dir_all(&w);
            copy_dir(std::path::Path::new(&dir), &w);
            Profile::open(&w).unwrap().write_game("quicksave", "autosave_job_1", &g, "ots frac take", 1796700000).unwrap();
        }
    }

    /// 12.2 on p1's `autosave_job` (no job): a Freight Market take adds the job and the
    /// offer's trailer but no truck; the record keeps its truck, gets the trailer uncoupled, and
    /// `driving_time` and `assigned_vehicles_mode` stay.
    #[test]
    fn freight_market_take_keeps_the_own_truck() {
        let Ok(dir) = std::env::var("OTS_TEST_PROFILE_P1") else { return };
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        let Ok(mut g) = Profile::open(std::path::Path::new(&dir)).unwrap().load_game("autosave_job") else { return };
        // No profile in reach owns a truck (p1, p2: `trucks: 0`); the fuel rule is checked only when one drives.
        let own = g.driven_truck_fuel().unwrap();
        let player = g.first("player").unwrap();
        let before = (g.all("vehicle").len(), g.get(player, "driving_time").unwrap().clone(), g.get(player, "assigned_vehicles_mode").ok().cloned());
        // The first offer that builds from the base install (p1 is modded: some cargo is not in it).
        let take = g
            .all("company")
            .into_iter()
            .flat_map(|cb| (0..g.ids(cb, "job_offer").map_or(0, |o| o.len())).map(move |s| (cb, s)))
            .find_map(|(cb, slot)| {
                let wts_save::bsii::Block::Unit(u) = &g.doc.blocks[cb] else { return None };
                let company = u.id.to_string();
                let pose = Placement { pos: [1.0, 2.0, 3.0], rot: [1.0, 0.0, 0.0, 0.0] };
                let t = TakeIn { company: &company, slot, now: g.game_time().unwrap(), first_job_truck: None, targets: [None, None, None], truck_pose: Some(pose), trailer_pose: pose, trailer_attached: true, tank_liters: 500.0, freight_market: true };
                build(&vfs, &Rules::default(), &g, &t).ok()
            })
            .expect("an offer that builds");
        assert!(take.truck.is_none() && take.truck_pose.is_none() && !take.trailer_attached);
        match own {
            Some((rel, _)) => assert!(take.last_reported_fuel > 0.0 && take.last_reported_fuel <= 2000.0 * rel + 1e-3, "{}", take.last_reported_fuel),
            None => assert_eq!(take.last_reported_fuel, 0.0),
        }
        let job = g.take_job(&take).unwrap();
        let player = g.first("player").unwrap();
        assert_eq!((g.all("vehicle").len(), g.get(player, "driving_time").unwrap().clone(), g.get(player, "assigned_vehicles_mode").ok().cloned()), before);
        let jb = g.block_of(&job).unwrap();
        assert_eq!(g.text(jb, "company_truck").unwrap_or_default(), "null");
        assert_eq!(g.driven_truck_fuel().unwrap().is_some(), own.is_some(), "the record keeps its truck");
    }

    /// 12.3 + 12.5 on p1's save `1`: stock loaded its flatbed triple with 8 ins_panel (model index
    /// 1088). Detach the job, take it again from the Cargo Market (the load models go), load at the
    /// pickup: the members' masses and load models come back as stock wrote them.
    #[test]
    fn pickup_load_rebuilds_stock_cargo_on_the_own_chain() {
        let Ok(dir) = std::env::var("OTS_TEST_PROFILE_P1") else { return };
        let Ok(vfs) = Vfs::open(std::path::Path::new(GAME)) else { return };
        let Ok(mut g) = Profile::open(std::path::Path::new(&dir)).unwrap().load_game("1") else { return };
        let snapshot = |g: &GameSave| {
            let all = read_units(&wts_save::text::to_text(&g.doc)).unwrap();
            let mut out = vec![];
            let player = all.iter().find(|u| u.kind == "player").unwrap();
            let rec = field(player, "assigned_trailer").filter(|t| *t != "null").map(str::to_string);
            let mut next = rec.or_else(|| {
                let pv = all.iter().find(|u| Some(u.name.as_str()) == field(player, "assigned_vehicles"))?;
                field(pv, "trailer").map(str::to_string)
            });
            while let Some(n) = next.filter(|n| n != "null") {
                let t = all.iter().find(|u| u.name == n).unwrap().clone();
                let acc = t.get("accessories").unwrap_or(&[]).iter().filter_map(|a| all.iter().find(|u| &u.name == a)).find(|u| u.kind == "vehicle_cargo_accessory").cloned();
                let keys = ["data_path", "models_count", "model_seed", "loading_method", "lashing_method", "units_to_visualize"];
                out.push((num(&t, "cargo_mass").unwrap_or(-1.0), acc.map(|a| keys.iter().map(|k| field(&a, k).map(str::to_string)).collect::<Vec<_>>())));
                next = field(&t, "slave_trailer").map(str::to_string);
            }
            out
        };
        let stock = snapshot(&g);
        assert_eq!(stock.len(), 5);
        assert!(stock.iter().filter(|(_, a)| a.is_some()).count() >= 3, "{stock:?}");
        let player = g.first("player").unwrap();
        let job = g.id(player, "current_job").unwrap().unwrap();
        let jb = g.block_of(&job).unwrap();
        let (company, target, cargo) = (g.text(jb, "source_company").unwrap(), g.text(jb, "target_company").unwrap(), g.text(jb, "cargo").unwrap());
        let (units, seed) = (g.int(jb, "units_count").unwrap() as u32, g.int(jb, "cargo_model_index").unwrap() as u32);
        g.set(player, "current_job", wts_save::bsii::Value::Id(wts_save::bsii::Id::Named(vec![]))).unwrap();
        let spot = Placement { pos: [0.0, 0.0, 0.0], rot: [1.0, 0.0, 0.0, 0.0] };
        let now = g.game_time().unwrap();
        let t = wts_save::game::CargoTake { company, seed_index: 0, new_seed: now + 500, now, cargo: cargo.clone(), target, units_count: units, fill_ratio: 1.0, planned_distance_km: 100, urgency: 0, ferry_time: 0, ferry_price: 0, time_lower_limit: now + 100, time_upper_limit: now + 400, cargo_model_index: seed, is_articulated: true, last_reported_fuel: 100.0, source_placement: spot, targets: [None, None, None], reserved_slot: None };
        g.take_cargo_market(&t).unwrap();
        assert!(snapshot(&g).iter().all(|(_, a)| a.is_none()), "no load model between take and pickup");
        let loads = pickup_loads(&vfs, &g, &cargo, units, seed).unwrap();
        // 14.2: a key load skips L minutes; driving time does not move; autopark marks the job.
        let player = g.first("player").unwrap();
        let driving = g.int(player, "driving_time").ok();
        g.set_dynamic_loading(true).unwrap();
        g.finish_pickup(&loads, 37, true).unwrap();
        assert_eq!(g.game_time().unwrap(), now + 37);
        let player = g.first("player").unwrap();
        assert_eq!(g.int(player, "driving_time").ok(), driving);
        assert_eq!(g.int(player, "flags").unwrap_or(0) & 0x80_0000, 0, "dynamic loading flag cleared");
        let jb = g.block_of(&g.id(player, "current_job").unwrap().unwrap()).unwrap();
        assert!(matches!(g.get(jb, "autoload_used"), Ok(wts_save::bsii::Value::Bool(1))));
        let ours = snapshot(&g);
        for (i, (o, s)) in ours.iter().zip(&stock).enumerate() {
            assert!((o.0 - s.0).abs() < 0.1, "member {i} mass {} vs {}", o.0, s.0);
            let (oa, sa) = (o.1.as_ref().map(|v| v[..5].to_vec()), s.1.as_ref().map(|v| v[..5].to_vec()));
            assert_eq!(oa, sa, "member {i} load model");
        }
    }

    /// Writes OTS_TAKE_OUT (a copy of OTS_TEST_OWNPROF, a stock profile that owns a truck, slot 7)
    /// whose `quicksave` has the own truck pulling the first `trailer.scs_flat_2` offer (a double),
    /// coupled, as a Freight Market take. For a real-game check of a chain written by ots.
    #[test]
    #[ignore]
    fn double_on_own_truck_check_profile() {
        let (Ok(dir), Ok(out)) = (std::env::var("OTS_TEST_OWNPROF"), std::env::var("OTS_TAKE_OUT")) else { return };
        let vfs = Vfs::open(std::path::Path::new(GAME)).unwrap();
        let mut g = Profile::open(std::path::Path::new(&dir)).unwrap().load_game("7").unwrap();
        let all = read_units(&wts_save::text::to_text(&g.doc)).unwrap();
        let one = |u: &TextUnit, k: &str| u.get(k).and_then(|v| v.first()).cloned().unwrap_or_default();
        let offer_ok = |n: &String| {
            all.iter().find(|u| &u.name == n).is_some_and(|o| one(o, "trailer_variant") == "trailer.scs_flat_2" && !one(o, "target").trim_matches('"').is_empty())
        };
        let (company, slot): (String, usize) = all
            .iter()
            .filter(|u| u.kind == "company")
            .find_map(|c| c.get("job_offer").unwrap_or_default().iter().position(offer_ok).map(|s| (c.name.clone(), s)))
            .expect("a scs_flat_2 offer");
        let truck = g.summary().unwrap().truck.expect("a truck pose");
        // The hitch pose of a single trailer; stock re-seats an attached trailer on the hitch (save-dealer.md 8c).
        // R * (0, 0, 5.03) is 5.03 x the third column of the rotation matrix.
        let [w, x, y, z] = truck.rot.map(f64::from);
        let back = [2.0 * (x * z + w * y) * 5.03, 2.0 * (y * z - w * x) * 5.03, (1.0 - 2.0 * (x * x + y * y)) * 5.03];
        let trailer_pose = Placement { pos: [truck.pos[0] + back[0], truck.pos[1] + back[1], truck.pos[2] + back[2]], rot: truck.rot };
        let now = g.game_time().unwrap();
        let t = TakeIn { company: &company, slot, now, first_job_truck: None, targets: [None, None, None], truck_pose: None, trailer_pose, trailer_attached: true, tank_liters: 800.0, freight_market: true };
        let take = build(&vfs, &Rules::default(), &g, &t).unwrap();
        println!("double: {company} slot {slot}, {} trailer units, articulated {}", take.trailer.len(), take.is_articulated);
        g.take_job(&take).unwrap();
        let w = std::path::PathBuf::from(out);
        let _ = std::fs::remove_dir_all(&w);
        copy_dir(std::path::Path::new(&dir), &w);
        Profile::open(&w).unwrap().write_game("quicksave", "7", &g, "ots double take", 1796700000).unwrap();
    }

    fn copy_dir(a: &std::path::Path, b: &std::path::Path) {
        std::fs::create_dir_all(b).unwrap();
        for e in std::fs::read_dir(a).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() { copy_dir(&e.path(), &b.join(e.file_name())) } else { std::fs::copy(e.path(), b.join(e.file_name())).unwrap(); }
        }
    }
}
