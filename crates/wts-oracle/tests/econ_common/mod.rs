//! Helper for the economy table tests: the stock install `level_xp` (the tables themselves go through `check_table`).
#![allow(dead_code)]


/// `level_xp[]` of the player's install (`def/economy_data_xp.sii`); None (test passes, says so) without an install.
pub fn install_level_xp() -> Option<Vec<u32>> {
    const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";
    let vfs = wts_formats::vfs::Vfs::open(std::path::Path::new(GAME))
        .ok()
        .or_else(|| std::env::var("OTS_GAME").ok().and_then(|g| wts_formats::vfs::Vfs::open(std::path::Path::new(&g)).ok()));
    match vfs {
        Some(v) => Some(wts_economy::defs::EconomyDefs::load(&v).level_xp),
        None => {
            eprintln!("SKIP no game install for level_xp");
            None
        }
    }
}

