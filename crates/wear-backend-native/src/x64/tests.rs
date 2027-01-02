//! Tests of the machine code: random programs run in an interpreter and on the processor, and single
//! instructions are read by a disassembler.

mod encoding;
mod interp;
mod machine;
mod random;
mod reduce;
mod world;

use super::*;
use crate::verify;
use interp::{Interp, Stop};
use machine::Machine;
use random::{Places, Program};
use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once};
use std::time::Instant;
use world::{clean, World};

/// What a program did.
#[derive(PartialEq, Debug)]
struct Outcome {
    /// `None` after a panic.
    results: Option<Vec<u64>>,
    log: Vec<world::Event>,
    memory: Vec<u64>,
}

/// How the code is made.
#[derive(Clone, Copy, Debug)]
struct Variant {
    checked: bool,
    system: System,
    /// Registers are chosen at random from this number, if it is not 0.
    chaos: u64,
}

fn compile_with(f: &Fun, v: Variant, list: bool) -> (Code, String) {
    let o = Options { checked: v.checked, system: v.system };
    SPACE.with_borrow_mut(|s| {
        s.ra.chaos = v.chaos;
        s.ra.allocate(f);
        s.ra.chaos = 0;
        let mut marks = vec![];
        let code = encode(f, &o, s, list.then_some(&mut marks));
        let text = if list { super::list(f, s, &code, &marks) } else { String::new() };
        (code, text)
    })
}

/// Integers and floats among the arguments.
fn split(types: &[world::Ty], values: &[u64]) -> (Vec<u64>, Vec<u64>) {
    let of = |class| types.iter().zip(values).filter(move |(t, _)| t.class() == class).map(|(_, v)| *v);
    (of(Class::Int).collect(), of(Class::Float).collect())
}

/// What the program should do. `Ok(None)`: it takes too long. An error when it is not valid.
fn expected(p: &Program, m: &Machine) -> Result<Option<Outcome>, String> {
    for (f, s) in p.funs.iter().zip(&p.sigs) {
        let _ = s;
        verify::check(f)?;
    }
    let mut world = World::new(m.base(), &p.externals);
    let table: Vec<u64> = p.table.iter().map(|s| m.address(*s)).collect();
    world.reset(p.seed, &table);
    let mut run = Interp {
        funs: &p.funs,
        world: &mut world,
        address: &|s| m.address(s),
        function_at: &|at| m.function_at(at),
        steps: 20_000,
        depth: 50,
        stack: vec![],
    };
    let end = catch_unwind(AssertUnwindSafe(|| run.function(0, &p.args)));
    let results = match end {
        Ok(Ok(v)) => Some(v.iter().zip(&p.sigs[0].rets).map(|(v, t)| clean(*t, *v)).collect()),
        Ok(Err(Stop::Ended)) => None,
        Ok(Err(Stop::Limit)) => return Ok(None),
        Err(why) => return Err(message(why)),
    };
    if let Some(b) = world.broken.take() {
        return Err(b);
    }
    Ok(Some(Outcome { results, memory: world.memory(), log: world.log }))
}

