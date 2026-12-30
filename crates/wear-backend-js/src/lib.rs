//! JavaScript backend: typed IR to one self-contained ES module.

use wear_ir::Program;
use wear_syntax::source::SourceMap;

#[derive(Clone, Debug)]
pub struct JsOptions {
    /// Library: export functions, still run top-level code on import.
    pub lib: bool,
}

#[derive(Clone, Debug)]
pub struct JsOutput {
    /// Complete ES module source, runtime included. Works in browsers, Node, Deno and Bun.
    pub code: String,
    /// TypeScript declarations of the exported functions (when there are any).
    pub dts: Option<String>,
}

pub fn emit(_program: &Program, _map: &SourceMap, _options: &JsOptions) -> JsOutput {
    todo!()
}
