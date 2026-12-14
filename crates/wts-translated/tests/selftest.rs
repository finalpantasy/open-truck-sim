//! Instruction self-test: every hand-encoded case of `wts_translate::selftest` (one or more per supported
//! instruction form), translated by this crate's build script whether or not a game is present, run against
//! values worked from the instruction definitions (flags are read through the branch, cmov and jump cases).

use wts_translate::rt::{Mem, Regs, Trap, VecMem, ENTRY_RSP, RAX, RBX, RCX, RDI, RDX, RSI};
use wts_translated::selftest as st;

const P: u64 = 0x10_0000;
const R8: usize = 8;
const R9: usize = 9;

type Fun = fn(&mut VecMem, &mut Regs) -> Result<(), Trap>;

fn mem() -> VecMem {
    let mut m = VecMem::default();
    m.map(P, 0x100);
    m
}

fn run(f: Fun, m: &mut VecMem, g: &[(usize, u64)], x: &[(usize, u128)]) -> Result<Regs, Trap> {
    let mut r = Regs::default();
    for &(i, v) in g {
        r.gpr[i] = v;
    }
    for &(i, v) in x {
        r.xmm[i] = v;
    }
    f(m, &mut r).map(|()| r)
}

fn branch(f: Fun, rcx: u64, rdx: u64) -> u64 {
    run(f, &mut mem(), &[(RCX, rcx), (RDX, rdx), (RAX, 0xdead)], &[]).unwrap().gpr[RAX]
}

fn fbranch(f: Fun, a: f32, b: f32) -> u64 {
    run(f, &mut mem(), &[(RAX, 0xdead)], &[(0, a.to_bits() as u128), (1, b.to_bits() as u128)]).unwrap().gpr[RAX]
}

fn lo(x: u128) -> f32 {
    f32::from_bits(x as u32)
}

fn read<const N: usize>(m: &mut VecMem, a: u64) -> [u8; N] {
    let mut b = [0u8; N];
    m.read(a, &mut b).unwrap();
    b
}

#[test]
fn integer_moves_widths_and_extension() {
    let mut m = mem();
    m.put(P, &0x1122_3344_5566_7788u64.to_le_bytes());
    m.put(P + 28, &0xffff_fffeu32.to_le_bytes());
    let r = run(st::int_mov, &mut m, &[(RCX, P), (RDX, u64::MAX), (R8, u64::MAX), (RBX, 0xffff_ffff_ffff_ff00)], &[]).unwrap();
    assert_eq!(r.gpr[RAX], 0x1122_3344_5566_7788);
    assert_eq!(u64::from_le_bytes(read(&mut m, P + 8)), 0x1122_3344_5566_7788);
    assert_eq!(r.gpr[RDX], 0x1122_3344, "32-bit load zero-extends");
    assert_eq!(u32::from_le_bytes(read(&mut m, P + 16)), 0x1122_3344);
    assert_eq!(r.gpr[R8], 0x1234_5678, "32-bit immediate zero-extends");
    assert_eq!(r.gpr[R9], 0x0123_4567_89ab_cdef);
    assert_eq!(r.gpr[RBX], 0xffff_ffff_ffff_ff7f, "8-bit write keeps the rest");
    assert_eq!(u32::from_le_bytes(read(&mut m, P + 24)), 0x1122_3344);
    assert_eq!(r.gpr[RSI], 0x77, "movzx byte");
    assert_eq!(r.gpr[RDI], 0xffff_ffff_ffff_fffe, "movsxd");
    // Unmapped memory stops the call.
    assert_eq!(run(st::int_mov, &mut mem(), &[(RCX, 0x9999)], &[]).err(), Some(Trap::Fault { addr: 0x9999, len: 8 }));
}

