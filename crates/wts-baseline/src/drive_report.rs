//! `wts-baseline drive-report`: the stock-versus-ours tables of `docs/bench-drive.md`.
//!
//! ```text
//! wts-baseline drive-report --stock bench/drive/stock --ours bench/drive/ours --doc docs/bench-drive.md
//!                           [--repeat LABEL=LABEL]...
//! ```
//!
//! Reads the curve files both sides wrote (`<dir>/<label>/<script>.csv.gz`), works the same
//! numbers out of each with `script::metrics`, and replaces the text between the
//! `<!-- tables:begin -->` and `<!-- tables:end -->` lines of the doc.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use crate::script::{Curve, MPH, Metric, Sample, Script, metrics, phase, shifts};
use crate::take;

/// The numbers shown in the per-setting tables.
const KEY: &[(Script, &[&str])] = &[
    (Script::Accel, &["0 to 30 mph", "0 to 60 mph", "0 to 60 mph distance", "speed at 1000 m", "speed at the end of the strip", "gear changes to 60 mph"]),
    (Script::BrakeFull, &["stopping distance", "stopping time", "mean deceleration (v2 / 2d)", "peak deceleration over 0.25 s"]),
    (Script::BrakeHalf, &["stopping distance", "stopping time", "mean deceleration (v2 / 2d)", "peak deceleration over 0.25 s"]),
    (Script::CoastGear, &["speed 10 s later", "speed 30 s later", "mean deceleration, first 30 s", "gear 10 s later"]),
    (Script::Turn, &["speed, last 2 s of steering", "steering as the simulation used it", "yaw rate, last 2 s", "yaw rate per unit of steering used", "turn radius (speed / yaw rate)"]),
];

fn load(dir: &Path, label: &str, script: Script) -> Option<Curve> {
    Curve::read(&dir.join(label).join(format!("{}.csv.gz", script.name()))).ok()
}

fn labels(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

fn show(m: &Metric) -> String {
    m.value.map_or("-".into(), |v| format!("{v:.*}", m.digits))
}

fn named(m: &Metric) -> String {
    if m.unit.is_empty() { m.name.to_string() } else { format!("{}, {}", m.name, m.unit) }
}

/// (b - a) / a in percent.
fn percent(a: Option<f64>, b: Option<f64>) -> String {
    match (a, b) {
        (Some(a), Some(b)) if a.abs() > 1e-9 => format!("{:+.1}", (b - a) / a * 100.0),
        (Some(a), Some(b)) if (b - a).abs() < 1e-9 => "+0.0".into(),
        _ => "-".into(),
    }
}

fn value(ms: &[Metric], name: &str) -> Option<f64> {
    ms.iter().find(|m| m.name == name).and_then(|m| m.value)
}

fn find<'a>(ms: &'a [Metric], name: &str) -> Option<&'a Metric> {
    ms.iter().find(|m| m.name == name)
}

/// Speed in mph `secs` after the first sample of `phase`, and that phase's samples.
fn speed_at(samples: &[Sample], ph: u8, secs: f64) -> Option<f64> {
    let first = samples.iter().position(|s| s.phase == ph)?;
    let t = samples[first].t + secs;
    let part = &samples[first..];
    let end = part.iter().position(|s| s.phase != ph).unwrap_or(part.len());
    let part = &part[..end];
    let i = part.iter().position(|s| s.t >= t - 1e-6)?;
    Some(part[i].speed / MPH)
}

fn curve_table(out: &mut String, title: &str, ph: u8, times: &[f64], stock: Option<&Curve>, ours: Option<&Curve>) {
    let _ = writeln!(out, "\n{title}\n");
    let _ = writeln!(out, "| time, s | stock, mph | ours, mph | difference, mph |\n|---:|---:|---:|---:|");
    for &t in times {
        let a = stock.and_then(|c| speed_at(&c.samples, ph, t));
        let b = ours.and_then(|c| speed_at(&c.samples, ph, t));
        if a.is_none() && b.is_none() {
            continue;
        }
        let f = |v: Option<f64>| v.map_or("-".into(), |v| format!("{v:.1}"));
        let d = a.zip(b).map_or("-".into(), |(a, b)| format!("{:+.1}", b - a));
        let _ = writeln!(out, "| {t:.1} | {} | {} | {d} |", f(a), f(b));
    }
}

