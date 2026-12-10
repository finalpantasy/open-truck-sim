//! Plain HUD rules of the HUD spec (wts-re specs hud-complete file) that need no game state: job-card source (5.1), car-job card fields (5.5),
//! city label offset slots (5.3a) and the tachometer's cruise, ACC and fuel rules (7). Data in, data out.
//! Not built: the label offset unit and the short-name rule (5.3a, CITY-LABEL-OFFSET and CITY-LABEL-SHORT, open).

/// hud-complete.md 5.1: which fill the job card gets, in the order the show code tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardSource {
    Freight,
    Bus,
    Car,
    Special,
    Cleared,
}

/// hud-complete.md 5.1: the bus job holder shows the bus card; else a freight job, then a current car job (5.5), then the
/// special-job flag, else every field is cleared. A freight job taken but not started, a quick-job or Freight Market
/// selection never fills the card (R8): the caller passes only `current_job`, `current_bus_job`, `current_car_job`.
pub fn card_source(freight: bool, bus: bool, car: bool, special: bool) -> CardSource {
    if bus {
        CardSource::Bus
    } else if freight {
        CardSource::Freight
    } else if car {
        CardSource::Car
    } else if special {
        CardSource::Special
    } else {
        CardSource::Cleared
    }
}

/// hud-complete.md 5.5: the car job's cargo picture. Job type 0 (delivery) uses the cargo icon, else "car-jockey".
pub fn car_picture(job_type: u32, cargo_icon: &str) -> String {
    let name = if job_type == 0 { cargo_icon } else { "car-jockey" };
    format!("/material/ui/car_cargo/{name}.mat")
}

/// Flags of a car job and its cargo, as 5.5 reads them.
#[derive(Clone, Copy, Debug, Default)]
pub struct CarJob {
    pub prio_cargo: bool,
    pub prio_time: bool,
    pub prio_vehicle: bool,
    /// Job urgency: 0 standard, 1 express.
    pub urgency: u32,
    /// Job type: 0 delivery, 1 driving.
    pub job_type: u32,
    /// The cargo unit, when it exists: (adr_class, valuable, fragility).
    pub cargo: Option<(i32, bool, f32)>,
}

/// hud-complete.md 5.5: the icon row names, in order. The priority logo (`cargo_logo`) comes first as `logo:NAME`, the
/// first of the three flags; then icons from `/material/ui/icon/`: cstandard or cexpress, delivery or driving, then with
/// the cargo an ADR icon named by the class number itself when it is not 0, `rt_highvalue` when valuable, `rt_fragile`
/// when fragility is above 0.7 (0.7 itself does not pass).
pub fn car_icon_row(j: &CarJob) -> Vec<String> {
    let mut v = Vec::new();
    if j.prio_cargo {
        v.push("logo:prio_cargo".to_string());
    } else if j.prio_time {
        v.push("logo:prio_time".to_string());
    } else if j.prio_vehicle {
        v.push("logo:prio_vehicle".to_string());
    }
    v.push(if j.urgency == 0 { "cstandard" } else { "cexpress" }.to_string());
    v.push(if j.job_type == 0 { "delivery" } else { "driving" }.to_string());
    if let Some((adr, valuable, fragility)) = j.cargo {
        if adr != 0 {
            v.push(adr.to_string());
        }
        if valuable {
            v.push("rt_highvalue".to_string());
        }
        if fragility > 0.7 {
            v.push("rt_fragile".to_string());
        }
    }
    v
}

/// hud-complete.md 5.3a: the eight city label offsets, indexed by slot. 2 minimap close, 3 minimap far, 4 world map city,
/// 5 world map closest, 6 world map middle, 7 whole world map. Unset slots are 0; no blending. The unit and sign
/// convention are open (CITY-LABEL-OFFSET): the values are returned as stored.
pub fn city_label_offset(xs: &[f32], ys: &[f32], slot: usize) -> (f32, f32) {
    (xs.get(slot).copied().unwrap_or(0.0), ys.get(slot).copied().unwrap_or(0.0))
}

/// hud-complete.md 7: the cruise set speed as shown, trunc(F x cruise + 0.5), cruise in km/h.
pub fn cruise_shown(cruise_kmh: f32, f: f32) -> u32 {
    (f * cruise_kmh + 0.5) as u32
}

/// hud-complete.md 7: the ACC distance word: "far" above 30, "normal" above 20, else "close"; hidden at 0 or below.
pub fn acc_word(v: f32) -> Option<&'static str> {
    if v <= 0.0 {
        None
    } else if v > 30.0 {
        Some("far")
    } else if v > 20.0 {
        Some("normal")
    } else {
        Some("close")
    }
}

/// hud-complete.md 7: the fuel readout is red below 0.15 of the tank (chassis fuel plus pending), or on the AdBlue test.
pub fn fuel_warning(fuel_fraction: f32, adblue_low: bool) -> bool {
    fuel_fraction < 0.15 || adblue_low
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s5_1_card_source_order() {
        // hud-complete.md 5.1
        assert_eq!(card_source(false, true, true, false), CardSource::Bus);
        assert_eq!(card_source(true, false, true, true), CardSource::Freight);
        assert_eq!(card_source(false, false, true, true), CardSource::Car);
        assert_eq!(card_source(false, false, false, true), CardSource::Special);
        assert_eq!(card_source(false, false, false, false), CardSource::Cleared);
    }

    #[test]
    fn s5_5_car_card() {
        // hud-complete.md 5.5
        assert_eq!(car_picture(0, "suv"), "/material/ui/car_cargo/suv.mat");
        assert_eq!(car_picture(1, "suv"), "/material/ui/car_cargo/car-jockey.mat");
        let j = CarJob { prio_time: true, prio_vehicle: true, urgency: 1, job_type: 0, cargo: Some((0, true, 0.8)), ..Default::default() };
        assert_eq!(car_icon_row(&j), ["logo:prio_time", "cexpress", "delivery", "rt_highvalue", "rt_fragile"]);
        let k = CarJob { cargo: Some((3, false, 0.7)), job_type: 1, ..Default::default() };
        assert_eq!(car_icon_row(&k), ["cstandard", "driving", "3"]);
        assert_eq!(car_icon_row(&CarJob::default()), ["cstandard", "delivery"]);
    }

    #[test]
    fn s5_3a_label_offsets() {
        // hud-complete.md 5.3a: Abilene x 0,0,0,0,-34,-34,-34,-34 and y 0,0,0,0,-27,-27,-27,-27.
        let x = [0.0, 0.0, 0.0, 0.0, -34.0, -34.0, -34.0, -34.0];
        let y = [0.0, 0.0, 0.0, 0.0, -27.0, -27.0, -27.0, -27.0];
        assert_eq!(city_label_offset(&x, &y, 4), (-34.0, -27.0));
        assert_eq!(city_label_offset(&x, &y, 3), (0.0, 0.0));
        assert_eq!(city_label_offset(&x, &y, 9), (0.0, 0.0));
    }

    #[test]
    fn s7_tachometer() {
        // hud-complete.md 7: 73.0 km/h x 0.6213712 + 0.5 = 45.86 -> 45; metric shows 73.
        assert_eq!(cruise_shown(73.0, 0.6213712), 45);
        assert_eq!(cruise_shown(73.0, 1.0), 73);
        assert_eq!(acc_word(31.0), Some("far"));
        assert_eq!(acc_word(30.0), Some("normal"));
        assert_eq!(acc_word(20.0), Some("close"));
        assert_eq!(acc_word(0.0), None);
        assert!(fuel_warning(0.14, false) && fuel_warning(0.5, true) && !fuel_warning(0.15, false));
    }
}
