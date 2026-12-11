//! NGO-F1/F2 and worked example 7.1 of new-game-options-complete: line counts of a fresh stock home.
use std::collections::HashSet;
use wts_save::cvar_table::{HOME_NAMES, PROFILE_NAMES};
use wts_save::options::{self, File, CVARS};

fn lines(names: usize) -> usize {
    names + 2 // header + blank (NGO-F3)
}

#[test]
fn example_7_1_line_counts() {
    let local = options::defaults(File::Local).len();
    assert_eq!((HOME_NAMES.len(), PROFILE_NAMES.len(), local), (252, 138, 69));
    assert_eq!((lines(HOME_NAMES.len()), lines(PROFILE_NAMES.len()), lines(local)), (254, 140, 71));
}

#[test]
fn example_7_1_name_sets_share_no_cvar() {
    let home: HashSet<_> = HOME_NAMES.iter().copied().collect();
    let prof: HashSet<_> = PROFILE_NAMES.iter().copied().collect();
    let local: HashSet<_> = CVARS.iter().filter(|c| c.3 == File::Local).map(|c| c.0).collect();
    assert_eq!((home.len(), prof.len(), local.len()), (252, 138, 69), "no duplicates inside a file");
    assert!(home.is_disjoint(&prof) && home.is_disjoint(&local));
    // NGO-F2 exception: g_input_configured is Local in CVARS and also written to the profile file at creation (NGO-D6)
    let both: Vec<_> = prof.intersection(&local).collect();
    assert!(both.is_empty() || both == [&"g_input_configured"], "{both:?}");
}

#[test]
fn options_rows_sit_in_the_file_of_the_table() {
    // every options-row cvar of the 4.1 table that a stock run writes is in the file its selector names (NGO-F2)
    let home: HashSet<_> = HOME_NAMES.iter().copied().collect();
    let prof: HashSet<_> = PROFILE_NAMES.iter().map(|n| n.to_string()).collect();
    for c in CVARS {
        match c.3 {
            File::Home => assert!(home.contains(c.0), "{} not in home names", c.0),
            File::Profile => assert!(prof.contains(c.0) || prof.contains(&c.0[..c.0.len().min(31)]), "{} not in profile names", c.0),
            _ => {}
        }
    }
}