fn shift_line(c: &Curve) -> String {
    let run: Vec<_> = shifts(&c.samples).into_iter().collect();
    if run.is_empty() {
        return "none".into();
    }
    run.iter().map(|x| format!("{}>{} at {:.1} mph, {:.0} rpm ({:.1} s)", x.from, x.to, x.speed_mph, x.rpm, x.t)).collect::<Vec<_>>().join("; ")
}

/// Largest speed gap, mph, between two runs of a script at the same time since the start of each phase.
fn curve_gap(a: &[Sample], b: &[Sample]) -> f64 {
    let mut worst: f64 = 0.0;
    for ph in [phase::RUN, phase::ACT] {
        let pa: Vec<&Sample> = a.iter().filter(|s| s.phase == ph).collect();
        let pb: Vec<&Sample> = b.iter().filter(|s| s.phase == ph).collect();
        let (Some(a0), Some(b0)) = (pa.first().map(|s| s.t), pb.first().map(|s| s.t)) else { continue };
        // Same time since the phase began; the second run is read between its two nearest ticks.
        let mut j = 0;
        for x in &pa {
            let t = x.t - a0;
            while j + 1 < pb.len() && pb[j + 1].t - b0 < t {
                j += 1;
            }
            let Some(hi) = pb.get(j + 1) else { break };
            let lo = pb[j];
            let k = ((t - (lo.t - b0)) / (hi.t - lo.t).max(1e-9)).clamp(0.0, 1.0);
            worst = worst.max((x.speed - (lo.speed + (hi.speed - lo.speed) * k)).abs() / MPH);
        }
    }
    worst
}

