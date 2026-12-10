//! Save-format R3: text float writer against the oracle table and the spec examples.
use wts_save::text::{float_text, parse_float};

fn t(v: f32) -> String {
    float_text(v.to_bits())
}

#[test]
fn spec_examples() {
    for (v, s) in [
        (100.0, "100"), (114035.0, "114035"), (1000000.0, "1e+06"), (1234567.0, "1.23457e+06"),
        (8000000.0, "8e+06"), (-0.0, "-0"), (0.0, "0"), (-1.0, "-1"), (999999.0, "999999"),
        (1234565.0, "1.23457e+06"), (1234575.0, "1.23458e+06"),
        (7999999.0, "8e+06"), (-1234567.0, "-1.23457e+06"), (1500000.0, "1.5e+06"),
    ] {
        assert_eq!(t(v), s, "{v}");
    }
    for (v, s) in [
        (0.5, "&3f000000"), (3.14159, "&40490fd0"), (0.1, "&3dcccccd"), (16777216.0, "&4b800000"),
        (8000001.0, "&4af42402"), (-8000001.0, "&caf42402"), (1e10, "&501502f9"),
    ] {
        assert_eq!(t(v), s, "{v}");
    }
    assert_eq!(parse_float("1e+06"), Some(1e6));
    assert!(parse_float("-0").unwrap().is_sign_negative());
}

fn decode(words: &[&str], len: usize) -> String {
    let mut b = Vec::new();
    for w in words {
        b.extend_from_slice(&u64::from_str_radix(w.trim_start_matches("0x"), 16).unwrap().to_le_bytes());
    }
    b.truncate(len);
    String::from_utf8(b).unwrap()
}

#[test]
fn oracle_table() {
    let Ok(txt) = std::fs::read_to_string("A:/dev/wts-re/oracle/proof/sfc4-sii-float.tsv") else {
        eprintln!("oracle table absent, skipped");
        return;
    };
    let mut n = 0;
    for l in txt.lines().skip(1) {
        let c: Vec<&str> = l.split('\t').collect();
        if c.len() < 8 || c[1] != "0" {
            continue; // flag 1 rows are mode 1 (%f), not reachable from a save
        }
        let v: f32 = c[0].parse().unwrap();
        let want = decode(&c[2..7], c[7].parse().unwrap());
        assert_eq!(float_text(v.to_bits()), want, "row {}", c[0]);
        n += 1;
    }
    assert!(n > 10, "only {n} rows checked");
}

fn bytes_of(words: &[&str]) -> Vec<u8> {
    let mut b = Vec::new();
    for w in words {
        b.extend_from_slice(&(w.parse::<i64>().map(|x| x as u64).or_else(|_| w.parse::<u64>()).unwrap()).to_le_bytes());
    }
    while b.last() == Some(&0) {
        b.pop();
    }
    b
}

#[test]
fn tie_rounds_up() {
    assert_eq!(t(1057745.0), "1.05775e+06");
}

#[test]
fn oracle_flt_all_rows() {
    let Ok(txt) = std::fs::read_to_string("A:/dev/wts-re/oracle/proof/ocv-save-flt.tsv") else {
        eprintln!("absent, skipped");
        return;
    };
    let mut n = 0;
    for l in txt.lines().skip(1) {
        let c: Vec<&str> = l.split('\t').collect();
        if c.len() < 4 || c[1] != "0" {
            continue;
        }
        let bits: u32 = c[0].parse().unwrap();
        let len: usize = c[2].parse().unwrap();
        let want = decode(&c[3..], len);
        assert_eq!(float_text(bits), want, "bits {bits:#x}");
        n += 1;
    }
    assert!(n > 10000, "{n}");
}

#[test]
fn oracle_strings() {
    let Ok(txt) = std::fs::read_to_string("A:/dev/wts-re/oracle/proof/ocv-save-q.tsv") else {
        return;
    };
    let (mut quoted, mut bare) = (0, 0);
    for l in txt.lines().skip(1) {
        let c: Vec<&str> = l.split('\t').collect();
        let input = bytes_of(&c[0..2]);
        let Ok(s) = String::from_utf8(input) else { continue };
        if c[2] == "1" {
            let want = decode(&c[4..], c[3].parse().unwrap());
            assert_eq!(wts_save::text::quote_str(&s), want, "{s:?}");
            quoted += 1;
        } else {
            assert!(!s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'), "{s:?}");
            bare += 1;
        }
    }
    assert!(quoted > 100 && bare > 50, "{quoted} {bare}");
}

#[test]
fn oracle_float_read() {
    let Ok(txt) = std::fs::read_to_string("A:/dev/wts-re/oracle/proof/ocv-save-prs.tsv") else {
        return;
    };
    for l in txt.lines().skip(1) {
        let c: Vec<&str> = l.split('\t').collect();
        let Ok(s) = String::from_utf8(bytes_of(&c[0..2])) else { continue };
        let got = parse_float(&s);
        if c[2] == "1" {
            let want = u32::from_str_radix(c[3].trim_start_matches("0x"), 16).unwrap();
            let g = got.unwrap_or_else(|| panic!("{s:?} rejected"));
            assert!(g.to_bits() == want || (g.is_nan() && f32::from_bits(want).is_nan()), "{s:?}: {:#x} vs {want:#x}", g.to_bits());
        } else {
            assert!(got.is_none(), "{s:?} should be rejected");
        }
    }
}
