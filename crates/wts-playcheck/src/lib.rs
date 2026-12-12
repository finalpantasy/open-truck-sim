//! Log and save parsing plus the assertions of `play-check`. `ots` prints `playcheck:` lines at each checkpoint
//! (taken, delivered with its label booked or driven, results, continued); the saves are read with wts-save.

/// One delivery as `ots` printed it at the checkpoint.
#[derive(Debug, Clone, PartialEq)]
pub struct Delivery {
    pub n: u32,
    /// `booked` (a scripted shortcut) or `driven` (the yard driver or a player).
    pub label: String,
    pub payout: i64,
    pub xp: i64,
}

/// `playcheck: delivered N booked payout P xp X xp_before B`.
pub fn parse_delivery(line: &str) -> Option<Delivery> {
    let rest = line.strip_prefix("playcheck: delivered ")?;
    let w: Vec<&str> = rest.split_whitespace().collect();
    let at = |key: &str| w.iter().position(|x| *x == key).and_then(|i| w.get(i + 1)).and_then(|v| v.parse::<i64>().ok());
    Some(Delivery { n: w.first()?.parse().ok()?, label: (*w.get(1)?).to_string(), payout: at("payout")?, xp: at("xp")? })
}

/// What a save says, read with wts-save.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveFacts {
    pub money: i64,
    pub xp: u32,
    /// `delivery_log` rows, oldest first: (game minute #0, source #1, target #2, cargo #3, xp #4, pay #5).
    pub rows: Vec<Row>,
    pub job: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub minute: String,
    pub source: String,
    pub target: String,
    pub cargo: String,
    pub xp: i64,
    pub pay: i64,
}

/// Reads `game.sii` (text or binary) with wts-save: money, XP and job from the summary, rows from the log blocks.
pub fn read_save(game_sii: &std::path::Path) -> Result<SaveFacts, String> {
    let raw = std::fs::read(game_sii).map_err(|e| format!("{}: {e}", game_sii.display()))?;
    let d = wts_save::container::decode(&raw).map_err(|e| format!("decode: {e}"))?;
    let save = if d.bytes.starts_with(b"BSII") {
        wts_save::game::GameSave::new(wts_save::bsii::Document::parse(&d.bytes).map_err(|e| format!("parse: {e}"))?)
    } else {
        wts_save::game::GameSave::from_text(wts_save::from_text::to_document(&String::from_utf8_lossy(&d.bytes)).map_err(|e| format!("text: {e}"))?)
    };
    let s = save.summary().map_err(|e| format!("summary: {e}"))?;
    let rows = if d.bytes.starts_with(b"BSII") { Vec::new() } else { rows_of_text(&String::from_utf8_lossy(&d.bytes)) };
    Ok(SaveFacts { money: s.money, xp: s.xp, rows, job: s.job.is_some() })
}

/// The `delivery_log` entries of a text save in the order `delivery_log.entries[i]` names them.
pub fn rows_of_text(text: &str) -> Vec<Row> {
    let mut order: Vec<String> = Vec::new();
    let mut in_log = false;
    let mut blocks: Vec<(String, Vec<String>)> = Vec::new();
    let mut cur: Option<(String, Vec<String>)> = None;
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("delivery_log :") {
            in_log = rest.contains("{");
            continue;
        }
        if let Some(rest) = line.strip_prefix("delivery_log_entry :") {
            cur = Some((rest.trim().trim_end_matches('{').trim().to_string(), Vec::new()));
            continue;
        }
        if line == "}" {
            in_log = false;
            if let Some(b) = cur.take() {
                blocks.push(b);
            }
            continue;
        }
        if in_log && line.starts_with("entries[") && let Some((_, id)) = line.split_once(':') {
            order.push(id.trim().to_string());
        }
        if let Some((_, p)) = cur.as_mut() && line.starts_with("params[") && let Some((_, v)) = line.split_once(':') {
            p.push(v.trim().trim_matches('"').to_string());
        }
    }
    order.iter().filter_map(|id| blocks.iter().find(|(b, _)| b == id)).filter(|(_, p)| p.len() >= 6).map(|(_, p)| Row {
        minute: p[0].clone(), source: p[1].clone(), target: p[2].clone(), cargo: p[3].clone(), xp: p[4].parse().unwrap_or(-1), pay: p[5].parse().unwrap_or(-1),
    }).collect()
}

