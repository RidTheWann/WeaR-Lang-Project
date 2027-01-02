//! Front end of the WeaR compiler: source files, diagnostics, lexer, AST and parser.
//!
//! This crate knows nothing about types. It turns the text of one source file,
//! written in any supported human-language dialect, into one canonical AST.

pub mod ast;
pub mod diag;
pub mod dialect;
pub mod fmt;
pub mod lexer;
pub mod map;
pub mod marks;
pub mod name;
pub mod pack;
pub mod parser;
pub mod scan;
pub mod source;
pub mod token;
pub mod translate;

pub use parser::{dialect_of, parse_module, parse_read, parse_snippet, ParseOptions};