/// Runs the code and compares. An error says what is different.
fn compare(p: &Program, v: Variant, want: &Outcome, m: &mut Machine) -> Result<(), String> {
    let compile = || p.funs.iter().map(|f| compile_with(f, v, false).0).collect::<Vec<Code>>();
    let codes = catch_unwind(AssertUnwindSafe(compile)).map_err(message)?;
    m.load(&codes);
    let mut world = World::new(m.base(), &p.externals);
    let table: Vec<u64> = p.table.iter().map(|s| m.address(*s)).collect();
    world.reset(p.seed, &table);
    let (ints, floats) = split(&p.sigs[0].params, &p.args);
    let results = m.run(&mut world, 0, &ints, &floats)?.map(|all| {
        let (mut i, mut x) = (0, 6);
        let mut next = |t: &world::Ty| {
            let n = if t.class() == Class::Int { &mut i } else { &mut x };
            *n += 1;
            clean(*t, all[*n - 1])
        };
        p.sigs[0].rets.iter().map(&mut next).collect::<Vec<u64>>()
    });
    if results != want.results {
        return Err(format!("results {results:x?} in place of {:x?}", want.results));
    }
    if world.log != want.log {
        let n = world.log.iter().zip(&want.log).take_while(|(a, b)| a == b).count();
        return Err(format!("event {n} is {:x?} in place of {:x?}", world.log.get(n), want.log.get(n)));
    }
    let memory = world.memory();
    match memory.iter().zip(&want.memory).position(|(a, b)| a != b) {
        Some(n) => Err(format!("memory at {:#x}: {:#x} in place of {:#x}", 8 * n, memory[n], want.memory[n])),
        None => Ok(()),
    }
}

const PLAIN: Variant = Variant { checked: false, system: System::Linux, chaos: 0 };

/// Tests one program in all variants. Returns true if it ends soon enough to say something.
fn test_program(p: &Program, m: &mut Machine) -> Result<bool, String> {
    let want = match expected(p, m) {
        Ok(Some(want)) => want,
        Ok(None) => return Ok(false),
        Err(why) => return Err(format!("the program is not valid: {why}\n{}", dump_all(p))),
    };
    let mix = p.seed | 1;
    let chaos = |n: u64| {
        let chaos = world::mix(mix, n);
        let system = if chaos % 2 == 0 { System::Linux } else { System::Windows };
        Variant { checked: n % 2 == 1, system, chaos }
    };
    for v in [PLAIN, Variant { checked: true, ..PLAIN }, chaos(1), chaos(2)] {
        if let Err(why) = compare(p, v, &want, m) {
            return Err(report(p, v, &why, m));
        }
    }
    Ok(true)
}

/// The same program after the optimiser.
fn optimised(p: &Program) -> Program {
    let cx = crate::opt::Context::new(&p.funs, false);
    Program { funs: (0..p.funs.len()).map(|i| crate::opt::run(i, &cx)).collect(), ..p.clone() }
}

/// Runs a program as it is, optimised, and as machine code of the optimised one.
fn test_optimiser(p: &Program, m: &mut Machine) -> Result<bool, String> {
    fn check(p: &Program, m: &mut Machine) -> Result<bool, String> {
        let Some(mut want) = expected(p, m)? else { return Ok(false) };
        let q = catch_unwind(AssertUnwindSafe(|| optimised(p))).map_err(message)?;
        // It can only become faster.
        let got = expected(&q, m)?.ok_or("takes longer")?;
        if want.results.is_none() {
            // Nobody sees the memory after a panic. It may come before a store that stood in front of it.
            want.memory.clone_from(&got.memory);
        }
        if got.results != want.results {
            return Err(format!("results {:x?} in place of {:x?}", got.results, want.results));
        }
        if got.log != want.log {
            let n = got.log.iter().zip(&want.log).take_while(|(a, b)| a == b).count();
            return Err(format!("event {n} is {:x?} in place of {:x?}", got.log.get(n), want.log.get(n)));
        }
        if let Some(n) = got.memory.iter().zip(&want.memory).position(|(a, b)| a != b) {
            return Err(format!("memory at {:#x}: {:#x} in place of {:#x}", 8 * n, got.memory[n], want.memory[n]));
        }
        compare(&q, PLAIN, &want, m).map(|_| true)
    }
    check(p, m).map_err(|why| {
        let mut small = p.clone();
        let start = Instant::now();
        reduce::reduce(&mut small, &mut |p| start.elapsed().as_secs() < 30 && matches!(expected(p, m), Ok(Some(_))) && check(p, m).is_err());
        let now = check(&small, m);
        format!("{why}\nsmaller: {now:?}\nexternals {:#?}\n{}\noptimised:\n{}", small.externals, dump_all(&small), dump_all(&optimised(&small)))
    })
}

