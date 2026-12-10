//! Walks every chunk of the FMOD Studio `.bank` files of a game install and
//! prints what it finds. Reads the player's install; writes only the CSV asked for.
//!
//! ```text
//! bank_dump [--game DIR] --tree PATH.bank            chunk tree with offsets and sizes
//! bank_dump [--game DIR] --hex PATH.bank ID [N] [LEN] hex of the N-th chunk named ID (N = all when omitted)
//! bank_dump [--game DIR] --stats [--csv FILE]        per-chunk-type statistics over every bank
//! bank_dump [--game DIR] --sizes ID                  every size of chunk ID over every bank, as a histogram
//! bank_dump [--game DIR] --events PATH.bank          what the reader recovers from one bank
//! bank_dump [--game DIR] --coverage                  share of events the reader can play, over every bank
//! ```

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use wts_audio::fev;
use wts_formats::vfs::Vfs;

fn walk(vfs: &Vfs, dir: &str, out: &mut Vec<String>) {
    let (files, dirs) = vfs.list(dir);
    for f in files {
        if f.ends_with(".bank") {
            out.push(if dir.is_empty() { f } else { format!("{dir}/{f}") });
        }
    }
    for d in dirs {
        walk(vfs, &if dir.is_empty() { d } else { format!("{dir}/{d}") }, out);
    }
}

