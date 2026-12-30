//! Semantic analysis: modules, names, types, monomorphization, lowering to IR.

use wear_ir::Program;
use wear_syntax::diag::Diag;
use wear_syntax::source::{FileId, SourceMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Native,
    Wasm,
    Js,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub target: Target,
    /// Extra dialect (`--lang es`), applied to user files without a `#lang` line.
    pub dialect: Option<String>,
}

/// Gives sema access to source files, so the same code runs on disk and in the browser.
/// The standard library is embedded in this crate and does not go through the loader.
pub trait Loader {
    /// Contents of `path`, or None if there is no such file.
    fn load(&self, path: &str) -> Option<String>;
}

pub struct Output {
    pub program: Program,
    pub warnings: Vec<Diag>,
}

/// Compiles the module `main` (already in `map`) and everything it imports.
/// On failure returns every diagnostic found, warnings included, at least one of them an error.
pub fn compile(
    _map: &mut SourceMap,
    _main: FileId,
    _loader: &dyn Loader,
    _options: &Options,
) -> Result<Output, Vec<Diag>> {
    todo!()
}
