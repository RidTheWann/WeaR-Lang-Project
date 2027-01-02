//! "Kilat": machine code for x86-64 Linux without a C compiler, an assembler or a linker.
//!
//! ```text
//! typed IR ──lower──▶ MIR ──opt──▶ MIR ──ra, x64──▶ code of each function ──stub──▶ executable
//! ```
//!
//! * [`lower`]: decides where references are counted and turns every function into MIR
//! * [`mir`]: code with virtual registers; the contract between the parts. [`verify`] finds mistakes in it
//! * [`opt`]: makes it faster
//! * [`ra`]: gives the virtual registers real ones
//! * [`x64`]: writes the instructions
//! * [`stub`]: the compiled runtime, an executable with room for a program, and the "linker" that fills it
//!
//! The semantics are those of `wear-backend-c`, whose analyses are used as they are. That backend is still
//! the one for optimised, debug and WebAssembly builds and for all other processors and systems.

pub mod layout;
pub mod lower;
pub mod mir;
pub mod mirc;
pub mod opt;
pub mod ra;
pub mod rt;
pub mod stub;
pub mod verify;
pub mod x64;

use mir::{Fun, Sym};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use stub::Stub;
use wear_ir::Program;
use wear_syntax::source::SourceMap;

/// The systems that programs can be made for, with an x86-64 processor.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum System {
    #[default]
    Linux,
    Windows,
}

impl System {
    /// The one that this compiler runs on, if it is one of them.
    pub const HOST: Option<System> = if !cfg!(target_arch = "x86_64") {
        None
    } else if cfg!(target_os = "linux") {
        Some(System::Linux)
    } else if cfg!(target_os = "windows") {
        Some(System::Windows)
    } else {
        None
    };
}

/// Whether this compiler contains a runtime for the system. If it is the one it runs on: one that works here.
pub fn available(system: System) -> bool {
    Stub::pick(system).is_some()
}

/// The executable for a checked program. `None` if the program calls foreign functions that are not part of WeaR, or
/// if this compiler was built without the runtime. `step` is called with the name of every step that was done.
pub fn compile(
    p: &Program,
    map: &SourceMap,
    system: System,
    step: &mut dyn FnMut(&'static str),
) -> Option<Vec<u8>> {
    let stub = Stub::pick(system)?;
    let module = lower::program(p, map, &|name| stub.external(name))?;
    step("lower");
    let code = encode(&module, &Options { system, ..Options::default() });
    step("code");
    let program = stub.link(&module, &code);
    step("link");
    program
}

/// Instructions that are worth starting a thread for them: what takes half a millisecond.
const WORTH_A_THREAD: usize = 1500;
/// Small functions go to the threads in groups with so many instructions.
const GROUP: usize = 300;

fn optimise(i: usize, cx: &opt::Context) -> Fun {
    let check = |f: &Fun| {
        if let Err(why) = verify::check(f) {
            panic!("{why}\n{}", mir::dump(f));
        }
    };
    if cfg!(debug_assertions) {
        check(cx.fun(i));
    }
    let f = opt::run(i, cx);
    if cfg!(debug_assertions) {
        check(&f);
    }
    f
}

/// The functions of the module, optimised. Only for looking at them: [`encode`] does it itself.
pub fn optimized(module: &Module) -> Vec<Fun> {
    let cx = opt::Context::new(&module.funs, module.quiet);
    (0..module.funs.len()).map(|i| optimise(i, &cx)).collect()
}

/// Machine code of all functions, made by all processors.
pub fn encode(module: &Module, options: &Options) -> Vec<Code> {
    let funs = &module.funs[..];
    let cx = opt::Context::new(funs, module.quiet);
    let compile = |i: usize| x64::compile(&optimise(i, &cx), options);
    let size = |i: usize| funs[i].blocks.iter().map(|b| b.insts.len() + 1).sum::<usize>();
    let sizes: Vec<usize> = (0..funs.len()).map(size).collect();
    let worth = sizes.iter().sum::<usize>() / WORTH_A_THREAD + 1;
    // Asking for the number of processors takes longer than compiling a small program.
    let threads = if worth == 1 { 1 } else { std::thread::available_parallelism().map_or(1, |n| n.get().min(worth)) };
    if threads == 1 {
        return (0..funs.len()).map(compile).collect();
    }
    // The biggest functions come first, or the last thread would still be busy with one of them when all others are done.
    let mut order: Vec<usize> = (0..funs.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(sizes[i]));
    let mut sum = 0;
    let groups: Vec<&[usize]> = order
        .chunk_by(|&i, _| {
            sum += sizes[i];
            let full = sum >= GROUP;
            sum = if full { 0 } else { sum };
            !full
        })
        .collect();
    let next = AtomicUsize::new(0);
    let (send, receive) = mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let (send, next, compile, groups) = (send.clone(), &next, &compile, &groups);
            scope.spawn(move || {
                while let Some(group) = groups.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let code: Vec<Code> = group.iter().map(|&i| compile(i)).collect();
                    if send.send((*group, code)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(send);
        let mut all = vec![Code::default(); funs.len()];
        for (group, code) in receive {
            group.iter().zip(code).for_each(|(&i, c)| all[i] = c);
        }
        all
    })
}

/// A whole program before the instructions are written.
#[derive(Default)]
pub struct Module {
    pub funs: Vec<Fun>,
    /// Constants and global variables. Starts with the `wr_program` of `kilat.h`. Writable.
    pub data: Vec<u8>,
    /// Places in `data` (byte offsets) that get the address of a symbol as 64-bit number.
    pub pointers: Vec<(u32, Sym)>,
    /// No class has a `__del__`.
    pub quiet: bool,
}

/// Machine code of one function. It can be placed at any address that is a multiple of 16.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Code {
    pub bytes: Vec<u8>,
    pub relocs: Vec<Reloc>,
}

/// Four bytes that depend on the address of a symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reloc {
    /// Offset in `Code::bytes`.
    pub at: u32,
    pub sym: Sym,
    pub add: i32,
    pub kind: RelocKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelocKind {
    /// `sym + add - address of the four bytes`
    Relative,
    /// `sym + add`, below 2 GiB
    Absolute,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Counts through the `wrk_checked_*` functions of the runtime, which find mistakes in the counting.
    pub checked: bool,
    /// Where the code runs. Most of it is the same everywhere.
    pub system: System,
}
