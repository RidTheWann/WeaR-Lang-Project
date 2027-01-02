//! Single instructions against a disassembler: `objdump` says what the bytes mean. Without it these tests do nothing.

use super::random::Rng;
use crate::mir::{Kind, Sym, F, W};
use crate::x64::asm::*;
use crate::RelocKind;
use std::process::Command;

const R64: [&str; 16] =
    ["rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];
const R32: [&str; 16] = [
    "eax", "ecx", "edx", "ebx", "esp", "ebp", "esi", "edi", "r8d", "r9d", "r10d", "r11d", "r12d", "r13d", "r14d",
    "r15d",
];
const R16: [&str; 16] =
    ["ax", "cx", "dx", "bx", "sp", "bp", "si", "di", "r8w", "r9w", "r10w", "r11w", "r12w", "r13w", "r14w", "r15w"];
const R8: [&str; 16] = [
    "al", "cl", "dl", "bl", "spl", "bpl", "sil", "dil", "r8b", "r9b", "r10b", "r11b", "r12b", "r13b", "r14b", "r15b",
];

/// A register of so many bytes; 16: a float register.
fn name(r: Reg, size: u32) -> String {
    match size {
        1 => R8[r as usize].to_string(),
        2 => R16[r as usize].to_string(),
        4 => R32[r as usize].to_string(),
        8 => R64[r as usize].to_string(),
        _ => format!("xmm{r}"),
    }
}

/// A memory operand as `objdump -M intel` writes it.
fn memory(m: &M, size: u32) -> String {
    let word = match size {
        0 => "",
        1 => "BYTE PTR ",
        2 => "WORD PTR ",
        4 => "DWORD PTR ",
        8 => "QWORD PTR ",
        _ => "XMMWORD PTR ",
    };
    if m.base == NONE && m.index == NONE {
        return match m.fix {
            Fix::None => format!("{word}ds:{:#x}", m.disp as i64),
            _ => format!("{word}[rip+?]"),
        };
    }
    let mut out = format!("{word}[");
    if m.base != NONE {
        out += R64[m.base as usize];
    }
    if m.index != NONE {
        let plus = if m.base == NONE { "" } else { "+" };
        out += &format!("{plus}{}*{}", R64[m.index as usize], 1 << m.scale);
    }
    let must = m.base == NONE || m.fix != Fix::None || m.base & 7 == RBP;
    match m.disp {
        0 if !must => {}
        n if n < 0 => out += &format!("-{:#x}", -(n as i64)),
        n => out += &format!("+{n:#x}"),
    }
    out + "]"
}

fn operand(s: &Rm, size: u32, of: u32) -> String {
    match s {
        Rm::R(r) => name(*r, size),
        Rm::M(m) => memory(m, of),
    }
}

/// A constant, cut to the size of the operation.
fn number(v: i64, size: u32) -> String {
    format!("{:#x}", if size == 8 { v as u64 } else { v as u64 & ((1 << (8 * size)) - 1) })
}

#[derive(Default)]
struct Cases {
    a: Asm,
    want: Vec<String>,
}

impl Cases {
    fn add(&mut self, text: String, write: impl FnOnce(&mut Asm)) {
        write(&mut self.a);
        self.want.push(text);
    }
}

/// Address and text of every instruction.
pub fn disassemble(bytes: &[u8], name: &str) -> Option<Vec<(u64, String)>> {
    let file = std::env::temp_dir().join(format!("kilat-{}-{name}.bin", std::process::id()));
    std::fs::write(&file, bytes).unwrap();
    let out = Command::new("objdump")
        .args(["-D", "-b", "binary", "-m", "i386:x86-64", "-M", "intel", "--no-show-raw-insn"])
        .arg(&file)
        .output();
    let _ = std::fs::remove_file(&file);
    let Ok(out) = out else {
        eprintln!("skipped: there is no objdump");
        return None;
    };
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let lines = text.lines().filter_map(|l| {
        let (at, text) = l.trim_start().split_once(":\t")?;
        let text = text.split('#').next().unwrap();
        Some((u64::from_str_radix(at, 16).ok()?, text.split_whitespace().collect::<Vec<_>>().join(" ")))
    });
    Some(lines.collect())
}

/// Addresses relative to the instruction are not compared.
fn without_rip(s: &str) -> String {
    match s.find("[rip+") {
        Some(i) => format!("{}[rip+?]{}", &s[..i], &s[i + s[i..].find(']').unwrap() + 1..]),
        None => s.to_string(),
    }
}

const WIDTHS: [(W, u32); 2] = [(W::W32, 4), (W::W64, 8)];
const FLOATS: [(F, u32, &str); 2] = [(F::F32, 4, "ss"), (F::F64, 8, "sd")];
const NUMBERS: [i32; 8] = [0, 1, -1, 127, -128, 128, -129, 0x12345678];

/// Memory operands in which every rule of the encoding matters.
fn some_memory() -> Vec<M> {
    let mut all = vec![];
    for base in [RAX, RSP, RBP, RDI, 8, 12, 13, 15] {
        for disp in [0, 8, -0x1234] {
            all.push(M::at(base, disp));
        }
        all.push(M { index: 9, scale: 3, ..M::at(base, 0) });
    }
    all.push(M { index: 12, scale: 2, ..M::at(NONE, 0x10) });
    all.push(M { index: RBP, scale: 0, ..M::at(13, 0) });
    all.push(M::at(NONE, 0x3000_0010));
    all.push(M::sym(Sym::Rt(3), 8));
    all.push(M { index: RDX, scale: 3, ..M::sym(Sym::Fun(1), 0x40) });
    all
}

fn condition(c: C) -> &'static str {
    match c {
        C::O => "o",
        C::B => "b",
        C::Ae => "ae",
        C::E => "e",
        C::Ne => "ne",
        C::Be => "be",
        C::A => "a",
        C::S => "s",
        C::Ns => "ns",
        C::P => "p",
        C::Np => "np",
        C::L => "l",
        C::Ge => "ge",
        C::Le => "le",
        C::G => "g",
    }
}