#[test]
fn push_pop_and_address_arithmetic() {
    let r = run(st::push_pop_lea, &mut mem(), &[(RCX, 0x1_0000_0003)], &[]).unwrap();
    assert_eq!(r.gpr[RAX], 0x1_0000_0003);
    assert_eq!(r.gpr[RDX], 0x9_0000_002b);
    assert_eq!(r.gpr[R8], 6, "32-bit lea truncates");
    assert_eq!(r.gpr[4], ENTRY_RSP + 8, "stack balanced after ret");
}

#[test]
fn add_and_sub() {
    let r = run(
        st::add_sub,
        &mut mem(),
        &[(RAX, 5), (RCX, 7), (RDX, 1), (RBX, u64::MAX), (RSI, 0x20), (RDI, 0x50), (R8, 0xffff_ffff_0000_0010)],
        &[],
    )
    .unwrap();
    assert_eq!(r.gpr[RAX], 12);
    assert_eq!(r.gpr[RDX], 0x80);
    assert_eq!(r.gpr[RBX], 0x1234_5677, "64-bit add wraps");
    assert_eq!(r.gpr[RSI], 0x10);
    assert_eq!(r.gpr[RDI], 0xffff_ffff_ffff_ff50, "sign-extended imm32");
    assert_eq!(r.gpr[R8], 9, "32-bit sub zero-extends");
}

#[test]
fn logic() {
    let r = run(
        st::logic,
        &mut mem(),
        &[
            (RCX, 0xffff_ffff_1234_5678),
            (RDX, 0xaaaa_aaaa_aaaa_aa5a),
            (RAX, 0xf0),
            (RBX, 0x0f00),
            (RSI, 0xffff_ffff_0000_0001),
            (RDI, 2),
            (R9, 0x1234),
        ],
        &[],
    )
    .unwrap();
    assert_eq!(r.gpr[RCX], 8);
    assert_eq!(r.gpr[RDX], 0xaaaa_aaaa_aaaa_aa50);
    assert_eq!(r.gpr[RAX], 0xff0);
    assert_eq!(r.gpr[RBX], 0x0ff0);
    assert_eq!(r.gpr[RSI], 3);
    assert_eq!(r.gpr[R9], 0);
}

#[test]
fn shifts_and_carry_out() {
    let g = |rbx| [(RAX, 0xffff_ffff_0000_0001), (RCX, 37), (RDX, 0xffff_ffff_0000_0007), (RBX, rbx)];
    let r = run(st::shifts, &mut mem(), &g(0x8000_0000_0000_0001), &[]).unwrap();
    assert_eq!(r.gpr[RAX], 0x20, "count masked to 5 bits, upper half cleared");
    assert_eq!(r.gpr[RDX], 3);
    assert_eq!(r.gpr[RBX], 0x4000_0000_0000_0000);
    assert_eq!(r.gpr[RSI], 1, "carry = bit shifted out");
    assert_eq!(run(st::shifts, &mut mem(), &g(2), &[]).unwrap().gpr[RSI], 0);
}

#[test]
fn cdq_and_cmov() {
    assert_eq!(run(st::cdq, &mut mem(), &[(RAX, 0x8000_0000), (RDX, 0x1234)], &[]).unwrap().gpr[RDX], 0xffff_ffff);
    assert_eq!(run(st::cdq, &mut mem(), &[(RAX, 5), (RDX, 0x1234)], &[]).unwrap().gpr[RDX], 0);
    let c = |rcx: u64, rdx: u64| run(st::cmovbe, &mut mem(), &[(RCX, rcx), (RDX, rdx), (RAX, 99)], &[]).unwrap().gpr[RAX];
    assert_eq!(c(3, 5), 3);
    assert_eq!(c(5, 5), 5);
    assert_eq!(c(6, 5), 99);
}

