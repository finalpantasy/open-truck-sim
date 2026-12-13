//! Translates the manifest's functions from the player's executable into `$OUT_DIR/translated.rs`.
//! Without `ROADWRIGHT_GAME_DIR` (or when a fingerprint does not match this game build) the crate builds
//! empty and `STATUS` says why; nothing from the executable is ever written outside `OUT_DIR`.

use std::path::PathBuf;
use std::{env, fs};

fn main() {
    println!("cargo::rustc-check-cfg=cfg(stock_translated)");
    println!("cargo::rerun-if-env-changed=ROADWRIGHT_GAME_DIR");
    println!("cargo::rerun-if-changed=build.rs");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let result = (|| -> Result<wts_translate::Output, String> {
        let dir = env::var_os("ROADWRIGHT_GAME_DIR").ok_or("ROADWRIGHT_GAME_DIR is not set")?;
        let exe = PathBuf::from(dir).join(wts_translate::EXE_IN_GAME_DIR);
        if !exe.is_file() {
            return Err(format!("no game executable at {}", exe.display()));
        }
        println!("cargo::rerun-if-changed={}", exe.display());
        let bytes = fs::read(&exe).map_err(|e| format!("cannot read {}: {e}", exe.display()))?;
        wts_translate::translate(&bytes, wts_translate::manifest::ATS)
    })();
    let (code, report, status) = match result {
        Ok(o) => {
            println!("cargo::rustc-cfg=stock_translated");
            (o.code, o.report, String::new())
        }
        Err(e) => (String::new(), String::new(), e),
    };
    fs::write(out.join("translated.rs"), code).expect("write translated.rs");
    fs::write(out.join("report.txt"), report).expect("write report.txt");
    fs::write(out.join("status.txt"), status).expect("write status.txt");
}
