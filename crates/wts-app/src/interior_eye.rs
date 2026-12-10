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

/// ICAM-2: the first match in file order wins (no preference for the exact name); returns its stored value.
pub(crate) fn first_hit<T: Copy>(order: &[(String, T)], wanted: &str) -> Option<T> {
    order.iter().find(|(n, _)| matches(n, wanted)).map(|(_, v)| *v)
}

/// 4.1 / 4.1b B2, B6: the locator term plus `head_offset`, a plain vehicle-space sum; a miss is a zero locator term.
pub(crate) fn eye_sum(locator: Option<glam::Vec3>, head_offset: glam::Vec3) -> glam::Vec3 {
    locator.unwrap_or(glam::Vec3::ZERO) + head_offset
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
    #[test]
    // ICAM-2 (A8): two interior-prefixed locators, file order decides, not the exact name
    fn first_hit_is_file_order() {
        let o = vec![("interior_0".to_string(), 1), ("interior".to_string(), 2)];
        assert_eq!(first_hit(&o, "interior"), Some(1));
        assert_eq!(first_hit(&o, "cam_cabin"), None);
    }
    #[test]
    // 4.1b Fallback rule (a) B2, 4.1 B6: miss = zero locator term; plain sum locator + head_offset
    fn miss_is_zero_term_and_sum_is_plain() {
        use glam::Vec3;
        assert_eq!(eye_sum(None, Vec3::new(0.0, -0.05, 0.0)), Vec3::new(0.0, -0.05, 0.0));
        assert_eq!(eye_sum(Some(Vec3::new(1.0, 2.0, 3.0)), Vec3::new(0.5, 0.0, 0.0)), Vec3::new(1.5, 2.0, 3.0));
    }
}
