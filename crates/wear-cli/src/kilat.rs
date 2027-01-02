//! Native programs without a C compiler, in milliseconds: see the crate `wear-backend-native`.

use crate::args::{Mode, Opts};
use crate::build::Kind;
use crate::clock;
use wear_backend_native::System;
use wear_ir::Program;
use wear_syntax::source::SourceMap;

/// The system for which the built-in code generator makes the program, if it is asked for. Its programs are not
/// optimised as a whole. Everything else needs a C compiler: optimised and debug builds, libraries, other processors,
/// code in C.
fn system(kind: &Kind, mode: Mode, opts: &Opts) -> Option<System> {
    let for_c = opts.cc.is_some() || !opts.cflags.is_empty() || !opts.libs.is_empty() || opts.native_cpu || opts.minimal;
    if mode != Mode::Quick || opts.lib || for_c {
        return None;
    }
    let system = match kind {
        Kind::Native => System::HOST?,
        Kind::System(name) if name == "windows" => System::Windows,
        Kind::System(name) if name == "linux" => System::Linux,
        _ => return None,
    };
    works(system).then_some(system)
}

pub fn wanted(kind: &Kind, mode: Mode, opts: &Opts) -> bool {
    system(kind, mode, opts).is_some()
}

/// The executable. `None` if a C compiler has to make it: another mode, or the program calls C code that is not part
/// of WeaR.
pub fn build(program: &Program, map: &SourceMap, kind: &Kind, mode: Mode, opts: &Opts) -> Option<Vec<u8>> {
    wear_backend_native::compile(program, map, system(kind, mode, opts)?, &mut clock::step)
}

/// Whether this compiler contains the runtime for such programs.
pub fn works(system: System) -> bool {
    wear_backend_native::available(system)
}
