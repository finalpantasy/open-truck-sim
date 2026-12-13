//! Stock functions translated at build time from the player's own executable (see `wts-translate`).
//!
//! When the game is absent or its build does not match the manifest, [`available`] is false, [`STATUS`]
//! says why and every wrapper's `call` returns `None`. The original rules stay in their own crates (for example
//! `wts-drive`) as the fallback when the game is absent; `wts-drive` runs these translations through [`live`] whenever they were built.
//!
//! Every manifest function has a typed wrapper named after it in CamelCase (for example [`SpringCurve`]): one
//! field per value argument, object field and array, by manifest role.

pub use wts_translate::rt::Trap;

#[cfg(stock_translated)]
#[allow(unused_mut, unused_assignments, unused_variables, unused_parens, unused_braces, unreachable_code, clippy::all)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/translated.rs"));
}

include!(concat!(env!("OUT_DIR"), "/typed.rs"));

pub mod live;

/// The translator's instruction self-test: hand-encoded functions (one per supported instruction form), translated
/// on every build whether or not a game is present (see `wts-translate/src/selftest.rs` and `tests/selftest.rs`).
#[doc(hidden)]
#[allow(unused_mut, unused_assignments, unused_variables, unused_parens, unused_braces, unreachable_code, clippy::all)]
pub mod selftest {
    include!(concat!(env!("OUT_DIR"), "/selftest.rs"));
}

/// Why no translation was built (empty when it was).
pub const STATUS: &str = include_str!(concat!(env!("OUT_DIR"), "/status.txt"));
/// The translator's report: fingerprint matches, instruction coverage, native routines, calls.
pub const REPORT: &str = include_str!(concat!(env!("OUT_DIR"), "/report.txt"));

pub const fn available() -> bool {
    cfg!(stock_translated)
}

/// Stock tire aligning torque of `count` wheels (truck-physics spec GA-4): reads each wheel's contact count,
/// contact velocity `(across, along)` and force (first component lateral), writes `torque` in place.
/// Array lengths are passed as the stock arrays' sizes, so a wheel index past one of them reaches the
/// function's own index check (`Trap::Assert`). `None` when not translated.
pub fn stock_align_torque(
    count: u32,
    contact: &[i32],
    velocity: &[[f32; 2]],
    force: &[[f32; 2]],
    torque: &mut [f32],
) -> Option<Result<(), Trap>> {
    let mut c = TireAlignTorque {
        count,
        contact: contact.to_vec(),
        velocity: velocity.to_vec(),
        force: force.to_vec(),
        torque: torque.to_vec(),
    };
    let r = c.call()?;
    if r.is_ok() {
        torque.copy_from_slice(&c.torque);
    }
    Some(r)
}
