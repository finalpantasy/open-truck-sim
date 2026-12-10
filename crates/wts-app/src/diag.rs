//! Session log and panic report (docs/diagnostics.md). At start `<home>/ots.log` is opened (the one
//! before it kept as `ots.prev.log`) with a header a player can paste into a bug report; a panic hook
//! appends the panic to it and writes `<home>/crash-<time>.txt` (header, message, location, backtrace),
//! then runs the hook that was there before, so stderr is unchanged. Nothing is written per frame:
//! only at start, through [`note`] on events, and on panic. `--no-log` turns it all off.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

struct State {
    home: PathBuf,
    header: String,
    scrub: Option<String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// `%LOCALAPPDATA%\OpenTruckSim\home`, the folder that holds `profiles/` and `mod/`.
pub fn default_home() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("OpenTruckSim").join("home"))
}

/// `args` minus `--no-log`; installs the log and the hook unless it was given. Call first in `main`.
pub fn start(args: &mut Vec<String>, game: &Path) {
    let before = args.len();
    args.retain(|a| a != "--no-log");
    if args.len() != before {
        return;
    }
    if let Some(home) = default_home() {
        let user = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).ok();
        install(&home, game, user.as_deref());
    }
}

/// Opens the log under `home` and sets the panic hook. `user` is the user's home folder, replaced by `~`.
pub fn install(home: &Path, game: &Path, user: Option<&str>) {
    let header = header(home, game, user);
    // The menu starts the drive as a child process: it carries on in the parent's log.
    let child = std::env::var_os("OTS_LOG_SESSION").is_some();
    if std::fs::create_dir_all(home).is_err() {
        return; // a log that cannot be written never stops the game
    }
    if child {
        append(&home.join("ots.log"), &format!("--- new process {}\n", stamp()));
    } else if rotate(home, &header).is_err() {
        return;
    } else {
        unsafe { std::env::set_var("OTS_LOG_SESSION", "1") }; // before any thread starts
    }
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(State { home: home.to_path_buf(), header, scrub: user.map(str::to_string) });
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report(info);
        previous(info);
    }));
}

/// One event line (a GPU name after the renderer starts, a level loaded, a mode switch). The hook point
/// for the renderer: `diag::note(&format!("gpu: {name}, driver {driver}"))`.
#[allow(dead_code)]
pub fn note(line: &str) {
    let guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = guard.as_ref() {
        append(&s.home.join("ots.log"), &format!("[{}] {}\n", stamp(), scrub(line, s.scrub.as_deref())));
    }
}

/// Keeps the last log as `ots.prev.log`, starts a new `ots.log` with `header`.
pub fn rotate(home: &Path, header: &str) -> std::io::Result<()> {
    let log = home.join("ots.log");
    if log.exists() {
        let prev = home.join("ots.prev.log");
        let _ = std::fs::remove_file(&prev);
        std::fs::rename(&log, &prev)?;
    }
    std::fs::write(&log, header)
}

/// What a player pastes into a report: build, system, game path and mods. User folder replaced by `~`.
pub fn header(home: &Path, game: &Path, user: Option<&str>) -> String {
    let mut h = String::new();
    let _ = writeln!(h, "Open Truck Sim log, started {}", stamp());
    let hash = option_env!("OTS_GIT_HASH").unwrap_or("unknown");
    let _ = writeln!(h, "ots: {} (git {hash}), {}", env!("CARGO_PKG_VERSION"), if cfg!(debug_assertions) { "debug" } else { "release" });
    let _ = writeln!(h, "os: {}", os_version());
    let cpu = std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_else(|_| "unknown".into());
    let cores = std::thread::available_parallelism().map_or(0, |n| n.get());
    let _ = writeln!(h, "cpu: {cpu}, {cores} logical cores");
    let _ = writeln!(h, "game: {}", scrub(&game.to_string_lossy(), user));
    let _ = writeln!(h, "home: {}", scrub(&home.to_string_lossy(), user));
    let _ = writeln!(h, "gpu: (not yet known; the renderer adds a line with diag::note after it starts)");
    let mods = wts_formats::modpack::scan(&home.join("mod"));
    let _ = writeln!(h, "installed mods ({}): {}", mods.len(), mods.iter().map(|m| m.id.as_str()).collect::<Vec<_>>().join(", "));
    for p in wts_save::profile::Profile::list(&home.join("profiles")) {
        if let Ok(active) = p.active_mods() {
            let ids: Vec<&str> = active.iter().map(|(id, _)| id.as_str()).collect();
            let _ = writeln!(h, "active mods, profile {}: {}", p.dir.file_name().map(|n| n.to_string_lossy()).unwrap_or_default(), if ids.is_empty() { "none".into() } else { ids.join(", ") });
        }
    }
    h
}