const CONDITIONS: [C; 15] =
    [C::O, C::B, C::Ae, C::E, C::Ne, C::Be, C::A, C::S, C::Ns, C::P, C::Np, C::L, C::Ge, C::Le, C::G];

fn all_cases() -> Cases {
    let mut c = Cases::default();
    let regs = 0..16u8;
    let mems = some_memory();
    // Every form of a memory operand.
    for base in 0..=NONE {
        for index in (0..=NONE).filter(|i| *i != RSP) {
            for scale in 0..if index == NONE { 1 } else { 4 } {
                for disp in [0, 1, 127, -128, 128, 0x7654_3210] {
                    let m = M { base, index, scale, disp, fix: Fix::None };
                    c.add(format!("mov rdx,{}", memory(&m, 8)), |a| a.load(Kind::I64, RDX, &Rm::M(m)));
                }
            }
        }
    }
    for m in some_memory() {
        let text = match m {
            M { index: NONE, disp: 0, fix: Fix::None, .. } => format!("mov r10,{}", R64[m.base as usize]),
            _ => format!("lea r10,{}", memory(&m, 0)),
        };
        c.add(text, |a| a.lea(W::W64, R10, &m));
    }
    // Two integer operands: registers, and the left or the right one in memory.
    for r in regs.clone() {
        let others: Vec<Rm> = regs.clone().map(Rm::R).chain(mems.iter().copied().map(Rm::M)).collect();
        for s in &others {
            for (w, n) in WIDTHS {
                let (d, t) = (name(r, n), operand(s, n, n));
                for (op, text) in [
                    (Alu::Add, "add"),
                    (Alu::Or, "or"),
                    (Alu::And, "and"),
                    (Alu::Sub, "sub"),
                    (Alu::Xor, "xor"),
                    (Alu::Cmp, "cmp"),
                ] {
                    c.add(format!("{text} {d},{t}"), |a| a.alu(op, w, r, s));
                    if let Rm::M(m) = s {
                        c.add(format!("{text} {t},{d}"), |a| a.alu_m(op, n, m, r));
                        let (t, d) = (memory(m, 1), name(r, 1));
                        c.add(format!("{text} {t},{d}"), |a| a.alu_m(op, 1, m, r));
                    }
                }
                c.add(format!("imul {d},{t}"), |a| a.imul(w, r, s));
                c.add(format!("test {t},{d}"), |a| a.test(w, r, s));
                for v in [3, -128, 1000] {
                    c.add(format!("imul {d},{t},{}", number(v as i64, n)), |a| a.imul_i(w, r, s, v));
                }
                if let Rm::R(s) = *s {
                    if s != r || w == W::W32 {
                        c.add(format!("mov {d},{t}"), |a| a.mov(w, r, s));
                    }
                }
            }
            for (k, text, to, from) in [
                (Kind::I8, "movsx", 8, 1),
                (Kind::I16, "movsx", 8, 2),
                (Kind::I32, "movsxd", 8, 4),
                (Kind::I64, "mov", 8, 8),
                (Kind::U8, "movzx", 4, 1),
                (Kind::U16, "movzx", 4, 2),
                (Kind::U32, "mov", 4, 4),
            ] {
                c.add(format!("{text} {},{}", name(r, to), operand(s, from, from)), |a| a.load(k, r, s));
            }
            if let Rm::M(m) = s {
                for n in [1, 2, 4, 8] {
                    c.add(format!("mov {},{}", memory(m, n), name(r, n)), |a| a.store(n, m, r));
                }
            }
        }
        for s in regs.clone() {
            // The assembler language does not say which operand is which.
            c.add(format!("xchg {},{}", name(s, 8), name(r, 8)), |a| a.xchg(r, s));
        }
    }
    // One operand.
    for s in regs.clone().map(Rm::R).chain(mems.iter().copied().map(Rm::M)) {
        for (w, n) in WIDTHS {
            let t = operand(&s, n, n);
            for (op, text) in [
                (Un::Not, "not"),
                (Un::Neg, "neg"),
                (Un::Mul, "mul"),
                (Un::Imul, "imul"),
                (Un::Div, "div"),
                (Un::Idiv, "idiv"),
            ] {
                c.add(format!("{text} {t}"), |a| a.unary(op, w, &s));
            }
            for v in NUMBERS {
                c.add(format!("test {t},{}", number(v as i64, n)), |a| a.test_i(n, &s, v));
            }
        }
        c.add(format!("test {},0x80", operand(&s, 1, 1)), |a| a.test_i(1, &s, 0x80));
        c.add(format!("call {}", operand(&s, 8, 8)), |a| a.call(&s));
        for (op, text) in [(Alu::Add, "add"), (Alu::Cmp, "cmp"), (Alu::Sub, "sub"), (Alu::And, "and")] {
            for v in NUMBERS {
                for (w, n) in WIDTHS {
                    let text = format!("{text} {},{}", operand(&s, n, n), number(v as i64, n));
                    match &s {
                        Rm::R(r) => c.add(text, |a| a.alu_i(op, w, *r, v)),
                        Rm::M(m) => c.add(text, |a| a.alu_mi(op, n, m, v)),
                    }
                }
            }
            if let Rm::M(m) = &s {
                c.add(format!("{text} {},0xff", memory(m, 1)), |a| a.alu_mi(op, 1, m, 255));
            }
        }
        if let Rm::M(m) = &s {
            for v in NUMBERS {
                for n in [1, 2, 4, 8] {
                    c.add(format!("mov {},{}", memory(m, n), number(v as i64, n)), |a| a.store_i(n, m, v));
                }
            }
            c.add(format!("mov {},0x0", memory(m, 8)), |a| a.store_sym(m, Sym::Fun(7), 0));
            c.add(format!("mov {},0x800007", memory(m, 8)), |a| a.store_sym(m, Sym::Data(5), 2));
        }
        for k in CONDITIONS {
            c.add(format!("cmov{} r9,{}", condition(k), operand(&s, 8, 8)), |a| a.cmov(k, 9, &s));
            c.add(format!("cmov{} rsi,{}", condition(k), operand(&s, 8, 8)), |a| a.cmov(k, RSI, &s));
        }
    }
    for r in regs.clone() {
        let (d, d4) = (name(r, 8), name(r, 4));
        for v in [0, 1, 0xffff_ffff] {
            c.add(format!("mov {d4},{v:#x}"), |a| a.mov_i(r, v));
        }
        c.add(format!("mov {d},0xffffffffffffffff"), |a| a.mov_i(r, -1));
        c.add(format!("mov {d},0xffffffff80000000"), |a| a.mov_i(r, i32::MIN as i64));
        c.add(format!("movabs {d},0x123456789abcdef0"), |a| a.mov_i(r, 0x1234_5678_9abc_def0));
        c.add(format!("mov {d4},0x0"), |a| a.mov_sym(r, Sym::Rt(1), 0));
        c.add(format!("mov {d4},0x800014"), |a| a.mov_sym(r, Sym::Data(16), 4));
        c.add(format!("xor {d4},{d4}"), |a| a.clear_reg(r));
        c.add(format!("push {d}"), |a| a.push(r));
        c.add(format!("pop {d}"), |a| a.pop(r));
        c.add(format!("jmp {d}"), |a| a.jmp_to(r));
        for (op, text) in [(Sh::Shl, "shl"), (Sh::Shr, "shr"), (Sh::Sar, "sar")] {
            for (w, n) in WIDTHS {
                c.add(format!("{text} {},1", name(r, n)), |a| a.shift_i(op, w, r, 1));
                c.add(format!("{text} {},0x1f", name(r, n)), |a| a.shift_i(op, w, r, 31));
                c.add(format!("{text} {},cl", name(r, n)), |a| a.shift_cl(op, w, r));
            }
        }
        for k in CONDITIONS {
            c.add(format!("set{} {}", condition(k), name(r, 1)), |a| a.setcc(k, r));
        }
    }
    c.add("cqo".to_string(), |a| a.sign_to_rdx(W::W64));
    c.add("cdq".to_string(), |a| a.sign_to_rdx(W::W32));
    c.add("ret".to_string(), |a| a.ret());
    floats(&mut c, &mems);
    c
}

