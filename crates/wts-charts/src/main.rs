//! `wts-charts [repo-root]`: writes docs/media/progress.svg from docs/media/progress.tsv and
//! docs/media/code-by-crate.svg from a count of non-blank lines in crates/*/**/*.rs. No dependencies;
//! output is deterministic, so a second run changes nothing.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs, process::ExitCode};

const TOP: usize = 8;
const FONT: &str = "Segoe UI,Helvetica,Arial,sans-serif";

fn thousands(v: usize) -> String {
    let s = v.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn walk(dir: &Path, ext: &str, total: &mut usize) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            walk(&p, ext, total);
        } else if p.extension().is_some_and(|e| e == ext) {
            if let Ok(t) = fs::read_to_string(&p) {
                *total += t.lines().filter(|l| !l.trim().is_empty()).count();
            }
        }
    }
}

fn head(svg: &mut String, w: u32, h: u32, title: &str, sub: &str) {
    let _ = write!(
        svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {w} {h}\" width=\"{w}\" height=\"{h}\" font-family=\"{FONT}\" role=\"img\" aria-label=\"{t}\">\n<title>{t}</title>\n<rect width=\"{w}\" height=\"{h}\" rx=\"14\" fill=\"#ffffff\" stroke=\"#d0d7de\"/>\n<text x=\"32\" y=\"44\" fill=\"#1f2328\" font-size=\"20\" font-weight=\"700\">{t}</text>\n<text x=\"32\" y=\"66\" fill=\"#57606a\" font-size=\"13\">{s}</text>\n",
        t = esc(title),
        s = esc(sub)
    );
}

fn progress(root: &Path) -> Result<String, String> {
    let text = fs::read_to_string(root.join("docs/media/progress.tsv")).map_err(|e| format!("progress.tsv: {e}"))?;
    // columns: milestone, name, works, partly, not_started
    let mut rows = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).skip(1) {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 5 {
            return Err(format!("progress.tsv: bad row {line:?}"));
        }
        let n = |i: usize| f[i].trim().parse::<usize>().map_err(|e| format!("progress.tsv: {line:?}: {e}"));
        rows.push((f[0].to_string(), f[1].to_string(), n(2)?, n(3)?, n(4)?));
    }
    let h = 100 + rows.len() as u32 * 54 + 20;
    let mut s = String::new();
    head(&mut s, 900, h, "Open Truck Sim progress", "One cell per item in each milestone. A milestone is done only when its outside check passes.");
    let legend = [("#2da44e", "works", 560), ("#bf8700", "partly", 640), ("#d0d7de", "not started", 720)];
    for (c, l, x) in legend {
        let _ = writeln!(s, "<rect x=\"{x}\" y=\"32\" width=\"14\" height=\"14\" rx=\"3\" fill=\"{c}\"/><text x=\"{}\" y=\"44\" fill=\"#57606a\" font-size=\"12\">{l}</text>", x + 20);
    }
    for (i, (m, name, w, p, ns)) in rows.iter().enumerate() {
        let y = 90 + i as u32 * 54;
        let total = w + p + ns;
        let _ = writeln!(s, "<text x=\"32\" y=\"{}\" fill=\"#1f2328\" font-size=\"15\" font-weight=\"600\">{}</text><text x=\"72\" y=\"{}\" fill=\"#57606a\" font-size=\"13\">{}</text>", y + 18, esc(m), y + 18, esc(name));
        let gap = 5u32;
        let cw = (520 - gap * (total as u32 - 1)) / total.max(1) as u32;
        for k in 0..total {
            let c = if k < *w { "#2da44e" } else if k < w + p { "#bf8700" } else { "#d0d7de" };
            let x = 250 + k as u32 * (cw + gap);
            let _ = writeln!(s, "<rect x=\"{x}\" y=\"{y}\" width=\"{cw}\" height=\"26\" rx=\"5\" fill=\"{c}\"/>");
        }
        let label = if *p > 0 && *w < total { format!("{w} of {total}, {p} partly") } else { format!("{w} of {total}") };
        let _ = writeln!(s, "<text x=\"868\" y=\"{}\" fill=\"#1f2328\" font-size=\"13\" text-anchor=\"end\">{label}</text>", y + 18);
    }
    s.push_str("</svg>\n");
    Ok(s)
}

fn code(root: &Path) -> Result<(String, String), String> {
    let mut crates: Vec<(String, usize)> = Vec::new();
    let rd = fs::read_dir(root.join("crates")).map_err(|e| format!("crates: {e}"))?;
    for e in rd.flatten() {
        if e.path().is_dir() {
            let mut n = 0;
            walk(&e.path(), "rs", &mut n);
            crates.push((e.file_name().to_string_lossy().into_owned(), n));
        }
    }
    crates.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let total: usize = crates.iter().map(|c| c.1).sum();
    let mut glsl = 0;
    walk(&root.join("crates"), "glsl", &mut glsl);
    for ext in ["vert", "frag", "comp"] {
        walk(&root.join("crates"), ext, &mut glsl);
    }
    let mut shown: Vec<(String, usize)> = crates.iter().take(TOP).cloned().collect();
    let rest = &crates[TOP.min(crates.len())..];
    if !rest.is_empty() {
        shown.push((format!("{} smaller crates", rest.len()), rest.iter().map(|c| c.1).sum()));
    }
    let max = shown.iter().map(|c| c.1).max().unwrap_or(1).max(1);
    let h = 100 + shown.len() as u32 * 34 + 20;
    let mut s = String::new();
    head(&mut s, 900, h, "Lines of Rust per crate", &format!("{} lines in {} crates, non-blank lines in .rs files, tests included", thousands(total), crates.len()));
    let (left, pw) = (210u32, 570u32);
    for (i, (name, n)) in shown.iter().enumerate() {
        let y = 90 + i as u32 * 34;
        let w = ((*n as u64 * pw as u64) / max as u64).max(2) as u32;
        let fill = if name.ends_with("smaller crates") { "#8c959f" } else { "#0969da" };
        let _ = writeln!(s, "<text x=\"{}\" y=\"{}\" fill=\"#1f2328\" font-size=\"13\" text-anchor=\"end\">{}</text><rect x=\"{left}\" y=\"{y}\" width=\"{w}\" height=\"22\" rx=\"4\" fill=\"{fill}\"/><text x=\"{}\" y=\"{}\" fill=\"#1f2328\" font-size=\"13\">{}</text>", left - 10, y + 16, esc(name), left + w + 8, y + 16, thousands(*n));
    }
    s.push_str("</svg>\n");
    let summary = format!("rust lines {total} in {} crates; glsl lines {glsl}; top: {}", crates.len(), shown.iter().map(|c| format!("{} {}", c.0, c.1)).collect::<Vec<_>>().join(", "));
    Ok((s, summary))
}

fn main() -> ExitCode {
    let root = PathBuf::from(env::args().nth(1).unwrap_or_else(|| ".".into()));
    let res = (|| -> Result<(), String> {
        let media = root.join("docs/media");
        fs::write(media.join("progress.svg"), progress(&root)?).map_err(|e| e.to_string())?;
        let (svg, summary) = code(&root)?;
        fs::write(media.join("code-by-crate.svg"), svg).map_err(|e| e.to_string())?;
        println!("{summary}");
        Ok(())
    })();
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("wts-charts: {e}");
            ExitCode::FAILURE
        }
    }
}