fn hex(b: &[u8], base: usize, limit: usize) {
    for (i, row) in b.chunks(16).enumerate().take(limit.div_ceil(16)) {
        let hexs: String = row.iter().enumerate().map(|(j, x)| format!("{x:02x}{}", if j % 4 == 3 { "  " } else { " " })).collect();
        let asc: String = row.iter().map(|&c| if (32..127).contains(&c) { c as char } else { '.' }).collect();
        println!("    {:06x}  {hexs:<56}{asc}", base + i * 16);
    }
}

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut flag = |name: &str| {
        let i = args.iter().position(|a| a == name);
        if let Some(i) = i {
            args.remove(i);
        }
        i.is_some()
    };
    let tree = flag("--tree");
    let cat = flag("--cat");
    if cat {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let vfs = Vfs::open(Path::new(&game))?;
        print!("{}", String::from_utf8_lossy(&vfs.read(&args[0])?));
        return Ok(());
    }
    let hexm = flag("--hex");
    let stats = flag("--stats");
    let sizes = flag("--sizes");
    let field = flag("--field");
    let pitchcheck = flag("--pitchcheck");
    let events = flag("--events");
    let coverage = flag("--coverage");
    let mut take = |name: &str| {
        let i = args.iter().position(|a| a == name)?;
        let v = args.get(i + 1).cloned();
        args.drain(i..(i + 2).min(args.len()));
        v
    };
    let game = take("--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let csv = take("--csv");
    let vfs = Vfs::open(Path::new(&game)).with_context(|| game.clone())?;

    if tree {
        let b = vfs.read(&args[0])?;
        let chunks = fev::chunks(&b)?;
        println!("{}: {} bytes, {} chunks", args[0], b.len(), chunks.len());
        for c in &chunks {
            println!("{:indent$}{} @{:#x} {} bytes{}", "", c.name(), c.data.start, c.data.len(), if c.list { " (list)" } else { "" }, indent = c.depth * 2);
        }
        return Ok(());
    }
    if hexm {
        let b = vfs.read(&args[0])?;
        let id = &args[1];
        let nth: Option<usize> = args.get(2).and_then(|s| s.parse().ok());
        let len: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(512);
        // Names for the GUIDs seen: the bank's .guids file and the leading 16 bytes of every chunk.
        let mut known: BTreeMap<[u8; 16], String> = BTreeMap::new();
        let mut per: BTreeMap<String, usize> = BTreeMap::new();
        for c in fev::chunks(&b)? {
            if !c.list && c.data.len() >= 16 {
                let k = per.entry(c.name()).or_default();
                let g: [u8; 16] = b[c.data.start..c.data.start + 16].try_into().unwrap();
                if g != [0; 16] { known.entry(g).or_insert(format!("{}#{}", c.name().trim(), *k)); }
                *k += 1;
            }
        }
        if let Ok(g) = vfs.read(&format!("{}.guids", args[0])) {
            for line in String::from_utf8_lossy(&g).lines() {
                if let Some((g, name)) = line.split_once(' ') && let Some(g) = fev::Guid::parse(g) { known.insert(g.0, name.to_string()); }
            }
        }
        let mut n = 0;
        for c in fev::chunks(&b)? {
            if c.list {
                if id == "ALL" {
                    println!("{:indent$}[{}] @{:#x} {} bytes", "", c.name(), c.data.start, c.data.len(), indent = c.depth * 2);
                }
                continue;
            }
            if id != "ALL" && c.name() != *id {
                continue;
            }
            if nth.is_none_or(|k| k == n) {
                println!("{} #{n} @{:#x} {} bytes", c.name(), c.data.start, c.data.len());
                let d = &b[c.data.clone()];
                hex(&d[..d.len().min(len)], 0, len);
                for at in 0..d.len().saturating_sub(15) {
                    if let Some(name) = known.get(&d[at..at + 16]) { println!("      {at:#06x} -> {name}"); }
                }
            }
            n += 1;
        }
        return Ok(());
    }
    if pitchcheck {
        // --pitchcheck PATH.bank EVENT: for the looping samples of the event's parameter sheets, measures how
        // much higher or lower each sample sounds than the others (the shift of its log-frequency spectrum)
        // and prints it beside the ratio of the stored auto-pitch roots.
        let b = vfs.read(&args[0])?;
        let mut bank = fev::Bank::parse(&b)?;
        if let Ok(g) = vfs.read(&format!("{}.guids", args[0])) {
            bank.apply_guids(&String::from_utf8_lossy(&g));
        }
        let ev = bank.event_by_path(&args[1]).context("no such event")?;
        let img = wts_audio::fsb5::bank_fsb5(&b)?.into_iter().next().context("no samples")?;
        let fsb = wts_audio::fsb5::Fsb5::parse(&b[img.clone()])?;
        const BINS: usize = 720; // 20 Hz upward, 120 bins per octave: 6 octaves
        let spectrum = |i: u32| -> Result<Vec<f32>> {
            let s = wts_audio::decode::fsb5_sample(&b[img.clone()], &fsb, i as usize)?;
            let ch = s.channels as usize;
            let n = (s.frames() as usize).min(4 * s.rate as usize);
            let mono: Vec<f32> = (0..n).map(|k| (0..ch).map(|c| s.data[k * ch + c]).sum::<f32>() / ch as f32).collect();
            let mut out = vec![0.0f32; BINS];
            for (k, o) in out.iter_mut().enumerate() {
                let f = 20.0 * 2f64.powf(k as f64 / 120.0);
                let w = std::f64::consts::TAU * f / f64::from(s.rate);
                let (mut re, mut im) = (0.0f64, 0.0f64);
                for (j, &x) in mono.iter().enumerate() {
                    let hann = 0.5 - 0.5 * (std::f64::consts::TAU * j as f64 / n as f64).cos();
                    let (sn, cs) = (w * j as f64).sin_cos();
                    re += f64::from(x) * hann * cs;
                    im += f64::from(x) * hann * sn;
                }
                *o = (10.0 * ((re * re + im * im) / (n as f64 * n as f64)).max(1e-16).log10()) as f32;
            }
            let top = out.iter().cloned().fold(f32::MIN, f32::max);
            for o in &mut out {
                *o = (*o - top).max(-50.0);
            }
            let mean = out.iter().sum::<f32>() / BINS as f32;
            out.iter_mut().for_each(|o| *o -= mean);
            Ok(out)
        };
        // Shift (in bins) of `b` against `a` with the highest correlation, as a frequency ratio b/a.
        let shift = |a: &[f32], b: &[f32]| -> (f64, f32) {
            let mut best = (0i32, f32::MIN);
            for sh in -180i32..=180 {
                let (mut dot, mut na, mut nb) = (0.0f32, 0.0f32, 0.0f32);
                for k in 0..BINS as i32 {
                    let j = k + sh;
                    if j >= 0 && j < BINS as i32 {
                        dot += a[k as usize] * b[j as usize];
                        na += a[k as usize] * a[k as usize];
                        nb += b[j as usize] * b[j as usize];
                    }
                }
                let c = dot / (na * nb).sqrt().max(1e-9);
                if c > best.1 {
                    best = (sh, c);
                }
            }
            (2f64.powf(f64::from(best.0) / 120.0), best.1)
        };
        for l in &ev.layouts {
            let Some(l) = bank.layouts.get(l) else { continue };
            // Group by track, order by root.
            let mut rows: Vec<(fev::Guid, f32, f32, f32, f32, u32, String)> = Vec::new();
            for g in &l.instruments {
                let (Some(ins), Some(i)) = (bank.instruments.get(g), bank.sample_of(g)) else { continue };
                if ins.body.autopitch_parameter.is_zero() {
                    continue;
                }
                let (lo, hi) = ins.body.conditions.first().map_or((0.0, 0.0), |c| (c.min, c.max));
                rows.push((ins.body.routing.output, ins.body.autopitch_root, ins.body.autopitch_at_min, lo, hi, i, fsb.samples[i as usize].name.clone().unwrap_or_default()));
            }
            rows.sort_by(|a, b| (a.0, a.1).partial_cmp(&(b.0, b.1)).unwrap());
            let pmin = bank.parameters.get(&l.parameter).map_or(0.0, |p| p.min);
            // Each sample's strongest frequency within 25 % of root / 20 (three firings per turn of a six-cylinder
            // four-stroke): tells whether the sample was recorded at its root.
            let band_peak = |i: u32, centre: f64| -> Result<f64> {
                let s = wts_audio::decode::fsb5_sample(&b[img.clone()], &fsb, i as usize)?;
                let ch = s.channels as usize;
                let n = (s.frames() as usize).min(2 * s.rate as usize);
                let mono: Vec<f32> = (0..n).map(|k| (0..ch).map(|c| s.data[k * ch + c]).sum::<f32>() / ch as f32).collect();
                let (mut best, mut f) = ((0.0f64, centre), centre * 0.75);
                while f <= centre * 1.25 {
                    let w = std::f64::consts::TAU * f / f64::from(s.rate);
                    let (mut re, mut im) = (0.0f64, 0.0f64);
                    for (j, &x) in mono.iter().enumerate() {
                        let hann = 0.5 - 0.5 * (std::f64::consts::TAU * j as f64 / n as f64).cos();
                        let (sn, cs) = (w * j as f64).sin_cos();
                        re += f64::from(x) * hann * cs;
                        im += f64::from(x) * hann * sn;
                    }
                    if re * re + im * im > best.0 {
                        best = (re * re + im * im, f);
                    }
                    f *= 1.002;
                }
                Ok(best.1)
            };
            let mut peaks = Vec::new();
            for r in &rows {
                let p = band_peak(r.5, f64::from(r.1) / 20.0)?;
                println!("{:16} root {:7.1}  root/20 {:6.2} Hz  strongest nearby {:6.2} Hz  ratio {:.3}", r.6, r.1, r.1 / 20.0, p, p / (f64::from(r.1) / 20.0));
                peaks.push(p);
            }
            for (k, w) in rows.windows(2).enumerate() {
                if w[0].0 != w[1].0 {
                    continue;
                }
                let v = (w[0].4.min(w[1].4) + w[0].3.max(w[1].3)) / 2.0;
                let lerp = |r: &(fev::Guid, f32, f32, f32, f32, u32, String)| f64::from(r.2 + (1.0 - r.2) * (v - pmin) / (r.1 - pmin));
                let prop = |r: &(fev::Guid, f32, f32, f32, f32, u32, String)| f64::from(v / r.1);
                println!(
                    "{:16} -> {:16} at {:6.0} rev/min ({:6.2} Hz firing): proportional {:6.2} / {:6.2} Hz, line {:6.2} / {:6.2} Hz",
                    w[0].6, w[1].6, v, v / 20.0, peaks[k] * prop(&w[0]), peaks[k + 1] * prop(&w[1]), peaks[k] * lerp(&w[0]), peaks[k + 1] * lerp(&w[1])
                );
            }
            for w in rows.windows(2) {
                if w[0].0 != w[1].0 {
                    continue;
                }
                let (a, b2) = (spectrum(w[0].5)?, spectrum(w[1].5)?);
                let (ratio, corr) = shift(&a, &b2);
                // Middle of the overlap of the two ranges (or the meeting point).
                let v = (w[0].4.min(w[1].4) + w[0].3.max(w[1].3)) / 2.0;
                let lerp = |r: &(fev::Guid, f32, f32, f32, f32, u32, String)| r.2 + (1.0 - r.2) * (v - pmin) / (r.1 - pmin);
                println!(
                    "{:16} -> {:16} roots {:7.1} {:7.1}  root ratio {:.3}  measured pitch ratio {:.3} (corr {:.2})  at {:6.0}: mismatch if pitch = v/root {:+.1}%, if line through (min, at-min) {:+.1}%",
                    w[0].6,
                    w[1].6,
                    w[0].1,
                    w[1].1,
                    w[1].1 / w[0].1,
                    ratio,
                    corr,
                    v,
                    // Sounding frequency of b over a at v, each = own pitch x factor. 0% means the two loops agree.
                    (ratio * f64::from((v / w[1].1) / (v / w[0].1)) - 1.0) * 100.0,
                    (ratio * f64::from(lerp(&w[1]) / lerp(&w[0])) - 1.0) * 100.0
                );
            }
        }
        return Ok(());
    }
    if events {
        let b = vfs.read(&args[0])?;
        let guids = vfs.read(&format!("{}.guids", args[0])).ok().map(|g| String::from_utf8_lossy(&g).into_owned());
        let mut bank = fev::Bank::parse(&b)?;
        if let Some(g) = &guids {
            bank.apply_guids(g);
        }
        let mut names = Vec::new();
        for r in wts_audio::fsb5::bank_fsb5(&b)? {
            if let Ok(f) = wts_audio::fsb5::Fsb5::parse(&b[r]) {
                names.extend(f.samples.iter().map(|s| format!("{} ({} frames{})", s.name.clone().unwrap_or_default(), s.frames, s.loop_frames.map(|(a, b)| format!(", loop {a}..{b}")).unwrap_or_default())));
            }
        }
        print!("{}", bank.describe(&names));
        return Ok(());
    }

    let mut banks = Vec::new();
    walk(&vfs, "", &mut banks);
    banks.sort();

    if coverage {
        let mut tot = fev::Coverage::default();
        let mut failed = 0;
        let mut problems: BTreeMap<String, (u64, String)> = BTreeMap::new();
        let mut skipped: BTreeMap<String, u64> = BTreeMap::new();
        for p in &banks {
            let b = vfs.read(p)?;
            match fev::Bank::parse(&b) {
                Ok(bank) => {
                    tot.add(&bank.coverage());
                    for (id, m) in &bank.problems {
                        // Group by message with the numbers taken out.
                        let key: String = format!("{id}: {m}").chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect();
                        problems.entry(key).or_insert((0, p.clone())).0 += 1;
                    }
                    for (k, v) in &bank.skipped {
                        *skipped.entry(k.clone()).or_default() += u64::from(*v);
                    }
                }
                Err(e) => {
                    failed += 1;
                    println!("FAILED {p}: {e:#}");
                }
            }
        }
        println!("{} banks, {failed} failed to parse", banks.len());
        println!("events {}: full {}, partly {}, not at all {}", tot.events, tot.full, tot.partly, tot.none);
        for (k, v) in &tot.reasons {
            println!("  {v:6}  {k}");
        }
        println!("chunks that did not match the known layout:");
        for (k, (n, first)) in &problems {
            println!("  {n:6}  {k}   (first in {first})");
        }
        println!("chunk types not interpreted: {skipped:?}");
        return Ok(());
    }
    if field {
        // --field ID OFFSET TYPE [SIZE]: histogram of one field of every chunk named ID (of byte size SIZE when given).
        // A negative offset counts from the chunk's end.
        let id = &args[0];
        let off: i64 = args[1].parse()?;
        let ty = args[2].as_str();
        let only: Option<usize> = args.get(3).and_then(|s| s.parse().ok());
        let mut hist: BTreeMap<String, (u64, String)> = BTreeMap::new();
        for p in &banks {
            let b = vfs.read(p)?;
            for c in fev::chunks(&b)? {
                if c.list || c.name() != *id || only.is_some_and(|s| s != c.data.len()) {
                    continue;
                }
                let d = &b[c.data.clone()];
                let at = if off < 0 { d.len() as i64 + off } else { off } as usize;
                let n = match ty { "u8" => 1, "u16" => 2, "g" => 16, _ => 4 };
                let Some(v) = d.get(at..at + n) else { continue };
                let key = match ty {
                    "u8" => format!("{}", v[0]),
                    "u16" => format!("{}", u16::from_le_bytes([v[0], v[1]])),
                    "f" => format!("{:?}", f32::from_le_bytes([v[0], v[1], v[2], v[3]])),
                    "x" => format!("{:#x}", u32::from_le_bytes([v[0], v[1], v[2], v[3]])),
                    "g" => (if v == [0; 16] { "zero" } else { "set" }).to_string(),
                    _ => format!("{}", u32::from_le_bytes([v[0], v[1], v[2], v[3]]) as i32),
                };
                hist.entry(key).or_insert((0, p.clone())).0 += 1;
            }
        }
        let mut v: Vec<_> = hist.into_iter().collect();
        v.sort_by(|a, b| b.1.0.cmp(&a.1.0));
        println!("{} distinct", v.len());
        for (k, (n, first)) in v.iter().take(40) {
            println!("{n:7}  {k:16} first in {first}");
        }
        return Ok(());
    }
    if sizes {
        let id = &args[0];
        let mut hist: BTreeMap<usize, (u64, String)> = BTreeMap::new();
        for p in &banks {
            let b = vfs.read(p)?;
            for c in fev::chunks(&b)? {
                if !c.list && c.name() == *id {
                    let e = hist.entry(c.data.len()).or_insert((0, p.clone()));
                    e.0 += 1;
                }
            }
        }
        for (size, (n, first)) in hist {
            println!("{size:8} bytes x{n:<6} first in {first}");
        }
        return Ok(());
    }
    if stats {
        // Per chunk path: banks that have it, count, min/max/total size, min/max count per bank.
        #[derive(Default)]
        struct S {
            banks: u64,
            count: u64,
            min: usize,
            max: usize,
            total: u64,
            max_per_bank: u64,
            sizes: BTreeMap<usize, u64>,
        }
        let mut all: BTreeMap<String, S> = BTreeMap::new();
        let mut versions: BTreeMap<u32, u64> = BTreeMap::new();
        for p in &banks {
            let b = vfs.read(p)?;
            let chunks = match fev::chunks(&b) {
                Ok(c) => c,
                Err(e) => {
                    println!("FAILED {p}: {e:#}");
                    continue;
                }
            };
            let mut per: BTreeMap<String, u64> = BTreeMap::new();
            let mut stack: Vec<String> = Vec::new();
            for c in &chunks {
                stack.truncate(c.depth);
                if c.list {
                    stack.push(c.name());
                    continue;
                }
                if c.name() == "FMT " && c.data.len() >= 4 {
                    let d = &b[c.data.clone()];
                    *versions.entry(u32::from_le_bytes([d[0], d[1], d[2], d[3]])).or_default() += 1;
                }
                let path = format!("{}/{}", stack.join("/"), c.name());
                *per.entry(path.clone()).or_default() += 1;
                let s = all.entry(path).or_insert_with(|| S { min: usize::MAX, ..S::default() });
                s.count += 1;
                s.min = s.min.min(c.data.len());
                s.max = s.max.max(c.data.len());
                s.total += c.data.len() as u64;
                *s.sizes.entry(c.data.len()).or_default() += 1;
            }
            for (k, n) in per {
                let s = all.get_mut(&k).unwrap();
                s.banks += 1;
                s.max_per_bank = s.max_per_bank.max(n);
            }
        }
        println!("{} banks; FMT versions {versions:?}", banks.len());
        let mut out = String::from("path,banks,count,min,max,total,max_per_bank,distinct_sizes\n");
        println!("{:44} {:>5} {:>7} {:>7} {:>9} {:>11} {:>8} {:>6}", "chunk", "banks", "count", "min", "max", "total", "max/bank", "sizes");
        for (k, s) in &all {
            println!("{k:44} {:>5} {:>7} {:>7} {:>9} {:>11} {:>8} {:>6}", s.banks, s.count, s.min, s.max, s.total, s.max_per_bank, s.sizes.len());
            out += &format!("{k},{},{},{},{},{},{},{}\n", s.banks, s.count, s.min, s.max, s.total, s.max_per_bank, s.sizes.len());
        }
        if let Some(f) = csv {
            std::fs::write(&f, out)?;
        }
        return Ok(());
    }
    println!("nothing asked; see the doc comment");
    Ok(())
}