fn floats(c: &mut Cases, mems: &[M]) {
    for x in 0..16u8 {
        let d = name(x, 16);
        for s in (0..16u8).map(Rm::R).chain(mems.iter().copied().map(Rm::M)) {
            for (w, n, suffix) in FLOATS {
                let t = operand(&s, 16, n);
                for (op, text) in [
                    (Sse::Sqrt, "sqrt"),
                    (Sse::Add, "add"),
                    (Sse::Mul, "mul"),
                    (Sse::Sub, "sub"),
                    (Sse::Min, "min"),
                    (Sse::Div, "div"),
                    (Sse::Max, "max"),
                ] {
                    c.add(format!("{text}{suffix} {d},{t}"), |a| a.sse(op, w, x, &s));
                }
                c.add(format!("ucomi{suffix} {d},{t}"), |a| a.ucomis(w, x, &s));
                for mode in 0..4 {
                    c.add(format!("round{suffix} {d},{t},{:#x}", mode | 8), |a| a.round(w, x, &s, mode));
                }
                let other = if w == F::F32 { "sd" } else { "ss" };
                c.add(format!("cvt{suffix}2{other} {d},{t}"), |a| a.float_to_float(w, x, &s));
                c.add(format!("cvtsi2{suffix} {d},{}", operand(&s, 8, 8)), |a| a.int_to_float(w, x, &s));
                c.add(format!("cvtt{suffix}2si {},{t}", name(x, 8)), |a| a.float_to_int(w, x, &s));
                if let Rm::M(m) = &s {
                    c.add(format!("mov{suffix} {d},{t}"), |a| a.load_f(w, x, m));
                    c.add(format!("mov{suffix} {t},{d}"), |a| a.store_f(w, m, x));
                }
            }
            let t = operand(&s, 16, 16);
            c.add(format!("andps {d},{t}"), |a| a.bits(Bits::And, x, &s));
            c.add(format!("xorps {d},{t}"), |a| a.bits(Bits::Xor, x, &s));
            if let Rm::R(s) = s {
                if s != x {
                    c.add(format!("movaps {d},{t}"), |a| a.mov_f(x, s));
                }
                c.add(format!("movq {},{t}", name(x, 8)), |a| a.float_bits(x, s));
            }
        }
        c.add(format!("xorps {d},{d}"), |a| a.clear_f(x));
    }
}

