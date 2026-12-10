//! `ots-cheat`: test cheats on a stock ATS save (dev tooling; nothing here is a stock rule).
//!
//! ```text
//! ots-cheat <profile-dir> [--slot S] [--out-slot S] [--name N] OPS...   writes a new save slot
//! ots-cheat <game.sii> OPS...                                          edits in place (.bak kept)
//! ```
//! OPS: `--money N` `--add-money N` `--xp N` `--skills` `--unlock` `--loans N` `--repair` `--fuel`
//! `--all` (skills, unlock, loans 1000000, repair, fuel, +1000000 money) `--attach-trailer` (first owned
//! trailer onto the truck, as Trailer Manager Use)
//! `--to x,y,z[,dx,dz]` `--forward M` `--to-company NAME[@CITY]` `--to-city CITY` `--spot [K]`
//! (stand in the yard's K-th trailer spot instead of its gate) `--list CITY` `--summary`.
//!
//! Company yards come from the freight sites list the game build keeps (`<hash>.<map>.sites5`
//! next to the nav cache): pass `--sites FILE` or set `OTS_SITES`.
//! A profile slot is written with a `file_time` above every other slot, so it is first in the
//! game's Load list.

use std::path::{Path, PathBuf};

use wts_save::game::{facing, GameSave, Placement};
use wts_save::profile::{load_game_file, Profile};
use wts_save::{container, text};

struct Site {
    company: String,
    city: String,
    position: [f64; 3],
    gates: Vec<[f64; 3]>,
    spots: Vec<([f64; 3], [f64; 2])>,
}