#[test]
fn integer_compares_and_conditions() {
    let n = u64::MAX;
    for (f, rows) in [
        (st::cmp_imm8_ja as Fun, vec![(5, 0, 0), (6, 0, 1), (0xffff_ffff, 0, 1), (0x1_0000_0004, 0, 0)]),
        (st::cmp_rm64_r64_jae, vec![(5, 5, 1), (4, 5, 0), (n, 0, 1)]),
        (st::cmp_rm8_r8_jb, vec![(0x101, 2, 1), (3, 2, 0), (0xff, 1, 0)]),
        (st::cmp_rm32_r32_je, vec![(0x1_0000_0005, 5, 1), (5, 6, 0)]),
        (st::cmp_r32_rm32_jne, vec![(5, 5, 0), (5, 6, 1)]),
        (
            st::cmp_r64_rm64_jle,
            vec![(n, 0, 1), (1, 0, 0), (5, 5, 1), (0x8000_0000_0000_0000, 0x7fff_ffff_ffff_ffff, 1), (0x7fff_ffff_ffff_ffff, 0x8000_0000_0000_0000, 0)],
        ),
        (st::test_rm32_r32_js, vec![(0x8000_0000, 0xffff_ffff, 1), (0x8000_0000, 0x7fff_ffff, 0)]),
        (st::test_rm8_r8_je, vec![(0x0f, 0xf0, 1), (0x1f, 0x10, 0)]),
        (st::test_rm8_imm8_jne, vec![(0x80, 0, 1), (0x7f, 0, 0), (0x180, 0, 1)]),
        (st::cmp_jbe8, vec![(5, 5, 1), (6, 5, 0), (4, 5, 1)]),
        (st::inc32_je, vec![(0xffff_ffff, 0, 1), (0x1_ffff_ffff, 0, 1), (0, 0, 0)]),
        (st::dec32_je, vec![(1, 0, 1), (0x1_0000_0001, 0, 1), (0, 0, 0)]),
        (st::test_rm32_imm32_jne, vec![(8, 0, 0), (1, 0, 1), (0x1_0000_0008, 0, 0), (0x10, 0, 1)]),
        (st::inc64_js, vec![(0x7fff_ffff_ffff_ffff, 0, 1), (0xffff_ffff, 0, 0), (n, 0, 0)]),
        (st::xor32_je, vec![(7, 7, 1), (0x1_0000_0007, 7, 1), (7, 6, 0)]),
        (st::cmp_jb32, vec![(4, 5, 1), (5, 5, 0)]),
        (st::cmp_jae32, vec![(5, 5, 1), (4, 5, 0)]),
        (st::cmp_je32, vec![(5, 5, 1), (4, 5, 0)]),
        (st::cmp_jbe32, vec![(5, 5, 1), (6, 5, 0)]),
        (st::jmp8, vec![(0, 0, 1)]),
        (st::jmp32, vec![(0, 0, 1)]),
    ] {
        for (rcx, rdx, want) in rows {
            assert_eq!(branch(f, rcx, rdx), want, "rcx {rcx:#x} rdx {rdx:#x}");
        }
    }
}

#[test]
fn float_compares() {
    let nan = f32::NAN;
    for (a, b, want) in [(1.0, 2.0, 1), (2.0, 1.0, 0), (2.0, 2.0, 0), (nan, 1.0, 1)] {
        assert_eq!(fbranch(st::comiss_jb, a, b), want, "comiss jb {a} {b}");
    }
    for (a, b, want) in [(1.0, 2.0, 1), (2.0, 2.0, 0), (nan, 1.0, 0)] {
        assert_eq!(fbranch(st::ucomiss_jne, a, b), want, "ucomiss jne {a} {b}");
    }
    for (a, b, want) in [(2.0, 1.0, 1), (1.0, 1.0, 0), (nan, 1.0, 0), (-0.0, 0.0, 0)] {
        assert_eq!(fbranch(st::comiss_ja, a, b), want, "comiss ja {a} {b}");
    }
}

