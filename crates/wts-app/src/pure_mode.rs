//! `-pure`: no mods are loaded (specs/mod-loading.md 2.5; stock logs "Game is running in pure
//! mode, skipping loading of mods").
//! HOOK for the owner: in main, `let pure = pure_mode::is_pure(std::env::args());` and pass the
//! ordered mod list through `pure_mode::filter_mods(pure, list)` before mounting.
#![allow(dead_code)]

/// True when `-pure` is among the arguments (program name included or not).
pub fn is_pure<I: IntoIterator<Item = String>>(args: I) -> bool {
    args.into_iter().any(|a| a == "-pure")
}

/// The mod list to mount: empty under `-pure`.
pub fn filter_mods<T>(pure: bool, list: Vec<T>) -> Vec<T> {
    if pure {
        Vec::new()
    } else {
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s2_5_pure_flag_detected() {
        assert!(is_pure(["ots".to_string(), "-pure".to_string()]));
        assert!(!is_pure(["ots".to_string(), "--hidden".to_string()]));
    }

    #[test]
    fn s2_5_pure_loads_no_mods() {
        assert!(filter_mods(true, vec!["a", "b"]).is_empty());
        assert_eq!(filter_mods(false, vec!["a", "b"]), vec!["a", "b"]);
    }
}
