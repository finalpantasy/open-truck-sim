//! `vs-stock <area>`: ours against the stock reference numbers, one table, PASS/FAIL per row.
//! Reference file: `$OTS_STOCK_REFS/vs-stock/<area>.tsv` (default A:/dev/wts-re/stock-refs). Without it: "stock refs not found, skipped".
//! Heavy runs go through `spira-tool heavy` (BelowNormal, queued); full logs in `run/vs-stock/<area>-<time>/`.

mod exestamp;
mod refs;
mod render;
mod sound;
mod table;
mod traffic;
mod windowkm;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// One printed row: what ours measured, and the reference row it is judged against.
pub struct Row {
    pub label: String,
    pub ours: f64,
    pub detail: String,
    pub r: table::Ref,
}

impl Row {
    pub fn verdict(&self) -> table::Verdict {
        table::verdict(self.ours, &self.r)
    }
}

/// Runs `exe args` under `spira-tool heavy`, output to `log`. Err names the failure.
pub fn heavy(
    name: &str,
    kind: &str,
    secs: u32,
    exe: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    log: &Path,
) -> Result<(), String> {
    let spira = std::env::var("OTS_SPIRA_TOOL").unwrap_or_else(|_| "spira-tool".into());
    let out = std::fs::File::create(log).map_err(|e| format!("{}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let mut c = Command::new(spira);
    c.args(["heavy", "-n", name, "-t", &secs.to_string(), kind, "--"])
        .arg(exe)
        .args(args)
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err));
    for (k, v) in env {
        c.env(k, v);
    }
    let st = c.status().map_err(|e| format!("spira-tool: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("{name} exited {st}; see {}", log.display()))
    }
}

fn exe_for(var: &str, bin: &str) -> PathBuf {
    if let Ok(p) = std::env::var(var) {
        return p.into();
    }
    let t =
        std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| "A:/dev/wts-targets/vs-stock".into());
    Path::new(&t).join("release").join(bin)
}

