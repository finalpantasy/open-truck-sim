//! HUD message text of the toll hook (tolls-enforcement-complete T5 steps 2 and 4): the settled strings, shown on
//! the HUD notice line. `$MONEY$` is the player's currency amount ("$9"). Open: the stock card layout and the fine
//! messages (`offence_message[i]` locale strings are not in a spec; they wait for the reader).
use wts_rules::tolls::Payment;

/// The message for a pay step; None when nothing is shown (T5 step 1 only logs).
pub fn pay_message(p: &Payment) -> Option<String> {
    match p {
        Payment::Unable => None,
        Payment::Player { amount } => Some(format!("Toll of ${amount} paid.")),
        Payment::Employer { amount } => Some(format!("Toll of ${amount} paid by your employer.")),
    }
}

/// Puts the pay step's message on the HUD notice line.
pub fn show(p: &Payment) {
    if let Some(m) = pay_message(p) {
        crate::hud::notice(&m);
    }
}


/// English text of each offence id (tolls-enforcement-complete.md 3.3a, `offence_message[]`).
pub const FINE_TEXT: [&str; 14] = [
    "Crash vehicle offense.",
    "Violation of mandatory break.",
    "Wrong way violation.",
    "Speeding violation",
    "Headlight usage offense.",
    "Red light violation.",
    "Speeding violation",
    "Failed to visit the weigh station.",
    "Illegal trailer usage offense.",
    "Failed to stop for inspection.",
    "Unauthorized border crossing.",
    "Hard shoulder violation.",
    "Damaged vehicle usage violation.",
    "Illegal trailer usage offense.",
];

/// Icon material of each offence id (3.3a).
#[allow(dead_code)] // the notice line has no icon slot yet
pub const FINE_ICON: [&str; 14] = [
    "/material/ui/hud/car_crash.mat",
    "/material/ui/time_skip_icons/mandatory_break_violation.mat",
    "/material/ui/hud/wrong_way.mat",
    "/material/ui/hud/speed_camera.mat",
    "/material/ui/hud/head_lights.mat",
    "/material/ui/hud/red_light.mat",
    "/material/ui/hud/speed_camera.mat",
    "/material/ui/hud/avoid_weighing.mat",
    "/material/ui/hud/illegal_trailer.mat",
    "/material/ui/hud/avoid_inspection.mat",
    "/material/ui/hud/avoid_inspection.mat",
    "/material/ui/hud/eds.mat",
    "/material/ui/hud/damaged_vehicle.mat",
    "/material/ui/hud/illegal_trailer.mat",
];

/// The shared money format with the plus flag off, on the negated fine (3.3a ANSWERED 12-10): 1520 gives "-$1,520", 0 gives "$0".
pub fn fine_money(amount: i64) -> String {
    if amount == 0 {
        return "$0".into();
    }
    let digits = amount.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{}${out}", if amount > 0 { "-" } else { "" })
}

/// The fine message (3.3a): text, then a suffix: speeding with overspeed above 0 gives " (+N unit)<br>" and the amount; id 8 with the
/// long-trailer flag gives "<br>" the length text "<br>" and the amount; else "<br>" and the amount. `mph` picks the unit; N is
/// `overspeed * 3.6 * unit factor` rounded. The `<br>` marks become a space on the single notice line.
pub fn fine_message(id: usize, overspeed_mps: f32, long_trailer: bool, mph: bool, amount: i64) -> Option<String> {
    let text = *FINE_TEXT.get(id)?;
    let money = fine_money(amount);
    let suffix = if (id == 3 || id == 6) && overspeed_mps > 0.0 {
        let (factor, unit) = if mph { (0.621371, "mph") } else { (1.0, "km/h") };
        format!(" (+{} {unit}) {money}", wts_rules::fines_rules::overspeed_label(overspeed_mps, factor))
    } else if id == 8 && long_trailer {
        format!(" Kingpin-to-rear-axle distance too long. {money}")
    } else {
        format!(" {money}")
    };
    Some(format!("{text}{suffix}"))
}

/// Puts a booked fine's message on the HUD notice line.
pub fn show_fine(id: usize, overspeed_mps: f32, amount: i64) {
    if let Some(m) = fine_message(id, overspeed_mps, false, true, amount) {
        crate::hud::notice(&m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    // T5 step 4 (message "Toll of $MONEY$ paid.", A5 "Toll of $9 paid."), step 2 (employer), step 1 (no message)
    fn messages() {
        assert_eq!(pay_message(&Payment::Player { amount: 9 }).as_deref(), Some("Toll of $9 paid."));
        assert_eq!(pay_message(&Payment::Employer { amount: 4 }).as_deref(), Some("Toll of $4 paid by your employer."));
        assert_eq!(pay_message(&Payment::Unable), None);
    }
}

#[cfg(test)]
mod fine_tests {
    use super::*;
    #[test]
    // tolls-enforcement-complete.md 3.3a: worked example speeding id 6, o = 8.888647 m/s, fine 1520, mph.
    fn fine_messages() {
        assert_eq!(fine_message(6, 8.888647, false, true, 1520).as_deref(), Some("Speeding violation (+20 mph) -$1,520"));
        assert_eq!(fine_message(2, 0.0, false, true, 260).as_deref(), Some("Wrong way violation. -$260"));
        assert_eq!(fine_message(8, 0.0, true, true, 1500).as_deref(), Some("Illegal trailer usage offense. Kingpin-to-rear-axle distance too long. -$1,500"));
        assert_eq!(fine_message(10, 0.0, false, true, 0).as_deref(), Some("Unauthorized border crossing. $0"));
        assert_eq!(fine_message(14, 0.0, false, true, 1), None);
        assert_eq!(fine_money(1_234_567), "-$1,234,567");
        assert_eq!(FINE_ICON[11], "/material/ui/hud/eds.mat");
    }
}
