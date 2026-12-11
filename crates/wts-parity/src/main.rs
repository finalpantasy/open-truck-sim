//! `wts-parity [--gaps SPEC [--settled-only] [--files GLOB]] [--specs DIR] [--baseline FILE] [--check] [--update] [--missing SPEC] [--cited SPEC] [--rules SPEC] [--items SPEC] [--unresolved] [--root DIR]`
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use wts_parity::*;

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            walk(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

fn main() {
    let mut a = std::env::args().skip(1);
    let (mut specs_dir, mut baseline, mut root) = (None, None, None);
    let (mut check, mut update, mut unresolved, mut missing, mut cited) =
        (false, false, false, None, None);
    let mut prefixes = false;
    let mut rules_of: Option<String> = None;
    let mut items_of: Option<String> = None;
    let (mut gaps, mut settled_only, mut glob): (Option<String>, bool, Option<String>) =
        (None, false, None);
    while let Some(x) = a.next() {
        match x.as_str() {
            "--specs" => specs_dir = a.next(),
            "--baseline" => baseline = a.next(),
            "--root" => root = a.next(),
            "--missing" => missing = a.next(),
            "--cited" => cited = a.next(),
            "--check" => check = true,
            "--update" => update = true,
            "--unresolved" => unresolved = true,
            "--prefixes" => prefixes = true,
            "--rules" => rules_of = a.next(),
            "--items" => items_of = a.next(),
            "--gaps" => gaps = a.next(),
            "--settled-only" => settled_only = true,
            "--files" => glob = a.next(),
            _ => {
                eprintln!(
                    "usage: wts-parity [--specs DIR] [--baseline FILE] [--check] [--update] [--missing SPEC] [--unresolved] [--root DIR]"
                );
                std::process::exit(2);
            }
        }
    }
    let root = PathBuf::from(root.unwrap_or_else(|| {
        let mut d = std::env::current_dir().unwrap();
        while !d.join("crates").is_dir() {
            if !d.pop() {
                break;
            }
        }
        d.to_string_lossy().into_owned()
    }));
    let specs_dir = PathBuf::from(
        specs_dir
            .or_else(|| std::env::var("OTS_SPECS").ok())
            .unwrap_or_else(|| "A:/dev/wts-re/specs".into()),
    );
    let baseline = root.join(baseline.unwrap_or_else(|| "docs/parity-baseline.tsv".into()));
    let Ok(rd) = fs::read_dir(&specs_dir) else {
        println!("specs not found, skipped");
        return;
    };
    let mut specs: BTreeMap<String, Spec> = BTreeMap::new();
    let mut status_of: BTreeMap<String, char> = BTreeMap::new();
    let mut names: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().ends_with("-complete.md"))
        .collect();
    names.sort();
    for p in names {
        let Ok(text) = fs::read_to_string(&p) else {
            continue;
        };
        let status = if spec_status(&text) == Some(true) {
            'C'
        } else {
            'I'
        };
        let name = p.file_stem().unwrap().to_string_lossy().into_owned();
        status_of.insert(name.clone(), status);
        specs.insert(
            name.clone(),
            Spec {
                rules: parse_rules_with(&text, bullet_prefixes(&name)),
                name,
            },
        );
    }
    let stems: Vec<String> = specs.keys().cloned().collect();
    let mut idx = gaps::Index::default();
    let mut files = Vec::new();
    walk(&root.join("crates"), &mut files);
    files.retain(|f| {
        !f.to_string_lossy()
            .replace('\\', "/")
            .contains("/wts-parity/")
    });
    files.sort();
    let rels: Vec<String> = files
        .iter()
        .map(|f| {
            f.strip_prefix(&root)
                .unwrap_or(f)
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    let texts: Vec<String> = files
        .iter()
        .map(|f| fs::read_to_string(f).unwrap_or_default())
        .collect();
    let dead_mods = dead_modules(&rels, &texts);
    // pass 1: structure of every file and the non-test identifier index (wiring)
    let mut calls = CallIndex::default();
    let infos: Vec<FileInfo> =
        rels.iter()
            .zip(&texts)
            .enumerate()
            .map(|(i, (rel, text))| {
                let fname = rel.rsplit('/').next().unwrap_or("");
                let is_test = rel.contains("/tests/")
                    || rel.contains("/benches/")
                    || fname == "tests.rs"
                    || fname.ends_with("_tests.rs")
                    || fname.ends_with("_test.rs");
                let mut fi = analyze(text, is_test);
                if dead_mods.iter().any(|d| {
                    rel == d || rel.starts_with(&format!("{}/", d.trim_end_matches(".rs")))
                }) {
                    fi.dead = true;
                }
                calls.add(i as u32, &fi);
                fi
            })
            .collect();
    let (mut counts, mut bad): (BTreeMap<String, Counts>, Vec<Unresolved>) =
        (BTreeMap::new(), Vec::new());
    for (i, ((rel, text), fi)) in rels.iter().zip(&texts).zip(&infos).enumerate() {
        if gaps.is_some() {
            idx.add(rel, text);
        }
        if !stems.iter().any(|s| text.contains(s.as_str())) {
            continue;
        }
        let ctx: BTreeMap<String, Spec> = specs
            .iter()
            .filter(|(k, _)| text.contains(k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let cites = scan(fi, &stems, &ctx);
        credit(i as u32, rel, &cites, &specs, &calls, &mut counts, &mut bad);
    }
    if let Some(want) = gaps {
        let want = want.trim_end_matches(".md");
        let Some((name, _)) = specs
            .iter()
            .find(|(k, _)| k.as_str() == want || k.as_str() == format!("{want}-complete"))
        else {
            eprintln!("no -complete spec named {want} in {}", specs_dir.display());
            std::process::exit(2);
        };
        let text = fs::read_to_string(specs_dir.join(format!("{name}.md"))).unwrap_or_default();
        let rules = gaps::rule_infos(&text, bullet_prefixes(name));
        let c = counts.get(name).cloned().unwrap_or_default();
        for l in gaps::report(name, &rules, &c, &idx, settled_only, glob.as_deref()) {
            println!("{l}");
        }
        return;
    }
    let mut now = BTreeMap::new();
    println!(
        "{:<28} {:>3} {:>5} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6}",
        "spec", "st", "rules", "impl", "tested", "wired", "impl%", "test%", "wired%"
    );
    let pct = |a: usize, n: usize| 100.0 * a as f64 / n.max(1) as f64;
    let mut tot = (0, 0, 0, 0);
    for (name, sp) in &specs {
        let c = counts.get(name).cloned().unwrap_or_default();
        let (n, i, t, w) = (
            sp.rules.len(),
            c.implemented.len(),
            c.tested.len(),
            c.wired.len(),
        );
        println!(
            "{:<28} {:>3} {:>5} {:>6} {:>6} {:>6} {:>5.1}% {:>5.1}% {:>5.1}%",
            name,
            status_of[name],
            n,
            i,
            t,
            w,
            pct(i, n),
            pct(t, n),
            pct(w, n)
        );
        tot = (tot.0 + n, tot.1 + i, tot.2 + t, tot.3 + w);
        now.insert(name.clone(), (i, t, w));
    }
    println!(
        "{:<28} {:>3} {:>5} {:>6} {:>6} {:>6} {:>5.1}% {:>5.1}% {:>5.1}%",
        "total",
        "",
        tot.0,
        tot.1,
        tot.2,
        tot.3,
        pct(tot.1, tot.0),
        pct(tot.2, tot.0),
        pct(tot.3, tot.0)
    );
    if let Some(want) = &items_of {
        for (name, c) in counts
            .iter()
            .filter(|(k, _)| k.contains(want.trim_end_matches(".md")))
        {
            for (k, item, file, w) in &c.sites {
                println!(
                    "{name} {k} {item} {file} {}",
                    if *w { "wired" } else { "unwired" }
                );
            }
        }
    }
    if let Some(want) = &rules_of {
        for (name, sp) in specs
            .iter()
            .filter(|(k, _)| k.contains(want.trim_end_matches(".md")))
        {
            println!(
                "{name}: {}",
                sp.rules.iter().cloned().collect::<Vec<_>>().join(", ")
            );
        }
    }
    if prefixes {
        for (name, sp) in &specs {
            let mut h: BTreeMap<String, usize> = BTreeMap::new();
            for r in &sp.rules {
                let p: String = r.chars().take_while(|c| !c.is_ascii_digit()).collect();
                *h.entry(p).or_default() += 1;
            }
            println!(
                "{name}: {}",
                h.iter()
                    .map(|(k, v)| format!("{}:{v}", k.trim()))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
    }
    let mut whys: BTreeMap<&str, usize> = BTreeMap::new();
    for b in &bad {
        *whys.entry(b.why).or_default() += 1;
    }
    println!(
        "uncredited citations: {}",
        whys.iter()
            .map(|(k, v)| format!("{v} {k}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    if unresolved {
        for b in &bad {
            let src = fs::read_to_string(root.join(&b.file)).unwrap_or_default();
            let line = src.lines().nth(b.line.saturating_sub(1)).unwrap_or("");
            let at = line.find(b.spec.as_str()).unwrap_or(0);
            let snip: String = line[at..].chars().take(60).collect();
            println!(
                "{}:{}: {} {} | {}",
                b.file,
                b.line,
                b.spec,
                b.why,
                snip.trim_end()
            );
        }
    }
    if let Some(want) = missing {
        let hits: Vec<_> = specs
            .iter()
            .filter(|(k, _)| k.contains(want.trim_end_matches(".md")))
            .collect();
        for (name, sp) in hits {
            let c = counts.get(name).cloned().unwrap_or_default();
            let miss: Vec<&String> = sp
                .rules
                .iter()
                .filter(|r| !c.implemented.contains(*r) && !c.tested.contains(*r))
                .collect();
            println!(
                "{name}: {} uncited: {}",
                miss.len(),
                miss.iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    if let Some(want) = cited {
        for (name, _) in specs
            .iter()
            .filter(|(k, _)| k.contains(want.trim_end_matches(".md")))
        {
            let c = counts.get(name).cloned().unwrap_or_default();
            println!(
                "{name}: implemented {}",
                c.implemented.iter().cloned().collect::<Vec<_>>().join(", ")
            );
            println!(
                "{name}: tested {}",
                c.tested.iter().cloned().collect::<Vec<_>>().join(", ")
            );
            println!(
                "{name}: wired {}",
                c.wired.iter().cloned().collect::<Vec<_>>().join(", ")
            );
        }
    }
    if update {
        let mut s = String::new();
        for (k, (i, t, w)) in &now {
            s.push_str(&format!("{k}\t{i}\t{t}\t{w}\n"));
        }
        fs::write(&baseline, s).expect("write baseline");
        println!("baseline updated: {}", baseline.display());
    }
    if check {
        let base = parse_baseline(&fs::read_to_string(&baseline).unwrap_or_default());
        let d = drops(&base, &now);
        if d.is_empty() {
            println!("parity check: ok ({} specs)", base.len());
        } else {
            for l in &d {
                println!("PARITY DROP {l}");
            }
            std::process::exit(1);
        }
    }
}

/// Module paths (`crates/x/src/name.rs`, standing for `name.rs` and `name/`) that are marked `allow(dead_code)`:
/// a `#[allow(dead_code)]` on a `mod name;` line, or `#![allow(dead_code)]` inside a `mod.rs`.
fn dead_modules(rels: &[String], texts: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for (rel, text) in rels.iter().zip(texts) {
        let (dir, stem) = rel.rsplit_once('/').unwrap_or(("", rel));
        let base = if ["mod.rs", "lib.rs", "main.rs"].contains(&stem) {
            dir.to_string()
        } else {
            rel.trim_end_matches(".rs").to_string()
        };
        if stem == "mod.rs"
            && text
                .lines()
                .any(|l| l.trim_start().starts_with("#![allow(") && l.contains("dead_code"))
        {
            out.push(format!("{dir}.rs"));
        }
        let lines: Vec<&str> = text.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            let t = l.trim_start();
            if !(t.starts_with("#[allow(") && t.contains("dead_code")) {
                continue;
            }
            let mut j = i + 1;
            while j < lines.len()
                && (lines[j].trim_start().starts_with("#[")
                    || lines[j].trim_start().starts_with("//"))
            {
                j += 1;
            }
            let Some(m) = lines.get(j).map(|x| x.trim_start()) else {
                continue;
            };
            let m = m
                .strip_prefix("pub(crate) ")
                .or_else(|| m.strip_prefix("pub "))
                .unwrap_or(m);
            if let Some(name) = m.strip_prefix("mod ").and_then(|r| r.split(';').next())
                && !name.contains('{')
                && m.contains(';')
            {
                out.push(format!("{base}/{}.rs", name.trim()));
            }
        }
    }
    out
}
