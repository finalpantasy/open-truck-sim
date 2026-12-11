//! Crash-safe file writes for saves, profiles and configs: the bytes go to `<name>.atomic` in the same
//! folder (the stock temp name, spec `save-format.md` 9.1), are flushed and synced to disk, then renamed
//! over the target. A crash or power loss leaves the old file or the new one, never half of either.
//! The bytes written are exactly the bytes given.

use std::io::Write;
use std::path::{Path, PathBuf};

/// Whether the file being replaced is kept. Stock keeps none on a normal save (`Off`, the default);
/// `Bak` keeps the previous file as `<name>.bak` (replaced on each write).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backup {
    #[default]
    Off,
    Bak,
}

fn sibling(p: &Path, suffix: &str) -> PathBuf {
    let mut name = p.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    p.with_file_name(name)
}

/// Renames with a few retries: Windows refuses for a moment while another handle (a reader, a scanner) is open.
fn rename_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Err(_) if tries < 25 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            r => return r,
        }
    }
}

/// Writes `bytes` to `path` atomically.
pub fn write_atomic(path: &Path, bytes: &[u8], backup: Backup) -> std::io::Result<()> {
    write_atomic_with(path, backup, |f| f.write_all(bytes))
}

/// Like [`write_atomic`] with the content produced by `fill` (also the failure-injection point of the tests).
/// On any error the temp file is removed and `path` is untouched.
/// save-format-complete 6, S14, S15: write to <target>.atomic, then rename over the target; a failed write keeps the old file.
/// save-format-complete S14b: no time budget aborts a write.
pub fn write_atomic_with(path: &Path, backup: Backup, fill: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>) -> std::io::Result<()> {
    let tmp = sibling(path, ".atomic");
    let r = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        fill(&mut f)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        if backup == Backup::Bak && path.is_file() {
            let bak = sibling(path, ".bak");
            let bak_tmp = sibling(path, ".bak.atomic");
            std::fs::copy(path, &bak_tmp)?;
            rename_retry(&bak_tmp, &bak).inspect_err(|_| {
                let _ = std::fs::remove_file(&bak_tmp);
            })?;
        }
        rename_retry(&tmp, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wts-atomic-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    /// A writer that dies after 5 bytes, as a crash mid-write would.
    fn dies_midway(f: &mut std::fs::File) -> std::io::Result<()> {
        f.write_all(b"HALF!")?;
        Err(std::io::Error::other("injected failure"))
    }

    // save-format-complete S14b, SFC-6: the time budget is below 0 and never fires, so a slow write still commits.

    #[test]
    fn a_slow_write_is_never_cut_short() {
        let d = dir("slow");
        let p = d.join("game.sii");
        write_atomic_with(&p, Backup::Off, |f| {
            for _ in 0..3 {
                std::thread::sleep(std::time::Duration::from_millis(120));
                f.write_all(b"chunk")?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"chunkchunkchunk");
        std::fs::remove_dir_all(&d).unwrap();
    }

    // save-format-complete 6, S14, S15: no .atomic is left after a commit.

    #[test]
    fn round_trip_is_byte_identical_and_leaves_no_temp() {
        let d = dir("rt");
        let p = d.join("game.sii");
        let data: Vec<u8> = (0..70_000u32).map(|i| (i * 31 % 251) as u8).collect();
        write_atomic(&p, &data, Backup::Off).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), data);
        write_atomic(&p, b"second", Backup::Off).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"second");
        assert_eq!(names(&d), ["game.sii"]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    // save-format-complete 6, S14, S15: a failed write changes nothing.

    #[test]
    fn failed_write_keeps_the_old_file_and_cleans_up() {
        let d = dir("fail");
        let p = d.join("profile.sii");
        std::fs::write(&p, b"OLD PROFILE").unwrap();
        assert!(write_atomic_with(&p, Backup::Off, dies_midway).is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"OLD PROFILE");
        assert_eq!(names(&d), ["profile.sii"]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn direct_write_loses_the_old_file_on_the_same_failure() {
        // The old call sites: create-truncate the target, then write. The same injected failure destroys the save.
        let d = dir("direct");
        let p = d.join("profile.sii");
        std::fs::write(&p, b"OLD PROFILE").unwrap();
        let mut f = std::fs::File::create(&p).unwrap();
        assert!(dies_midway(&mut f).is_err());
        drop(f);
        assert_eq!(std::fs::read(&p).unwrap(), b"HALF!");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn unwritable_temp_fails_without_touching_the_target() {
        let d = dir("ro");
        let p = d.join("a.sii");
        std::fs::write(&p, b"OLD").unwrap();
        // A directory squatting on the temp name makes the create fail.
        std::fs::create_dir(d.join("a.sii.atomic")).unwrap();
        assert!(write_atomic(&p, b"NEW", Backup::Off).is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"OLD");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn backup_keeps_the_previous_file() {
        let d = dir("bak");
        let p = d.join("config.cfg");
        write_atomic(&p, b"one", Backup::Bak).unwrap();
        assert_eq!(names(&d), ["config.cfg"]);
        write_atomic(&p, b"two", Backup::Bak).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        assert_eq!(std::fs::read(d.join("config.cfg.bak")).unwrap(), b"one");
        assert!(write_atomic_with(&p, Backup::Bak, dies_midway).is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        assert_eq!(names(&d), ["config.cfg", "config.cfg.bak"]);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