pub fn main(mut args: Vec<String>) -> Result<()> {
    let stock = PathBuf::from(take(&mut args, "--stock").unwrap_or_else(|| "bench/drive/stock".into()));
    let ours = PathBuf::from(take(&mut args, "--ours").unwrap_or_else(|| "bench/drive/ours".into()));
    let doc = PathBuf::from(take(&mut args, "--doc").unwrap_or_else(|| "docs/bench-drive.md".into()));
    let mut repeats = Vec::new();
    while let Some(r) = take(&mut args, "--repeat") {
        let (a, b) = r.split_once('=').context("--repeat LABEL=LABEL")?;
        repeats.push((a.to_string(), b.to_string()));
    }
    // --cold SCRIPT=LABEL: the stock default run to use for a script (brakes not heated by an earlier script).
    let mut cold: Vec<(String, String)> = Vec::new();
    while let Some(r) = take(&mut args, "--cold") {
        let (a, b) = r.split_once('=').context("--cold SCRIPT=LABEL")?;
        cold.push((a.to_string(), b.to_string()));
    }
    // --ref LABEL:SCRIPT=LABEL: the stock default run a setting's script is compared with, when not the usual one.
    let mut refs: Vec<(String, String)> = Vec::new();
    while let Some(r) = take(&mut args, "--ref") {
        let (a, b) = r.split_once('=').context("--ref LABEL:SCRIPT=LABEL")?;
        refs.push((a.to_string(), b.to_string()));
    }
    let base = |script: Script| cold.iter().find(|(s, _)| s == script.name()).map_or("default", |(_, l)| l.as_str()).to_string();
    let reference = |label: &str, script: Script| refs.iter().find(|(k, _)| *k == format!("{label}:{}", script.name())).map_or_else(|| base(script), |(_, l)| l.clone());
    let mut out = String::new();

    // 1. Defaults, every number.
    let _ = writeln!(out, "## Default settings: stock and ours\n");
    let _ = writeln!(out, "Difference is (ours - stock) / stock.\n");
    let _ = writeln!(out, "| script | number | stock | ours | difference, % |\n|---|---|---:|---:|---:|");
    for script in Script::ALL {
        let a = load(&stock, &base(script), script).map(|c| metrics(script, &c.samples));
        let b = load(&ours, "default", script).map(|c| metrics(script, &c.samples));
        let Some(names) = a.as_ref().or(b.as_ref()) else { continue };
        for m in names {
            let x = a.as_ref().and_then(|v| find(v, m.name));
            let y = b.as_ref().and_then(|v| find(v, m.name));
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} |",
                script.name(),
                named(m),
                x.map_or("-".into(), show),
                y.map_or("-".into(), show),
                percent(x.and_then(|m| m.value), y.and_then(|m| m.value))
            );
        }
    }

    // 1b. What ran earlier in the same launch changes the stock brake numbers.
    let _ = writeln!(out, "\n## Stock braking at default settings, by what ran before it in the launch\n");
    let _ = writeln!(out, "| stock run | script | place in the launch | stopping distance, ft | mean deceleration, g |\n|---|---|---|---:|---:|");
    for label in labels(&stock).iter().filter(|l| l.starts_with("default")) {
        for script in [Script::BrakeFull, Script::BrakeHalf] {
            let Some(c) = load(&stock, label, script) else { continue };
            let m = metrics(script, &c.samples);
            let _ = writeln!(
                out,
                "| {label} | {} | {} | {} | {} |",
                script.name(),
                c.get("order in the launch").unwrap_or("-"),
                find(&m, "stopping distance").map_or("-".into(), show),
                find(&m, "mean deceleration (v2 / 2d)").map_or("-".into(), show)
            );
        }
    }

    // 2. Shift points.
    let _ = writeln!(out, "\n## Gear changes in the `accel` run, default settings\n");
    for (side, dir) in [("Stock", &stock), ("Ours", &ours)] {
        if let Some(c) = load(dir, "default", Script::Accel) {
            let _ = writeln!(out, "- {side}: {}.", shift_line(&c));
        }
    }

    // 3. Speed over time.
    let _ = writeln!(out, "\n## Speed over time, default settings\n");
    let _ = writeln!(out, "Read from the curve files; time counts from the start of the named part of the script.");
    let every = |step: f64, n: usize| (0..=n).map(|i| i as f64 * step).collect::<Vec<_>>();
    let pair = |s: Script| (load(&stock, &base(s), s), load(&ours, "default", s));
    let (a, b) = pair(Script::Accel);
    curve_table(&mut out, "`accel`: from throttle on.", phase::RUN, &every(5.0, 14), a.as_ref(), b.as_ref());
    let (a, b) = pair(Script::BrakeFull);
    curve_table(&mut out, "`brake_full`: from brake on.", phase::ACT, &every(0.5, 12), a.as_ref(), b.as_ref());
    let (a, b) = pair(Script::BrakeHalf);
    curve_table(&mut out, "`brake_half`: from brake on.", phase::ACT, &every(0.5, 16), a.as_ref(), b.as_ref());
    let (a, b) = pair(Script::CoastGear);
    curve_table(&mut out, "`coast_gear`: from pedals off.", phase::ACT, &every(5.0, 12), a.as_ref(), b.as_ref());

    // 4. One setting at a time.
    let _ = writeln!(out, "\n## One setting changed at a time\n");
    let _ = writeln!(
        out,
        "\"Stock change\" and \"ours change\" compare the run with its own side's default run from the same place in a launch (same brake heat at the start). \"Ours has it\" says whether our tuning has that setting; where it says no, our column is our default run.\n"
    );
    let _ = writeln!(out, "| setting | script | number | stock | stock change, % | ours | ours change, % | ours vs stock, % |\n|---|---|---|---:|---:|---:|---:|---:|");
    let mut ours_has = Vec::new();
    for label in labels(&stock).iter().filter(|l| !l.starts_with("default")) {
        let mut setting = label.clone();
        for (script, names) in KEY {
            let Some(sc) = load(&stock, label, *script) else { continue };
            setting = sc.get("settings").unwrap_or(label).to_string();
            let s = metrics(*script, &sc.samples);
            let s0 = load(&stock, &reference(label, *script), *script).map(|c| metrics(*script, &c.samples)).unwrap_or_default();
            let oc = load(&ours, label, *script);
            // Our reference is our run under the same label as the stock reference (same place in the launch, same carried brake heat) when we have it.
            let o0 = load(&ours, &reference(label, *script), *script).or_else(|| load(&ours, "default", *script)).map(|c| metrics(*script, &c.samples)).unwrap_or_default();
            let o = oc.as_ref().map_or_else(|| o0.clone(), |c| metrics(*script, &c.samples));
            for name in *names {
                let Some(m) = find(&s, name) else { continue };
                let _ = writeln!(
                    out,
                    "| {setting} | {} | {} | {} | {} | {} | {} | {} |",
                    script.name(),
                    named(m),
                    show(m),
                    percent(value(&s0, name), m.value),
                    find(&o, name).map_or("-".into(), show),
                    percent(value(&o0, name), value(&o, name)),
                    percent(m.value, value(&o, name))
                );
            }
            if let Some(c) = &oc {
                let has = c.get("settings our tuning has").unwrap_or("").to_string();
                let line = format!("| {setting} | {} |", if has.is_empty() { "no" } else { "yes" });
                if !ours_has.contains(&line) {
                    ours_has.push(line);
                }
            }
        }
        // A label that names no setting (extra scripts at defaults) has no row here.
        if setting.contains('=') && !ours_has.iter().any(|l| l.starts_with(&format!("| {setting} |"))) {
            ours_has.push(format!("| {setting} | no (not run) |"));
        }
    }
    let _ = writeln!(out, "\n| setting | ours has it |\n|---|---|");
    for l in &ours_has {
        let _ = writeln!(out, "{l}");
    }

    // 5. Repeat runs of the stock game.
    if !repeats.is_empty() {
        let _ = writeln!(out, "\n## Repeat check: the same stock scripts run twice\n");
        let _ = writeln!(out, "| runs | script | number | first | second | difference | difference, % |\n|---|---|---|---:|---:|---:|---:|");
        let (mut worst_pct, mut worst_gap): (f64, f64) = (0.0, 0.0);
        let mut gaps = Vec::new();
        for (la, lb) in &repeats {
            for script in Script::ALL {
                let (Some(a), Some(b)) = (load(&stock, la, script), load(&stock, lb, script)) else { continue };
                let (ma, mb) = (metrics(script, &a.samples), metrics(script, &b.samples));
                for m in &ma {
                    let other = find(&mb, m.name);
                    let (x, y) = (m.value, other.and_then(|o| o.value));
                    if let (Some(x), Some(y)) = (x, y)
                        && x.abs() > 1e-9 {
                            worst_pct = worst_pct.max(((y - x) / x * 100.0).abs());
                        }
                    let _ = writeln!(
                        out,
                        "| {la}, {lb} | {} | {} | {} | {} | {} | {} |",
                        script.name(),
                        named(m),
                        show(m),
                        other.map_or("-".into(), show),
                        x.zip(y).map_or("-".into(), |(x, y)| format!("{:+.*}", m.digits.max(2), y - x)),
                        percent(x, y)
                    );
                }
                let gap = curve_gap(&a.samples, &b.samples);
                worst_gap = worst_gap.max(gap);
                gaps.push(format!("| {la}, {lb} | {} | {gap:.3} |", script.name()));
            }
        }
        let _ = writeln!(out, "\nLargest speed gap between the two runs, at the same time since the start of each part of the script:\n\n| runs | script | largest gap, mph |\n|---|---|---:|");
        for g in &gaps {
            let _ = writeln!(out, "{g}");
        }
        let _ = writeln!(out, "\nLargest difference in any number: {worst_pct:.2} %. Largest speed gap at any time: {worst_gap:.3} mph.");
    }

    let text = std::fs::read_to_string(&doc).with_context(|| doc.display().to_string())?.replace("\r\n", "\n");
    let (begin, end) = ("<!-- tables:begin -->", "<!-- tables:end -->");
    let (i, j) = (text.find(begin).context("no tables:begin line in the doc")?, text.find(end).context("no tables:end line in the doc")?);
    ensure!(i < j, "tables:end comes before tables:begin");
    std::fs::write(&doc, format!("{}{begin}\n\n{}\n{}", &text[..i], out.trim_end(), &text[j..]))?;
    println!("{}: tables written ({} lines)", doc.display(), out.lines().count());
    Ok(())
}
