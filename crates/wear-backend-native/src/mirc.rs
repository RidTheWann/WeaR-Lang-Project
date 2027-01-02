//! MIR as C, to find out which part of Kilat is wrong: the C program and the machine code come from the same MIR, so
//! when they differ, the register allocator or the encoder made the mistake, and when they agree on something wrong,
//! the lowering did. The C program also runs under the sanitizers.
//!
//! `tools/kilat_oracle.py` compiles and runs these programs.

use crate::mir::*;
use crate::rt::NAMES;
use crate::stub::DATA_BASE;
use crate::Module;
use std::fmt::Write;

const HEAD: &str = r#"#define _GNU_SOURCE
#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#define WR_IMMORTAL 0x80000000u
#define WR_INLINE static inline
extern const uint64_t KC_RT[];
uint64_t KC_external(const char *name);
void *KC_alloc(size_t n);
void KC_free(void *p, size_t n);
void KC_flush(void);
#define PANIC ((void (*)(const char *, uint32_t))KC_RT[0])
#define PANIC_INDEX ((void (*)(int64_t, int64_t, uint32_t))KC_RT[1])
typedef uint64_t U;
typedef double D;
typedef int8_t __attribute__((may_alias)) M_I8; typedef int16_t __attribute__((may_alias, aligned(1))) M_I16;
typedef int32_t __attribute__((may_alias)) M_I32; typedef int64_t __attribute__((may_alias)) M_I64;
typedef uint8_t __attribute__((may_alias)) M_U8; typedef uint16_t __attribute__((may_alias, aligned(1))) M_U16;
typedef uint32_t __attribute__((may_alias)) M_U32;
typedef float __attribute__((may_alias)) M_F32; typedef double __attribute__((may_alias)) M_F64;
static U RI[8]; static D RF[8];
/* A float register holds an f32 in its low half. */
WR_INLINE float LOW(D x) { union { D d; float f; } u; u.d = x; return u.f; }
WR_INLINE D HIGH(float x) { union { U u; D d; float f; } u; u.u = 0; u.f = x; return u.d; }
WR_INLINE U BITS(D x) { union { U u; D d; } u; u.d = x; return u.u; }
WR_INLINE void *HIDE(void *p) { __asm__("" : "+r"(p)); return p; }
static void WRONG(const char *what, const char *where) {
    KC_flush();
    fprintf(stderr, "kilat: %s in %s\n", what, where);
    abort();
}
/* What the instructions of the same name do. */
#define ARITHMETIC(N, T, W, SIGNED, BITS) \
    WR_INLINE U DIV_##N(T a, T b, uint32_t loc) { \
        if (b == 0) PANIC("integer division by zero", loc); \
        if ((SIGNED) && b == (T)-1) return (U)(int64_t)(T)(0 - (U)a); \
        T q = (T)(a / b), r = (T)(a % b); \
        return (U)(int64_t)(T)((SIGNED) && r != 0 && (W)r * (W)((b > 0) - (b < 0)) < 0 ? q - 1 : q); } \
    WR_INLINE U MOD_##N(T a, T b, uint32_t loc) { \
        if (b == 0) PANIC("integer division by zero", loc); \
        if ((SIGNED) && b == (T)-1) return 0; \
        T r = (T)(a % b); \
        return (U)(int64_t)(T)((SIGNED) && r != 0 && (W)r * (W)((b > 0) - (b < 0)) < 0 ? r + b : r); } \
    WR_INLINE U SHL_##N(T a, T n, uint32_t loc) { \
        if ((SIGNED) && n < (T)1 && n != 0) PANIC("negative shift count", loc); \
        return (U)(int64_t)((U)n >= (BITS) ? (T)0 : (T)((U)a << (U)n)); } \
    WR_INLINE U SHR_##N(T a, T n, uint32_t loc) { \
        if ((SIGNED) && n < (T)1 && n != 0) PANIC("negative shift count", loc); \
        return (U)(int64_t)((U)n >= (BITS) ? ((SIGNED) && a < (T)1 && a != 0 ? (T)-1 : (T)0) : (T)(a >> n)); }
