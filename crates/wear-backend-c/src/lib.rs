//! C backend: typed IR to one self-contained C11 translation unit.
//!
//! * [`types`]: how values are represented, and the functions that count references
//! * [`effects`], [`live`], [`cursor`]: analyses that make counting and temporaries rare
//! * [`lower`]: functions, statements, expressions
//! * [`host`]: entry point, foreign functions, exports, JavaScript glue

// The analyses are shared with the built-in code generator (`wear-backend-native`).
pub mod bits;
pub mod cursor;
pub mod effects;
pub mod ends;
mod host;
pub mod live;
mod lower;
pub mod types;
use wear_ir::walk;

#[cfg(test)]
mod tests;

use wear_ir::{FuncId, Program};
use wear_syntax::diag::Diag;
use wear_syntax::source::SourceMap;

const RUNTIME_H: &str = include_str!("../../../runtime/c/wear_rt.h");
const RUNTIME_OBJ: &str = include_str!("../../../runtime/c/wear_obj.h");
const RUNTIME_C: &str = include_str!("../../../runtime/c/wear_rt.c");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CTarget {
    Native,
    Wasm,
}

#[derive(Clone, Debug)]
pub struct COptions {
    pub target: CTarget,
    /// Overflow checks, leak report, `#line` directives.
    pub debug: bool,
    /// Library: no `main`, exported functions only.
    pub lib: bool,
    /// Right with every C compiler and without `-fwrapv`: signed integers wrap by way of unsigned ones.
    pub portable: bool,
}

#[derive(Clone, Debug)]
pub struct COutput {
    /// Complete C source, runtime included.
    pub source: String,
    /// C header with the exported functions (when there are any).
    pub header: Option<String>,
    /// Wasm only: JavaScript object literal source with the import functions for `extern js` and the
    /// export wrappers, consumed by `runtime/js/wasm_loader.js`. `null` when not needed.
    pub js_glue: Option<String>,
}

/// Warnings of the C compiler that say nothing about generated code.
const PRAGMAS: &str = "\
#pragma GCC diagnostic ignored \"-Wunused-variable\"
#pragma GCC diagnostic ignored \"-Wunused-parameter\"
#pragma GCC diagnostic ignored \"-Wunused-label\"
#pragma GCC diagnostic ignored \"-Wunused-but-set-variable\"
#pragma GCC diagnostic ignored \"-Wunused-but-set-parameter\"
#pragma GCC diagnostic ignored \"-Wtautological-compare\"
#pragma GCC diagnostic ignored \"-Wtype-limits\"
#pragma GCC diagnostic ignored \"-Woverflow\"
#if defined(__clang__)
#pragma clang diagnostic ignored \"-Winteger-overflow\"
#pragma clang diagnostic ignored \"-Wself-assign\"
#pragma clang diagnostic ignored \"-Wparentheses-equality\"
#pragma clang diagnostic ignored \"-Wtautological-constant-out-of-range-compare\"
#pragma STDC FP_CONTRACT OFF
#else
#pragma GCC diagnostic ignored \"-Wmaybe-uninitialized\"
#pragma GCC diagnostic ignored \"-Wcast-function-type\"
#pragma GCC diagnostic ignored \"-Warray-bounds\"
#pragma GCC diagnostic ignored \"-Wstringop-overflow\"
#pragma GCC diagnostic ignored \"-Wstringop-overread\"
#endif
";

/// gcc would join `a * b + c` where the processor has an instruction for it, with other digits; for clang there is a
/// pragma in [`PRAGMAS`]. Without the second option gcc 15.2 draws wrong conclusions about integers.
const PORTABLE_PRAGMAS: &str = "\
#if defined(__GNUC__) && !defined(__clang__)
#pragma GCC optimize(\"fp-contract=off\", \"no-ipa-bit-cp\")
#endif
";

struct Prepared<'p> {
    t: types::Types<'p>,
    addressed: effects::Addressed,
}

fn prepare(p: &Program) -> Prepared<'_> {
    Prepared { t: types::Types::new(p), addressed: effects::addressed(p) }
}