/// UTC `YYYYMMDD-HHMMSS` of now (civil-from-days).
fn stamp() -> String {
    let s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (days, rem) = (s.div_euclid(86400), s.rem_euclid(86400));
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn render(area: &str, rows: &[Row]) -> Vec<String> {
    let w = rows.iter().map(|r| r.label.len()).max().unwrap_or(10);
    let mut out = vec![format!(
        "{:<w$} | {:>7} | {:>7} | {:<11} | {:<4} | detail",
        "row", "ours", "stock", "range", ""
    )];
    for r in rows {
        let ours = if r.ours.is_nan() {
            "n/a".to_string()
        } else {
            format!("{:.2}", r.ours)
        };
        out.push(format!(
            "{:<w$} | {:>7} | {:>7} | {:<11} | {:<4} | {}",
            r.label,
            ours,
            table::fmt_stock(&r.r),
            table::fmt_range(&r.r),
            r.verdict().name(),
            r.detail
        ));
    }
    let (p, f) = rows.iter().fold((0, 0), |(p, f), r| match r.verdict() {
        table::Verdict::Pass => (p + 1, f),
        table::Verdict::Fail => (p, f + 1),
        table::Verdict::Info => (p, f),
    });
    let src = rows
        .first()
        .map_or(String::new(), |r| format!("{} {}", r.r.source, r.r.date));
    out.push(format!(
        "vs-stock {area}: {p} PASS, {f} FAIL (range = accepted ours; stock refs: {src})"
    ));
    out
}

/// The override variable and default exe name an area launches.
fn exe_of(area: &str) -> (&'static str, &'static str) {
    if area == "traffic" {
        ("OTS_VS_TRAFFIC_EXE", "wts-traffic.exe")
    } else {
        ("OTS_VS_OTS_EXE", "ots.exe")
    }
}

fn main() {
    let area = std::env::args().nth(1).unwrap_or_default();
    if area == "stamp" {
        // `vs-stock stamp AREA`: written by `just vs-stock` right after its build (see exestamp.rs).
        let a = std::env::args().nth(2).unwrap_or_default();
        let (var, bin) = exe_of(&a);
        let r = exestamp::identity(Path::new("."))
            .and_then(|id| exestamp::write(&exe_for(var, bin), &id));
        if let Err(e) = r {
            eprintln!("vs-stock stamp {a}: {e}");
            std::process::exit(2);
        }
        return;
    }
    if area == "window-km" {
        // `vs-stock window-km [--write]`: counts the stored stock sessions and (with --write) rewrites the traffic.tsv window km row.
        let write = std::env::args().any(|a| a == "--write");
        match windowkm::cli(write, std::env::args().position(|a| a == "--min-q").and_then(|i| std::env::args().nth(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(0)) {
            Ok(l) => l.iter().for_each(|l| println!("{l}")),
            Err(e) => {
                eprintln!("vs-stock window-km: {e}");
                std::process::exit(2);
            }
        }
        return;
    }
    if area == "measure" {
        // Debug aid: `vs-stock measure seat|chase PNG...` prints the render boxes of each picture (stock refs are remeasured with it).
        let a: Vec<String> = std::env::args().skip(2).collect();
        match render::measure_cli(
            a.first().map_or("", String::as_str),
            a.get(1..).unwrap_or(&[]),
        ) {
            Ok(l) => l.iter().for_each(|l| println!("{l}")),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2);
            }
        }
        return;
    }
    if area == "render-refs" {
        // `vs-stock render-refs DIR...`: the render.tsv rows of stock stills, grouped by clock and logged sky entry.
        let a: Vec<String> = std::env::args().skip(2).collect();
        match refs::run(&a) {
            Ok(l) => l.iter().for_each(|l| println!("{l}")),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2);
            }
        }
        return;
    }
    if area == "env" {
        // Debug aid: `vs-stock env FILE.wav` prints RMS dBFS per second, to see where the key script landed.
        let p = std::env::args().nth(2).unwrap_or_default();
        match std::fs::read(&p)
            .map_err(|e| e.to_string())
            .and_then(|b| sound::read_wav(&b))
        {
            Ok((rate, x)) => (0..(x.len() as f64 / f64::from(rate)) as usize).for_each(|s| {
                println!(
                    "{s:3} {:6.1}",
                    sound::rms_dbfs(&x, rate, s as f64, s as f64 + 1.0).unwrap_or(f64::NAN)
                )
            }),
            Err(e) => eprintln!("{p}: {e}"),
        }
        return;
    }
    if !["traffic", "sound", "render"].contains(&area.as_str()) {
        eprintln!("usage: vs-stock <traffic|sound|render>   (rules is not built yet)");
        std::process::exit(2);
    }
    let Some(file) = table::find(&area) else {
        println!(
            "stock refs not found, skipped (vs-stock/{area}.tsv under $OTS_STOCK_REFS, default A:/dev/wts-re/stock-refs)"
        );
        return;
    };
    let refs = match std::fs::read_to_string(&file)
        .map_err(|e| e.to_string())
        .and_then(|t| table::parse(&t))
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{}: {e}", file.display());
            std::process::exit(2);
        }
    };
    let main_dir = std::env::var("OTS_MAIN").unwrap_or_else(|_| ".".into());
    let dir = Path::new(&main_dir)
        .join("run/vs-stock")
        .join(format!("{area}-{}", stamp()));
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("{}: {e}", dir.display());
        std::process::exit(2);
    }
    let (var, bin) = exe_of(&area);
    let exe = exe_for(var, bin);
    // An explicit override is the caller's choice; the default exe must come from this checkout.
    if std::env::var(var).is_err() {
        if let Err(e) = exestamp::check(&exe, Path::new(".")) {
            eprintln!("vs-stock {area}: {e}");
            std::process::exit(2);
        }
    }
    let t0 = Instant::now();
    let res = match area.as_str() {
        "traffic" => traffic::run(&refs, &exe, &dir),
        "render" => render::run(&refs, &exe, &dir),
        _ => sound::run(&refs, &exe, &dir),
    };
    match res {
        Ok(rows) => {
            let mut lines = render(&area, &rows);
            lines.push(format!(
                "run {:.0} s, logs {}",
                t0.elapsed().as_secs_f64(),
                dir.display()
            ));
            let text = lines.join("\n");
            println!("{text}");
            let _ = std::fs::write(dir.join("summary.txt"), text + "\n");
            if rows.iter().any(|r| r.verdict() == table::Verdict::Fail) {
                std::process::exit(1);
            }
        }
        Err(e) => {
            eprintln!("vs-stock {area}: {e}");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamp_has_the_shape() {
        let s = stamp();
        assert_eq!(s.len(), 15);
        assert!(s.starts_with("20"));
    }

    #[test]
    fn render_counts_and_stays_short() {
        let r = table::parse(
            "a\ts\tm\t1\t0\t2\tu\tspec\t2026-12-12\na\ts\tn\t1\t3\t4\tu\tspec\t2026-12-12\n",
        )
        .unwrap();
        let rows: Vec<Row> = r
            .into_iter()
            .map(|r| Row {
                label: "x".into(),
                ours: 1.5,
                detail: String::new(),
                r,
            })
            .collect();
        let l = render("t", &rows);
        assert!(l[1].contains("PASS") && l[2].contains("FAIL"));
        assert!(l.last().unwrap().contains("1 PASS, 1 FAIL"));
    }
}