ARITHMETIC(i8, int8_t, int64_t, 1, 8)
ARITHMETIC(i16, int16_t, int64_t, 1, 16)
ARITHMETIC(i32, int32_t, int64_t, 1, 32)
ARITHMETIC(i64, int64_t, __int128, 1, 64)
ARITHMETIC(u8, uint8_t, int64_t, 0, 8)
ARITHMETIC(u16, uint16_t, int64_t, 0, 16)
ARITHMETIC(u32, uint32_t, int64_t, 0, 32)
ARITHMETIC(u64, uint64_t, __int128, 0, 64)
#define SATURATE(N, T, LO, HI, MIN, MAX) \
    WR_INLINE U F2I_##N(double x) { \
        return (U)(int64_t)(x > (LO) && x < (HI) ? (T)x : x >= (HI) ? (T)(MAX) : x <= (LO) ? (T)(MIN) : (T)0); }
SATURATE(i8, int8_t, -129.0, 128.0, INT8_MIN, INT8_MAX)
SATURATE(i16, int16_t, -32769.0, 32768.0, INT16_MIN, INT16_MAX)
SATURATE(i32, int32_t, -2147483649.0, 2147483648.0, INT32_MIN, INT32_MAX)
SATURATE(i64, int64_t, -9223372036854775808.0, 9223372036854775808.0, INT64_MIN, INT64_MAX)
SATURATE(u8, uint8_t, -1.0, 256.0, 0, UINT8_MAX)
SATURATE(u16, uint16_t, -1.0, 65536.0, 0, UINT16_MAX)
SATURATE(u32, uint32_t, -1.0, 4294967296.0, 0, UINT32_MAX)
SATURATE(u64, uint64_t, -1.0, 18446744073709551616.0, 0, UINT64_MAX)
WR_INLINE U INDEX(int64_t i, int64_t len, uint32_t loc) {
    if ((U)i < (U)len) return (U)i;
    if ((U)i + (U)len >= (U)len) PANIC_INDEX(i, len, loc);
    return (U)i + (U)len;
}
#define RC(p) (*(M_U32 *)(p))
#define RETAIN(p, null, fixed) do { U p_ = (p); \
    if (!(p_)) { if (!(null)) WRONG("retain of null", __func__); break; } \
    if (RC(p_) == 0) WRONG("retain of a dead object", __func__); \
    if (RC(p_) & WR_IMMORTAL) { if (!(fixed)) WRONG("retain of a static object", __func__); break; } \
    RC(p_)++; } while (0)
#define RELEASE(p, null, fixed, DROP) do { U p_ = (p); \
    if (!(p_)) { if (!(null)) WRONG("release of null", __func__); break; } \
    if (RC(p_) == 0) WRONG("release of a dead object", __func__); \
    if (RC(p_) & WR_IMMORTAL) { if (!(fixed)) WRONG("release of a static object", __func__); break; } \
    if (--RC(p_) == 0) { U drop_ = (DROP); ((U (*)(U))drop_)(p_); } } while (0)
"#;

fn int(k: IntKind) -> (&'static str, &'static str) {
    match k {
        IntKind::I8 => ("i8", "int8_t"),
        IntKind::I16 => ("i16", "int16_t"),
        IntKind::I32 => ("i32", "int32_t"),
        IntKind::I64 => ("i64", "int64_t"),
        IntKind::U8 => ("u8", "uint8_t"),
        IntKind::U16 => ("u16", "uint16_t"),
        IntKind::U32 => ("u32", "uint32_t"),
        IntKind::U64 => ("u64", "uint64_t"),
    }
}

fn c_type(k: Kind) -> &'static str {
    match k {
        Kind::I8 => "int8_t",
        Kind::I16 => "int16_t",
        Kind::I32 => "int32_t",
        Kind::I64 => "int64_t",
        Kind::U8 => "uint8_t",
        Kind::U16 => "uint16_t",
        Kind::U32 => "uint32_t",
        Kind::F32 => "float",
        Kind::F64 => "double",
    }
}

/// `x` as a value of an integer kind, extended to 64 bits.
fn extend(k: Kind, x: &str) -> String {
    format!("(U)(int64_t)({})({x})", c_type(k))
}

struct Writer<'a> {
    m: &'a Module,
    /// Names of `Sym::Abs`.
    externals: &'a [String],
    f: &'a Fun,
}