fn os_version() -> String {
    if cfg!(windows)
        && let Ok(o) = std::process::Command::new("cmd").args(["/C", "ver"]).output()
    {
        let t = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if !t.is_empty() {
            return t;
        }
    }
    std::env::consts::OS.to_string()
}

/// `text` with every spelling of the user's folder (either slash, any case) replaced by `~`.
pub fn scrub(text: &str, user: Option<&str>) -> String {
    let Some(u) = user.filter(|u| !u.is_empty()) else { return text.to_string() };
    let fwd = u.replace('\\', "/");
    let mut out = String::with_capacity(text.len());
    let (lt, lu) = (text.to_ascii_lowercase().replace('\\', "/"), fwd.to_ascii_lowercase());
    let mut i = 0;
    while i < text.len() {
        if lt[i..].starts_with(&lu) {
            out.push('~');
            i += lu.len();
        } else {
            let c = text[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

fn report(info: &std::panic::PanicHookInfo<'_>) {
    let guard = match STATE.try_lock() {
        Ok(g) => g,
        Err(_) => return, // the panic came while the log was being written: skip, never deadlock
    };
    let Some(s) = guard.as_ref() else { return };
    let msg = info.payload().downcast_ref::<&str>().map(|m| m.to_string()).or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_else(|| "(no message)".into());
    let at = info.location().map_or("unknown".to_string(), |l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
    let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
    let bt = std::backtrace::Backtrace::force_capture();
    let body = scrub(&format!("PANIC [{}] thread '{thread}' at {at}\n{msg}\nbacktrace:\n{bt}\n", stamp()), s.scrub.as_deref());
    append(&s.home.join("ots.log"), &body);
    let file = s.home.join(format!("crash-{}.txt", stamp_file()));
    let _ = std::fs::write(&file, format!("{}\n{body}\nPlease send this file with your report.\n", s.header));
}

fn append(path: &Path, text: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).open(path) {
        let _ = f.write_all(text.as_bytes());
    }
}

fn civil() -> (i64, u32, u32, u32, u32, u32) {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, (rem / 3600) as u32, (rem % 3600 / 60) as u32, (rem % 60) as u32)
}

fn stamp() -> String {
    let (y, mo, d, h, mi, s) = civil();
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC")
}

fn stamp_file() -> String {
    let (y, mo, d, h, mi, s) = civil();
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ots-diag-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn header_scrubs_the_user_folder() {
        let home = temp("header");
        let user = home.to_string_lossy().to_string();
        let game = home.join("Games").join("ATS");
        std::fs::create_dir_all(home.join("mod").join("my_mod")).unwrap();
        let h = header(&home.join("home"), &game, Some(&user));
        assert!(h.contains("game: ~/Games/ATS") || h.contains("game: ~\\Games\\ATS"), "{h}");
        assert!(!h.to_ascii_lowercase().contains(&user.replace('\\', "/").to_ascii_lowercase()), "{h}");
        assert!(h.contains("cpu: ") && h.contains("os: ") && h.contains("ots: "), "{h}");
        assert_eq!(scrub("C:\\Users\\Tester\\x and c:/users/tester/y", Some("C:\\Users\\Tester")), "~\\x and ~/y");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn previous_log_is_kept() {
        let home = temp("rotate");
        rotate(&home, "first\n").unwrap();
        rotate(&home, "second\n").unwrap();
        rotate(&home, "third\n").unwrap();
        assert_eq!(std::fs::read_to_string(home.join("ots.log")).unwrap(), "third\n");
        assert_eq!(std::fs::read_to_string(home.join("ots.prev.log")).unwrap(), "second\n");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn panic_in_a_thread_writes_a_crash_file() {
        let home = temp("panic");
        let user = home.to_string_lossy().to_string();
        install(&home, Path::new("G:/Games/ATS"), Some(&user));
        note("gpu: Test GPU, driver 1.0");
        let r = std::thread::Builder::new().name("worker-x".into()).spawn(|| panic!("boom in the test")).unwrap().join();
        assert!(r.is_err());
        let crash = std::fs::read_dir(&home).unwrap().flatten().find(|e| e.file_name().to_string_lossy().starts_with("crash-")).expect("crash file").path();
        let text = std::fs::read_to_string(&crash).unwrap();
        assert!(text.contains("boom in the test") && text.contains("diag.rs:") && text.contains("worker-x") && text.contains("backtrace:") && text.contains("cpu: "), "{text}");
        let log = std::fs::read_to_string(home.join("ots.log")).unwrap();
        assert!(log.contains("PANIC") && log.contains("gpu: Test GPU"), "{log}");
        let _ = std::fs::remove_dir_all(&home);
    }
}