#[test]
fn instructions() {
    let mut c = all_cases();
    let mut code = c.a.finish();
    for r in code.relocs.iter().filter(|r| r.kind == RelocKind::Absolute) {
        // All symbols are at 0.
        code.bytes[r.at as usize..][..4].copy_from_slice(&r.add.to_le_bytes());
    }
    let Some(found) = disassemble(&code.bytes, "instructions") else { return };
    for (i, (want, (at, text))) in c.want.iter().zip(&found).enumerate() {
        assert_eq!(&without_rip(text), want, "case {i} at {at:#x}");
    }
    assert_eq!(found.len(), c.want.len());
}

/// Jumps end where they should and are as short as possible, and loops start at multiples of 16.
#[test]
fn jumps() {
    let mut rng = Rng(5);
    for round in 0..40 {
        let mut a = Asm::default();
        let labels: Vec<Label> = (0..30).map(|_| a.label()).collect();
        let far = rng.below(40);
        let mut want = vec![];
        let mut aligned = vec![];
        for (n, l) in labels.iter().enumerate() {
            if round % 2 == 1 && rng.chance(20) {
                let most = rng.below(16) as u32;
                aligned.push((n, most));
                a.align(most);
            }
            a.bind(*l);
            // Marks the place of the label.
            a.mov_i(R10, n as i64);
            for _ in 0..rng.below(far + 1) {
                a.push(R11);
            }
            for _ in 0..rng.below(4) {
                let to = rng.below(labels.len());
                if rng.chance(30) {
                    a.jmp(labels[to]);
                    want.push(("jmp".to_string(), to));
                } else {
                    let c = rng.pick(&CONDITIONS);
                    a.jcc(c, labels[to]);
                    want.push((format!("j{}", condition(c)), to));
                }
            }
        }
        a.ret();
        let code = a.finish();
        let Some(found) = disassemble(&code.bytes, &format!("jumps{round}")) else { return };
        let place: Vec<u64> = (0..labels.len())
            .map(|n| found.iter().find(|f| f.1 == format!("mov r10d,{n:#x}")).unwrap().0)
            .collect();
        for (n, most) in aligned {
            let before = found.iter().rev().find(|f| f.0 < place[n] && !f.1.contains("nop") && f.1 != "xchg ax,ax");
            let end = before.map_or(0, |b| found[found.iter().position(|f| f == b).unwrap() + 1].0);
            let fill = end.wrapping_neg() % 16;
            assert_eq!(place[n], if fill <= most as u64 { end + fill } else { end }, "alignment in round {round}");
        }
        let mut want = want.into_iter();
        for (i, (at, text)) in found.iter().enumerate().filter(|(_, f)| f.1.starts_with('j')) {
            let (op, to) = want.next().unwrap();
            assert_eq!(*text, format!("{op} {:#x}", place[to]), "round {round}");
            let end = found[i + 1].0;
            let distance = place[to] as i64 - end as i64;
            // An alignment can become shorter when another jump has grown, so there it is not exact.
            let short = end - at == 2;
            assert!(short || round % 2 == 1 || i8::try_from(distance).is_err(), "{text} at {at:#x} is too long");
        }
        assert!(want.next().is_none());
    }
}

