//! Measures engine, tire, wind, and combined truck sound levels at steady 30 mph
//! and 60 mph (exterior and cab), comparing `SynthTruck` against the game's own
//! authored FMOD banks (`EventTruck` + `master.bank` buses) and optional unmuted
//! stock WAV recordings (`--stock-30`, `--stock-60`).
//!
//! `cargo run --release -p wts-audio --example level_compare -- [--game DIR] [--out-dir DIR] [--prefix before] [--stock-30 FILE] [--stock-60 FILE]`

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result};
use wts_audio::decode::{self, wav_bytes};
use wts_audio::fev::Bank;
use wts_audio::mixer::{self, Config};
use wts_audio::truck_events::{EventLayer, EventTruck, load_event_data};
use wts_audio::truck_sound::{Surface, TruckSound, TruckSoundState, WheelSet};
use wts_audio::truck_synth::{RATE, RealSamples, SynthBank, SynthLayer, SynthTruck};
use wts_formats::vfs::Vfs;

const STEP_HZ: u32 = 60;
/// The spec's Volvo VNL 6x4 and 2-axle trailer (`sound-rules` E6-2 check values; cab-eye x right, y up, z back): the offline
/// measurement has no truck data, so it uses these emitters.
const VOLVO_TRACTOR: [[f32; 3]; 6] = [[-0.56, -1.91, -1.43], [1.70, -1.91, -1.43], [-0.40, -1.90, 3.47], [1.53, -1.90, 3.47], [-0.39, -1.90, 4.86], [1.53, -1.90, 4.86]];
const VOLVO_TRAILER: [[f32; 3]; 4] = [[-0.37, -1.87, 13.10], [1.51, -1.88, 13.07], [-0.39, -1.88, 15.84], [1.52, -1.87, 15.88]];
const RENDER_SECS: f32 = 5.0;
const SKIP_SECS: f32 = 2.0;

#[derive(Debug, Clone, Copy)]
struct Stats {
    rms_db: f32,
    peak_db: f32,
    b0_db: f32, // < 120 Hz
    b1_db: f32, // 120 - 500 Hz
    b2_db: f32, // 500 - 2000 Hz
    b3_db: f32, // > 2000 Hz
}

fn db(x: f64) -> f32 {
    (20.0 * x.max(1e-6).log10()) as f32
}

/// First-order crossover 4-band RMS energy (zero dependencies, deterministic).
fn analyze(stereo: &[f32], skip_frames: usize) -> Stats {
    let slice = &stereo[skip_frames * 2..];
    let n = (slice.len() / 2).max(1) as f64;
    let (mut sum2, mut peak) = (0.0f64, 0.0f64);
    let (mut e0, mut e1, mut e2, mut e3) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let lp = |hz: f64| {
        let rc = 1.0 / (std::f64::consts::TAU * hz);
        let dt = 1.0 / f64::from(RATE);
        dt / (rc + dt)
    };
    let (a120, a500, a2000) = (lp(120.0), lp(500.0), lp(2000.0));
    let (mut y120, mut y500, mut y2000) = (0.0f64, 0.0f64, 0.0f64);
    for ch in slice.chunks_exact(2) {
        let m = 0.5 * (f64::from(ch[0]) + f64::from(ch[1]));
        sum2 += 0.5 * (f64::from(ch[0]).powi(2) + f64::from(ch[1]).powi(2));
        peak = peak.max(f64::from(ch[0].abs())).max(f64::from(ch[1].abs()));
        y120 += a120 * (m - y120);
        y500 += a500 * (m - y500);
        y2000 += a2000 * (m - y2000);
        e0 += y120 * y120;
        e1 += (y500 - y120).powi(2);
        e2 += (y2000 - y500).powi(2);
        e3 += (m - y2000).powi(2);
    }
    Stats { rms_db: db((sum2 / n).sqrt()), peak_db: db(peak), b0_db: db((e0 / n).sqrt()), b1_db: db((e1 / n).sqrt()), b2_db: db((e2 / n).sqrt()), b3_db: db((e3 / n).sqrt()) }
}

fn render_steady(truck: &mut dyn TruckSound, state: TruckSoundState) -> Vec<f32> {
    let (mut audio, mut mix) = mixer::new(Config { rate: RATE, ..Config::default() });
    let ticks = (RENDER_SECS * STEP_HZ as f32) as usize;
    let per_tick = (RATE / STEP_HZ) as usize;
    let mut pcm = vec![0.0f32; ticks * per_tick * 2];
    for i in 0..ticks {
        truck.update(&mut audio, &state, 1.0 / STEP_HZ as f32);
        mix.render(&mut pcm[i * per_tick * 2..(i + 1) * per_tick * 2]);
        audio.collect();
    }
    truck.stop(&mut audio);
    pcm
}