#[test]
fn scalar_float_arithmetic() {
    let up = 0xdead_beef_0bad_f00d_1234_5678u128 << 32;
    let fx = |v: f32| v.to_bits() as u128;
    let x = [
        (0, up | fx(1.5)),
        (1, fx(2.25)),
        (2, fx(1.0)),
        (3, fx(0.1)),
        (4, fx(f32::NAN)),
        (5, fx(2.0)),
        (6, fx(-0.0)),
        (7, fx(0.0)),
        (9, fx(2.0)),
        (10, fx(3.0)),
        (11, fx(1.0)),
    ];
    let r = run(st::sse_arith, &mut mem(), &[], &x).unwrap();
    assert_eq!(r.xmm[0], up | fx(3.75), "addss keeps lanes 1-3");
    assert_eq!(lo(r.xmm[2]).to_bits(), (1.0f32 - 0.1f32).to_bits());
    assert_eq!(lo(r.xmm[4]), 2.0, "minss returns the second operand on NaN");
    assert_eq!(lo(r.xmm[6]).to_bits(), 0.0f32.to_bits(), "maxss returns the second operand on equal zeros");
    assert_eq!(lo(r.xmm[8]).to_bits(), 2.0f32.sqrt().to_bits());
    assert_eq!(lo(r.xmm[10]), 6.75);
    assert_eq!(lo(r.xmm[11]).to_bits(), (1.0f32 / 2.25f32).to_bits());
    let r = run(st::sse_arith, &mut mem(), &[], &[(4, fx(1.0)), (5, fx(2.0)), (6, fx(3.0)), (7, fx(2.0))]).unwrap();
    assert_eq!((lo(r.xmm[4]), lo(r.xmm[6])), (1.0, 3.0));
}

#[test]
fn vector_moves_constants_and_alignment() {
    let fx = |v: f32| v.to_bits() as u128;
    let lanes = |v: f32| (0..4).fold(0u128, |a, i| a | fx(v) << (32 * i));
    let pat = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10u128;
    let mut m = mem();
    m.put(P, &1.5f32.to_le_bytes());
    m.put(P + 16, &pat.to_le_bytes());
    let x = [
        (0, u128::MAX),
        (1, 0xaaaa_aaaa_aaaa_aaaa_aaaa_aaaa_0000_0000),
        (2, fx(7.0)),
        (3, 0xbbbb_bbbb_bbbb_bbbb_bbbb_bbbb_0000_0000),
        (4, fx(8.0)),
        (8, u128::MAX),
        (9, 0xffff_ffff_ffff_ffff_ffff_ffff_0000_0000 | fx(-3.5)),
        (10, lanes(2.0)),
        (11, 12345),
        (12, 0xff00ff00),
        (13, 0x0ff00ff0),
    ];
    let r = run(st::sse_move, &mut m, &[(RCX, P)], &x).unwrap();
    assert_eq!(r.xmm[0], fx(1.5), "movss load clears lanes 1-3");
    assert_eq!(f32::from_le_bytes(read(&mut m, P + 4)), 1.5);
    assert_eq!(r.xmm[1], 0xaaaa_aaaa_aaaa_aaaa_aaaa_aaaa_0000_0000 | fx(7.0), "movss register keeps lanes 1-3");
    assert_eq!(r.xmm[3], 0xbbbb_bbbb_bbbb_bbbb_bbbb_bbbb_0000_0000 | fx(8.0));
    assert_eq!((r.xmm[5], r.xmm[6], r.xmm[7]), (pat, pat, pat));
    assert_eq!(u128::from_le_bytes(read(&mut m, P + 32)), pat);
    assert_eq!(r.xmm[8], fx(1.25), "constant from the read-only section");
    assert_eq!(r.xmm[9], 0x7fff_ffff_7fff_ffff_7fff_ffff_0000_0000 | fx(3.5), "andps with the abs mask");
    assert_eq!(r.xmm[10], lanes(-2.0), "xorps with the sign mask");
    assert_eq!(r.xmm[11], 0);
    assert_eq!(r.xmm[12], 0x0f000f00);
    assert_eq!(run(st::sse_move, &mut mem(), &[(RCX, P + 4)], &[]).err(), Some(Trap::Misaligned { addr: P + 20 }));
}

