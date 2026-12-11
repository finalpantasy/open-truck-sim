//! Spawn conditions and the city lookup (spec `traffic-complete.md` 7.1 and 7.3, [code]). Pure functions; the callers supply
//! the context values (minute, sun elevation, rain, weather state, names). traffic-complete 7.

use crate::mix::glob;

/// List match (city, area, region, country). traffic-complete 7.3: an empty list fails; a first entry exactly "!" makes the
/// list a negation (fail if any context value matches any entry, else pass); otherwise pass if any context value matches
/// any entry. Case-sensitive wildcard match.
pub fn list_match(entries: &[String], values: &[&str]) -> bool {
    let Some(first) = entries.first() else { return false };
    if first == "!" {
        return !entries[1..].iter().any(|p| values.iter().any(|v| glob(p, v)));
    }
    entries.iter().any(|p| values.iter().any(|v| glob(p, v)))
}

/// `time` condition. traffic-complete 7.3: params in pairs (start, end), truncated to whole minutes; an odd last param is
/// ignored; any value above 1440 fails ("invalid parameters"); start <= end passes start <= m <= end, end < start passes
/// m >= start or m <= end; any pair passing passes; no pairs fail.
pub fn time_passes(params: &[f32], minute: u16) -> bool {
    let pairs: Vec<(u32, u32)> = params.chunks_exact(2).map(|c| (c[0].max(0.0) as u32, c[1].max(0.0) as u32)).collect();
    if pairs.iter().any(|&(a, b)| a > 1440 || b > 1440) {
        return false;
    }
    let m = u32::from(minute);
    pairs.iter().any(|&(a, b)| if a <= b { a <= m && m <= b } else { m >= a || m <= b })
}

/// `sun` and `rain` conditions: need 2 params, else fail; pass if p0 <= value <= p1. traffic-complete 7.3.
pub fn range_passes(params: &[f32], value: f32) -> bool {
    params.len() >= 2 && params[0] <= value && value <= params[1]
}

/// `weather` condition. traffic-complete 7.3: no params fails; bad = the state is bad or a transition toward bad runs; pass
/// iff bad equals (p0 == 1).
pub fn weather_passes(params: &[f32], state_bad: bool, transition_to_bad: bool) -> bool {
    let Some(&p0) = params.first() else { return false };
    (state_bad || transition_to_bad) == (p0 == 1.0)
}

/// The area search of the `area` condition. traffic-complete 7.3: radius 250 m when the rule is ranged, else 0; the query box
/// half-size is max(r, 0.1) + 0.125 on the axes, and the diagonal reach r x 0.70711 + 0.088388.
pub fn area_query(ranged: bool) -> (f32, f32, f32) {
    let r = if ranged { 250.0 } else { 0.0 };
    (r, r.max(0.1) + 0.125, r * 0.70711 + 0.088388)
}

/// Squared distance of a spot to a city rectangle centred on the node, in the node frame (height ignored).
/// traffic-complete 7.1: d^2 = max(0, |lx| - w/2)^2 + max(0, |lz| - h/2)^2; 0 on or inside.
pub fn city_d2(lx: f32, lz: f32, width: f32, height: f32) -> f32 {
    let dx = (lx.abs() - width / 2.0).max(0.0);
    let dz = (lz.abs() - height / 2.0).max(0.0);
    dx * dx + dz * dz
}

/// Nearest city among candidates' squared distances. traffic-complete 7.1: the smallest d^2 wins, on a tie the later item;
/// d^2 = 0 ends the search; none: no city.
pub fn nearest_city(d2: &[f32]) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, &d) in d2.iter().enumerate() {
        if best.is_none_or(|(_, b)| d <= b) {
            best = Some((i, d));
        }
        if d == 0.0 {
            break;
        }
    }
    best.map(|b| b.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn list_match_7_3() {
        // traffic-complete 7.3
        assert!(!list_match(&[], &["a"]));
        assert!(list_match(&v(&["ur*"]), &["urban"]));
        assert!(!list_match(&v(&["Urban"]), &["urban"]), "case-sensitive");
        assert!(!list_match(&v(&["!", "urban"]), &["urban"]));
        assert!(list_match(&v(&["!", "urban"]), &["rural"]));
        assert!(list_match(&v(&["!"]), &["x"]), "a bare negation passes");
    }

    #[test]
    fn time_7_3() {
        // traffic-complete 7.3: stock 360 to 1440; wrap; odd tail; invalid.
        assert!(time_passes(&[360.0, 1440.0], 360) && !time_passes(&[360.0, 1440.0], 359));
        assert!(time_passes(&[1200.0, 100.0], 30) && time_passes(&[1200.0, 100.0], 1300) && !time_passes(&[1200.0, 100.0], 600));
        assert!(!time_passes(&[360.0], 400), "an odd last param is ignored: no pairs fail");
        assert!(!time_passes(&[0.0, 1441.0], 5));
        assert!(time_passes(&[10.9, 20.9], 20), "truncated to whole minutes");
    }

    #[test]
    fn sun_rain_weather_7_3() {
        // traffic-complete 7.3
        assert!(range_passes(&[-5.0, 90.0], 10.0) && !range_passes(&[0.2], 0.5) && !range_passes(&[0.0, 0.1], 0.5));
        assert!(!weather_passes(&[], false, false));
        assert!(weather_passes(&[0.0], false, false) && !weather_passes(&[0.0], true, false));
        assert!(weather_passes(&[1.0], false, true) && !weather_passes(&[1.0], false, false));
        let (r, half, diag) = area_query(false);
        assert_eq!(r, 0.0);
        assert!((half - 0.225).abs() < 1e-6 && (diag - 0.088388).abs() < 1e-6);
        assert_eq!(area_query(true).0, 250.0);
    }

    #[test]
    fn city_7_1() {
        // traffic-complete 7.1
        assert_eq!(city_d2(5.0, 5.0, 20.0, 20.0), 0.0);
        assert_eq!(city_d2(13.0, 0.0, 20.0, 20.0), 9.0);
        assert_eq!(city_d2(-13.0, 14.0, 20.0, 20.0), 9.0 + 16.0);
        assert_eq!(nearest_city(&[4.0, 4.0, 9.0]), Some(1), "tie: the later item");
        assert_eq!(nearest_city(&[4.0, 0.0, 0.0]), Some(1), "d^2 = 0 ends the search");
        assert_eq!(nearest_city(&[]), None);
    }
}
