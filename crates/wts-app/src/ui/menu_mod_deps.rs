//! The MISSING DEPENDENCIES window as a pure model (specs/mod-loading.md 7.2-7.4).
//! Save `info.sii` `dependencies[]` entries are `dlc|id|name`, `rdlc|id|name`, `mod|package|name`.
//! HOOK for the owner: draw the rows in the menu; open the window when `window.is_some()`.
//! Open: M-8 (which mod kinds block Continue). Until settled, a missing mod allows Continue
//! (prompt "The game might become broken!"); `MOD_BLOCKS_CONTINUE` is the one switch.
#![allow(dead_code)]

pub const MOD_BLOCKS_CONTINUE: bool = false; // open M-8

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    RequiredDlc,
    OptionalDlc,
    LocalMod,
    WorkshopMod,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub kind: Kind,
    /// Package token reduced to the bare name (7.2).
    pub package: String,
    pub name: String,
    pub blocks_continue: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prompt {
    /// Continue is blocked: "You need to fix the problem before you can load this save."
    Fatal,
    /// Only removable DLC missing: "Some functionality might be lost!"
    LostFunctionality,
    /// Mods missing: "The game might become broken!"
    MightBreak,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub rows: Vec<Row>,
    pub continue_enabled: bool,
    pub prompt: Prompt,
}

/// Path and `.scs`/`.zip` extension removed (7.2).
pub fn strip_package(token: &str) -> String {
    let file = token.rsplit(['/', '\\']).next().unwrap_or(token);
    let lower = file.to_ascii_lowercase();
    for ext in [".scs", ".zip"] {
        if lower.ends_with(ext) {
            return file[..file.len() - ext.len()].to_string();
        }
    }
    file.to_string()
}

/// Workshop package names are `mod_workshop_package.<16 hex>` (spec 2.3).
fn is_workshop(package: &str) -> bool {
    package.starts_with("mod_workshop_package.")
}

/// `installed`: package names that are installed AND compatible (an incompatible mod counts as
/// missing here; its own notice is `incompatible_mod`, 7.5). `has_dlc`: the DLC id is present.
/// Returns None when nothing is missing (no window).
pub fn check(dependencies: &[String], installed: &[String], has_dlc: impl Fn(&str) -> bool) -> Option<Window> {
    let mut rows = Vec::new();
    for dep in dependencies {
        let mut it = dep.splitn(3, '|');
        let (Some(tag), Some(id)) = (it.next(), it.next()) else { continue };
        let name = it.next().unwrap_or("").to_string();
        match tag {
            "mod" => {
                let package = strip_package(id);
                if installed.iter().any(|i| *i == package) {
                    continue;
                }
                let kind = if is_workshop(&package) { Kind::WorkshopMod } else { Kind::LocalMod };
                rows.push(Row { kind, package, name, blocks_continue: MOD_BLOCKS_CONTINUE });
            }
            "dlc" | "rdlc" => {
                if has_dlc(id) {
                    continue;
                }
                let required = tag == "dlc";
                let kind = if required { Kind::RequiredDlc } else { Kind::OptionalDlc };
                rows.push(Row { kind, package: id.to_string(), name, blocks_continue: required });
            }
            _ => {}
        }
    }
    if rows.is_empty() {
        return None;
    }
    let blocked = rows.iter().any(|r| r.blocks_continue);
    let prompt = if blocked {
        Prompt::Fatal
    } else if rows.iter().any(|r| matches!(r.kind, Kind::LocalMod | Kind::WorkshopMod)) {
        Prompt::MightBreak
    } else {
        Prompt::LostFunctionality
    };
    Some(Window { rows, continue_enabled: !blocked, prompt })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn s7_2_strip_path_and_extension() {
        assert_eq!(strip_package("mod/foo.scs"), "foo");
        assert_eq!(strip_package("C:\\x\\Foo.ZIP"), "Foo");
        assert_eq!(strip_package("plain"), "plain");
        assert_eq!(strip_package("a.b"), "a.b");
    }

    #[test]
    fn s7_3_installed_mod_no_window() {
        let w = check(&s(&["mod|foo.scs|Foo"]), &s(&["foo"]), |_| true);
        assert!(w.is_none());
    }

    #[test]
    fn s7_3_missing_mod_lists_row_local_and_workshop() {
        let w = check(&s(&["mod|a|A", "mod|mod_workshop_package.00000000000000AB|W"]), &[], |_| true).unwrap();
        assert_eq!(w.rows[0].kind, Kind::LocalMod);
        assert_eq!(w.rows[1].kind, Kind::WorkshopMod);
        assert_eq!(w.rows[1].name, "W");
    }

    #[test]
    fn s7_4_required_dlc_blocks_continue() {
        let w = check(&s(&["dlc|dlc_x|X", "mod|a|A"]), &[], |_| false).unwrap();
        assert!(!w.continue_enabled);
        assert_eq!(w.prompt, Prompt::Fatal);
        assert_eq!(w.rows[0].kind, Kind::RequiredDlc);
    }

    #[test]
    fn s7_4_removable_dlc_allows_continue() {
        let w = check(&s(&["rdlc|dlc_y|Y"]), &[], |_| false).unwrap();
        assert!(w.continue_enabled);
        assert_eq!(w.prompt, Prompt::LostFunctionality);
    }

    #[test]
    fn s7_4_missing_mod_prompt_might_break() {
        let w = check(&s(&["mod|a|A"]), &[], |_| true).unwrap();
        assert!(w.continue_enabled);
        assert_eq!(w.prompt, Prompt::MightBreak);
    }

    #[test]
    fn s7_5_incompatible_counts_as_missing_when_not_in_installed_list() {
        // The caller passes only compatible installed packages.
        assert!(check(&s(&["mod|bad|Bad"]), &s(&["good"]), |_| true).is_some());
    }
}
