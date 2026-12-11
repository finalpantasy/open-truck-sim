//! Garage price, capacity, buy, upgrade, sell and the can-pay step (spec `economy.md` section 9, `[code]` with
//! oracle tables `ocv-garage-value`, `-cap`, `-upgrade`, `-buy`, `-sell`, `-afford`; `drivers-garages.md` 5.1).
//! Status bits: 1 large, 2 owned, 4 tiny. One price per size from the economy data, not per city.

/// Stock economy data: `price_small_garage`.
pub const PRICE_SMALL: i64 = 180_000;
/// Stock economy data: `price_garage_upgrade`.
pub const PRICE_UPGRADE: i64 = 100_000;

const LARGE: u32 = 1;
const OWNED: u32 = 2;
const TINY: u32 = 4;

/// Value of a garage (economy.md 9, ocv-garage-value): the tiny bit wins (0), else large = small + upgrade, else small.
pub fn value(status: u32, price_small: i64, price_upgrade: i64) -> i64 {
    if status & TINY != 0 {
        0
    } else if status & LARGE != 0 {
        price_small + price_upgrade
    } else {
        price_small
    }
}

/// Slots (trucks and drivers alike): large bit 5, else tiny bit 1, else 3; other bits ignored.
pub fn capacity(status: u32) -> usize {
    if status & LARGE != 0 {
        5
    } else if status & TINY != 0 {
        1
    } else {
        3
    }
}

/// Buy step: sets the owned bit, withdraws the value (no balance test here; the screen refuses when `balance < value`)
/// and fills empty slot arrays to the capacity. Returns (status, balance, slot count).
pub fn buy(status: u32, balance: i64, slots: usize, price_small: i64, price_upgrade: i64) -> (u32, i64, usize) {
    let s = status | OWNED;
    let cap = capacity(s);
    (s, balance - value(status, price_small, price_upgrade), if slots == 0 { cap } else { slots })
}

/// Upgrade step: tiny bit set withdraws `price_small` and clears it; else when not large withdraws `price_upgrade` and sets the
/// large bit; large and not tiny does nothing. Slot arrays grow by the capacity change. Returns (status, balance, slot count).
pub fn upgrade(status: u32, balance: i64, slots: usize, price_small: i64, price_upgrade: i64) -> (u32, i64, usize) {
    let (s, cost) = if status & TINY != 0 {
        (status & !TINY, price_small)
    } else if status & LARGE == 0 {
        (status | LARGE, price_upgrade)
    } else {
        return (status, balance, slots);
    };
    (s, balance - cost, slots + capacity(s) - capacity(status))
}

/// Sell step: refused (None) when the garage holds a vehicle, a driver or another linked object; otherwise the balance gains the
/// value and the owned bit clears. Returns (status, balance).
pub fn sell(status: u32, balance: i64, vehicles: usize, drivers: usize, other_link: bool, price_small: i64, price_upgrade: i64) -> Option<(u32, i64)> {
    if vehicles > 0 || drivers > 0 || other_link {
        return None;
    }
    Some((status & !OWNED, balance + value(status, price_small, price_upgrade)))
}

/// Can-pay step: amounts below 1 always pass, then `amount <= balance`. With `withdraw` a pass also takes the amount
/// (a negative amount deposits its absolute value). Returns (ok, balance).
pub fn can_pay(balance: i64, amount: i64, withdraw: bool) -> (bool, i64) {
    let ok = amount < 1 || amount <= balance;
    (ok, if ok && withdraw { balance - amount } else { balance })
}

/// Weekly productivity of an owned garage (drivers-garages.md 5.4, ocv-drv-prod): the plan is chosen by status bit 4 first
/// (tiny 20000), else bit 1 (large 300000), else small 150000. Sums the log entries `(day, revenue, wage + maintenance + fuel)`
/// whose `day / 7` is the previous game week `minute / 10080 - 1` (none in week 0), as a 32-bit division clamped to [0, 1].
/// None when the garage is not owned (the figure is not touched).
pub fn productivity(status: u32, minute: u32, log: &[(u32, f32, f32)]) -> Option<f32> {
    if status & OWNED == 0 {
        return None;
    }
    let week = minute / 10080;
    let plan = if status & TINY != 0 {
        20_000.0
    } else if status & LARGE != 0 {
        300_000.0
    } else {
        150_000.0
    };
    let mut sum = 0.0f32;
    if week > 0 {
        for &(day, revenue, cost) in log {
            if day / 7 == week - 1 {
                sum += revenue - cost;
            }
        }
    }
    Some((sum / plan).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_examples() {
        assert_eq!(value(0, PRICE_SMALL, PRICE_UPGRADE), 180_000);
        assert_eq!(value(1, PRICE_SMALL, PRICE_UPGRADE), 280_000);
        assert_eq!(value(5, PRICE_SMALL, PRICE_UPGRADE), 0);
        assert_eq!((capacity(0), capacity(4), capacity(1), capacity(5)), (3, 1, 5, 5));
        assert_eq!(upgrade(0, 1_000_000, 3, PRICE_SMALL, PRICE_UPGRADE), (1, 900_000, 5));
        assert_eq!(can_pay(100, 0, true), (true, 100));
    }
}
