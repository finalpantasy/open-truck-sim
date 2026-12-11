//! What the rules say happened. The economy lane books `Money`; the HUD lane shows the messages.

/// Why money left the account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoneyReason {
    Fine(crate::fines::OffenceKind),
    Fuel,
    EmergencyRefuel,
    Tow,
    Repair,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RulesEvent {
    /// Money out of the account, in the game's currency units (positive = the player pays).
    Money { reason: MoneyReason, amount: i64 },
    /// An offence was fined: the message token from `police_data.sii` and the amount.
    Offence { kind: crate::fines::OffenceKind, message: String, amount: i64, overspeed_mps: f32 },
    /// A message token for the HUD (`@@you_are_getting_tired@@`).
    Message(&'static str),
    /// The tank ran out.
    OutOfFuel,
    SleepEnded { game_minutes_slept: u32 },
    /// Damage one contact added before the part ratios: truck, trailer, cargo.
    Hit { truck: f32, trailer: f32, cargo: f32 },
}
