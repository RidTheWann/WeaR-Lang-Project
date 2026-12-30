//! Typed intermediate representation shared by every backend.
//!
//! Sema lowers the AST to this form after type inference and monomorphization,
//! so there are no generics, no overloads, no implicit conversions and no
//! unresolved names left. Backends only translate; they never decide semantics.

pub mod hir;
pub mod types;

pub use hir::*;
pub use types::*;