fn dump_all(p: &Program) -> String {
    p.funs.iter().zip(&p.sigs).map(|(f, s)| format!("{s:?}\n{}", crate::mir::dump(f))).collect()
}

/// Describes a small program that shows the same mistake.
fn report(p: &Program, v: Variant, why: &str, m: &mut Machine) -> String {
    let mut small = p.clone();
    let start = Instant::now();
    let mut fails = |p: &Program| match expected(p, m) {
        // Endless programs take a while.
        Ok(Some(want)) if start.elapsed().as_secs() < 30 => compare(p, v, &want, m).is_err(),
        _ => false,
    };
    reduce::reduce(&mut small, &mut fails);
    let now = expected(&small, m).ok().flatten().map(|want| compare(&small, v, &want, m));
    let mut text = format!("{why}\nsmaller: {now:?}\n{v:?}\nexternals {:#?}\n", small.externals);
    text += &dump_all(&small);
    for f in &small.funs {
        if let Ok((_, list)) = catch_unwind(AssertUnwindSafe(|| compile_with(f, v, true))) {
            text += &list;
        }
    }
    text
}

fn number_from(name: &str, otherwise: u64) -> u64 {
    std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(otherwise)
}

/// Single instructions with all combinations of numbers around the limits.
#[test]
fn edges() {
    use world::{extend, value, Event, Ty, FLOATS};
    let values = |t: Ty| -> Vec<u64> {
        match t {
            Ty::F64 => FLOATS.iter().map(|x| x.to_bits()).collect(),
            Ty::F32 => FLOATS.iter().map(|x| (*x as f32).to_bits() as u64).collect(),
            Ty::Int(k) => {
                let mut all: Vec<u64> = random::INTS.iter().map(|n| extend(k, *n as u64)).collect();
                all.sort_unstable();
                all.dedup();
                all
            }
            t => vec![value(t, 1, 0)],
        }
    };
    let mut m = Machine::new();
    let mut world = World::new(m.base(), &[]);
    for (params, ret, inst) in edge_cases() {
        let mut f = Fun { name: format!("{inst:?}"), ..Fun::default() };
        for t in params.iter().chain([&ret]) {
            f.regs.push(t.class());
        }
        f.params = (0..params.len() as u32).map(V).collect();
        let term = Term::Ret(vec![V(params.len() as u32)]);
        f.blocks.push(Block { insts: vec![inst], term, cold: false, depth: 0 });
        verify::check(&f).unwrap();
        for chaos in 0..3 {
            let (code, list) = compile_with(&f, Variant { chaos: chaos * 77, ..PLAIN }, true);
            m.load(&[code]);
            let others = params.get(1).map_or(vec![0], |t| values(*t));
            for a in values(params[0]) {
                for b in &others {
                    let args = &[a, *b][..params.len()];
                    world.log.clear();
                    let mut run = Interp {
                        funs: std::slice::from_ref(&f),
                        world: &mut world,
                        address: &|_| 0,
                        function_at: &|_| None,
                        steps: 9,
                        depth: 1,
                        stack: vec![],
                    };
                    let want = run.function(0, args).ok().map(|v| clean(ret, v[0]));
                    let log: Vec<Event> = std::mem::take(&mut world.log);
                    let (ints, floats) = split(&params, args);
                    let got = m.run(&mut world, 0, &ints, &floats).unwrap();
                    let got = got.map(|all| clean(ret, all[if ret.class() == Class::Int { 0 } else { 6 }]));
                    assert!(got == want && log == world.log, "{args:x?}: {got:x?} in place of {want:x?}\n{list}");
                }
            }
        }
    }
}