impl Writer<'_> {
    fn sym(&self, s: Sym) -> String {
        match s {
            Sym::Fun(n) => format!("(U)(uintptr_t)&f{n}"),
            Sym::Rt(n) => format!("KC_RT[{n}] /* {} */", NAMES[n as usize]),
            Sym::Data(n) => format!("((U)WRK_DATA_BASE + {n}u)"),
            Sym::Abs(n) => format!("KC_EXT[{n}] /* {} */", self.externals[n as usize]),
        }
    }

    fn class(&self, v: V) -> Class {
        self.f.regs[v.0 as usize]
    }

    fn addr(&self, a: Addr) -> String {
        let mut s = match a.base {
            Base::None => "(U)0".to_string(),
            Base::V(v) => format!("v{}", v.0),
            Base::Slot(s) => format!("(U)(uintptr_t)s{}", s.0),
            Base::Sym(s) => self.sym(s),
        };
        if let Some((v, n)) = a.index {
            let _ = write!(s, " + v{} * {n}", v.0);
        }
        if a.disp != 0 {
            let _ = write!(s, " + (U)({})", a.disp);
        }
        s
    }

    fn mem(&self, k: Kind, a: Addr) -> String {
        format!("*(M_{k:?} *)({})", self.addr(a))
    }

    fn opnd(&self, o: Opnd) -> String {
        match o {
            Opnd::V(v) => format!("v{}", v.0),
            Opnd::I(i) => format!("(U)(int64_t)({i})"),
        }
    }

    fn cc(&self, cc: Cc, bits: u32, a: &str, b: &str) -> String {
        let (op, signed) = match cc {
            Cc::Eq => ("==", false),
            Cc::Ne => ("!=", false),
            Cc::Lt => ("<", true),
            Cc::Le => ("<=", true),
            Cc::Gt => (">", true),
            Cc::Ge => (">=", true),
            Cc::B => ("<", false),
            Cc::Be => ("<=", false),
            Cc::A => (">", false),
            Cc::Ae => (">=", false),
        };
        let t = format!("({}int{bits}_t)", if signed { "" } else { "u" });
        format!("({t}({a}) {op} {t}({b}))")
    }

    fn cmp(&self, c: &Cmp) -> String {
        match *c {
            Cmp::Int { cc, w, a, b } => {
                self.cc(cc, if w == W::W32 { 32 } else { 64 }, &format!("v{}", a.0), &self.opnd(b))
            }
            Cmp::Mem { cc, k, a, b, .. } => self.cc(cc, k.size() * 8, &self.mem(k, a), &self.opnd(b)),
            Cmp::Test { zero, w, a, b } => {
                let t = if w == W::W32 { "uint32_t" } else { "uint64_t" };
                format!("((({t})(v{} & {})) {} 0)", a.0, self.opnd(b), if zero { "==" } else { "!=" })
            }
            Cmp::Float { cc, w, a, b } => {
                let (op, not) = match cc {
                    Fcc::Eq => ("==", ""),
                    Fcc::Ne => ("!=", ""),
                    Fcc::Lt => ("<", ""),
                    Fcc::Le => ("<=", ""),
                    Fcc::Gt => (">", ""),
                    Fcc::Ge => (">=", ""),
                    Fcc::Nlt => ("<", "!"),
                    Fcc::Nle => ("<=", "!"),
                    Fcc::Ngt => (">", "!"),
                    Fcc::Nge => (">=", "!"),
                };
                format!("({not}({} {op} {}))", self.float(a, w), self.float(b, w))
            }
        }
    }

    fn float(&self, v: V, w: F) -> String {
        assert_eq!(self.class(v), Class::Float, "{v:?} of {}", self.f.name);
        if w == F::F32 { format!("LOW(v{})", v.0) } else { format!("v{}", v.0) }
    }

    fn set_float(&self, d: V, w: F, x: &str) -> String {
        assert_eq!(self.class(d), Class::Float, "{d:?} of {}", self.f.name);
        if w == F::F32 { format!("v{} = HIGH({x});", d.0) } else { format!("v{} = {x};", d.0) }
    }

    /// The call as an expression, and whether it leaves its results in `RI` and `RF`.
    fn call(&self, c: &Call, float_result: bool) -> (String, bool) {
        let (mut types, mut args) = (vec![], vec![]);
        for a in &c.args {
            let (t, x) = match a {
                Arg::V(v) => (if self.class(*v) == Class::Int { "U" } else { "D" }, format!("v{}", v.0)),
                Arg::Int(i) => ("U", if *i == i64::MIN { "(U)INT64_MIN".into() } else { format!("(U){i}LL") }),
                Arg::Lea(a) => ("U", self.addr(*a)),
            };
            types.push(t);
            args.push(x);
        }
        let args = args.join(", ");
        let types = if types.is_empty() { "void".to_string() } else { types.join(", ") };
        match c.to {
            Callee::Sym(Sym::Fun(n)) => {
                let params: Vec<Class> = self.m.funs[n as usize].params.iter().map(|_| Class::Int).collect();
                assert_eq!(params.len(), c.args.len(), "call of {} in {}", self.m.funs[n as usize].name, self.f.name);
                (format!("f{n}({args})"), true)
            }
            Callee::Sym(s) => {
                let ret = if float_result { "D" } else { "U" };
                (format!("(({ret} (*)({types}))HIDE((void *)({})))({args})", self.sym(s)), false)
            }
            Callee::V(v) => (format!("((U (*)({types}))v{})({args})", v.0), true),
            Callee::Mem(a) => (format!("((U (*)({types}))*(M_I64 *)({}))({args})", self.addr(a)), true),
        }
    }

    fn inst(&self, i: &Inst) -> String {
        let suffix = |w: W| if w == W::W32 { "(uint32_t)" } else { "" };
        match i {
            Inst::Int { d, v } if *v == i64::MIN => format!("v{} = (U)INT64_MIN;", d.0),
            Inst::Int { d, v } => format!("v{} = (U){v}LL;", d.0),
            Inst::Float { d, v, w } => {
                let bits = if *w == F::F32 { (*v as f32).to_bits() as u64 } else { v.to_bits() };
                format!("{{ U b_ = {bits}ULL; memcpy(&v{}, &b_, 8); }}", d.0)
            }
            Inst::Mov { d, s } => {
                assert_eq!(self.class(*d), self.class(*s), "{i:?} of {}", self.f.name);
                format!("v{} = v{};", d.0, s.0)
            }
            Inst::Lea { d, a } => format!("v{} = {};", d.0, self.addr(*a)),
            Inst::Load { d, k, a, .. } => {
                assert_eq!(self.class(*d), k.class(), "{i:?} of {}", self.f.name);
                match k {
                    Kind::F32 => format!("v{} = HIGH({});", d.0, self.mem(*k, *a)),
                    Kind::F64 => format!("v{} = {};", d.0, self.mem(*k, *a)),
                    _ => format!("v{} = (U)(int64_t){};", d.0, self.mem(*k, *a)),
                }
            }
            Inst::Store { k, a, s, .. } => {
                if let Opnd::V(v) = s {
                    assert_eq!(self.class(*v), k.class(), "{i:?} of {}", self.f.name);
                }
                let x = match k {
                    Kind::F32 => format!("LOW({})", self.opnd(*s)),
                    _ => self.opnd(*s),
                };
                format!("{} = {x};", self.mem(*k, *a))
            }
            Inst::Bin { op, w, d, a, b } => {
                let (a, b) = (format!("v{}", a.0), self.opnd(*b));
                let x = match op {
                    IntOp::Add => format!("{a} + {b}"),
                    IntOp::Sub => format!("{a} - {b}"),
                    IntOp::Mul => format!("{a} * {b}"),
                    IntOp::And => format!("{a} & {b}"),
                    IntOp::Or => format!("{a} | {b}"),
                    IntOp::Xor => format!("{a} ^ {b}"),
                    IntOp::Shl => format!("{a} << {b}"),
                    IntOp::Shr => format!("{}({a}) >> {b}", suffix(*w)),
                    IntOp::Sar if *w == W::W32 => format!("(int32_t)({a}) >> {b}"),
                    IntOp::Sar => format!("(int64_t)({a}) >> {b}"),
                };
                format!("v{} = {}({x});", d.0, suffix(*w))
            }
            Inst::MulHigh { signed: true, d, a, b } => {
                format!("v{} = (U)(((__int128)(int64_t)v{} * (int64_t)v{}) >> 64);", d.0, a.0, b.0)
            }
            Inst::MulHigh { d, a, b, .. } => {
                format!("v{} = (U)(((unsigned __int128)v{} * v{}) >> 64);", d.0, a.0, b.0)
            }
            Inst::Neg { w, d, a } => format!("v{} = {}(0 - v{});", d.0, suffix(*w), a.0),
            Inst::Not { w, d, a } => format!("v{} = {}(~v{});", d.0, suffix(*w), a.0),
            Inst::Ext { k, d, a } => format!("v{} = {};", d.0, extend(*k, &format!("v{}", a.0))),
            Inst::Set { d, c } => format!("v{} = {};", d.0, self.cmp(c)),
            Inst::Select { d, c, a, b } => format!("v{} = {} ? v{} : v{};", d.0, self.cmp(c), a.0, b.0),
            Inst::FloatBin { op, w, d, a, b } => {
                let op = match op {
                    FloatOp::Add => "+",
                    FloatOp::Sub => "-",
                    FloatOp::Mul => "*",
                    FloatOp::Div => "/",
                };
                self.set_float(*d, *w, &format!("{} {op} {}", self.float(*a, *w), self.float(*b, *w)))
            }
            Inst::FloatFn { op, w, d, a } => {
                let name = match op {
                    FloatFn::Neg => "-",
                    FloatFn::Abs => "__builtin_fabs",
                    FloatFn::Sqrt => "__builtin_sqrt",
                    FloatFn::Floor => "__builtin_floor",
                    FloatFn::Ceil => "__builtin_ceil",
                    FloatFn::Trunc => "__builtin_trunc",
                    FloatFn::Round => "__builtin_rint",
                };
                let f = if *w == F::F32 && *op != FloatFn::Neg { "f" } else { "" };
                self.set_float(*d, *w, &format!("{name}{f}({})", self.float(*a, *w)))
            }
            Inst::IntToFloat { signed, w, d, a } => {
                let t = if *w == F::F32 { "float" } else { "double" };
                let from = if *signed { "int64_t" } else { "uint64_t" };
                self.set_float(*d, *w, &format!("({t})({from})v{}", a.0))
            }
            Inst::FloatToFloat { to: F::F32, d, a } => self.set_float(*d, F::F32, &format!("(float)v{}", a.0)),
            Inst::FloatToFloat { d, a, .. } => self.set_float(*d, F::F64, &format!("(double)LOW(v{})", a.0)),
            Inst::FloatToInt { k, w, d, a } => {
                format!("v{} = F2I_{}({});", d.0, int(*k).0, self.float(*a, *w))
            }
            Inst::Bits { d, a } => format!("v{} = BITS(v{});", d.0, a.0),
            Inst::Div { op, k, d, a, b, loc } => {
                let (n, t) = int(*k);
                let op = if *op == DivOp::Floor { "DIV" } else { "MOD" };
                format!("v{} = {op}_{n}(({t})v{}, ({t})v{}, {loc}u);", d.0, a.0, b.0)
            }
            Inst::Shift { left, k, d, a, n, loc } => {
                let (kind, t) = int(*k);
                let op = if *left { "SHL" } else { "SHR" };
                format!("v{} = {op}_{kind}(({t})v{}, ({t})v{}, {loc}u);", d.0, a.0, n.0)
            }
            Inst::Index { d, i, len, loc } => {
                format!("v{} = INDEX((int64_t)v{}, {}, {loc}u);", d.0, i.0, self.mem(Kind::I64, *len))
            }
            Inst::Check { c, panic } => {
                format!("if ({}) PANIC((const char *)({}), {}u);", self.cmp(c), self.sym(panic.msg), panic.loc)
            }
            Inst::Retain { p, null, fixed } => format!("RETAIN(v{}, {}, {});", p.0, *null as u8, *fixed as u8),
            Inst::Release { p, null, fixed, drop } => {
                let drop = match drop {
                    Drop::Fun(s) => self.sym(*s),
                    Drop::Class(s) => format!("(U)((M_I64 *)({}))[*(M_U32 *)(p_ + 4)]", self.sym(*s)),
                    Drop::Closure => "(U)*(M_I64 *)(p_ + 16)".into(),
                };
                format!("RELEASE(v{}, {}, {}, {drop});", p.0, *null as u8, *fixed as u8)
            }
            Inst::Alloc { d, size } => format!("v{} = (U)(uintptr_t)KC_alloc({size});", d.0),
            Inst::Free { p, size } => format!("KC_free((void *)v{}, {size});", p.0),
            Inst::Exit { c, to } => format!("if ({}) goto b{};", self.cmp(c), to.0),
            Inst::Call(c) => {
                let float = c.rets.first().is_some_and(|v| self.class(*v) == Class::Float);
                let (x, own) = self.call(c, float);
                if own {
                    format!("{x};{}", self.results(&c.rets, false))
                } else {
                    match &c.rets[..] {
                        [] => format!("{x};"),
                        [v] => format!("v{} = {x};", v.0),
                        _ => panic!("two results of {x}"),
                    }
                }
            }
        }
    }

    /// Moves the results of one of our functions from (or to) the place where they travel.
    fn results(&self, vs: &[V], give: bool) -> String {
        let (mut ints, mut floats) = (0, 0);
        let mut s = String::new();
        for v in vs {
            let (place, n) = if self.class(*v) == Class::Int { ("RI", &mut ints) } else { ("RF", &mut floats) };
            let _ = if give {
                write!(s, " {place}[{n}] = v{};", v.0)
            } else {
                write!(s, " v{} = {place}[{n}];", v.0)
            };
            *n += 1;
        }
        s
    }

    fn head(&self, n: usize) -> String {
        let params: Vec<String> = self
            .f
            .params
            .iter()
            .map(|v| format!("{} v{}", if self.class(*v) == Class::Int { "U" } else { "D" }, v.0))
            .collect();
        format!("static U f{n}({})", if params.is_empty() { "void".into() } else { params.join(", ") })
    }

    fn fun(&self, n: usize, out: &mut String) {
        let f = self.f;
        let _ = writeln!(out, "/* {} */\n{} {{", f.name.replace("*/", ""), self.head(n));
        for (i, c) in f.regs.iter().enumerate() {
            if !f.params.contains(&V(i as u32)) {
                let _ = match c {
                    Class::Int => writeln!(out, "    U v{i} = 0xDEADBEEF0BADF00DULL;"),
                    Class::Float => writeln!(out, "    D v{i} = -12345.678;"),
                };
            }
        }
        for (i, s) in f.slots.iter().enumerate() {
            let _ = writeln!(out, "    char s{i}[{}] __attribute__((aligned(16)));", s.size.max(1));
            let _ = writeln!(out, "    memset(s{i}, 0xCD, sizeof s{i});");
        }
        for (i, b) in f.blocks.iter().enumerate() {
            let _ = writeln!(out, "b{i}:;");
            for inst in &b.insts {
                let _ = writeln!(out, "    {}", self.inst(inst));
            }
            let term = match &b.term {
                Term::Jump(b) => format!("goto b{};", b.0),
                Term::If { c, yes, no } => format!("if ({}) goto b{}; else goto b{};", self.cmp(c), yes.0, no.0),
                Term::Ret(vs) => {
                    let first = vs.iter().find(|v| self.class(**v) == Class::Int);
                    let x = first.map_or("0".into(), |v| format!("v{}", v.0));
                    format!("{{{} return {x}; }}", self.results(vs, true))
                }
                Term::TailCall(c) => {
                    let (x, own) = self.call(c, false);
                    if own { format!("return {x};") } else { format!("{{ RI[0] = {x}; return RI[0]; }}") }
                }
                Term::Never => "WRONG(\"the end of a block without one\", __func__);".into(),
            };
            let _ = writeln!(out, "    {term}");
        }
        out.push_str("    return 0;\n}\n");
    }
}

