//! Native programs without a C compiler, in milliseconds: see the crate `wear-backend-native`.

use crate::args::{Mode, Opts};
use crate::build::Kind;
use crate::clock;
use wear_ir::Program;
use wear_syntax::source::SourceMap;

/// Whether the built-in code generator is asked for. It makes programs for this machine that are not optimised as a
/// whole. Everything else needs a C compiler: optimised and debug builds, libraries, other machines, code in C.
pub fn wanted(kind: &Kind, mode: Mode, opts: &Opts) -> bool {
    let for_c = opts.cc.is_some() || !opts.cflags.is_empty() || !opts.libs.is_empty() || opts.native_cpu || opts.minimal;
    wear_backend_native::SUPPORTED && *kind == Kind::Native && mode == Mode::Quick && !opts.lib && !for_c
}

/// The executable. `None` if the program calls C code that is not part of WeaR.
pub fn build(program: &Program, map: &SourceMap) -> Option<Vec<u8>> {
    wear_backend_native::compile(program, map, &mut clock::step)
}

/// Whether this compiler contains the runtime for such programs.
pub fn works() -> bool {
    wear_backend_native::stub::Stub::pick(&[]).is_some()
}
