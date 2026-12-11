//! Checks on a stock profile copied from a player's install (`OTS_TEST_PROFILE=<profile folder>`;
//! skipped when unset). Nothing is written to the folder.
use wts_save::bsii::{Block, Value};
use wts_save::game::{DeliveryResult, GameSave, ProfitEntry};
use wts_save::profile::Profile;

/// The job's delivery_log entry carries the job's own fields (save-delivery.md 2) and appends as a
/// counted delivery.
#[test]
fn job_log_entry_reads_the_job() {
    let Ok(dir) = std::env::var("OTS_TEST_PROFILE") else { return };
    let mut g: GameSave = Profile::open(std::path::Path::new(&dir)).unwrap().load_game("autosave").unwrap();
    let r = DeliveryResult { xp: 120, pay: 877, pay_before: 900, cargo_damage: 0.0125, parking: 1, teleported: false };
    let Some(e) = g.job_log_entry(&r).unwrap() else { return };
    let p = &e.0;
    println!("{p:?}");
    assert_eq!(p.len(), 24);
    assert!(p[1].starts_with("company.volatile.") && p[2].starts_with("company.volatile."));
    assert!(p[3].starts_with("cargo."));
    assert_eq!((p[4].as_str(), p[5].as_str(), p[7].as_str(), p[13].as_str()), ("120", "877", "0.013", "900"));
    assert!(p[16].starts_with("vehicle."), "truck id {}", p[16]);
    assert!(["quick", "compn"].contains(&p[18].as_str()));
    assert_eq!(p[12], if p[18] == "quick" { "1" } else { "0" });
    assert!(p[22].contains('.'));
    let before = g.summary().unwrap();
    assert!(g.add_delivery_log_entry(e.0.clone(), true).unwrap());
    assert!(g.finish_delivered_job(false).unwrap());
    assert!(g.summary().unwrap().job.is_none() && before.job.is_some());
}

fn copy_dir(a: &std::path::Path, b: &std::path::Path) {
    std::fs::create_dir_all(b).unwrap();
    for e in std::fs::read_dir(a).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() { copy_dir(&e.path(), &b.join(e.file_name())) } else { std::fs::copy(e.path(), b.join(e.file_name())).unwrap(); }
    }
}