#[test]
fn conversions() {
    let fx = |v: f32| v.to_bits() as u128;
    let up = 0x5555u128 << 64;
    let c = |rcx: i64, x1: f32| run(st::convert, &mut mem(), &[(RCX, rcx as u64)], &[(0, up), (1, fx(x1))]).unwrap();
    let r = c(-3, 2.9);
    assert_eq!(r.xmm[0], up | fx(-3.0));
    assert_eq!(r.gpr[RAX], 2);
    assert_eq!(c(16_777_217, -2.9).xmm[0], up | fx(16_777_216.0), "round to nearest even");
    assert_eq!(c(0, -2.9).gpr[RAX], (-2i64) as u64, "truncation toward zero");
    assert_eq!(c(0, f32::NAN).gpr[RAX], 0x8000_0000_0000_0000, "NaN gives the indefinite integer");
    assert_eq!(c(0, 1e19).gpr[RAX], 0x8000_0000_0000_0000, "out of range gives the indefinite integer");
}

#[test]
fn calls_returns_and_traps() {
    let r = run(st::call_direct, &mut mem(), &[(RCX, 40), (RDX, 2)], &[]).unwrap();
    assert_eq!(r.gpr[RAX], 42, "direct call into another translated function");
    assert_eq!(r.gpr[4], ENTRY_RSP + 8);
    let r = run(st::call_native, &mut mem(), &[], &[(0, 0.5f32.to_bits() as u128)]).unwrap();
    assert_eq!(lo(r.xmm[0]).to_bits(), wts_translate::rt::hle::atanf(0.5).to_bits(), "native routine");
    assert_eq!(run(st::call_extern, &mut mem(), &[], &[]).err(), Some(Trap::Unmodelled));
    assert_eq!(run(st::assert, &mut mem(), &[(RCX, 1), (RDX, 2)], &[]).err(), Some(Trap::Assert));
    assert!(run(st::assert, &mut mem(), &[(RCX, 2), (RDX, 1)], &[]).is_ok());
}

#[test]
fn modelled_globals_read_the_layout_node() {
    let lay = st::GLOBAL_READ_LAYOUT;
    assert_eq!(lay.nodes.len(), 1);
    assert_eq!(lay.nodes[0].name, "globals");
    let roles: Vec<_> = lay.nodes[0].fields.iter().map(|f| f.role).collect();
    assert_eq!(roles, ["scale", "id", "want"]);
    for (id, want, eax) in [(7u64, 7u64, 0u64), (7, 8, 1)] {
        let mut c = wts_translate::rt::Call::new(lay);
        c.set("scale", 2.5f32.to_bits() as u64);
        c.set("id", id);
        c.set("want", want);
        c.regs.xmm[1] = 0.25f32.to_bits() as u128;
        c.run(|m, g| st::global_read(m, g)).unwrap();
        assert_eq!(lo(c.regs.xmm[0]), 2.75, "scale comes from the call, not the file's 9.0");
        assert_eq!(c.regs.gpr[RAX], eax);
    }
}

