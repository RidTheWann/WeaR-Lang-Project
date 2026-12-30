//! C backend: typed IR to one self-contained C11 translation unit.

use wear_ir::Program;
use wear_syntax::source::SourceMap;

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

pub fn emit(_program: &Program, _map: &SourceMap, _options: &COptions) -> COutput {
    todo!()
}