/// Types of the parameters `v0` and `v1`, type of the result, and an instruction that computes it.
fn edge_cases() -> Vec<(Vec<world::Ty>, world::Ty, Inst)> {
    use world::Ty;
    let (i64s, u64s) = (Ty::Int(IntKind::I64), Ty::Int(IntKind::U64));
    let (a, b, one, two) = (V(0), V(1), V(1), V(2));
    let mut all = vec![];
    let widths = [W::W32, W::W64];
    for w in widths {
        for op in [IntOp::Add, IntOp::Sub, IntOp::Mul, IntOp::And, IntOp::Or, IntOp::Xor] {
            all.push((vec![i64s; 2], i64s, Inst::Bin { op, w, d: two, a, b: Opnd::V(b) }));
            for n in random::INTS.iter().filter_map(|n| i32::try_from(*n).ok()).chain([3, 5, 9, 100]) {
                all.push((vec![i64s], i64s, Inst::Bin { op, w, d: one, a, b: Opnd::I(n) }));
            }
        }
        for op in [IntOp::Shl, IntOp::Shr, IntOp::Sar] {
            for n in 0..if w == W::W64 { 64 } else { 32 } {
                all.push((vec![i64s], i64s, Inst::Bin { op, w, d: one, a, b: Opnd::I(n) }));
            }
        }
        all.push((vec![i64s], i64s, Inst::Neg { w, d: one, a }));
        all.push((vec![i64s], i64s, Inst::Not { w, d: one, a }));
        for cc in random::ALL_CC {
            let c = Cmp::Int { cc, w, a, b: Opnd::V(b) };
            all.push((vec![i64s; 2], i64s, Inst::Set { d: two, c }));
            all.push((vec![i64s; 2], i64s, Inst::Select { d: two, c, a, b }));
            for n in [0, 1, -1, 127, 128, i32::MIN] {
                all.push((vec![i64s], i64s, Inst::Set { d: one, c: Cmp::Int { cc, w, a, b: Opnd::I(n) } }));
            }
        }
        for zero in [false, true] {
            all.push((vec![i64s; 2], i64s, Inst::Set { d: two, c: Cmp::Test { zero, w, a, b: Opnd::V(b) } }));
            for n in [1, 128, 255, 256, -1, i32::MIN] {
                all.push((vec![i64s], i64s, Inst::Set { d: one, c: Cmp::Test { zero, w, a, b: Opnd::I(n) } }));
            }
        }
    }
    for signed in [false, true] {
        all.push((vec![i64s; 2], i64s, Inst::MulHigh { signed, d: two, a, b }));
    }
    for k in random::KINDS {
        let t = Ty::Int(k);
        for op in [DivOp::Floor, DivOp::Mod] {
            all.push((vec![t; 2], t, Inst::Div { op, k, d: two, a, b, loc: 7 }));
        }
        for left in [false, true] {
            all.push((vec![t; 2], t, Inst::Shift { left, k, d: two, a, n: b, loc: 8 }));
        }
        all.push((vec![i64s], t, Inst::Ext { k: number::kind_of(k), d: one, a }));
    }
    for (w, t) in [(F::F32, Ty::F32), (F::F64, Ty::F64)] {
        for op in [FloatOp::Add, FloatOp::Sub, FloatOp::Mul, FloatOp::Div] {
            all.push((vec![t; 2], t, Inst::FloatBin { op, w, d: two, a, b }));
        }
        use FloatFn::*;
        for op in [Neg, Abs, Sqrt, Floor, Ceil, Trunc, Round] {
            all.push((vec![t], t, Inst::FloatFn { op, w, d: one, a }));
        }
        all.push((vec![i64s], t, Inst::IntToFloat { signed: true, w, d: one, a }));
        all.push((vec![u64s], t, Inst::IntToFloat { signed: false, w, d: one, a }));
        for k in random::KINDS {
            all.push((vec![t], Ty::Int(k), Inst::FloatToInt { k, w, d: one, a }));
        }
        for cc in random::ALL_FCC {
            let c = Cmp::Float { cc, w, a, b };
            all.push((vec![t; 2], i64s, Inst::Set { d: two, c }));
            all.push((vec![t; 2], t, Inst::Select { d: two, c, a, b }));
            all.push((vec![t; 2], t, Inst::Select { d: two, c, a: b, b: a }));
        }
    }
    all.push((vec![Ty::F32], Ty::F64, Inst::FloatToFloat { to: F::F64, d: one, a }));
    all.push((vec![Ty::F64], Ty::F32, Inst::FloatToFloat { to: F::F32, d: one, a }));
    all
}