fn with_host<R>(program: &Program, map: &SourceMap, options: &COptions, f: impl FnOnce(&host::Host) -> R) -> R {
    let pre = prepare(program);
    let fx = effects::Effects::new(&pre.t, &pre.addressed, options.debug);
    let last: Vec<live::LastUse> = program.funcs.iter().map(|f| live::last_uses(&pre.t, f)).collect();
    let cursors: Vec<cursor::Cursors> = program.funcs.iter().map(|f| cursor::cursors(&pre.t, &fx, f)).collect();
    let owned = live::owned_params(&pre.t, &last, &cursors, &fixed_signatures(program));
    let unit = lower::Unit {
        p: program,
        t: &pre.t,
        fx: &fx,
        map,
        debug: options.debug,
        portable: options.portable,
        wasm: options.target == CTarget::Wasm,
        owned,
        cursors,
        last,
        lits: Default::default(),
    };
    f(&host::Host { u: &unit, options })
}

/// Functions that are called through tables or from outside and therefore borrow all parameters.
pub fn fixed_signatures(p: &Program) -> bits::BitSet {
    let mut fixed = bits::BitSet::default();
    let mut add = |f: FuncId| {
        fixed.insert(f.0 as usize);
    };
    add(p.main);
    p.uncaught.into_iter().for_each(&mut add);
    for c in &p.classes {
        c.vtable.iter().flatten().copied().for_each(&mut add);
        c.del.into_iter().for_each(&mut add);
    }
    for ops in p.key_ops.values() {
        add(ops.hash);
        add(ops.eq);
    }
    for (i, f) in p.funcs.iter().enumerate() {
        if f.is_closure || f.export.is_some() {
            add(FuncId(i as u32));
        }
    }
    fixed
}

/// Problems that only show up for this target. [`emit`] must only be called when there are none.
pub fn check(program: &Program, map: &SourceMap, options: &COptions) -> Vec<Diag> {
    with_host(program, map, options, |h| h.check())
}

pub fn emit(program: &Program, map: &SourceMap, options: &COptions) -> COutput {
    with_host(program, map, options, |h| COutput {
        source: source(h, program, options),
        header: h.header(),
        js_glue: h.glue(),
    })
}

fn source(h: &host::Host, program: &Program, options: &COptions) -> String {
    let t = h.u.t;
    // Everything that can still add literals comes before the literals are written.
    let mut functions = String::new();
    for i in 0..program.funcs.len() {
        functions.push_str(&h.u.function(FuncId(i as u32)));
        functions.push('\n');
    }
    if options.debug {
        functions.push_str("#line 1 \"generated.c\"\n");
    }
    let mut head = String::new();
    h.globals(&mut head);
    h.prototypes(&mut head);
    h.tables(&mut head);
    let mut user_keys = bits::BitSet::default();
    for k in program.key_ops.keys() {
        if h.u.fx.key_effects(*k).writes || h.u.fx.key_raises(*k) {
            user_keys.insert(k.0 as usize);
        }
    }
    t.emit_functions(&mut head, &|f| lower::func_name(program, f), &user_keys);
    h.externs(&mut head);
    h.function_tables(&mut head);
    let mut tail = String::new();
    h.start(&mut tail);
    h.entries(&mut tail);
    let mut structs = String::new();
    t.emit_structs(&mut structs);

    let mut out = String::from("/* Generated by the WeaR compiler. */\n");
    if options.debug {
        out.push_str("#ifndef WR_DEBUG\n#define WR_DEBUG 1\n#endif\n");
    }
    if options.target == CTarget::Wasm {
        out.push_str("#ifndef WR_WASM\n#define WR_WASM 1\n#endif\n");
    }
    if options.portable {
        out.push_str(PORTABLE_PRAGMAS);
    }
    for part in [
        PRAGMAS,
        RUNTIME_H,
        RUNTIME_OBJ,
        "\n/* ---- types ---- */\n",
        &structs,
        "\n/* ---- constants ---- */\n",
        &h.u.lits.borrow().out,
        "\n/* ---- declarations ---- */\n",
        &head,
        "\n/* ---- functions ---- */\n",
        &functions,
        "\n/* ---- start ---- */\n",
        &tail,
        "\n/* ---- runtime ---- */\n",
        RUNTIME_C,
    ] {
        out.push_str(part);
        if !part.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}
