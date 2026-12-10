//! The driver's eye locator lookup: a name-prefix match, not an exact one.
//! cameras-complete.md ICAM-1 (N <= 11: the locator's first N chars equal the wanted name; N = 12: whole name),
//! ICAM-2 (first match in file order wins), ICAM-4 (`interior` matches `interior_0`, `interior1`; not `interio`).

/// True when locator `name` matches `wanted` under ICAM-1.
pub(crate) fn matches(name: &str, wanted: &str) -> bool {
    let n = wanted.chars().count();
    if n == 12 { name == wanted } else { n <= 11 && name.starts_with(wanted) }
}

/// The first locator in `order` (file order, ICAM-2) that matches `wanted`.
pub(crate) fn first_match<'a>(order: &'a [String], wanted: &str) -> Option<&'a String> {
    order.iter().find(|n| matches(n, wanted))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    // cameras-mirrors-complete R14
    fn icam_oracle_table() {
        for (loc, want, hit) in [("interior", "interior", true), ("interior_0", "interior", true), ("interior1", "interior", true), ("interior_12", "interior", true), ("interio", "interior", false), ("interiox", "interior", false), ("xinterior", "interior", false), ("exterior", "interior", false), ("cam_cabin_1", "cam_cabin", true), ("cam_cabi", "cam_cabin", false), ("interior", "interior_0", false)] {
            assert_eq!(matches(loc, want), hit, "{loc} vs {want}");
        }
        assert!(matches("abcdefghijkl", "abcdefghijkl") && !matches("abcdefghijklm", "abcdefghijkl"));
    }
    #[test]
    // cameras-mirrors-complete R14
    fn file_order_wins() {
        let o = vec!["x".to_string(), "interior_0".to_string(), "interior".to_string()];
        assert_eq!(first_match(&o, "interior").map(String::as_str), Some("interior_0"));
    }
}
