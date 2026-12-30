//! Front end of the WeaR compiler: source files, diagnostics, lexer, AST and parser.
//!
//! This crate knows nothing about types. It turns the text of one source file,
//! written in any supported human-language dialect, into one canonical AST.

pub mod ast;
pub mod diag;
pub mod source;
