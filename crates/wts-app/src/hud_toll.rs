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