/// The `S`/`G`/`P` lines of a sites list (`wts-freight/src/sites.rs`, `cached`).
fn read_sites(path: &Path) -> Result<Vec<Site>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out: Vec<Site> = vec![];
    for line in text.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        let n = |i: usize| p.get(i).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
        match p[0] {
            "S" if p.len() >= 6 => out.push(Site { company: p[1].into(), city: p[2].into(), position: [n(3), n(4), n(5)], gates: vec![], spots: vec![] }),
            "G" => {
                if let Some(s) = out.last_mut() {
                    s.gates.push([n(1), n(2), n(3)]);
                }
            }
            "P" => {
                if let Some(s) = out.last_mut() {
                    s.spots.push(([n(2), n(3), n(4)], [n(5), n(6)]));
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("ots-cheat: {msg}");
    std::process::exit(2)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        println!("{}", include_str!("ots-cheat.rs").lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!").trim_start_matches(' ')).collect::<Vec<_>>().join("\n"));
        return;
    }
    // `ots-cheat --list CITY` needs no save.
    let args = if args[0].starts_with("--") { [vec![String::new()], args].concat() } else { args };
    let target = PathBuf::from(&args[0]);
    let mut ops: Vec<(String, Option<String>)> = vec![];
    let (mut slot, mut out_slot, mut name, mut sites_file) = ("quicksave".to_string(), "ots_cheat".to_string(), "OTS cheat".to_string(), std::env::var("OTS_SITES").ok());
    let takes_value = |o: &str| matches!(o, "--money" | "--add-money" | "--xp" | "--loans" | "--to" | "--forward" | "--to-company" | "--to-city" | "--list");
    let mut i = 1;
    while i < args.len() {
        let o = args[i].as_str();
        let val = args.get(i + 1).cloned();
        match o {
            "--slot" => slot = val.unwrap_or_else(|| fail("--slot needs a value")),
            "--out-slot" => out_slot = val.unwrap_or_else(|| fail("--out-slot needs a value")),
            "--name" => name = val.unwrap_or_else(|| fail("--name needs a value")),
            "--sites" => sites_file = val,
            "--spot" => {
                // Optional index.
                if val.as_deref().is_some_and(|v| v.parse::<usize>().is_ok()) {
                    ops.push((o.into(), val));
                    i += 2;
                    continue;
                }
                ops.push((o.into(), None));
                i += 1;
                continue;
            }
            _ if takes_value(o) => ops.push((o.into(), Some(val.unwrap_or_else(|| fail(format!("{o} needs a value")))))),
            "--skills" | "--unlock" | "--repair" | "--fuel" | "--all" | "--attach-trailer" | "--summary" => {
                ops.push((o.into(), None));
                i += 1;
                continue;
            }
            _ => fail(format!("unknown option {o} (see --help)")),
        }
        i += 2;
    }
    let sites = || -> Vec<Site> {
        let f = sites_file.clone().unwrap_or_else(|| fail("company teleports need --sites FILE or OTS_SITES (the <hash>.usa.sites5 next to the nav cache)"));
        read_sites(Path::new(&f)).unwrap_or_else(|e| fail(e))
    };

    // `--list` needs no save.
    if let Some((_, Some(city))) = ops.iter().find(|(o, _)| o == "--list") {
        for s in sites().iter().filter(|s| s.city == *city) {
            println!("{}@{}  at ({:.0}, {:.0}, {:.0})  gates {}  spots {}", s.company, s.city, s.position[0], s.position[1], s.position[2], s.gates.len(), s.spots.len());
        }
        return;
    }

    let profile = target.is_dir().then(|| Profile::open(&target).unwrap_or_else(|e| fail(e)));
    let mut g: GameSave = match &profile {
        Some(p) => p.load_game(&slot).unwrap_or_else(|e| fail(e)),
        None => load_game_file(&target).unwrap_or_else(|e| fail(e)),
    };
    let before = g.summary().ok();

    let spot_choice = ops.iter().find(|(o, _)| o == "--spot").map(|(_, v)| v.as_deref().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0));
    for (o, v) in &ops {
        let v = v.as_deref().unwrap_or("");
        let num = || v.parse::<f64>().unwrap_or_else(|_| fail(format!("{o}: not a number: {v}")));
        let r: Result<String, wts_save::game::Error> = match o.as_str() {
            "--money" => g.set_money(num() as i64).map(|_| format!("money {v}")),
            "--add-money" => g.cheat_add_money(num() as i64).map(|m| format!("money {m}")),
            "--xp" => g.cheat_xp(num() as u64).map(|_| format!("xp {v}")),
            "--skills" => g.cheat_skills().map(|_| "skills: all ADR, 6 in the rest".into()),
            "--unlock" => g.cheat_unlock_screens().map(|n| format!("unlocked {n} screens")),
            "--loans" => g.cheat_loans(num() as i64).map(|_| format!("loan limit {v}")),
            "--repair" => g.cheat_repair().map(|n| format!("repaired {n} wear fields")),
            "--fuel" => g.cheat_fuel().map(|ok| if ok { "tank full".into() } else { "no driven truck to fuel".into() }),
            "--all" => (|| {
                g.cheat_skills()?;
                let n = g.cheat_unlock_screens()?;
                g.cheat_loans(1_000_000)?;
                let w = g.cheat_repair()?;
                g.cheat_fuel()?;
                let m = g.cheat_add_money(1_000_000)?;
                Ok(format!("all: skills, {n} screens, loans 1000000, {w} wear fields, fuel, money {m}"))
            })(),
            "--to" => {
                let p: Vec<f64> = v.split(',').map(|x| x.trim().parse().unwrap_or_else(|_| fail(format!("--to: bad number in {v}")))).collect();
                let to = match p.len() {
                    3 => Placement { pos: [p[0], p[1], p[2]], rot: g.summary().ok().and_then(|s| s.truck).map_or([1.0, 0.0, 0.0, 0.0], |t| t.rot) },
                    5 => facing([p[0], p[1], p[2]], [p[3], p[4]]),
                    _ => fail("--to x,y,z or x,y,z,dx,dz"),
                };
                g.cheat_teleport(to).map(|_| format!("truck at ({:.1}, {:.1}, {:.1})", to.pos[0], to.pos[1], to.pos[2]))
            }
            "--forward" => (|| {
                let m = num();
                let mut p = g.summary()?.truck.ok_or(wts_save::game::Error::NoUnit("player_vehicles"))?;
                let [w, x, y, z] = p.rot.map(f64::from);
                let f = [-2.0 * (x * z + w * y), -2.0 * (y * z - w * x), -(1.0 - 2.0 * (x * x + y * y))];
                for k in 0..3 {
                    p.pos[k] += f[k] * m;
                }
                g.cheat_teleport(p)?;
                Ok(format!("moved {m} m forward"))
            })(),
            "--to-company" | "--to-city" => {
                let all = sites();
                let (company, city) = match (o.as_str(), v.split_once('@')) {
                    ("--to-city", _) => (None, Some(v)),
                    (_, Some((c, city))) => (Some(c), Some(city)),
                    _ => (Some(v), None),
                };
                let site = all
                    .iter()
                    .filter(|s| company.is_none_or(|c| s.company == c) && city.is_none_or(|c| s.city == c))
                    .min_by(|a, b| (a.company.as_str(), a.city.as_str()).cmp(&(b.company.as_str(), b.city.as_str())))
                    .unwrap_or_else(|| fail(format!("no company yard matches {v} (try --list CITY)")));
                let to = match spot_choice {
                    Some(k) => {
                        let (pos, dir) = *site.spots.get(k).unwrap_or_else(|| fail(format!("{}@{} has {} spots", site.company, site.city, site.spots.len())));
                        facing(pos, dir)
                    }
                    None => {
                        let gate = site.gates.first().copied().unwrap_or(site.position);
                        let d = [site.position[0] - gate[0], site.position[2] - gate[2]];
                        let len = (d[0] * d[0] + d[1] * d[1]).sqrt();
                        facing(gate, if len > 1e-3 { [d[0] / len, d[1] / len] } else { [0.0, -1.0] })
                    }
                };
                g.cheat_teleport(to).map(|_| format!("truck at {}@{} {} ({:.1}, {:.1}, {:.1})", site.company, site.city, if spot_choice.is_some() { "spot" } else { "gate" }, to.pos[0], to.pos[1], to.pos[2]))
            }
            "--attach-trailer" => g.cheat_attach_trailer().map(|t| format!("trailer {t} attached (Trailer Manager Use writes)")),
            "--summary" | "--spot" => Ok(String::new()),
            _ => unreachable!(),
        };
        match r {
            Ok(s) if !s.is_empty() => println!("{s}"),
            Ok(_) => {}
            Err(e) => fail(format!("{o}: {e}")),
        }
    }
    if ops.iter().any(|(o, _)| o == "--summary") {
        println!("before: {before:#?}\nafter: {:#?}", g.summary().ok());
    }
    if ops.iter().all(|(o, _)| o == "--summary") {
        return;
    }

    match &profile {
        Some(p) => {
            let top = p.saves().iter().map(|s| s.file_time).max().unwrap_or(0);
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            p.write_game(&out_slot, &slot, &g, &name, top.max(now) + 10).unwrap_or_else(|e| fail(e));
            println!("wrote slot {out_slot} \"{name}\" (first in Load Game)");
        }
        None => {
            let raw = std::fs::read(&target).unwrap_or_else(|e| fail(e));
            let bak = target.with_extension("sii.bak");
            if !bak.exists() {
                wts_save::atomic::write_atomic(&bak, &raw, wts_save::atomic::Backup::Off).unwrap_or_else(|e| fail(e));
            }
            let bytes = if g.is_text() {
                text::to_text(&g.doc).into_bytes()
            } else {
                let bin = g.doc.to_bytes();
                match container::decode(&raw).ok().and_then(|d| d.scsc_header) {
                    Some(h) => container::encode_scsc(&bin, &h, 6),
                    None => bin,
                }
            };
            wts_save::atomic::write_atomic(&target, &bytes, wts_save::atomic::Backup::Off).unwrap_or_else(|e| fail(e));
            println!("wrote {} (backup {})", target.display(), bak.display());
        }
    }
}