/// Panics in this thread are caught and described later. Programs that fail on purpose while they get smaller would
/// only disturb.
fn be_quiet() {
    thread_local!(static QUIET: Cell<bool> = const { Cell::new(false) });
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !QUIET.get() {
                hook(info);
            }
        }));
    });
    QUIET.set(true);
}

/// `KILAT_SEEDS`: how many programs, `KILAT_FIRST`: number of the first one.
#[test]
fn random_programs() {
    test_many(false, test_program);
}

#[test]
fn optimised_programs() {
    test_many(true, test_optimiser);
}

/// Windows may change what lies below `rsp` at any time.
#[test]
fn no_red_zone_for_windows() {
    let m = Machine::new();
    let below = |system| {
        let mut all = vec![];
        for seed in 0..300 {
            let (data, address) = (|n| m.data(n), |s| m.address(s));
            let p = random::program(seed, &Places { orderly: false, base: m.base(), data: &data, address: &address });
            for f in &p.funs {
                all.extend(compile_with(f, Variant { system, ..PLAIN }, false).0.bytes);
            }
        }
        let lines = encoding::disassemble(&all, "red")?;
        Some(lines.into_iter().filter(|(_, text)| text.contains("[rsp-")).collect::<Vec<_>>())
    };
    let (Some(linux), Some(windows)) = (below(System::Linux), below(System::Windows)) else { return };
    assert!(linux.len() > 100, "{}", linux.len());
    assert!(windows.is_empty(), "{windows:?}");
}

type Test = fn(&Program, &mut Machine) -> Result<bool, String>;

/// Runs the test with many random programs on all processors.
fn test_many(orderly: bool, test: Test) {
    let count = number_from("KILAT_SEEDS", if cfg!(debug_assertions) { 400 } else { 8000 });
    let first = number_from("KILAT_FIRST", 0);
    let (next, useful, failure) = (AtomicU64::new(first), AtomicU64::new(0), Mutex::new(None));
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(1, |n| n.get()) {
            s.spawn(|| {
                be_quiet();
                let mut m = Machine::new();
                loop {
                    let seed = next.fetch_add(1, Ordering::Relaxed);
                    if seed >= first + count {
                        break;
                    }
                    let result = catch_unwind(AssertUnwindSafe(|| {
                        let p = {
                            let (data, address) = (|n| m.data(n), |s| m.address(s));
                            random::program(seed, &Places { orderly, base: m.base(), data: &data, address: &address })
                        };
                        test(&p, &mut m)
                    }));
                    let why = match result {
                        Ok(Ok(ended)) => {
                            useful.fetch_add(ended as u64, Ordering::Relaxed);
                            continue;
                        }
                        Ok(Err(why)) => why,
                        Err(why) => message(why),
                    };
                    // The others stop too.
                    next.store(u64::MAX / 2, Ordering::Relaxed);
                    failure.lock().unwrap().get_or_insert(format!("KILAT_FIRST={seed}\n{why}"));
                }
            });
        }
    });
    if let Some(why) = failure.into_inner().unwrap() {
        panic!("{why}");
    }
    let useful = useful.into_inner();
    assert!(useful * 10 >= count * 7, "only {useful} of {count} programs end soon enough");
}

/// The text of a panic.
fn message(why: Box<dyn std::any::Any + Send>) -> String {
    let text = why.downcast_ref::<String>().cloned();
    text.or_else(|| why.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default()
}
