//! Mounting the ordered mod list at runtime (specs/mod-loading.md 6.2-6.4).
//! Source: stock mount behavior from specs/mod-loading.md; no file format is read here (the mod list parser
//! is in imp-mods-report).
//!
//! Input is the already filtered list (installed, compatible), in `active_mods[]` order.
//! The first mod gets priority 1001, each next one the previous value plus the number of
//! archives the previous one mounted. A higher number wins a file conflict, so the last
//! entry wins. Open: M-2 (no measured conflict test), M-3 (stock device priorities).
//!
//! HOOK for the owner: `Vfs` has no way to add an archive at a priority (only `mount_dir`,
//! which puts a folder in front). Implement [`MountTarget`] for `Vfs` (insert the archive into
//! its list sorted by descending priority, one entry per mounted archive).
#![allow(dead_code)]

use std::path::{Path, PathBuf};

/// Priority of the first mounted mod (6.3).
pub const FIRST_PRIORITY: i32 = 1001;
/// A package-level priority is clamped to this range (6.3).
pub const PRIORITY_MIN: i32 = -100_000;
pub const PRIORITY_MAX: i32 = 99_999;

/// Where mods get mounted. Returns how many archives the package mounted (1 for a plain package).
pub trait MountTarget {
    fn mount_package(&mut self, package: &Path, priority: i32) -> Result<u32, String>;
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct MountReport {
    /// (package, priority it was mounted at), in mount order.
    pub mounted: Vec<(PathBuf, i32)>,
    /// (package, reason): logged and skipped (6.7); the priority counter does not advance.
    pub failed: Vec<(PathBuf, String)>,
}

pub fn clamp_priority(p: i32) -> i32 {
    p.clamp(PRIORITY_MIN, PRIORITY_MAX)
}

/// Mounts `packages` in array order (6.2, 6.3). A failure skips that mod only (6.7).
pub fn mount_mods<T: MountTarget>(target: &mut T, packages: &[PathBuf]) -> MountReport {
    let mut report = MountReport::default();
    let mut next = FIRST_PRIORITY;
    for p in packages {
        let prio = clamp_priority(next);
        match target.mount_package(p, prio) {
            Ok(archives) => {
                report.mounted.push((p.clone(), prio));
                next = next.saturating_add(archives.max(1) as i32);
            }
            Err(e) => report.failed.push((p.clone(), e)),
        }
    }
    report
}

/// A priority-ordered file table: reference implementation of the lookup rule (6.4):
/// devices sorted by descending priority, first hit wins. Also what tests mount into.
#[derive(Debug, Default)]
pub struct PriorityStack {
    /// (priority, label, files)
    devices: Vec<(i32, String, Vec<String>)>,
}

impl PriorityStack {
    pub fn add(&mut self, priority: i32, label: &str, files: Vec<String>) {
        self.devices.push((priority, label.to_string(), files));
        // Stable sort, highest priority first.
        self.devices.sort_by_key(|d| std::cmp::Reverse(d.0));
    }
    /// Label of the device that serves `file`.
    pub fn lookup(&self, file: &str) -> Option<&str> {
        self.devices.iter().find(|d| d.2.iter().any(|f| f == file)).map(|d| d.1.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test target: each package is a name -> (archives, files, fails).
    struct Fake {
        stack: PriorityStack,
        archives: std::collections::HashMap<String, u32>,
        files: std::collections::HashMap<String, Vec<String>>,
        bad: Vec<String>,
    }
    impl Fake {
        fn new() -> Self {
            Fake { stack: PriorityStack::default(), archives: Default::default(), files: Default::default(), bad: vec![] }
        }
    }
    impl MountTarget for Fake {
        fn mount_package(&mut self, package: &Path, priority: i32) -> Result<u32, String> {
            let n = package.file_name().unwrap().to_string_lossy().into_owned();
            if self.bad.contains(&n) {
                return Err("unable to mount".into());
            }
            let count = *self.archives.get(&n).unwrap_or(&1);
            let files = self.files.get(&n).cloned().unwrap_or_default();
            for i in 0..count {
                self.stack.add(priority + i as i32, &n, if i == 0 { files.clone() } else { vec![] });
            }
            Ok(count)
        }
    }
    fn pk(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(|n| PathBuf::from(format!("mod/{n}"))).collect()
    }

    #[test]
    fn s6_3_first_priority_1001_then_plus_archives() {
        let mut f = Fake::new();
        f.archives.insert("b".into(), 3);
        let r = mount_mods(&mut f, &pk(&["a", "b", "c"]));
        let prios: Vec<i32> = r.mounted.iter().map(|m| m.1).collect();
        assert_eq!(prios, vec![1001, 1002, 1005]);
    }

    #[test]
    fn s6_2_mount_in_array_order() {
        let mut f = Fake::new();
        let r = mount_mods(&mut f, &pk(&["z", "a", "m"]));
        let names: Vec<_> = r.mounted.iter().map(|m| m.0.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["z", "a", "m"]);
    }

    #[test]
    fn s6_4_last_entry_wins_conflict() {
        let mut f = Fake::new();
        for n in ["a", "b", "c"] {
            f.files.insert(n.into(), vec!["def/x.sii".into()]);
        }
        f.files.insert("a".into(), vec!["def/x.sii".into(), "def/only_a.sii".into()]);
        mount_mods(&mut f, &pk(&["a", "b", "c"]));
        assert_eq!(f.stack.lookup("def/x.sii"), Some("c"));
        assert_eq!(f.stack.lookup("def/only_a.sii"), Some("a"));
        assert_eq!(f.stack.lookup("nothing"), None);
    }

    #[test]
    fn s6_7_failed_mount_is_skipped_priority_not_advanced() {
        let mut f = Fake::new();
        f.bad.push("b".into());
        let r = mount_mods(&mut f, &pk(&["a", "b", "c"]));
        assert_eq!(r.failed.len(), 1);
        let prios: Vec<i32> = r.mounted.iter().map(|m| m.1).collect();
        assert_eq!(prios, vec![1001, 1002]);
    }

    #[test]
    fn s6_3_priority_clamped() {
        assert_eq!(clamp_priority(200_000), 99_999);
        assert_eq!(clamp_priority(-200_000), -100_000);
        assert_eq!(clamp_priority(1001), 1001);
    }

    #[test]
    fn s6_2_empty_list_mounts_nothing() {
        let mut f = Fake::new();
        assert_eq!(mount_mods(&mut f, &[]), MountReport::default());
    }
}
