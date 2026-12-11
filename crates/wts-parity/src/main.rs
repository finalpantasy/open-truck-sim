//! `wts-parity [--gaps SPEC [--settled-only] [--files GLOB]] [--specs DIR] [--baseline FILE] [--check] [--update] [--missing SPEC] [--cited SPEC] [--unresolved] [--root DIR]`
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
    let (mut counts, mut bad): (BTreeMap<String, Counts>, Vec<Unresolved>) =
        (BTreeMap::new(), Vec::new());
    for f in &files {
        let Ok(text) = fs::read_to_string(f) else {
            continue;
        };
        if gaps.is_some() {
            idx.add(
                &f.strip_prefix(&root)
                    .unwrap_or(f)
                    .to_string_lossy()
                    .replace('\\', "/"),
                &text,
            );
        }
        if !stems.iter().any(|s| text.contains(s.as_str())) {
            continue;
        }
        let rel = f
            .strip_prefix(&root)
            .unwrap_or(f)
            .to_string_lossy()
            .replace('\\', "/");
        let fname = f.file_name().unwrap().to_string_lossy();
        let is_test = rel.contains("/tests/")
            || fname == "tests.rs"
            || fname.ends_with("_tests.rs")
            || fname.ends_with("_test.rs");
        let ctx: BTreeMap<String, Spec> = specs
            .iter()
            .filter(|(k, _)| text.contains(k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let cites = scan_source_ctx(&text, is_test, &stems, &ctx);
        credit(&rel, &cites, &specs, &mut counts, &mut bad);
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
        "{:<28} {:>3} {:>5} {:>6} {:>6} {:>6} {:>6}",
        "spec", "st", "rules", "impl", "tested", "impl%", "test%"
    );
    for (name, sp) in &specs {
        let c = counts.get(name).cloned().unwrap_or_default();
        let n = sp.rules.len().max(1) as f64;
        println!(
            "{:<28} {:>3} {:>5} {:>6} {:>6} {:>5.1}% {:>5.1}%",
            name,
            status_of[name],
            sp.rules.len(),
            c.implemented.len(),
            c.tested.len(),
            100.0 * c.implemented.len() as f64 / n,
            100.0 * c.tested.len() as f64 / n
        );
        now.insert(name.clone(), (c.implemented.len(), c.tested.len()));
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
    let cnt = |w: &str| bad.iter().filter(|b| b.why == w).count();
    println!(
        "unresolved citations: {} no-id, {} unknown-id, {} ambiguous",
        cnt("no-id"),
        cnt("unknown"),
        cnt("ambiguous")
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
        }
    }
    if update {
        let mut s = String::new();
        for (k, (i, t)) in &now {
            s.push_str(&format!("{k}\t{i}\t{t}\n"));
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
