//! Instruction self-test: small functions hand-encoded here (our own bytes, written from the Intel and AMD
//! manuals' encoding tables), placed in a synthetic PE image with an exception table, read-only constants and a
//! writable section, and translated exactly like game functions. `wts-translated` translates them on every
//! build (`selftest.rs` in its `OUT_DIR`) and `wts-translated/tests/selftest.rs` runs each one against values
//! worked from the instruction definitions. Every form in `lift::SUPPORTED` appears in some case (checked below).

use crate::fingerprint::{self, Fingerprint};
use crate::manifest::{FnEntry, HleEntry, Manifest};
use crate::pe::Pe;

/// A displacement or call offset the image builder fills in: where the 4 bytes sit in the case (the
/// instruction ends right after them) and what they point at.
#[derive(Clone, Copy, Debug)]
pub enum Ref {
    /// Offset into the read-only section.
    Const(u32),
    /// Offset into the writable section.
    Data(u32),
    /// Another case's entry.
    Case(&'static str),
}

pub struct Case {
    pub name: &'static str,
    pub code: &'static [u8],
    pub refs: &'static [(usize, Ref)],
    /// Translated (false: only a call target, for the native-routine and extern cases).
    pub translate: bool,
}

const fn case(name: &'static str, code: &'static [u8]) -> Case {
    Case { name, code, refs: &[], translate: true }
}

/// Branch pattern: `<test>; j<cc> L; mov eax,0; ret; L: mov eax,1; ret` (eax = 1 when taken). rel8 jumps skip 6 bytes.
macro_rules! branch8 {
    ($name:literal, [$($t:literal),*], $jcc:literal) => {
        case($name, &[$($t,)* $jcc, 0x06, 0xb8, 0, 0, 0, 0, 0xc3, 0xb8, 1, 0, 0, 0, 0xc3])
    };
}
macro_rules! branch32 {
    ($name:literal, [$($t:literal),*], $jcc:literal) => {
        case($name, &[$($t,)* 0x0f, $jcc, 0x06, 0, 0, 0, 0xb8, 0, 0, 0, 0, 0xc3, 0xb8, 1, 0, 0, 0, 0xc3])
    };
}

/// Read-only constants: +0x00 f32 1.25; +0x10 four 0x7fffffff (abs mask); +0x20 four 0x80000000 (sign mask).
pub const RDATA: [u8; 0x30] = {
    let mut b = [0u8; 0x30];
    let one25 = 1.25f32.to_bits().to_le_bytes();
    b[0] = one25[0];
    b[1] = one25[1];
    b[2] = one25[2];
    b[3] = one25[3];
    let mut i = 0;
    while i < 4 {
        b[0x10 + i * 4] = 0xff;
        b[0x10 + i * 4 + 1] = 0xff;
        b[0x10 + i * 4 + 2] = 0xff;
        b[0x10 + i * 4 + 3] = 0x7f;
        b[0x20 + i * 4 + 3] = 0x80;
        i += 1;
    }
    b
};

pub const CASES: &[Case] = &[
    // rcx = pointer P.
    case(
        "int_mov",
        &[
            0x48, 0x8b, 0x01, // mov rax,[rcx]
            0x48, 0x89, 0x41, 0x08, // mov [rcx+8],rax
            0x8b, 0x51, 0x04, // mov edx,[rcx+4]
            0x89, 0x51, 0x10, // mov [rcx+16],edx
            0x41, 0xb8, 0x78, 0x56, 0x34, 0x12, // mov r8d,0x12345678
            0x49, 0xb9, 0xef, 0xcd, 0xab, 0x89, 0x67, 0x45, 0x23, 0x01, // mov r9,0x0123456789abcdef
            0xb3, 0x7f, // mov bl,0x7f
            0xc7, 0x41, 0x18, 0x44, 0x33, 0x22, 0x11, // mov dword [rcx+24],0x11223344
            0x0f, 0xb6, 0x71, 0x01, // movzx esi,byte [rcx+1]
            0x48, 0x63, 0x79, 0x1c, // movsxd rdi,dword [rcx+28]
            0xc3,
        ],
    ),
    case(
        "push_pop_lea",
        &[
            0x51, // push rcx
            0x58, // pop rax
            0x48, 0x8d, 0x54, 0xc8, 0x10, // lea rdx,[rax+rcx*8+0x10]
            0x44, 0x8d, 0x04, 0x09, // lea r8d,[rcx+rcx]
            0xc3,
        ],
    ),
    case(
        "add_sub",
        &[
            0x48, 0x03, 0xc1, // add rax,rcx
            0x48, 0x83, 0xc2, 0x7f, // add rdx,0x7f
            0x48, 0x81, 0xc3, 0x78, 0x56, 0x34, 0x12, // add rbx,0x12345678
            0x48, 0x83, 0xee, 0x10, // sub rsi,0x10
            0x48, 0x81, 0xef, 0x00, 0x01, 0x00, 0x00, // sub rdi,0x100
            0x44, 0x2b, 0xc1, // sub r8d,ecx
            0xc3,
        ],
    ),
    case(
        "logic",
        &[
            0x83, 0xe1, 0x0f, // and ecx,0x0f
            0x80, 0xe2, 0xf0, // and dl,0xf0
            0x48, 0x0b, 0xc3, // or rax,rbx
            0x09, 0xfe, // or esi,edi
            0x32, 0xd8, // xor bl,al
            0x45, 0x33, 0xc9, // xor r9d,r9d
            0xc3,
        ],
    ),
    case(
        "shifts",
        &[
            0xd3, 0xe0, // shl eax,cl
            0xd1, 0xea, // shr edx,1
            0x48, 0xd1, 0xeb, // shr rbx,1 (CF = bit shifted out)
            0x72, 0x06, // jb L
            0xbe, 0, 0, 0, 0, 0xc3, // mov esi,0; ret
            0xbe, 1, 0, 0, 0, 0xc3, // L: mov esi,1; ret
        ],
    ),
    case("cdq", &[0x99, 0xc3]),
    case("cmovbe", &[0x48, 0x39, 0xd1, 0x48, 0x0f, 0x46, 0xc1, 0xc3]), // cmp rcx,rdx; cmovbe rax,rcx
    branch8!("cmp_imm8_ja", [0x83, 0xf9, 0x05], 0x77),       // cmp ecx,5; ja
    branch8!("cmp_rm64_r64_jae", [0x48, 0x39, 0xd1], 0x73),  // cmp rcx,rdx; jae
    branch8!("cmp_rm8_r8_jb", [0x38, 0xd1], 0x72),           // cmp cl,dl; jb
    branch8!("cmp_rm32_r32_je", [0x39, 0xd1], 0x74),         // cmp ecx,edx; je
    branch8!("cmp_r32_rm32_jne", [0x3b, 0xd1], 0x75),        // cmp edx,ecx; jne
    branch8!("cmp_r64_rm64_jle", [0x48, 0x3b, 0xca], 0x7e),  // cmp rcx,rdx; jle
    branch8!("test_rm32_r32_js", [0x85, 0xd1], 0x78),        // test ecx,edx; js
    branch8!("test_rm8_r8_je", [0x84, 0xd1], 0x74),          // test cl,dl; je
    branch8!("test_rm8_imm8_jne", [0xf6, 0xc1, 0x80], 0x75), // test cl,0x80; jne
    branch8!("cmp_jbe8", [0x39, 0xd1], 0x76),                // cmp ecx,edx; jbe
    branch8!("inc32_je", [0xff, 0xc1], 0x74),                // inc ecx; je
    branch8!("dec32_je", [0xff, 0xc9], 0x74),                // dec ecx; je
    branch8!("test_rm32_imm32_jne", [0xf7, 0xc1, 0xf7, 0xff, 0xff, 0xff], 0x75), // test ecx,0xfffffff7; jne
    branch8!("inc64_js", [0x48, 0xff, 0xc1], 0x78),          // inc rcx; js
    branch8!("xor32_je", [0x33, 0xca], 0x74),                // xor ecx,edx; je
    branch32!("cmp_jb32", [0x39, 0xd1], 0x82),               // cmp ecx,edx; jb rel32
    branch32!("cmp_jae32", [0x39, 0xd1], 0x83),              // cmp ecx,edx; jae rel32
    branch32!("cmp_je32", [0x39, 0xd1], 0x84),               // cmp ecx,edx; je rel32
    branch32!("cmp_jbe32", [0x39, 0xd1], 0x86),              // cmp ecx,edx; jbe rel32
    case("jmp8", &[0xeb, 0x06, 0xb8, 0, 0, 0, 0, 0xc3, 0xb8, 1, 0, 0, 0, 0xc3]),
    case("jmp32", &[0xe9, 0x06, 0, 0, 0, 0xb8, 0, 0, 0, 0, 0xc3, 0xb8, 1, 0, 0, 0, 0xc3]),
    branch8!("comiss_jb", [0x0f, 0x2f, 0xc1], 0x72),         // comiss xmm0,xmm1; jb
    branch8!("ucomiss_jne", [0x0f, 0x2e, 0xc1], 0x75),       // ucomiss xmm0,xmm1; jne
    branch8!("comiss_ja", [0x0f, 0x2f, 0xc1], 0x77),         // comiss xmm0,xmm1; ja
    case(
        "sse_arith",
        &[
            0xf3, 0x0f, 0x58, 0xc1, // addss xmm0,xmm1
            0xf3, 0x0f, 0x5c, 0xd3, // subss xmm2,xmm3
            0xf3, 0x0f, 0x5d, 0xe5, // minss xmm4,xmm5
            0xf3, 0x0f, 0x5f, 0xf7, // maxss xmm6,xmm7
            0xf3, 0x45, 0x0f, 0x51, 0xc1, // sqrtss xmm8,xmm9
            0xf3, 0x44, 0x0f, 0x59, 0xd1, // mulss xmm10,xmm1
            0xf3, 0x44, 0x0f, 0x5e, 0xd9, // divss xmm11,xmm1
            0xc3,
        ],
    ),
    // rcx = 16-byte aligned pointer P.
    Case {
        name: "sse_move",
        code: &[
            0xf3, 0x0f, 0x10, 0x01, // movss xmm0,[rcx]
            0xf3, 0x0f, 0x11, 0x41, 0x04, // movss [rcx+4],xmm0
            0xf3, 0x0f, 0x10, 0xca, // movss xmm1,xmm2
            0xf3, 0x0f, 0x11, 0xe3, // movss xmm3,xmm4 (store form, register)
            0x0f, 0x28, 0x69, 0x10, // movaps xmm5,[rcx+16]
            0x0f, 0x29, 0x69, 0x20, // movaps [rcx+32],xmm5
            0x0f, 0x28, 0xf5, // movaps xmm6,xmm5
            0x0f, 0x29, 0xf7, // movaps xmm7,xmm6 (store form, register)
            0xf3, 0x44, 0x0f, 0x10, 0x05, 0, 0, 0, 0, // movss xmm8,[rip+c0]
            0x44, 0x0f, 0x54, 0x0d, 0, 0, 0, 0, // andps xmm9,[rip+abs]
            0x44, 0x0f, 0x57, 0x15, 0, 0, 0, 0, // xorps xmm10,[rip+sign]
            0x45, 0x0f, 0x57, 0xdb, // xorps xmm11,xmm11
            0x45, 0x0f, 0x54, 0xe5, // andps xmm12,xmm13
            0xc3,
        ],
        refs: &[(36, Ref::Const(0)), (44, Ref::Const(0x10)), (52, Ref::Const(0x20))],
        translate: true,
    },
    case(
        "convert",
        &[
            0xf3, 0x48, 0x0f, 0x2a, 0xc1, // cvtsi2ss xmm0,rcx
            0xf3, 0x48, 0x0f, 0x2c, 0xc1, // cvttss2si rax,xmm1
            0xc3,
        ],
    ),
    // A direct call into another translated function, with nops and a stack frame around it.
    Case {
        name: "call_direct",
        code: &[
            0x48, 0x83, 0xec, 0x28, // sub rsp,0x28
            0x66, 0x0f, 0x1f, 0x44, 0x00, 0x00, // nop word [rax+rax]
            0xe8, 0, 0, 0, 0, // call callee_add
            0x0f, 0x1f, 0x40, 0x00, // nop dword [rax]
            0x48, 0x83, 0xc4, 0x28, // add rsp,0x28
            0xc3,
        ],
        refs: &[(11, Ref::Case("callee_add"))],
        translate: true,
    },
    case("callee_add", &[0x48, 0x8d, 0x04, 0x11, 0xc3]), // lea rax,[rcx+rdx]
    Case {
        name: "call_native",
        code: &[0x48, 0x83, 0xec, 0x28, 0xe8, 0, 0, 0, 0, 0x48, 0x83, 0xc4, 0x28, 0xc3],
        refs: &[(5, Ref::Case("native_atanf"))],
        translate: true,
    },
    Case {
        name: "call_extern",
        code: &[0x48, 0x83, 0xec, 0x38, 0xe8, 0, 0, 0, 0, 0x48, 0x83, 0xc4, 0x38, 0xc3], // sub rsp,0x38; call; add rsp,0x38; ret
        refs: &[(5, Ref::Case("not_translated"))],
        translate: true,
    },
    // Mutable globals the manifest names (`global scale f32`, `id u64`, `want u64`): read from the layout
    // node `globals`, not from the file. xmm0 = scale + xmm1; eax = 1 when id != want.
    Case {
        name: "global_read",
        code: &[
            0xf3, 0x0f, 0x10, 0x05, 0, 0, 0, 0, // movss xmm0,[rip+scale]
            0xf3, 0x0f, 0x58, 0xc1, // addss xmm0,xmm1
            0x48, 0x8b, 0x05, 0, 0, 0, 0, // mov rax,[rip+id]
            0x48, 0x39, 0x05, 0, 0, 0, 0, // cmp [rip+want],rax
            0x75, 0x06, // jne +6
            0xb8, 0, 0, 0, 0, 0xc3, // mov eax,0; ret
            0xb8, 1, 0, 0, 0, 0xc3, // mov eax,1; ret
        ],
        refs: &[(4, Ref::Data(0)), (15, Ref::Data(8)), (22, Ref::Data(16))],
        translate: true,
    },
    // Third set (translate-t5).
    branch32!("cmp8_imm_jne32", [0x80, 0xf9, 0x05], 0x85), // cmp cl,5; jne rel32 (eax = 1 when cl != 5)
    case("mov8_imm", &[0xc6, 0xc1, 0x7e, 0x48, 0x89, 0xc8, 0xc3]), // mov cl,0x7e; mov rax,rcx; ret
    // cmp rcx,rdx; mov rax,r8; cmovae rax,r9; ret (rax = r9 when rcx >= rdx unsigned, else r8)
    case("cmovae64", &[0x48, 0x39, 0xd1, 0x4c, 0x89, 0xc0, 0x49, 0x0f, 0x43, 0xc1, 0xc3]),
    // sub rsp,0x28; call qword [rcx+0x28]; add rsp,0x28; ret: a virtual call no vtable role resolves.
    case("call_virtual", &[0x48, 0x83, 0xec, 0x28, 0xff, 0x51, 0x28, 0x48, 0x83, 0xc4, 0x28, 0xc3]),
    // A call whose result the caller supplies (callback `cb_value`, xmm0 f32), and one to modff (x in xmm0, [rdx]).
    Case {
        name: "call_callback",
        code: &[0x48, 0x83, 0xec, 0x48, 0xe8, 0, 0, 0, 0, 0x48, 0x83, 0xc4, 0x48, 0xc3],
        refs: &[(5, Ref::Case("cb_value"))],
        translate: true,
    },
    Case {
        name: "call_modff",
        code: &[0x48, 0x83, 0xec, 0x58, 0xe8, 0, 0, 0, 0, 0x48, 0x83, 0xc4, 0x58, 0xc3],
        refs: &[(5, Ref::Case("native_modff"))],
        translate: true,
    },
    // Fourth set (translate-t6).
    // cmp rcx,rdx; mov rax,r8; cmov<cc> rax,r9; ret (rax = r9 when the condition holds, else r8)
    case("cmova64", &[0x48, 0x39, 0xd1, 0x4c, 0x89, 0xc0, 0x49, 0x0f, 0x47, 0xc1, 0xc3]),
    case("cmovb64", &[0x48, 0x39, 0xd1, 0x4c, 0x89, 0xc0, 0x49, 0x0f, 0x42, 0xc1, 0xc3]),
    case("cmovne64", &[0x48, 0x39, 0xd1, 0x4c, 0x89, 0xc0, 0x49, 0x0f, 0x45, 0xc1, 0xc3]),
    branch8!("cmp64_imm8_jb", [0x48, 0x83, 0xf9, 0x05], 0x72), // cmp rcx,5; jb (eax = 1 when rcx < 5 unsigned)
    branch8!("test64_jne", [0x48, 0x85, 0xd1], 0x75), // test rcx,rdx; jne (eax = 1 when rcx & rdx != 0)
    case("mov8_store", &[0x88, 0x11, 0x88, 0xd0, 0xc3]), // mov [rcx],dl; mov al,dl; ret
    // movsd xmm0,[rcx]; movsd [rcx+8],xmm0; movsd xmm1,xmm0; ret
    case("movsd_moves", &[0xf2, 0x0f, 0x10, 0x01, 0xf2, 0x0f, 0x11, 0x41, 0x08, 0xf2, 0x0f, 0x10, 0xc8, 0xc3]),
    case("neg64", &[0x48, 0xf7, 0xd9, 0x0f, 0x92, 0xc2, 0x48, 0x89, 0xc8, 0xc3]), // neg rcx; setb dl; mov rax,rcx; ret
    // cmp rcx,rdx; seta al; setb bl; sete r8b; ret
    case("setcc", &[0x48, 0x39, 0xd1, 0x0f, 0x97, 0xc0, 0x0f, 0x92, 0xc3, 0x41, 0x0f, 0x94, 0xc0, 0xc3]),
    case("shr32_imm", &[0xc1, 0xe9, 0x05, 0x89, 0xc8, 0xc3]), // shr ecx,5; mov eax,ecx; ret
    // addps xmm0,xmm1; subps xmm2,xmm1; mulps xmm3,xmm1; ret
    case("packed_arith", &[0x0f, 0x58, 0xc1, 0x0f, 0x5c, 0xd1, 0x0f, 0x59, 0xd9, 0xc3]),
    // shufps xmm0,xmm1,0x1b; unpcklps xmm2,xmm1; movhlps xmm3,xmm1; ret
    case("packed_shuffle", &[0x0f, 0xc6, 0xc1, 0x1b, 0x0f, 0x14, 0xd1, 0x0f, 0x12, 0xd9, 0xc3]),
    // cvtdq2ps xmm0,xmm1; cvtpd2ps xmm2,xmm1; cvtsi2sd xmm3,rcx; mulsd xmm3,xmm4; movd xmm5,edx; ret
    case(
        "packed_convert",
        &[0x0f, 0x5b, 0xc1, 0x66, 0x0f, 0x5a, 0xd1, 0xf2, 0x48, 0x0f, 0x2a, 0xd9, 0xf2, 0x0f, 0x59, 0xdc, 0x66, 0x0f, 0x6e, 0xea, 0xc3],
    ),
    case("movups_load", &[0x0f, 0x10, 0x41, 0x01, 0xc3]), // movups xmm0,[rcx+1]; ret
    // mov rax,rcx; and rax,-8; shr rdx,3; shl r8,4; sub r9,rdx; sub r10,rdx; add rbx,rdx; nop; ret
    case(
        "int64_more",
        &[
            0x48, 0x89, 0xc8, 0x48, 0x83, 0xe0, 0xf8, 0x48, 0xc1, 0xea, 0x03, 0x49, 0xc1, 0xe0, 0x04, 0x4c, 0x2b, 0xca, 0x49, 0x29, 0xd2, 0x48,
            0x01, 0xd3, 0x90, 0xc3,
        ],
    ),
    case("mov64_imm_store", &[0x48, 0xc7, 0x01, 0xfe, 0xff, 0xff, 0xff, 0xc3]), // mov qword [rcx],-2; ret
    // movzx eax,word [rcx]; and dx,r9w; cmp dx,r8w; setne r10b; ret
    case("word_ops", &[0x0f, 0xb7, 0x01, 0x66, 0x41, 0x23, 0xd1, 0x66, 0x41, 0x3b, 0xd0, 0x41, 0x0f, 0x95, 0xc2, 0xc3]),
    branch8!("jg8", [0x48, 0x39, 0xd1], 0x7f), // cmp rcx,rdx; jg (eax = 1 when rcx > rdx signed)
    branch32!("jge32", [0x48, 0x39, 0xd1], 0x8d), // cmp rcx,rdx; jge rel32
    branch32!("jns32", [0x48, 0x85, 0xc9], 0x89), // test rcx,rcx; jns rel32
    // int3 path: an index check (ecx < edx stops).
    case("assert", &[0x39, 0xd1, 0x73, 0x01, 0xcc, 0xc3]), // cmp ecx,edx; jae +1; int3; ret
    // Call targets that are never translated: a test double for a native routine and an extern.
    Case { name: "native_atanf", code: &[0x0f, 0x28, 0xc0, 0x90, 0xc3], refs: &[], translate: false },
    Case { name: "not_translated", code: &[0x0f, 0x28, 0xc9, 0x90, 0xc3], refs: &[], translate: false },
    Case { name: "cb_value", code: &[0x0f, 0x28, 0xd2, 0x90, 0xc3], refs: &[], translate: false },
    Case { name: "native_modff", code: &[0x0f, 0x28, 0xdb, 0x90, 0xc3], refs: &[], translate: false },
];

pub const IMAGE_BASE: u64 = 0x1_4000_0000;
const TEXT_VA: u32 = 0x1000;
const RDATA_VA: u32 = 0x3000;
const DATA_VA: u32 = 0x4000;
const PDATA_VA: u32 = 0x5000;

/// Case entry RVAs (16-byte aligned, `int3` padding between).
pub fn layout() -> Vec<u32> {
    let mut at = Vec::new();
    let mut o = TEXT_VA;
    for c in CASES {
        at.push(o);
        o = (o + c.code.len() as u32 + 1 + 15) & !15;
    }
    at
}

/// The synthetic image: headers, `.text`, `.rdata`, `.data` (writable, one f32 9.0) and `.pdata`. `extra` is
/// appended to `.text` as one more exception-table function (used by tests of refused code).
pub fn image_with(extra: &[(&[u8], &[(usize, Ref)])]) -> (Vec<u8>, Vec<u32>) {
    let mut at = layout();
    let mut o = at.last().map(|&a| a + 0x40).unwrap_or(TEXT_VA);
    for _ in extra {
        at.push(o);
        o += 0x40;
    }
    assert!(o < TEXT_VA + 0x2000, "text section full");
    let sec = |va: u32| -> usize { (va - TEXT_VA) as usize + 0x400 };
    let mut b = vec![0u8; sec(PDATA_VA) + 0x400];
    b[0..2].copy_from_slice(b"MZ");
    b[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
    b[0x40..0x44].copy_from_slice(b"PE\0\0");
    let coff = 0x44;
    b[coff + 2..coff + 4].copy_from_slice(&4u16.to_le_bytes());
    b[coff + 16..coff + 18].copy_from_slice(&240u16.to_le_bytes());
    let opt = coff + 20;
    b[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
    b[opt + 24..opt + 32].copy_from_slice(&IMAGE_BASE.to_le_bytes());
    b[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
    let n_fn = at.len() as u32;
    b[opt + 112 + 3 * 8..opt + 116 + 3 * 8].copy_from_slice(&PDATA_VA.to_le_bytes());
    b[opt + 116 + 3 * 8..opt + 120 + 3 * 8].copy_from_slice(&(n_fn * 12).to_le_bytes());
    for (i, (name, va, size, flags)) in [
        (".text", TEXT_VA, 0x2000u32, 0x6000_0020u32),
        (".rdata", RDATA_VA, 0x200, 0x4000_0040),
        (".data", DATA_VA, 0x200, 0xc000_0040),
        (".pdata", PDATA_VA, 0x400, 0x4000_0040),
    ]
    .into_iter()
    .enumerate()
    {
        let s = opt + 240 + i * 40;
        b[s..s + name.len()].copy_from_slice(name.as_bytes());
        b[s + 8..s + 12].copy_from_slice(&size.to_le_bytes());
        b[s + 12..s + 16].copy_from_slice(&va.to_le_bytes());
        b[s + 16..s + 20].copy_from_slice(&size.to_le_bytes());
        b[s + 20..s + 24].copy_from_slice(&(sec(va) as u32).to_le_bytes());
        b[s + 36..s + 40].copy_from_slice(&flags.to_le_bytes());
    }
    b[sec(TEXT_VA)..sec(TEXT_VA) + 0x2000].fill(0xcc);
    b[sec(RDATA_VA)..sec(RDATA_VA) + RDATA.len()].copy_from_slice(&RDATA);
    b[sec(DATA_VA)..sec(DATA_VA) + 4].copy_from_slice(&9.0f32.to_le_bytes());
    let entry = |name: &str| -> u32 { at[CASES.iter().position(|c| c.name == name).expect("case")] };
    let codes: Vec<(&[u8], &[(usize, Ref)])> = CASES.iter().map(|c| (c.code, c.refs)).chain(extra.iter().copied()).collect();
    for (i, (code, refs)) in codes.iter().enumerate() {
        let va = at[i];
        let p = sec(va);
        b[p..p + code.len()].copy_from_slice(code);
        for &(off, r) in refs.iter() {
            let target = match r {
                Ref::Const(o) => RDATA_VA + o,
                Ref::Data(o) => DATA_VA + o,
                Ref::Case(n) => entry(n),
            };
            let rel = target as i64 - (va as i64 + off as i64 + 4);
            b[p + off..p + off + 4].copy_from_slice(&(rel as i32).to_le_bytes());
        }
        let e = sec(PDATA_VA) + i * 12;
        b[e..e + 4].copy_from_slice(&va.to_le_bytes());
        b[e + 4..e + 8].copy_from_slice(&(va + code.len() as u32).to_le_bytes());
    }
    (b, at)
}

/// Manifest for the image: every translated case (raw: no layout discovery), the native test double as `atanf`, the
/// other test double as an extern.
pub fn manifest(img: &[u8], at: &[u32], extra: &[(&'static str, usize)]) -> Result<Manifest, String> {
    let pe = Pe::parse(img)?;
    let fp = |i: usize, len: usize| -> Result<Fingerprint, String> { fingerprint::fingerprint(&pe, at[i], len as u32, &[]) };
    let mut m = Manifest::default();
    for (i, c) in CASES.iter().enumerate() {
        let f = fp(i, c.code.len())?;
        match c.name {
            "native_atanf" => m.hle.push(HleEntry { routine: "atanf".into(), fp: f }),
            "not_translated" => m.externs.push((c.name.into(), f)),
            "native_modff" => m.hle.push(HleEntry { routine: "modff".into(), fp: f }),
            "cb_value" => m.callbacks.push(crate::manifest::CallbackEntry { name: c.name.into(), fp: Some(f), ret: Some((16, "f32".into())), ..Default::default() }),
            "global_read" => m.functions.push(FnEntry {
                name: c.name.into(),
                fp: Some(f),
                globals: vec![("scale".into(), "f32".into()), ("id".into(), "u64".into()), ("want".into(), "u64".into())],
                ..Default::default()
            }),
            _ => m.functions.push(FnEntry { name: c.name.into(), fp: Some(f), ..Default::default() }),
        }
    }
    for (k, &(name, len)) in extra.iter().enumerate() {
        m.functions.push(FnEntry { name: name.into(), fp: Some(fp(CASES.len() + k, len)?), ..Default::default() });
    }
    Ok(m)
}

/// Rust for every translated case (what `wts-translated` includes as its `selftest` module).
pub fn translate() -> Result<String, String> {
    let (img, at) = image_with(&[]);
    let m = manifest(&img, &at, &[])?;
    Ok(crate::translate_manifest(&img, &m, true)?.code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lift::{self, SUPPORTED};
    use iced_x86::{Code, Decoder, DecoderOptions};

    #[test]
    fn every_supported_form_has_a_case() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CASES.iter().filter(|c| c.translate) {
            let mut d = Decoder::new(64, c.code, DecoderOptions::NONE);
            while d.can_decode() {
                let i = d.decode();
                assert_ne!(i.code(), Code::INVALID, "{}: undecodable", c.name);
                seen.insert(i.code());
            }
        }
        let missing: Vec<_> = SUPPORTED.iter().filter(|c| !seen.contains(c)).collect();
        assert!(missing.is_empty(), "forms without a hand-encoded case: {missing:?}");
    }

    #[test]
    fn self_test_image_translates() {
        let code = translate().unwrap();
        for c in CASES.iter().filter(|c| c.translate) {
            assert!(code.contains(&format!("pub fn {}<", c.name)), "{} not emitted", c.name);
        }
        let (img, at) = image_with(&[]);
        let pe = Pe::parse(&img).unwrap();
        let i = CASES.iter().position(|c| c.name == "sse_move").unwrap();
        let l = lift::lift(&pe, at[i], CASES[i].code.len() as u32).unwrap();
        assert_eq!(l.blocks.len(), 1);
    }

    #[test]
    fn mutable_global_is_refused() {
        // movss xmm0,[rip+data]; ret
        const CODE: &[u8] = &[0xf3, 0x0f, 0x10, 0x05, 0, 0, 0, 0, 0xc3];
        let (img, at) = image_with(&[(CODE, &[(4, Ref::Data(0))])]);
        let m = manifest(&img, &at, &[("reads_global", CODE.len())]).unwrap();
        let e = crate::translate_manifest(&img, &m, true).err().expect("refused");
        assert!(e.contains("writable"), "{e}");
        // Named, it translates; a store to it stays refused.
        let mut m = manifest(&img, &at, &[("reads_global", CODE.len())]).unwrap();
        m.functions.last_mut().unwrap().globals.push(("g".into(), "f32".into()));
        crate::translate_manifest(&img, &m, true).unwrap();
        // movss [rip+data],xmm0; ret
        const STORE: &[u8] = &[0xf3, 0x0f, 0x11, 0x05, 0, 0, 0, 0, 0xc3];
        let (img, at) = image_with(&[(STORE, &[(4, Ref::Data(0))])]);
        let mut m = manifest(&img, &at, &[("writes_global", STORE.len())]).unwrap();
        m.functions.last_mut().unwrap().globals.push(("g".into(), "f32".into()));
        assert!(crate::translate_manifest(&img, &m, true).is_err(), "a store to a global must be refused");
    }

    #[test]
    fn unsupported_form_is_refused() {
        // imul eax,ecx; ret
        const CODE: &[u8] = &[0x0f, 0xaf, 0xc1, 0xc3];
        let (img, at) = image_with(&[(CODE, &[])]);
        let m = manifest(&img, &at, &[("uses_imul", CODE.len())]).unwrap();
        let e = crate::translate_manifest(&img, &m, true).err().expect("refused");
        assert!(e.contains("Imul"), "{e}");
    }
}