/// A C program to be compiled with `runtime/c` in the include path.
pub fn program(m: &Module, externals: &[String]) -> String {
    let mut out = HEAD.to_string();
    let _ = writeln!(out, "#define WRK_DATA_BASE {DATA_BASE:#x}");
    let _ = writeln!(out, "static U KC_EXT[{}];", externals.len() + 1);
    for (i, f) in m.funs.iter().enumerate() {
        let w = Writer { m, externals, f };
        let _ = writeln!(out, "{}; /* {} */", w.head(i), f.name.replace("*/", ""));
    }
    out.push_str("__attribute__((constructor)) static void set_up(void) {\n");
    for (i, n) in externals.iter().enumerate() {
        let _ = writeln!(out, "    KC_EXT[{i}] = KC_external(\"{n}\");");
    }
    let _ = writeln!(out, "    static const unsigned char bytes[] = {{");
    for line in m.data.chunks(32) {
        out.push_str("       ");
        for b in line {
            let _ = write!(out, "{b},");
        }
        out.push('\n');
    }
    out.push_str(
        "    };\n    char *at = (char *)mmap((void *)WRK_DATA_BASE, sizeof bytes, PROT_READ | PROT_WRITE, \
         MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);\n    \
         if (at != (char *)WRK_DATA_BASE) abort();\n    memcpy(at, bytes, sizeof bytes);\n",
    );
    let empty = Fun::default();
    for (at, s) in &m.pointers {
        let w = Writer { m, externals, f: &empty };
        let _ = writeln!(out, "    *(U *)(at + {at}) = {};", w.sym(*s));
    }
    out.push_str("}\n");
    for (i, f) in m.funs.iter().enumerate() {
        Writer { m, externals, f }.fun(i, &mut out);
    }
    out
}
