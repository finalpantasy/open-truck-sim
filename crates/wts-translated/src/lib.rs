//! Stock functions translated at build time from the player's own executable (see `wts-translate`).
//!
//! When the game is absent or its build does not match the manifest, [`available`] is false, [`STATUS`]
//! says why and every wrapper returns `None`. The original rules stay in their own crates (for example
//! `wts-drive`); these translations are the stock reference they are compared with.

pub use wts_translate::rt::Trap;

#[cfg(stock_translated)]
#[allow(unused_mut, unused_assignments, unused_variables, unused_parens, unused_braces, unreachable_code, clippy::all)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/translated.rs"));
}

/// Why no translation was built (empty when it was).
pub const STATUS: &str = include_str!(concat!(env!("OUT_DIR"), "/status.txt"));
/// The translator's report: fingerprint matches, instruction coverage, native routines.
pub const REPORT: &str = include_str!(concat!(env!("OUT_DIR"), "/report.txt"));

pub const fn available() -> bool {
    cfg!(stock_translated)
}

#[cfg(stock_translated)]
mod call {
    use wts_translate::rt::{Layout, Regs, Trap, VecMem, RCX};

    const OBJECT: u64 = 0x10_0000;
    const ARRAYS: u64 = 0x100_0000;

    /// Arguments by role: element bytes of each array (count = bytes / stride) and scalar values.
    pub struct Input {
        pub arrays: Vec<(&'static str, Vec<u8>)>,
        pub scalars: Vec<(&'static str, u64)>,
    }

    /// Lay out the first argument as `layout` says, run `f`, return every array's bytes afterwards.
    pub fn run(
        layout: &Layout,
        input: Input,
        f: impl FnOnce(&mut VecMem, &mut Regs) -> Result<(), Trap>,
    ) -> Result<Vec<Vec<u8>>, Trap> {
        let mut m = VecMem::default();
        m.map(OBJECT, layout.object_size as usize);
        let mut at = Vec::new();
        for (i, (role, bytes)) in input.arrays.iter().enumerate() {
            let a = layout.array(role);
            assert_eq!(bytes.len() % a.stride as usize, 0, "{role}: not whole elements");
            let base = ARRAYS + i as u64 * 0x10_0000;
            m.map(base, bytes.len().max(16));
            m.put(base, bytes);
            m.put(OBJECT + a.ptr as u64, &base.to_le_bytes());
            m.put(OBJECT + a.len as u64, &((bytes.len() / a.stride as usize) as u64).to_le_bytes());
            at.push((base, bytes.len()));
        }
        for (role, v) in &input.scalars {
            let s = layout.scalar(role);
            m.put(OBJECT + s.off as u64, &v.to_le_bytes()[..s.size as usize]);
        }
        let mut regs = Regs::default();
        regs.gpr[RCX] = OBJECT;
        f(&mut m, &mut regs)?;
        Ok(at
            .iter()
            .map(|&(base, n)| {
                let mut v = vec![0u8; n];
                wts_translate::rt::Mem::read(&mut m, base, &mut v).unwrap();
                v
            })
            .collect())
    }
}

#[cfg(stock_translated)]
fn bytes_f32(v: impl IntoIterator<Item = f32>) -> Vec<u8> {
    v.into_iter().flat_map(f32::to_le_bytes).collect()
}

/// Stock tire aligning torque of `count` wheels (truck-physics spec GA-4): reads each wheel's contact count,
/// contact velocity `(across, along)` and force (first component lateral), writes `torque` in place.
/// Array lengths are passed as the stock arrays' sizes, so a wheel index past one of them reaches the
/// function's own index check (`Trap::Assert`). `None` when not translated.
#[allow(unused_variables)]
pub fn stock_align_torque(
    count: u32,
    contact: &[i32],
    velocity: &[[f32; 2]],
    force: &[[f32; 2]],
    torque: &mut [f32],
) -> Option<Result<(), Trap>> {
    #[cfg(stock_translated)]
    {
        let input = call::Input {
            arrays: vec![
                ("contact", contact.iter().flat_map(|c| c.to_le_bytes()).collect()),
                ("velocity", bytes_f32(velocity.iter().flatten().copied())),
                ("force", bytes_f32(force.iter().flatten().copied())),
                ("torque", bytes_f32(torque.iter().copied())),
            ],
            scalars: vec![("count", count as u64)],
        };
        let out = call::run(&generated::TIRE_ALIGN_TORQUE_LAYOUT, input, |m, r| generated::tire_align_torque(m, r));
        Some(out.map(|arrays| {
            for (t, c) in torque.iter_mut().zip(arrays[3].chunks_exact(4)) {
                *t = f32::from_le_bytes(c.try_into().unwrap());
            }
        }))
    }
    #[cfg(not(stock_translated))]
    {
        None
    }
}
