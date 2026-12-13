//! `wts-translate translate <exe> [--manifest FILE] [--out FILE]`: translate the manifest's functions, print the
//! report, write the Rust (default: stdout after the report).
//! `wts-translate fingerprint <exe> <rva hex> [len]`: print the manifest fields of the function at `rva`
//! (length from the exception table unless given). For authoring manifests from private notes.

use std::time::Instant;

use wts_translate::{fingerprint, manifest, pe::Pe};

fn run() -> Result<(), String> {
    let a: Vec<String> = std::env::args().collect();
    let arg = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    match a.get(1).map(String::as_str) {
        Some("translate") => {
            let exe = std::fs::read(a.get(2).ok_or("exe path")?).map_err(|e| e.to_string())?;
            let text = match arg("--manifest") {
                Some(p) => std::fs::read_to_string(p).map_err(|e| e.to_string())?,
                None => manifest::ATS.to_string(),
            };
            let t = Instant::now();
            let out = wts_translate::translate(&exe, &text)?;
            eprintln!("translated in {:.3} s", t.elapsed().as_secs_f64());
            print!("{}", out.report);
            match arg("--out") {
                Some(p) => std::fs::write(p, out.code).map_err(|e| e.to_string())?,
                None => print!("{}", out.code),
            }
        }
        Some("forms") => {
            let exe = std::fs::read(a.get(2).ok_or("exe path")?).map_err(|e| e.to_string())?;
            let rva = u32::from_str_radix(a.get(3).ok_or("rva")?.trim_start_matches("0x"), 16).map_err(|e| e.to_string())?;
            let pe = Pe::parse(&exe)?;
            let len = match a.get(4) {
                Some(l) => l.parse().map_err(|_| "len")?,
                None => {
                    let (b, e) = pe.function_at(rva)?.ok_or("no exception-table entry starts there; give a length")?;
                    e - b
                }
            };
            for (form, (n, ok)) in wts_translate::lift::forms(&pe, rva, len)? {
                println!("{}{form}: {n}", if ok { "  " } else { "! " });
            }
        }
        Some("fingerprint") => {
            let exe = std::fs::read(a.get(2).ok_or("exe path")?).map_err(|e| e.to_string())?;
            let rva = u32::from_str_radix(a.get(3).ok_or("rva")?.trim_start_matches("0x"), 16).map_err(|e| e.to_string())?;
            let pe = Pe::parse(&exe)?;
            let len = match a.get(4) {
                Some(l) => l.parse().map_err(|_| "len")?,
                None => {
                    let (b, e) = pe.function_at(rva)?.ok_or("no exception-table entry starts there; give a length")?;
                    e - b
                }
            };
            let relocs = pe.relocations()?;
            let fp = fingerprint::fingerprint(&pe, rva, len, &relocs)?;
            let (hits, kind) = if pe.function_at(rva)?.is_some() { (fingerprint::find(&pe, fp, &relocs)?.len(), "exception-table") } else { (fingerprint::find_leaf(&pe, fp, &relocs)?.len(), "leaf") };
            println!("len={} hash={}   ({kind} matches: {hits})", fp.len, fp.hex());
        }
        _ => return Err("usage: wts-translate translate <exe> [--manifest F] [--out F] | fingerprint <exe> <rva> [len]".into()),
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("wts-translate: {e}");
        std::process::exit(1);
    }
}