/// Constants lie behind the code, at multiples of their size, and equal ones only once.
#[test]
fn constants() {
    let mut a = Asm::default();
    let values = [1.5f64, 2.5, 1.5];
    for v in values {
        let m = a.float(F::F64, v.to_bits());
        a.load_f(F::F64, 0, &m);
    }
    let m = a.float(F::F32, 7f32.to_bits() as u64);
    a.ucomis(F::F32, 1, &Rm::M(m));
    let m = a.mask(1 << 63);
    a.bits(Bits::Xor, 2, &Rm::M(m));
    let m = a.float(F::F64, 2.5f64.to_bits());
    // The constant at the end of the instruction counts too.
    a.round(F::F64, 3, &Rm::M(m), 1);
    let m = a.text("text");
    a.lea(W::W64, RDI, &m);
    a.ret();
    let code = a.finish();
    assert!(code.relocs.is_empty());
    let size = code.bytes.iter().position(|b| *b == 0xc3).unwrap() + 1;
    let Some(found) = disassemble(&code.bytes[..size], "constants") else { return };
    let place = |n: usize| {
        let text = &found[n].1;
        let at = text.find("[rip+0x").unwrap() + 7;
        let end = at + text[at..].find(']').unwrap();
        found[n + 1].0 as usize + usize::from_str_radix(&text[at..end], 16).unwrap()
    };
    let bytes = |n: usize, size: usize| {
        assert_eq!(place(n) % size, 0);
        &code.bytes[place(n)..place(n) + size]
    };
    for (n, v) in values.iter().enumerate() {
        assert_eq!(bytes(n, 8), v.to_bits().to_le_bytes());
    }
    assert_eq!(place(0), place(2));
    assert_eq!(bytes(3, 4), 7f32.to_bits().to_le_bytes());
    assert_eq!(bytes(4, 16), (1u128 << 63).to_le_bytes());
    assert_eq!(place(5), place(1));
    assert_eq!(&code.bytes[place(6)..][..5], b"text\0");
}