/// Asserts one save against the deliveries `ots` printed so far (`n` of them): the balance is the start plus every
/// payout once, XP is the sum, the log has one row per delivery with that delivery's own payout, and no job is left.
pub fn verify(start: i64, saved: &SaveFacts, done: &[Delivery]) -> Result<(), String> {
    let pay: i64 = done.iter().map(|d| d.payout).sum();
    let xp: i64 = done.iter().map(|d| d.xp).sum();
    if saved.money != start + pay {
        return Err(format!("balance {} != start {start} + payouts {pay} (a double or missing pay)", saved.money));
    }
    if i64::from(saved.xp) != xp {
        return Err(format!("xp {} != {xp}", saved.xp));
    }
    if saved.rows.len() != done.len() {
        return Err(format!("{} delivery log rows != {} deliveries", saved.rows.len(), done.len()));
    }
    for (row, d) in saved.rows.iter().zip(done) {
        if row.pay != d.payout {
            return Err(format!("delivery {} ({}): log row pays {} but the delivery paid {} (payout on the wrong row)", d.n, d.label, row.pay, d.payout));
        }
        if row.xp != d.xp {
            return Err(format!("delivery {}: log row xp {} != {}", d.n, row.xp, d.xp));
        }
    }
    if saved.job {
        return Err("a job is still in the save after Continue".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(n: u32, payout: i64) -> Delivery {
        Delivery { n, label: "booked".into(), payout, xp: 1 }
    }
    fn row(pay: i64) -> Row {
        Row { minute: "601".into(), source: "a".into(), target: "b".into(), cargo: "cargo.x".into(), xp: 1, pay }
    }
    fn facts(money: i64, rows: Vec<Row>) -> SaveFacts {
        SaveFacts { money, xp: rows.len() as u32, rows, job: false }
    }

    #[test]
    fn two_clean_deliveries_pass() {
        let done = [d(1, 406), d(2, 5100)];
        assert_eq!(verify(1500, &facts(1500 + 406 + 5100, vec![row(406), row(5100)]), &done), Ok(()));
    }

    /// Before 6c5c8798 a take paid its delivery at pickup, so the balance after job 2 was taken carried its payout twice.
    #[test]
    fn double_pay_at_pickup_fails() {
        let done = [d(1, 406), d(2, 5100)];
        let e = verify(1500, &facts(1500 + 406 + 5100 + 5100, vec![row(406), row(5100)]), &done).unwrap_err();
        assert!(e.contains("double or missing pay"), "{e}");
    }

    /// Before 6c5c8798 the payout of a later delivery landed on the first log row.
    #[test]
    fn payout_on_the_wrong_row_fails() {
        let done = [d(1, 406), d(2, 5100)];
        let e = verify(1500, &facts(1500 + 406 + 5100, vec![row(5100), row(406)]), &done).unwrap_err();
        assert!(e.contains("wrong row"), "{e}");
    }

    #[test]
    fn missing_row_and_leftover_job_fail() {
        let done = [d(1, 406), d(2, 5100)];
        assert!(verify(1500, &facts(7006, vec![row(406)]), &done).is_err());
        let mut f = facts(7006, vec![row(406), row(5100)]);
        f.job = true;
        assert!(verify(1500, &f, &done).is_err());
    }

    #[test]
    fn parses_the_delivered_line_and_the_text_log() {
        let p = parse_delivery("playcheck: delivered 2 booked payout 5100 xp 1 xp_before 1").unwrap();
        assert_eq!(p, Delivery { n: 2, label: "booked".into(), payout: 5100, xp: 1 });
        let text = "delivery_log : L {\n entries: 2\n entries[0]: A\n entries[1]: B\n}\n\ndelivery_log_entry : B {\n params: 6\n params[0]: \"9\"\n params[1]: \"s2\"\n params[2]: \"t2\"\n params[3]: \"c2\"\n params[4]: \"1\"\n params[5]: \"5100\"\n}\n\ndelivery_log_entry : A {\n params: 6\n params[0]: \"1\"\n params[1]: \"s\"\n params[2]: \"t\"\n params[3]: \"c\"\n params[4]: \"1\"\n params[5]: \"406\"\n}\n";
        let rows = rows_of_text(text);
        assert_eq!(rows.iter().map(|r| r.pay).collect::<Vec<_>>(), vec![406, 5100]);
    }
}
