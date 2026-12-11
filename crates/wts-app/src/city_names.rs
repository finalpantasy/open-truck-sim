//! City names from `city_data` units (`/def/city/<token>.sui`, listed by `/def/city*.sii`).
//! Spec: gps-complete.md section 5 (destination line) and hud-complete.md 5.3 and hud-complete.md 5.3a (city name, then the state's short
//! name); new-game.md (tooltip line 1 is `city_name_localized`, a locale key). Reads: `city_name`, `city_name_localized`,
//! `short_city_name`, `short_city_name_localized`, `map_x_offsets[]`, `map_y_offsets[]`, `vehicle_brands[]`.
//! No spec states where stock draws the short name or how the offsets apply, so those are parsed only (see the done note).

use crate::ui::screen::Locale;
use wts_formats::sii::Unit;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CityNames {
    pub name: String,
    pub name_localized: Option<String>,
    pub short_name: Option<String>,
    pub short_name_localized: Option<String>,
    pub map_x_offsets: Vec<f32>,
    pub map_y_offsets: Vec<f32>,
    pub vehicle_brands: Vec<String>,
}

fn unq(s: &str) -> String {
    s.trim().trim_matches('"').to_string()
}

impl CityNames {
    pub fn from_unit(u: &Unit) -> CityNames {
        let one = |k: &str| u.get(k).map(unq).filter(|v| !v.is_empty());
        let nums = |k: &str| u.all(k).filter_map(|v| v.trim().parse::<f32>().ok()).collect::<Vec<_>>();
        CityNames {
            name: one("city_name").unwrap_or_default(),
            name_localized: one("city_name_localized"),
            short_name: one("short_city_name"),
            short_name_localized: one("short_city_name_localized"),
            map_x_offsets: nums("map_x_offsets"),
            map_y_offsets: nums("map_y_offsets"),
            vehicle_brands: u.all("vehicle_brands").map(unq).filter(|v| !v.is_empty()).collect(),
        }
    }

    /// The displayed name: the localized field (a locale key, with or without `@@ @@`) looked up, else the plain `city_name`.
    pub fn display(&self, locale: &Locale) -> String {
        resolve(self.name_localized.as_deref(), &self.name, locale)
    }

    /// The short name, localized when it can be, else the plain short name; `None` when the city has none.
    pub fn short_display(&self, locale: &Locale) -> Option<String> {
        let plain = self.short_name.as_deref()?;
        Some(resolve(self.short_name_localized.as_deref(), plain, locale))
    }
}

fn resolve(localized: Option<&str>, plain: &str, locale: &Locale) -> String {
    let Some(l) = localized else { return plain.to_string() };
    let key = l.trim_matches('@');
    match locale.get(key) {
        Some(t) if !t.is_empty() => t.to_string(),
        _ => {
            let e = locale.expand(l);
            if !l.contains("@@") || e.contains("@@") || e.is_empty() { plain.to_string() } else { e }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wts_formats::sii;

    fn unit(text: &str) -> Unit {
        sii::parse(text, &mut |_| None).remove(0)
    }

    #[test]
    fn parses_and_localizes_with_fallback() {
        // hud-complete.md 5.3 (destination line: city name, localized then fallback)
        let u = unit("city_data : city.san_diego {\n city_name: \"San Diego\"\n city_name_localized: \"san_diego\"\n short_city_name: \"SD\"\n map_x_offsets[]: 1.5\n map_x_offsets[]: -2\n map_y_offsets[]: 3\n vehicle_brands[]: kenworth\n}\n");
        let c = CityNames::from_unit(&u);
        assert_eq!(c.map_x_offsets, vec![1.5, -2.0]);
        assert_eq!(c.map_y_offsets, vec![3.0]);
        assert_eq!(c.vehicle_brands, vec!["kenworth"]);
        let l = Locale::from_pairs(&[("san_diego", "San Diego")]);
        assert_eq!(c.display(&l), "San Diego");
        assert_eq!(c.short_display(&l).as_deref(), Some("SD"));
        assert_eq!(c.display(&Locale::from_pairs(&[])), "San Diego");
    }

    #[test]
    fn install_cities_resolve() {
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new("F:/Steam/steamapps/common/American Truck Simulator")) else { return };
        let locale = Locale::load(&vfs);
        let defs = wts_formats::defs::definitions(&vfs, "/def", "city");
        if defs.is_empty() {
            return;
        }
        let c = CityNames::from_unit(&defs["san_diego"]);
        println!("{c:?}");
        assert_eq!(c.display(&locale), "San Diego");
        assert!(defs.values().all(|u| !CityNames::from_unit(u).display(&locale).contains("@@")));
    }
}
