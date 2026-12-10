//! The first job's truck from the profile (economy-complete.md B08, first-job.md 2.3): "truck = the Truck Preference
//! truck when one is stored on the profile, else the offer's `company_truck`". The menus pass the pick as `--truck`;
//! a `play --profile DIR` run without `--truck` and without a save to load reads the profile's `brand` here, and
//! `play` resolves it through `def/vehicle/truck_desktop/<brand>.sii` (career_hook::desktop_truck).

use std::path::Path;

/// The stored Truck Preference (`brand`, a `truck_desktop` file stem) of the profile at `dir`, when the first job
/// should use it: a profile was given, no `--truck` overrides it, and no save was loaded (a loaded save names its own
/// truck, or falls back to the brand itself in `save::load_stock`). `None` when the profile has no brand.
pub fn brand(dir: Option<&Path>, truck_arg_given: bool, save_loaded: bool) -> Option<String> {
    if truck_arg_given || save_loaded {
        return None;
    }
    let profile = wts_save::profile::Profile::open(dir?).ok()?;
    let brand = profile.brand.trim().to_string();
    if brand.is_empty() {
        return None;
    }
    Some(brand)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `profile.sii` ots wrote for the 12-09 playthrough profile `prof2` (run/playthrough-1209/prof2), verbatim.
    const PROF2: &str = "SiiNunit\n{\nuser_profile : _nameless.1 {\n face: 0\n brand: peterbilt_389\n map_path: \"/map/usa.mbd\"\n logo: logo_0\n company_name: \"Open Freight\"\n male: true\n cached_experience: 0\n cached_distance: 31\n profile_name: \"Test Driver\"\n}\n\n}\n";

    fn profile_dir(name: &str, text: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ots-profile-truck-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("profile.sii"), text).unwrap();
        dir
    }

    /// B08: a profile with prof2's profile.sii and no save yet (a new career, no `--truck`) gives its Truck
    /// Preference, peterbilt_389. A profile with a save is load_stock's: the save names the truck (first-job.md 2.1-2.3).
    #[test]
    fn b08_new_career_with_prof2_profile_uses_peterbilt_389() {
        let dir = profile_dir("prof2", PROF2);
        assert_eq!(brand(Some(&dir), false, false).as_deref(), Some("peterbilt_389"));
        // `--truck` wins, and a loaded save names its own truck.
        assert_eq!(brand(Some(&dir), true, false), None);
        assert_eq!(brand(Some(&dir), false, true), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// B08 "else the offer's company_truck": no brand stored, no profile, or an unreadable one gives nothing.
    #[test]
    fn b08_no_brand_no_override() {
        let dir = profile_dir("nobrand", &PROF2.replace(" brand: peterbilt_389\n", ""));
        assert_eq!(brand(Some(&dir), false, false), None);
        assert_eq!(brand(None, false, false), None);
        assert_eq!(brand(Some(&dir.join("missing")), false, false), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
