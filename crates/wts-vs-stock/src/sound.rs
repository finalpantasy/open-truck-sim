//! `vs-stock sound`: release `ots play` at the sound lane (hidden, muted, scripted keys, `--sound-wav`), RMS dBFS per window
//! of our capture next to stock's number for the same event.

use crate::table::Ref;
use crate::{Row, heavy};
use std::path::Path;

/// The chase roll mirrors stock's script (stock `w900-lane-meter/drive.log`: throttle 6.5 s from about 5.3 m/s, coast 6.1 s, press 5.0 s) on the stock unit's own
/// bobtail 10-speed truck (RQ-DRV-W900-BOX, RQ-DRV-COAST: stock had no trailer): the roll reaches stock's 11.9 m/s, the coast ends near 10.4 m/s when the
/// second throttle is pressed and the 8 to 7 downshift follows (stock: gear 7 within 1.5 s). The 4.4 s roll was timed for ours with a trailer coupled.
pub const AT: &str = "-94330.1,18.0,12086.8";
pub const KEYS: &str = "2:KeyW:10,18:KeyW:5,23:KeyB:6,29.6:Digit2,32.5:KeyW:6.5,45:KeyW:5";
pub const SECONDS: &str = "52";
/// The second chase throttle press and its release, from the key script (clock seconds).
const PRESS: f64 = 45.0;
const RELEASE: f64 = 50.0;

/// Our capture windows in seconds, with margin inside each event (the key times above are the clock).
pub const WINDOWS: [(&str, f64, f64); 4] = [
    ("cab_coast", 13.5, 17.0),
    ("cab_throttle", 19.5, 22.5),
    ("chase_coast", 40.5, 44.0),
    ("chase_throttle", 46.5, 49.5),
];

/// Mono samples (channels averaged) and the sample rate of a RIFF WAVE file (16/24/32-bit PCM or 32-bit float).
pub fn read_wav(b: &[u8]) -> Result<(u32, Vec<f32>), String> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let le16 = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
    let le32 = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let (mut fmt, mut at) = (None, 12);
    while at + 8 <= b.len() {
        let (id, size) = (&b[at..at + 4], le32(at + 4) as usize);
        let body = &b[at + 8..(at + 8 + size).min(b.len())];
        if id == b"fmt " && body.len() >= 16 {
            let mut tag = le16(at + 8);
            if tag == 0xfffe && body.len() >= 26 {
                tag = le16(at + 8 + 24);
            }
            fmt = Some((
                tag,
                usize::from(le16(at + 10)),
                le32(at + 12),
                le16(at + 22),
            ));
        } else if id == b"data" {
            let (tag, ch, rate, bits) = fmt.ok_or("data before fmt")?;
            if ch == 0 || rate == 0 {
                return Err("no channels or rate".into());
            }
            let s: Vec<f32> = match (tag, bits) {
                (1, 16) => body
                    .chunks_exact(2)
                    .map(|s| f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0)
                    .collect(),
                (1, 24) => body
                    .chunks_exact(3)
                    .map(|s| (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8_388_608.0)
                    .collect(),
                (1, 32) => body
                    .chunks_exact(4)
                    .map(|s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0)
                    .collect(),
                (3, 32) => body
                    .chunks_exact(4)
                    .map(|s| f32::from_le_bytes([s[0], s[1], s[2], s[3]]))
                    .collect(),
                _ => return Err(format!("WAV tag {tag} with {bits} bits not supported")),
            };
            return Ok((
                rate,
                s.chunks_exact(ch)
                    .map(|f| f.iter().sum::<f32>() / ch as f32)
                    .collect(),
            ));
        }
        at += 8 + size + (size & 1);
    }
    Err("no data chunk".into())
}

/// RMS of samples[start..end] seconds in dBFS (full-scale sine = -3.0). None when the window is empty or past the end.
pub fn rms_dbfs(x: &[f32], rate: u32, start: f64, end: f64) -> Option<f64> {
    let (i0, i1) = (
        (start * f64::from(rate)) as usize,
        ((end * f64::from(rate)) as usize).min(x.len()),
    );
    if i0 >= i1 {
        return None;
    }
    let p = x[i0..i1]
        .iter()
        .map(|v| f64::from(*v) * f64::from(*v))
        .sum::<f64>()
        / (i1 - i0) as f64;
    Some(10.0 * p.max(1e-20).log10())
}