#[test]
fn translate_t5_forms_callbacks_and_modff() {
    for (cl, want) in [(5u64, 0u64), (4, 1), (0x105, 0), (0xff, 1)] {
        assert_eq!(branch(st::cmp8_imm_jne32, cl, 0), want, "cmp cl,5; jne rel32 with rcx {cl:#x}");
    }
    let r = run(st::mov8_imm, &mut mem(), &[(RCX, 0x1234)], &[]).unwrap();
    assert_eq!(r.gpr[RAX], 0x127e, "mov cl,imm8 keeps the rest of rcx");
    for (rcx, rdx, want) in [(5u64, 5u64, 9u64), (6, 5, 9), (4, 5, 8), (u64::MAX, 1, 9), (0, 1, 8)] {
        let r = run(st::cmovae64, &mut mem(), &[(RCX, rcx), (RDX, rdx), (8, 8), (9, 9)], &[]).unwrap();
        assert_eq!(r.gpr[RAX], want, "cmovae {rcx:#x} {rdx:#x}");
    }
    let mut m = mem();
    assert_eq!(run(st::call_virtual, &mut m, &[(RCX, P)], &[]).err(), Some(Trap::Unmodelled), "unresolved virtual call stops");
    assert!(matches!(run(st::call_virtual, &mut m, &[(RCX, 0x9_0000_0000)], &[]).err(), Some(Trap::Fault { .. })), "its slot read faults first");
    // A slot holding a callback token (what a `vfn` field gets) runs that callback.
    m.map(wts_translate::rt::CALLBACKS_ADDR, 16);
    m.put(wts_translate::rt::CALLBACKS_ADDR, &4.25f32.to_le_bytes());
    m.put(P + 0x28, &wts_translate::rt::callback_token(0).to_le_bytes());
    let r = run(st::call_virtual, &mut m, &[(RCX, P)], &[]).unwrap();
    assert_eq!(lo(r.xmm[0]), 4.25, "virtual call resolved through the token");
    let mut c = wts_translate::rt::Call::new(st::CALL_CALLBACK_LAYOUT);
    c.set_f32("cb_value", 3.5);
    c.run(|m, g| st::call_callback(m, g)).unwrap();
    assert_eq!(lo(c.regs.xmm[0]), 3.5, "the callback returns the value the caller set");
    for x in [2.75f32, -2.75, 0.5, -3.0, 1e9] {
        let mut m = mem();
        let r = run(st::call_modff, &mut m, &[(RDX, P)], &[(0, x.to_bits() as u128)]).unwrap();
        let ip = f32::from_le_bytes(read::<4>(&mut m, P));
        let (fr, i) = wts_translate::rt::hle::modff(x);
        assert_eq!((lo(r.xmm[0]).to_bits(), ip.to_bits()), (fr.to_bits(), i.to_bits()), "modff {x}");
        assert_eq!(fr + i, x);
    }
    assert_eq!(wts_translate::rt::hle::modff(-3.0).0.to_bits(), (-0.0f32).to_bits(), "a whole negative x has fraction -0");
}

