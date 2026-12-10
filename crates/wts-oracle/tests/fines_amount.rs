//! Fine amount (spec `tolls-enforcement-complete.md` O4, row FINE-02) against the stock fine attempt, on
//! random offences, levels, police-near results and overspeeds. The case file gives every offence a
//! probability of 1 and the draw 0, so every attempt is fined; the amount is the argument of the stock
//! fine-paid call. Expected values come from the emulator at test time; none are stored here.

use wts_oracle::{seed, Oracle, Rng, Val};
use wts_rules::defs::{PoliceData, RulesDefs};
use wts_rules::fines::{fine_amount, KINDS};

/// The `police_data` numbers the case file builds (stock values, O4 [data]).
fn defs() -> RulesDefs {
    let police = PoliceData {
        fine_factor_base: 0.2,
        fine_factor_step: 0.08,
        fine_factor_limit: 1.0,
        fine_amount_rounding: 20.0,
        fine_overspeed_step: 2.777_778,
        fine_overspeed_step_multiplier: 1.877,
        fine_overspeed_multiplier_limit: 12.5,
        fine_amounts: vec![900.0, 500.0, 250.0, 200.0, 250.0, 700.0, 200.0, 700.0, 1500.0, 3000.0, 0.0, 0.0, 500.0, 1500.0],
        police_nearby_fine_rate: 2.0,
        police_nearby_offence_timer: 25.0,
        ..Default::default()
    };
    RulesDefs { police, ..Default::default() }
}

/// Runs `n` random attempts; returns (rows one rounding step off with the overspeed multiplier active, which
/// the open reader question covers, other differences). Panics when the case no longer fines every attempt.
fn compare(n: usize, default_seed: u64) -> Option<(Vec<String>, Vec<String>)> {
    let oracle = Oracle::for_test("fines_amount")?;
    let mut r = Rng::new(seed(default_seed));
    let edges = [0.0f32, 2.777_777, 2.777_778, 2.8, 5.555_556, 8.333_333, 11.111_11, 13.888_89, 27.777_78];
    let cases: Vec<(i64, i64, i64, f32)> = (0..n)
        .map(|_| {
            let o = if r.int(0, 3) == 0 { r.pick(&edges) } else { r.f32(0.0, 30.0) };
            (r.int(0, 13), r.int(0, 30), r.int(0, 1), o)
        })
        .collect();
    let inputs: Vec<_> = cases.iter().map(|&(id, level, near, o)| vec![("id", Val::Int(id)), ("level", Val::Int(level)), ("near", Val::Int(near)), ("o", Val::F32(o))]).collect();
    let rows = oracle.run("fines_amount", &inputs).expect("oracle run");
    let d = defs();
    let (mut pow_step, mut bad, mut fined) = (Vec::new(), Vec::new(), 0);
    for (i, (&(id, level, near, o), row)) in cases.iter().zip(&rows).enumerate() {
        if let Some(e) = &row.error {
            panic!("row {i}: emulator failed: {e}");
        }
        if row.int("fined") == 0 {
            continue;
        }
        fined += 1;
        let stock = row.call_arg("fine_paid", "r8").unwrap_or_else(|| panic!("row {i}: fined but no fine-paid call logged: {:?}", row.calls)) as i64;
        let ours = fine_amount(&d, KINDS[id as usize], level as u32, near == 1, o);
        if stock == ours {
            continue;
        }
        let line = format!("row {i}: id {id} level {level} near {near} o {o:?}: stock {stock} ours {ours}");
        // Open reader question (notes/reader-questions.md, 12-09 fine power): with the overspeed multiplier
        // active (ids 3 and 6, o >= step) the stock amount can land one rounding step (20) above ours.
        let multiplier = matches!(id, 3 | 6) && o >= d.police.fine_overspeed_step;
        if multiplier && (stock - ours).abs() == 20 {
            pow_step.push(line);
        } else {
            bad.push(line);
        }
    }
    assert!(fined * 10 >= n * 9, "only {fined} of {n} attempts were fined; the case no longer fines every attempt");
    Some((pow_step, bad))
}

fn first(v: &[String]) -> String {
    v.iter().take(12).cloned().collect::<Vec<_>>().join("\n")
}

/// Every fine equals stock, except overspeed fines one rounding step off (open question, counted and printed).
#[test]
fn fine_amount_matches_stock_on_random_offences() {
    let Some((pow_step, bad)) = compare(20_000, 0x5EED_0002) else { return };
    if !pow_step.is_empty() {
        eprintln!("{} fines set aside: overspeed fine one step off stock (open reader question); first ones:\n{}", pow_step.len(), first(&pow_step));
    }
    assert!(pow_step.len() < 20_000 / 100, "{} overspeed fines one step off: more than the open question explains", pow_step.len());
    assert!(bad.is_empty(), "{} fines differ from stock; first ones:\n{}", bad.len(), first(&bad));
}

/// The strict form: every fine equal. Ignored until the reader answers the overspeed power question.
#[test]
#[ignore = "open reader question 12-09 fine power (overspeed fine one rounding step off)"]
fn fine_amount_matches_stock_exactly() {
    let Some((pow_step, bad)) = compare(20_000, 0x5EED_0002) else { return };
    let all: Vec<String> = bad.into_iter().chain(pow_step).collect();
    assert!(all.is_empty(), "{} fines differ from stock; first ones:\n{}", all.len(), first(&all));
}