/// The window of the full-load plateau after the chase upshift, from our own `params.csv` (columns `seconds` and `load`): it
/// starts 0.6 s after the load is back above 0.99 once the shift dip (load under 0.15) has passed and ends 0.2 s before the
/// throttle is released (`sound-rules` SW-1, SW-2). The `chase_throttle` window mixes the shift hole in, which jitters by
/// +-0.3 s from run to run (stock's does too); this one sits only where both sides are steady. None when the run has no
/// throttle press, no dip, or no full load after it.
pub fn plateau_window(params_csv: &str) -> Option<(f64, f64)> {
    let mut lines = params_csv.lines();
    let head: Vec<&str> = lines.next()?.split(',').collect();
    let ti = head.iter().position(|h| *h == "seconds")?;
    let li = head.iter().position(|h| *h == "load")?;
    let rows: Vec<(f64, f64)> = lines
        .filter_map(|l| {
            let c: Vec<&str> = l.split(',').collect();
            Some((c.get(ti)?.parse().ok()?, c.get(li)?.parse().ok()?))
        })
        .filter(|r: &(f64, f64)| r.0 >= PRESS)
        .collect();
    let rise = rows.iter().position(|r| r.1 > 0.5)?;
    let dip = rows[rise..].iter().position(|r| r.1 < 0.15)? + rise;
    let up = rows[dip..].iter().find(|r| r.1 > 0.99)?.0;
    let (a, b) = (up + 0.6, RELEASE - 0.2);
    (a < b).then_some((a, b))
}

pub fn rows(refs: &[Ref], x: &[f32], rate: u32) -> Vec<Row> {
    rows_with(refs, x, rate, None)
}

/// [`rows`] with the plateau window ([`plateau_window`]) for the spot named `chase_plateau`.
pub fn rows_with(refs: &[Ref], x: &[f32], rate: u32, plateau: Option<(f64, f64)>) -> Vec<Row> {
    refs.iter()
        .map(|r| {
            let w = WINDOWS.iter().find(|w| w.0 == r.spot).copied().or_else(|| {
                plateau
                    .filter(|_| r.spot == "chase_plateau")
                    .map(|p| ("chase_plateau", p.0, p.1))
            });
            let w = w.as_ref();
            let ours = w
                .and_then(|w| rms_dbfs(x, rate, w.1, w.2))
                .unwrap_or(f64::NAN);
            let detail = match (w, r.stock) {
                (Some(w), Some(s)) => {
                    format!("win {:.1}-{:.1} s, {:+.1} dB vs stock", w.1, w.2, ours - s)
                }
                (None, _) => format!("no window named {}", r.spot),
                _ => String::new(),
            };
            Row {
                label: format!("{} {}", r.spot, r.metric),
                ours,
                detail,
                r: r.clone(),
            }
        })
        .collect()
}

/// The 10-speed box of the stock capture unit (RQ-DRV-W900-BOX, spec sound-rules.md RP-2): the player's default W900 keeps its 18-speed; only this lane stands ours in for the captured unit.
pub const STOCK_BOX: &str = "10_speed_retarder";

/// The `ots` command line of the sound lane, capturing to `wav`.
pub fn ots_args(wav: &str) -> Vec<String> {
    [
        "play",
        "--at",
        AT,
        "--transmission",
        STOCK_BOX,
        "--view",
        "1",
        "--seconds",
        SECONDS,
        "--hidden",
        "--mute",
        "--vsync",
        "--sound-wav",
        wav,
    ]
    .map(String::from)
    .to_vec()
}