fn state_for(mph: f32, in_cab: bool) -> TruckSoundState {
    let speed = mph / 2.236_936;
    let (rpm, load, gear, turbo) = if mph < 45.0 { (1150.0, 0.35, 9, 0.25) } else { (1400.0, 0.45, 12, 0.45) };
    TruckSoundState { engine_on: true, rpm, throttle: load, engine_load: load, turbo, speed, gear, surface: Surface::Asphalt, in_cab, wheels: WheelSet::from_offsets(&VOLVO_TRACTOR, &VOLVO_TRAILER), ..TruckSoundState::default() }
}

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut take = |name: &str| {
        let i = args.iter().position(|a| a == name)?;
        let v = args.get(i + 1).cloned();
        args.drain(i..(i + 2).min(args.len()));
        v
    };
    let game = take("--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let out_dir = take("--out-dir").map(PathBuf::from);
    let prefix = take("--prefix").unwrap_or_else(|| "measure".into());
    let stock_30 = take("--stock-30");
    let stock_60 = take("--stock-60");

    let vfs = Arc::new(Vfs::open(Path::new(&game)).with_context(|| game.clone())?);
    let read = |p: &str| vfs.read(p).ok();

    println!("=== master.bank buses ===");
    if let (Some(mb), Some(mg)) = (read("sound/master/master.bank"), read("sound/master/master.bank.guids")) {
        let mut master = Bank::parse(&mb)?;
        master.apply_guids(&String::from_utf8_lossy(&mg));
        for b in [
            "bus:/",
            "bus:/outside",
            "bus:/outside/exterior",
            "bus:/outside/exterior/truck_engine",
            "bus:/outside/exterior/truck_exhaust",
            "bus:/outside/exterior/truck_turbo",
            "bus:/outside/exterior/truck_noise",
            "bus:/cabin",
            "bus:/cabin/interior",
        ] {
            if let Some(bus) = master.bus_by_name(b) {
                let chain = master.bus_chain_db(b).unwrap_or(0.0);
                println!("  {b:36} own {:+5.1} dB  chain {:+5.1} dB", bus.volume_db, chain);
            }
        }
    }

    let synth_bank = Arc::new(SynthBank::new(6));
    let real = Arc::new(OnceLock::<RealSamples>::new());
    let ev_data = load_event_data(&read, "sound/truck/kenworth_w900.bank").context("load ATS sound banks")?;
    println!(
        "bus linear gains: engine={:.3}, exhaust={:.3}, turbo={:.3}, noise={:.3}",
        ev_data.buses.engine, ev_data.buses.exhaust, ev_data.buses.turbo, ev_data.buses.noise
    );

    if let Some(dir) = &out_dir {
        std::fs::create_dir_all(dir)?;
    }
    let skip = (SKIP_SECS * RATE as f32) as usize;
    let layers: [(&str, Option<SynthLayer>, Option<EventLayer>); 4] = [
        ("engine", Some(SynthLayer::Engine), Some(EventLayer::Engine)),
        ("tire", Some(SynthLayer::Tire), Some(EventLayer::Tire)),
        ("wind", Some(SynthLayer::Wind), Some(EventLayer::Wind)),
        ("mix", None, None),
    ];

    println!("\n| Speed | Mode | Layer | Bank RMS | Synth RMS | Gap (S-B) | Bank Peak | Synth Peak | Bands Synth (<120 / 120-500 / 500-2k / >2k) | Bands Bank |");
    println!("|---|---|---|---|---|---|---|---|---|---|---|");

    for (mph, tag) in [(30.0f32, "30mph"), (60.0f32, "60mph")] {
        for (in_cab, mode) in [(false, "ext"), (true, "cab")] {
            let st = state_for(mph, in_cab);
            for (lname, sl, el) in layers {
                let mut ev = EventTruck::from_loaded(&ev_data, synth_bank.clone(), real.clone()).context("init EventTruck")?;
                ev.set_solo(el);
                let pcm_ev = render_steady(&mut ev, st);

                let mut syn = SynthTruck::new(synth_bank.clone(), real.clone());
                syn.set_solo(sl);
                let pcm_syn = render_steady(&mut syn, st);

                let se = analyze(&pcm_ev, skip);
                let ss = analyze(&pcm_syn, skip);
                println!(
                    "| {tag} | {mode} | {lname:6} | {:6.1} | {:6.1} | {:+6.1} dB | {:6.1} | {:6.1} | {:5.1}/{:5.1}/{:5.1}/{:5.1} | {:5.1}/{:5.1}/{:5.1}/{:5.1} |",
                    se.rms_db, ss.rms_db, ss.rms_db - se.rms_db, se.peak_db, ss.peak_db,
                    ss.b0_db, ss.b1_db, ss.b2_db, ss.b3_db, se.b0_db, se.b1_db, se.b2_db, se.b3_db
                );
                if lname == "mix"
                    && let Some(dir) = &out_dir
                {
                    std::fs::write(dir.join(format!("{prefix}-{tag}-{mode}-synth.wav")), wav_bytes(RATE, 2, &pcm_syn))?;
                    std::fs::write(dir.join(format!("{prefix}-{tag}-{mode}-events.wav")), wav_bytes(RATE, 2, &pcm_ev))?;
                }
            }
        }
    }

    for (label, path) in [("stock-30", stock_30), ("stock-60", stock_60)] {
        if let Some(p) = path {
            let w = decode::wav(&std::fs::read(&p)?)?;
            let st_buf: Vec<f32> = if w.channels == 2 { w.data.to_vec() } else { w.data.iter().flat_map(|&s| [s, s]).collect() };
            let st = analyze(&st_buf, 0);
            println!("\n{label} ({p}): RMS {:.1} dBFS, Peak {:.1} dBFS, bands {:.1}/{:.1}/{:.1}/{:.1}", st.rms_db, st.peak_db, st.b0_db, st.b1_db, st.b2_db, st.b3_db);
        }
    }
    Ok(())
}