/// A save written over an older slot takes its info.sii from the source save (dependencies,
/// explored ratio; save-delivery.md 10.5) and mirrors the game's counts (save-format.md 1.5).
#[test]
fn info_sii_comes_from_the_source_and_mirrors_the_save() {
    let Ok(dir) = std::env::var("OTS_TEST_PROFILE") else { return };
    let tmp = std::env::temp_dir().join(format!("ots_info_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    copy_dir(std::path::Path::new(&dir), &tmp);
    let p = Profile::open(&tmp).unwrap();
    let mut g = p.load_game("autosave").unwrap();
    let info = |slot: &str| {
        let d = wts_save::container::decode(&std::fs::read(tmp.join("save").join(slot).join("info.sii")).unwrap()).unwrap();
        String::from_utf8_lossy(&d.bytes).lines().map(|l| l.trim().to_string()).filter(|l| l.starts_with("info_explored_ratio") || l.starts_with("info_visited_cities") || l.starts_with("dependencies:")).collect::<Vec<_>>()
    };
    let src = info("autosave");
    g.finish_delivered_job(false).unwrap();
    // An older slot (another autosave) is overwritten: its own info.sii must not leak through.
    let target = p.saves().iter().map(|s| s.slot.clone()).find(|s| s != "autosave").unwrap_or_else(|| "autosave_drive_9".into());
    p.write_game(&target, "autosave", &g, "", 1).unwrap();
    let out = info(&target);
    let ratio = |v: &[String]| v.iter().find(|l| l.starts_with("info_explored_ratio")).cloned();
    assert_eq!(ratio(&out), ratio(&src));
    let visited = g.info_counts().unwrap()[0];
    if let Some(v) = visited {
        assert!(out.contains(&format!("info_visited_cities: {v}")), "{out:?}");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

/// `stats_data` lengths of every `profit_log`, and the values of the last entry of each.
fn profit_logs(g: &GameSave) -> Vec<(usize, Option<Vec<Value>>)> {
    let entry = |id: &wts_save::bsii::Id| {
        g.doc.blocks.iter().find_map(|b| match b {
            Block::Unit(u) if &u.id == id => Some(u.values.clone()),
            _ => None,
        })
    };
    g.all("profit_log")
        .into_iter()
        .map(|b| match g.get(b, "stats_data").unwrap() {
            Value::IdArr(a) => (a.len(), a.last().and_then(entry)),
            _ => (0, None),
        })
        .collect()
}

/// A delivery's profit entry goes to the HQ garage and its player driver (save-delivery.md 11.1),
/// survives the BSII round trip, and the driver log drops entries older than its history_age.
#[test]
fn profit_entry_goes_to_the_hq_garage_and_driver() {
    let Ok(dir) = std::env::var("OTS_TEST_PROFILE") else { return };
    let mut g: GameSave = Profile::open(std::path::Path::new(&dir)).unwrap().load_game("autosave").unwrap();
    let before = profit_logs(&g);
    let day = g.game_time().unwrap() / 1440;
    let e = ProfitEntry { revenue: 877, fuel: 0, distance: 345, on_job: true, cargo_count: 12 };
    assert_eq!(g.add_profit_entry(e).unwrap(), 2, "quick-job truck: driver and HQ garage only");
    let g = GameSave::new(wts_save::bsii::Document::parse(&g.doc.to_bytes()).unwrap());
    let after = profit_logs(&g);
    assert_eq!(before.len(), after.len());
    let want = [Value::I64(877), Value::I64(0), Value::I64(0), Value::I64(0), Value::U32(345), Value::Bool(1), Value::U32(12)];
    let mut grown = 0;
    for (b, a) in before.iter().zip(&after) {
        if a.1 == b.1 {
            continue;
        }
        let v = a.1.as_ref().unwrap();
        assert_eq!(&v[..7], &want[..], "entry values");
        assert_eq!(v[12], Value::U32(day));
        assert!(a.0 <= b.0 + 1);
        grown += 1;
    }
    assert_eq!(grown, 2);
}

/// Cancel on stock saves (save-delivery.md 7): refused on the first job; otherwise the HQ garage's
/// profit log gets one entry of -fine and the money drops by the fine.
#[test]
fn cancel_on_stock_saves() {
    for var in ["OTS_TEST_PROFILE", "OTS_TEST_PROFILE_P1"] {
        let Ok(dir) = std::env::var(var) else { continue };
        let p = Profile::open(std::path::Path::new(&dir)).unwrap();
        for s in p.saves() {
            let Ok(mut g) = p.load_game(&s.slot) else { continue };
            let Some(job) = g.summary().unwrap().job else { continue };
            let _ = job;
            let player = g.first("player").unwrap();
            let first = g.int(player, "flags").unwrap() & 8 == 0;
            let money = g.summary().unwrap().money;
            let hq = g.text(player, "hq_city").unwrap();
            let garage = g.all("garage").into_iter().find(|&b| matches!(&g.doc.blocks[b], Block::Unit(u) if u.id.to_string() == format!("garage.{hq}"))).unwrap();
            let log = g.block_of(&g.id(garage, "profit_log").unwrap().unwrap()).unwrap();
            let n = g.ids(log, "stats_data").unwrap().len();
            let done = g.cancel_job(12000, false).unwrap();
            assert_eq!(done, !first, "{var} {}", s.slot);
            if first {
                continue;
            }
            assert_eq!(g.summary().unwrap().money, money - 12000);
            assert!(g.summary().unwrap().job.is_none());
            let log = g.block_of(&g.id(g.all("garage").into_iter().find(|&b| matches!(&g.doc.blocks[b], Block::Unit(u) if u.id.to_string() == format!("garage.{hq}"))).unwrap(), "profit_log").unwrap().unwrap()).unwrap();
            let ids = g.ids(log, "stats_data").unwrap();
            assert!(ids.len() <= n + 1 && !ids.is_empty());
            let last = g.block_of(ids.last().unwrap()).unwrap();
            assert_eq!(g.int(last, "revenue").unwrap(), -12000, "{var} {}", s.slot);
            assert_eq!(g.int(last, "cargo_count").unwrap(), 0);
            println!("{var} {}: cancelled, garage log {n} -> {}", s.slot, ids.len());
        }
    }
}

/// Job fuel sampling (save-delivery.md 11.2) on the stock job: burning fuel grows `fuel_consumed`
/// by the drop, a refuel only raises `last_reported_fuel`; the truck's `fuel_relative` follows.
#[test]
fn fuel_sample_on_the_stock_job() {
    let Ok(dir) = std::env::var("OTS_TEST_PROFILE") else { return };
    let mut g: GameSave = Profile::open(std::path::Path::new(&dir)).unwrap().load_game("autosave").unwrap();
    let player = g.first("player").unwrap();
    let Some(job) = g.id(player, "current_job").unwrap() else { return };
    let job = g.block_of(&job).unwrap();
    let f = |g: &GameSave, b: usize, n: &'static str| match g.get(b, n).unwrap() { Value::F32(x) => f32::from_bits(*x), v => panic!("{n} {v:?}") };
    let (used0, last0) = (f(&g, job, "fuel_consumed"), f(&g, job, "last_reported_fuel"));
    // p2's tank sum is 833 litres in every save of this job (11.2 measured).
    assert!((used0 + last0 - 833.0).abs() < 0.01, "{used0} + {last0}");
    assert!(g.set_fuel(0.5, 833.0).unwrap());
    let job = g.block_of(&g.id(g.first("player").unwrap(), "current_job").unwrap().unwrap()).unwrap();
    assert!((f(&g, job, "last_reported_fuel") - 416.5).abs() < 1e-3);
    assert!((f(&g, job, "fuel_consumed") - (used0 + last0 - 416.5)).abs() < 1e-3);
    let used = f(&g, job, "fuel_consumed");
    assert!(g.set_fuel(1.0, 833.0).unwrap());
    assert_eq!(f(&g, job, "fuel_consumed"), used);
    assert!((f(&g, job, "last_reported_fuel") - 833.0).abs() < 1e-3);
}

/// A delivery unlocks Quick Jobs (first-job.md 4.3): `jobs.quick` leaves the locked-screen list and
/// nothing else in it changes.
#[test]
fn delivery_unlocks_quick_jobs() {
    let Ok(dir) = std::env::var("OTS_TEST_PROFILE") else { return };
    let mut g: GameSave = Profile::open(std::path::Path::new(&dir)).unwrap().load_game("autosave").unwrap();
    let list = |g: &GameSave| match g.get(g.first("economy").unwrap(), "screen_access_list").unwrap() { Value::StrArr(a) => a.clone(), v => panic!("{v:?}") };
    let before = list(&g);
    assert!(before.iter().any(|s| s == "jobs.quick"));
    assert!(g.finish_delivered_job(false).unwrap());
    let after = list(&g);
    assert_eq!(after, before.into_iter().filter(|s| s != "jobs.quick").collect::<Vec<_>>());
}

/// A Cargo Market take (save-job-take.md 12.3) on p1's save `1` (flatbed triple, 8 panels shown) with its job detached, so the
/// coupled trailer stands in for an own one: only a `player_job` is added (not loaded, no company
/// vehicles), the seed is replaced at its index, the trailer loses its load model but keeps its mass,
/// and the save still writes and reads back.
#[test]
fn cargo_market_take_adds_only_the_job() {
    use wts_save::bsii::Id;
    use wts_save::game::{cargo_load_minutes, CargoTake, Placement};
    let Ok(dir) = std::env::var("OTS_TEST_PROFILE_P1") else { return };
    let mut g: GameSave = Profile::open(std::path::Path::new(&dir)).unwrap().load_game("1").unwrap();
    let player = g.first("player").unwrap();
    g.set(player, "current_job", Value::Id(Id::Named(vec![]))).unwrap();
    let models = g.all("vehicle_cargo_accessory").len();
    assert!(models > 0, "p1's chain shows its panels");
    let (vehicles, trailers, jobs) = (g.all("vehicle").len(), g.all("trailer").len(), g.all("player_job").len());
    let (cb, company) = g
        .all("company")
        .into_iter()
        .find_map(|cb| {
            let n = match g.get(cb, "cargo_offer_seeds") { Ok(Value::U32Arr(a)) => a.len(), Ok(Value::I32Arr(a)) => a.len(), _ => 0 };
            match &g.doc.blocks[cb] { Block::Unit(u) if n > 0 => Some((cb, u.id.to_string())), _ => None }
        })
        .expect("a company with cargo seeds");
    let _ = cb;
    let cid = wts_save::text::parse_id(&company).unwrap();
    let seeds = |g: &GameSave| match g.get(g.block_of(&cid).unwrap(), "cargo_offer_seeds").unwrap() { Value::U32Arr(a) => a.iter().map(|&x| i64::from(x)).collect::<Vec<_>>(), Value::I32Arr(a) => a.iter().map(|&x| i64::from(x)).collect(), v => panic!("{v:?}") };
    let before = seeds(&g);
    let now = g.game_time().unwrap();
    let load = cargo_load_minutes(20, 30.0);
    assert_eq!(load, 10, "12.4: 20 units x 30 s");
    let spot = Placement { pos: [10.0, 1.0, -20.0], rot: [1.0, 0.0, 0.0, 0.0] };
    let t = CargoTake { company: company.clone(), seed_index: 0, new_seed: now + 900, now, cargo: "cargo.ins_panel".into(), target: company.clone(), units_count: 20, fill_ratio: 1.0, planned_distance_km: 120, urgency: 1, ferry_time: 0, ferry_price: 0, time_lower_limit: now + 200 + load, time_upper_limit: now + 600 + load, cargo_model_index: before[0] as u32, is_articulated: true, last_reported_fuel: 300.0, source_placement: spot, targets: [Some(spot), None, None], reserved_slot: None };
    let job = g.take_cargo_market(&t).unwrap();
    assert_eq!((g.all("vehicle").len(), g.all("trailer").len(), g.all("player_job").len()), (vehicles, trailers, jobs + 1));
    assert_eq!(g.all("vehicle_cargo_accessory").len(), 0, "step 13: no visible cargo until the pickup");
    let mut want = before.clone();
    want[0] = i64::from(now + 900);
    assert_eq!(seeds(&g), want);
    let jb = g.block_of(&job).unwrap();
    assert!(matches!(g.get(jb, "is_cargo_market_job").unwrap(), Value::Bool(1)));
    assert!(matches!(g.get(jb, "is_trailer_loaded").unwrap(), Value::Bool(0)));
    assert!(matches!(g.get(jb, "autoload_used").unwrap(), Value::Bool(0)));
    assert_eq!(g.place(jb, "source_placement").unwrap().pos, spot.pos);
    assert!(g.id(jb, "company_trailer").unwrap().is_none() && g.id(jb, "company_truck").unwrap().is_none());
    let back = GameSave::new(wts_save::bsii::Document::parse(&g.doc.to_bytes()).unwrap());
    assert!(back.id(back.first("player").unwrap(), "current_job").unwrap().is_some());
}

/// Timings on p1's biggest save (release): load, binary encode, text encode, text read.
#[test]
#[ignore]
// save-format-complete SFC-6, S14b: save timing under load (stock-profile gated).
fn save_timings_p1() {
    let Ok(dir) = std::env::var("OTS_TEST_PROFILE_P1") else { return };
    let p = Profile::open(std::path::Path::new(&dir)).unwrap();
    let t = std::time::Instant::now();
    let g = p.load_game("1").unwrap();
    let load = t.elapsed();
    let t = std::time::Instant::now();
    let bytes = g.doc.to_bytes();
    let enc = t.elapsed();
    let t = std::time::Instant::now();
    let text = wts_save::text::to_text(&g.doc);
    let txt = t.elapsed();
    let t = std::time::Instant::now();
    let _ = wts_save::game::read_units(&text).unwrap();
    let units = t.elapsed();
    println!("p1 save 1: load {load:?}, binary {enc:?} ({} KB), text {txt:?} ({} KB), read_units {units:?}", bytes.len() / 1024, text.len() / 1024);
}

/// Every `game.sii` under the folders in `OTS_SAVE_CORPUS` (`;`-separated, read only): each loads,
/// gives a summary, and survives a write and read back (BSII exact; text through the text writer).
/// Prints one line per failure and per unreadable file, and the load and write times.
#[test]
#[ignore]
fn save_corpus_round_trips() {
    let Ok(roots) = std::env::var("OTS_SAVE_CORPUS") else { return };
    fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                // The game's own backup copies of a profile folder (`profiles(<version>).bak`) repeat its saves.
                if p.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".bak")) {
                    continue;
                }
                walk(&p, out);
            } else if p.file_name().is_some_and(|n| n == "game.sii") {
                out.push(p);
            }
        }
    }
    let mut files = vec![];
    for r in roots.split(';').filter(|r| !r.is_empty()) {
        walk(std::path::Path::new(r), &mut files);
    }
    // One save per call: (unreadable, bad, load ms, write+read ms). Saves run on up to 4 threads.
    let check = |p: &std::path::PathBuf| -> (Option<String>, Option<String>, f64, f64) {
        let (mut bad, mut load_ms, mut write_ms) = (None, 0.0, 0.0);
        let t = std::time::Instant::now();
        let g = match wts_save::profile::load_game_file(p) {
            Ok(g) => g,
            Err(e) => return (Some(format!("{}: {e}", p.display())), None, 0.0, 0.0),
        };
        load_ms += t.elapsed().as_secs_f64() * 1e3;
        if let Err(e) = g.summary() {
            bad = Some(format!("{}: summary: {e}", p.display()));
        }
        let t = std::time::Instant::now();
        let back = if g.is_text() {
            wts_save::from_text::to_document(&wts_save::text::to_text(&g.doc)).map_err(|e| e.to_string())
        } else {
            wts_save::bsii::Document::parse(&g.doc.to_bytes()).map_err(|e| e.to_string())
        };
        write_ms += t.elapsed().as_secs_f64() * 1e3;
        match back {
            Ok(d) if d == g.doc => {}
            Ok(d) => {
                let first = (0..d.blocks.len().max(g.doc.blocks.len())).find(|&i| d.blocks.get(i) != g.doc.blocks.get(i));
                let what = first.map(|i| match (g.doc.blocks.get(i), d.blocks.get(i)) {
                    (Some(wts_save::bsii::Block::Unit(a)), Some(wts_save::bsii::Block::Unit(b))) => {
                        let k = a.values.iter().zip(&b.values).position(|(x, y)| x != y);
                        let name = g.doc.structs().find(|s| s.id == a.struct_id).map(|s| (s.name.clone(), k.and_then(|k| s.fields.get(k)).map(|f| (f.name.clone(), f.ty))));
                        format!("unit {:?} field {name:?}: {:?} vs {:?}", a.id, k.map(|k| &a.values[k]), k.and_then(|k| b.values.get(k)))
                    }
                    (a, b) => format!("{:?} vs {:?}", a.map(|_| ()), b.map(|_| ())),
                });
                bad = Some(format!("{}: text {} reads back different at block {first:?}: {}", p.display(), g.is_text(), what.unwrap_or_default()))
            }
            Err(e) => bad = Some(format!("{}: read back: {e}", p.display())),
        }
        (None, bad, load_ms, write_ms)
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4);
    let chunk = files.len().div_ceil(threads).max(1);
    let results: Vec<_> = std::thread::scope(|s| {
        let hs: Vec<_> = files.chunks(chunk).map(|c| s.spawn(move || c.iter().map(check).collect::<Vec<_>>())).collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    let (mut bad, mut unreadable, mut load_ms, mut write_ms) = (vec![], vec![], 0.0, 0.0);
    for (u, b, l, w) in results {
        unreadable.extend(u);
        bad.extend(b);
        load_ms += l;
        write_ms += w;
    }
    println!("{} saves, load {load_ms:.0} ms, write+read {write_ms:.0} ms", files.len());
    // Files the reader refuses (a damaged container, SII defs that are not saves) are listed, not failed.
    for u in &unreadable {
        println!("UNREADABLE {u}");
    }
    for b in &bad {
        println!("BAD {b}");
    }
    assert!(bad.is_empty(), "{} of {} saves failed", bad.len(), files.len());
}