#[test]
fn translate_t6_forms() {
    for (rcx, rdx, a, b, ne) in [(5u64, 5u64, 8u64, 8u64, 8u64), (6, 5, 9, 8, 9), (4, 5, 8, 9, 9), (u64::MAX, 1, 9, 8, 9), (0, 1, 8, 9, 9)] {
        let r = |f: Fun| run(f, &mut mem(), &[(RCX, rcx), (RDX, rdx), (R8, 8), (R9, 9)], &[]).unwrap().gpr[RAX];
        assert_eq!((r(st::cmova64), r(st::cmovb64), r(st::cmovne64)), (a, b, ne), "cmova/cmovb/cmovne {rcx:#x} {rdx:#x}");
    }
    for (rcx, want) in [(4u64, 1u64), (5, 0), (6, 0), (0, 1), (u64::MAX, 0)] {
        assert_eq!(branch(st::cmp64_imm8_jb, rcx, 0), want, "cmp rcx,5; jb with {rcx:#x}");
    }
    for (rcx, rdx, want) in [(0x1_0000_0000u64, 0x1_0000_0000u64, 1u64), (0x1_0000_0000, 0xffff_ffff, 0), (0, u64::MAX, 0)] {
        assert_eq!(branch(st::test64_jne, rcx, rdx), want, "test rcx,rdx; jne with {rcx:#x} {rdx:#x}");
    }
    let mut m = mem();
    m.put(P, &[0x11; 2]);
    let r = run(st::mov8_store, &mut m, &[(RCX, P), (RDX, 0x1234_5678_9abc_de5a), (RAX, 0xffff)], &[]).unwrap();
    assert_eq!(read::<2>(&mut m, P), [0x5a, 0x11], "mov [rcx],dl stores one byte");
    assert_eq!(r.gpr[RAX], 0xff5a, "mov al,dl keeps the rest of rax");
    let mut m = mem();
    m.put(P, &0x4009_21fb_5444_2d18u64.to_le_bytes());
    let hi = 0xdead_beef_0000_0000_0000_0000u128;
    let r = run(st::movsd_moves, &mut m, &[(RCX, P)], &[(0, u128::MAX), (1, hi | 7)]).unwrap();
    assert_eq!(r.xmm[0], 0x4009_21fb_5444_2d18, "movsd from memory clears the upper half");
    assert_eq!(u64::from_le_bytes(read::<8>(&mut m, P + 8)), 0x4009_21fb_5444_2d18, "movsd to memory stores 8 bytes");
    assert_eq!(r.xmm[1], hi | 0x4009_21fb_5444_2d18, "movsd between registers keeps the upper half");
    for (rcx, want, cf) in [(5u64, 5u64.wrapping_neg(), 1u64), (0, 0, 0), (1 << 63, 1 << 63, 1)] {
        let r = run(st::neg64, &mut mem(), &[(RCX, rcx), (RDX, 0xab00)], &[]).unwrap();
        assert_eq!((r.gpr[RAX], r.gpr[RDX]), (want, 0xab00 | cf), "neg {rcx:#x}");
    }
    for (rcx, rdx, a, b, e) in [(6u64, 5u64, 1u64, 0u64, 0u64), (5, 6, 0, 1, 0), (5, 5, 0, 0, 1), (u64::MAX, 0, 1, 0, 0)] {
        let r = run(st::setcc, &mut mem(), &[(RCX, rcx), (RDX, rdx), (RAX, 0x7700), (RBX, 0x6600), (R8, 0x5500)], &[]).unwrap();
        assert_eq!((r.gpr[RAX], r.gpr[RBX], r.gpr[R8]), (0x7700 | a, 0x6600 | b, 0x5500 | e), "seta/setb/sete {rcx:#x} {rdx:#x}");
    }
    let r = run(st::shr32_imm, &mut mem(), &[(RCX, 0xffff_ffff_8000_0040)], &[]).unwrap();
    assert_eq!(r.gpr[RAX], 0x0400_0002, "shr ecx,5 (32-bit, upper half cleared)");
}

fn quad(v: [f32; 4]) -> u128 {
    v.iter().enumerate().fold(0u128, |a, (i, x)| a | (x.to_bits() as u128) << (32 * i))
}

