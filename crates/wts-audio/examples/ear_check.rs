//! Measures windows of a recording for an ear check against stock: loudness over time, and per window the RMS
//! in octave bands and the level at each engine order (the firing harmonics a given rpm puts in the sound).
//!
//! ```text
//! ear_check env FILE [STEP_S]                     RMS dBFS every STEP_S seconds (default 0.5): find the edges
//! ear_check win FILE START END [RPM]              one window: RMS, octave bands 31.5 Hz .. 16 kHz, and with
//!                                                 RPM the spectrum level at orders 0.5 .. 12 (dB, +-3 % around
//!                                                 order x rpm / 60 Hz) and the 8 strongest peaks 20 .. 4000 Hz
//! ```
//! Spectra are mono (left plus right halved), 16384-point Hann frames with half overlap, power averaged.
//! Band and order levels are dB relative to full scale of the averaged power spectrum (bands summed).
use anyhow::{Context, Result, bail};
use wts_audio::decode;

const N: usize = 16384;

fn db(p: f64) -> f64 {
    10.0 * p.max(1e-14).log10()
}

fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -std::f64::consts::TAU / len as f64;
        let (wr, wi) = (ang.cos(), ang.sin());
        for i in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0f64, 0.0f64);
            for k in 0..len / 2 {
                let (ur, ui) = (re[i + k], im[i + k]);
                let (xr, xi) = (re[i + k + len / 2], im[i + k + len / 2]);
                let (vr, vi) = (xr * cr - xi * ci, xr * ci + xi * cr);
                re[i + k] = ur + vr;
                im[i + k] = ui + vi;
                re[i + k + len / 2] = ur - vr;
                im[i + k + len / 2] = ui - vi;
                let t = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = t;
            }
        }
        len <<= 1;
    }
}

fn mono(path: &str) -> Result<(u32, Vec<f32>)> {
    let bytes = std::fs::read(path).with_context(|| path.to_string())?;
    let w = decode::wav(&bytes)?;
    let ch = w.channels as usize;
    Ok((w.rate, w.data.chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect()))
}

/// Power spectrum averaged over the window, per bin, scaled so a full-scale sine sums to about 0.5 over its bins.
fn spectrum(x: &[f32]) -> Vec<f64> {
    let win: Vec<f64> = (0..N).map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / N as f64).cos()).collect();
    let wsum: f64 = win.iter().map(|w| w * w).sum();
    let mut acc = vec![0.0f64; N / 2];
    let mut frames = 0;
    let mut at = 0;
    while at + N <= x.len() {
        let mut re: Vec<f64> = (0..N).map(|i| f64::from(x[at + i]) * win[i]).collect();
        let mut im = vec![0.0; N];
        fft(&mut re, &mut im);
        for k in 1..N / 2 {
            acc[k] += 2.0 * (re[k] * re[k] + im[k] * im[k]) / (wsum * N as f64);
        }
        frames += 1;
        at += N / 2;
    }
    if frames > 0 {
        acc.iter_mut().for_each(|p| *p /= f64::from(frames));
    }
    acc
}

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.first().map(String::as_str) {
        Some("env") => {
            let (rate, x) = mono(a.get(1).context("FILE")?)?;
            let step = a.get(2).map_or(Ok(0.5), |s| s.parse::<f64>())?;
            let n = (step * f64::from(rate)) as usize;
            for (i, c) in x.chunks(n.max(1)).enumerate() {
                let p = c.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / c.len() as f64;
                println!("{:8.2} {:7.1}", i as f64 * step, db(p));
            }
        }
        Some("win") => {
            let (rate, x) = mono(a.get(1).context("FILE")?)?;
            let s: f64 = a.get(2).context("START")?.parse()?;
            let e: f64 = a.get(3).context("END")?.parse()?;
            let rpm: Option<f64> = a.get(4).map(|r| r.parse()).transpose()?;
            let (i0, i1) = ((s * f64::from(rate)) as usize, ((e * f64::from(rate)) as usize).min(x.len()));
            if i0 + N > i1 {
                bail!("window shorter than {} s", N as f64 / f64::from(rate));
            }
            let w = &x[i0..i1];
            let p = w.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / w.len() as f64;
            println!("window {s:.2}..{e:.2} s: RMS {:.1} dBFS", db(p));
            let sp = spectrum(w);
            let hz = |k: usize| k as f64 * f64::from(rate) / N as f64;
            let bin = |f: f64| (f * N as f64 / f64::from(rate)).round() as usize;
            let mut line = String::from("octave bands (Hz: dB):");
            let mut c = 31.25;
            while c < 20000.0 {
                let (lo, hi) = (bin(c / 2f64.sqrt()).max(1), bin(c * 2f64.sqrt()).min(N / 2 - 1));
                line += &format!(" {:.0}: {:.1},", c, db(sp[lo..=hi].iter().sum()));
                c *= 2.0;
            }
            println!("{}", line.trim_end_matches(','));
            if let Some(rpm) = rpm {
                let f0 = rpm / 60.0;
                let mut line = format!("engine orders at {rpm:.0} rpm ({f0:.2} Hz; order: dB):");
                for o in (1..=24).map(|h| h as f64 * 0.5) {
                    let f = f0 * o;
                    let (lo, hi) = (bin(f * 0.97).max(1), bin(f * 1.03).min(N / 2 - 1));
                    let peak = sp[lo..=hi].iter().copied().fold(0.0, f64::max);
                    line += &format!(" {o}: {:.1},", db(peak));
                }
                println!("{}", line.trim_end_matches(','));
            }
            let mut peaks: Vec<(usize, f64)> = (bin(20.0).max(2)..bin(4000.0)).filter(|&k| sp[k] > sp[k - 1] && sp[k] >= sp[k + 1]).map(|k| (k, sp[k])).collect();
            peaks.sort_by(|a, b| b.1.total_cmp(&a.1));
            let list: Vec<String> = peaks.iter().take(8).map(|(k, p)| format!("{:.1} Hz {:.1} dB", hz(*k), db(*p))).collect();
            println!("strongest peaks: {}", list.join(", "));
        }
        _ => bail!("usage: ear_check env FILE [STEP_S] | win FILE START END [RPM]"),
    }
    Ok(())
}
