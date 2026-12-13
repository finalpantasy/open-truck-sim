//! Build stamps: a binary the harness launches must come from this checkout's HEAD and tree.
//! Lane worktrees share a target directory, so another checkout's build can sit at the same exe path.
//! `just vs-stock` runs `wts-vs-stock stamp <area>` right after its own build; `check` refuses an exe whose
//! stamp is missing, from another checkout, from another HEAD, from another dirty tree, or whose file changed since.

use std::path::{Path, PathBuf};
use std::process::Command;

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    })
}

fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let o = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if o.status.success() {
        Ok(o.stdout)
    } else {
        Err(format!("git {}: {}", args.join(" "), o.status))
    }
}

/// Checkout path, HEAD and a tree hash (status plus diff against HEAD; `clean` when both are empty).
pub fn identity(dir: &Path) -> Result<String, String> {
    let top = git(dir, &["rev-parse", "--show-toplevel"])?;
    let top = String::from_utf8_lossy(&top)
        .trim()
        .replace('\\', "/")
        .to_lowercase();
    let head = git(dir, &["rev-parse", "HEAD"])?;
    let head = String::from_utf8_lossy(&head).trim().to_string();
    let mut tree = git(dir, &["status", "--porcelain"])?;
    tree.extend(git(dir, &["diff", "HEAD"])?);
    let dirty = if tree.is_empty() {
        "clean".to_string()
    } else {
        format!("dirty-{:016x}", fnv(&tree))
    };
    Ok(format!("checkout={top} head={head} tree={dirty}"))
}

/// Size and modification time: changes when anything rewrites the exe.
pub fn exe_sig(exe: &Path) -> Result<String, String> {
    let m = std::fs::metadata(exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    let t = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Ok(format!("size={} mtime={t}", m.len()))
}

fn stamp_path(exe: &Path) -> PathBuf {
    let mut s = exe.as_os_str().to_owned();
    s.push(".stamp");
    s.into()
}

pub fn write(exe: &Path, id: &str) -> Result<(), String> {
    let text = format!("{id}\n{}\n", exe_sig(exe)?);
    std::fs::write(stamp_path(exe), text).map_err(|e| format!("{}: {e}", stamp_path(exe).display()))
}

/// Compares a stamp text with the current identity and exe signature; Err says why the exe is refused.
pub fn verify(stamp: Option<&str>, id: &str, sig: &str) -> Result<(), String> {
    let Some(stamp) = stamp else {
        return Err("no build stamp (not built by `just vs-stock`)".into());
    };
    let mut l = stamp.lines();
    let (sid, ssig) = (l.next().unwrap_or(""), l.next().unwrap_or(""));
    if sid != id {
        return Err(format!(
            "built from another checkout, commit or tree\n  exe stamp: {sid}\n  here:      {id}"
        ));
    }
    if ssig != sig {
        return Err("the exe changed after it was stamped (another build wrote it)".into());
    }
    Ok(())
}

/// Refuses an exe that was not built from the checkout at `dir` as it is now.
pub fn check(exe: &Path, dir: &Path) -> Result<(), String> {
    let stamp = std::fs::read_to_string(stamp_path(exe)).ok();
    verify(stamp.as_deref(), &identity(dir)?, &exe_sig(exe)?).map_err(|e| {
        format!(
            "refusing {}: {e}; run `just vs-stock <area>` from this checkout to rebuild",
            exe.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "checkout=a:/main head=aaa tree=clean";

    #[test]
    fn matching_stamp_passes() {
        let s = format!("{ID}\nsize=1 mtime=2\n");
        assert!(verify(Some(&s), ID, "size=1 mtime=2").is_ok());
    }

    #[test]
    fn missing_foreign_or_rewritten_exe_is_refused() {
        let s = format!("{ID}\nsize=1 mtime=2\n");
        assert!(verify(None, ID, "size=1 mtime=2").is_err());
        let lane = "checkout=a:/wt/lane head=aaa tree=clean";
        assert!(verify(Some(&s), lane, "size=1 mtime=2").is_err());
        let moved = "checkout=a:/main head=bbb tree=clean";
        assert!(verify(Some(&s), moved, "size=1 mtime=2").is_err());
        let dirty = "checkout=a:/main head=aaa tree=dirty-1";
        assert!(verify(Some(&s), dirty, "size=1 mtime=2").is_err());
        assert!(verify(Some(&s), ID, "size=1 mtime=3").is_err());
    }

    #[test]
    fn real_exe_stamped_here_passes_and_a_rewrite_is_refused() {
        let d = std::env::temp_dir().join(format!("vs-stamp-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let exe = d.join("x.exe");
        std::fs::write(&exe, b"one").unwrap();
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        write(&exe, &identity(here).unwrap()).unwrap();
        assert!(check(&exe, here).is_ok());
        std::fs::write(&exe, b"another build").unwrap();
        assert!(check(&exe, here).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