#[test]
fn translate_t6_packed_word_and_branch_forms() {
    let (a, b) = (quad([1.5, -2.0, 3.25, 1e30]), quad([0.5, 4.0, -1.25, 1e30]));
    let r = run(st::packed_arith, &mut mem(), &[], &[(0, a), (1, b), (2, a), (3, a)]).unwrap();
    assert_eq!(r.xmm[0], quad([2.0, 2.0, 2.0, 2e30]), "addps");
    assert_eq!(r.xmm[2], quad([1.0, -6.0, 4.5, 0.0]), "subps");
    assert_eq!(r.xmm[3], quad([0.75, -8.0, -4.0625, f32::INFINITY]), "mulps (overflow to infinity)");
    let (d, s) = (quad([1.0, 2.0, 3.0, 4.0]), quad([5.0, 6.0, 7.0, 8.0]));
    let r = run(st::packed_shuffle, &mut mem(), &[], &[(0, d), (1, s), (2, d), (3, d)]).unwrap();
    assert_eq!(r.xmm[0], quad([4.0, 3.0, 6.0, 5.0]), "shufps 0x1b: d3 d2 s1 s0");
    assert_eq!(r.xmm[2], quad([1.0, 5.0, 2.0, 6.0]), "unpcklps");
    assert_eq!(r.xmm[3], quad([7.0, 8.0, 3.0, 4.0]), "movhlps keeps the high half");
    let ints = (-3i32 as u32 as u128) | (16_777_217u128 << 32) | (0x8000_0000u128 << 64) | (7u128 << 96);
    let r = run(st::packed_convert, &mut mem(), &[(RCX, -5i64 as u64), (RDX, 0xffff_ffff_1234_5678)], &[(1, ints), (3, u128::MAX), (4, 2.5f64.to_bits() as u128), (5, u128::MAX)]).unwrap();
    assert_eq!(r.xmm[0], quad([-3.0, 16_777_216.0, -2_147_483_648.0, 7.0]), "cvtdq2ps rounds to nearest even");
    let pd = (1.0000001f64).to_bits() as u128 | (1e300f64.to_bits() as u128) << 64;
    let r2 = run(st::packed_convert, &mut mem(), &[], &[(1, pd)]).unwrap();
    assert_eq!(r2.xmm[2], quad([1.0000001f64 as f32, f32::INFINITY, 0.0, 0.0]), "cvtpd2ps (high lanes zero)");
    assert_eq!(r.xmm[3], (u128::MAX & !(u64::MAX as u128)) | (-12.5f64).to_bits() as u128, "cvtsi2sd then mulsd keep the upper half");
    assert_eq!(r.xmm[5], 0x1234_5678, "movd zero-extends");
    let mut m = mem();
    m.put(P, &(0..20u8).collect::<Vec<_>>());
    let r = run(st::movups_load, &mut m, &[(RCX, P)], &[]).unwrap();
    assert_eq!(r.xmm[0], u128::from_le_bytes((1..17u8).collect::<Vec<_>>().try_into().unwrap()), "movups unaligned load");
    let r = run(st::int64_more, &mut mem(), &[(RCX, 0x1234_5677), (RDX, 0x88), (8, 0x0f00_0000_0000_0001), (9, 0x100), (10, 0x10), (RBX, 1 << 63)], &[]).unwrap();
    assert_eq!(r.gpr[RAX], 0x1234_5670, "and rax,-8");
    assert_eq!(r.gpr[RDX], 0x11, "shr rdx,3");
    assert_eq!(r.gpr[8], 0xf000_0000_0000_0010, "shl r8,4");
    assert_eq!((r.gpr[9], r.gpr[10]), (0xef, 0xffff_ffff_ffff_ffff), "sub r9,rdx; sub r10,rdx (both orders)");
    assert_eq!(r.gpr[RBX], (1 << 63) + 0x11, "add rbx,rdx");
    let mut m = mem();
    m.put(P, &[0x55; 8]);
    run(st::mov64_imm_store, &mut m, &[(RCX, P)], &[]).unwrap();
    assert_eq!(u64::from_le_bytes(read::<8>(&mut m, P)), (-2i64) as u64, "mov qword [rcx],imm32 sign-extends");
    for (word, dx, r9, r8, want_dx, ne) in [(0xbeefu16, 0x1_00ffu64, 0xf0f0u64, 0x00f0u64, 0x1_00f0u64, 0u64), (0x0001, 0xffff, 0x8000, 0x7fff, 0x8000, 1)] {
        let mut m = mem();
        m.put(P, &word.to_le_bytes());
        let r = run(st::word_ops, &mut m, &[(RCX, P), (RDX, dx), (9, r9), (8, r8), (RAX, u64::MAX), (10, 0x3300)], &[]).unwrap();
        assert_eq!(r.gpr[RAX], word as u64, "movzx eax,word");
        assert_eq!(r.gpr[RDX], want_dx, "and dx,r9w keeps the upper bits");
        assert_eq!(r.gpr[10], 0x3300 | ne, "cmp dx,r8w; setne");
    }
    for (rcx, rdx, g, ge) in [(5u64, 5u64, 0u64, 1u64), (6, 5, 1, 1), (4, 5, 0, 0), (u64::MAX, 1, 0, 0), (1, u64::MAX, 1, 1)] {
        assert_eq!((branch(st::jg8, rcx, rdx), branch(st::jge32, rcx, rdx)), (g, ge), "jg/jge {rcx:#x} {rdx:#x}");
    }
    for (rcx, want) in [(0u64, 1u64), (5, 1), (1 << 63, 0)] {
        assert_eq!(branch(st::jns32, rcx, 0), want, "test rcx,rcx; jns with {rcx:#x}");
    }
}