pub fn run(refs: &[Ref], exe: &Path, dir: &Path) -> Result<Vec<Row>, String> {
    let wav = dir.join("ours.wav");
    let wav_s = wav.to_string_lossy().replace('\\', "/");
    let args = ots_args(&wav_s);
    heavy(
        "vs-stock-sound",
        "--gpu",
        580,
        exe,
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        &[("OTS_KEYS", KEYS)],
        &dir.join("ots.log"),
    )?;
    let (rate, x) = read_wav(
        &std::fs::read(&wav)
            .map_err(|e| format!("{}: {e} (no capture: see ots.log)", wav.display()))?,
    )?;
    let plateau = std::fs::read_to_string(dir.join("ours.params.csv"))
        .ok()
        .and_then(|c| plateau_window(&c));
    Ok(rows_with(refs, &x, rate, plateau))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav16(rate: u32, ch: u16, s: &[i16]) -> Vec<u8> {
        let mut o = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        o.extend_from_slice(&16u32.to_le_bytes());
        o.extend_from_slice(&1u16.to_le_bytes());
        o.extend_from_slice(&ch.to_le_bytes());
        o.extend_from_slice(&rate.to_le_bytes());
        o.extend_from_slice(&(rate * u32::from(ch) * 2).to_le_bytes());
        o.extend_from_slice(&(ch * 2).to_le_bytes());
        o.extend_from_slice(&16u16.to_le_bytes());
        o.extend_from_slice(b"data");
        o.extend_from_slice(&((s.len() * 2) as u32).to_le_bytes());
        for v in s {
            o.extend_from_slice(&v.to_le_bytes());
        }
        o
    }

    /// Our own `params.csv` of three sound runs (seconds and load every 0.05 s, 44.9 to 50.3 s): the shift dip is at 46.36, 46.61 and 46.75 s.
    const RUNS: [&str; 3] = [
        include_str!("../testdata/plateau-1.csv"),
        include_str!("../testdata/plateau-2.csv"),
        include_str!("../testdata/plateau-3.csv"),
    ];

    #[test]
    fn the_sound_run_selects_the_stock_units_10_speed_box() {
        let a = ots_args("x.wav");
        let i = a
            .iter()
            .position(|s| s == "--transmission")
            .expect("--transmission");
        assert_eq!(a[i + 1], "10_speed_retarder");
    }

    /// Stock's capture unit had no trailer (telemetry `trailer []`, `trailer_connected false`, RQ-DRV-COAST): with ours coupled the 10.4 m/s
    /// coast ran 0.22 m/s2 against stock's 0.30 and the 8 to 7 downshift came late; the bobtail truck coasts at 0.31 and shifts like stock.
    #[test]
    fn the_sound_run_is_bobtail_like_the_stock_capture() {
        assert!(!ots_args("x.wav").iter().any(|s| s == "--trailer"));
    }

    #[test]
    fn plateau_starts_after_the_shift_dip_whatever_its_jitter() {
        let want = [(48.79, 49.80), (49.05, 49.80), (49.20, 49.80)];
        for (csv, w) in RUNS.iter().zip(want) {
            let p = plateau_window(csv).expect("plateau");
            assert!(
                (p.0 - w.0).abs() < 0.08 && (p.1 - w.1).abs() < 1e-9,
                "{p:?} want {w:?}"
            );
        }
        // No dip (load stays high) or no press: no plateau, so the row fails rather than reading a wrong window.
        assert_eq!(
            plateau_window("seconds,load\n45.0,0.05\n46.0,1.0\n47.0,1.0\n"),
            None
        );
        assert_eq!(plateau_window("seconds,load\n10.0,1.0\n"), None);
    }

    #[test]
    fn the_plateau_row_reads_its_own_window() {
        let refs =
            crate::table::parse("a\tchase_plateau\trms_dbfs\t-6.0206\t-9.0\t-3.0\tdBFS\tx\td\n")
                .unwrap();
        let mut y = vec![0.0f32; 48000 * 52];
        for v in y[48000 * 48..48000 * 50].iter_mut() {
            *v = 0.5;
        }
        let r = rows_with(&refs, &y, 48000, plateau_window(RUNS[0]));
        assert_eq!(r[0].verdict().name(), "PASS");
        assert!(r[0].detail.contains("win 48.8-49.8"), "{}", r[0].detail);
        let none = rows_with(&refs, &y, 48000, None);
        assert_eq!(none[0].verdict().name(), "FAIL");
    }

    #[test]
    fn reads_stereo_as_mono_mean() {
        let (rate, x) = read_wav(&wav16(48000, 2, &[16384, 0, -16384, 0])).unwrap();
        assert_eq!((rate, x), (48000, vec![0.25, -0.25]));
    }

    #[test]
    fn full_scale_square_is_zero_dbfs_and_half_is_minus_six() {
        let x = vec![1.0f32; 100];
        assert!((rms_dbfs(&x, 100, 0.0, 1.0).unwrap()).abs() < 1e-9);
        let h = vec![0.5f32; 100];
        assert!((rms_dbfs(&h, 100, 0.0, 1.0).unwrap() + 6.0206).abs() < 1e-3);
        assert_eq!(rms_dbfs(&h, 100, 2.0, 3.0), None);
    }

    #[test]
    fn rows_report_db_difference_and_fail_outside_the_range() {
        let refs = crate::table::parse("a\tcab_coast\trms_dbfs\t-6.0206\t-9.0\t-3.0\tdBFS\tx\td\na\tnope\trms_dbfs\t-6.0\t-9.0\t-3.0\tdBFS\tx\td\n").unwrap();
        let x = vec![0.5f32; 48000 * 20];
        let r = rows(&refs, &x, 48000);
        assert_eq!(r[0].verdict().name(), "PASS");
        assert!(r[0].detail.contains("+0.0 dB"), "{}", r[0].detail);
        assert_eq!(r[1].verdict().name(), "FAIL");
    }
}
