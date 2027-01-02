//! The compiled runtime and the "linker".

use crate::{Code, Module};

/// An executable that contains the runtime and room for a program.
pub struct Stub {}

impl Stub {
    /// The runtime for a program that imports these standard modules. `None` when this compiler was built on a
    /// system without support for Kilat.
    pub fn pick(_modules: &[String]) -> Option<&'static Stub> {
        None
    }

    /// Address of a name in `rt::NAMES`.
    pub fn rt(&self, _n: u16) -> u32 {
        todo!()
    }

    /// Address of a function of the runtime or of the native support code that an `extern` declaration names.
    pub fn external(&self, _name: &str) -> Option<u32> {
        todo!()
    }

    /// The finished executable.
    pub fn link(&self, _m: &Module, _code: &[Code]) -> Vec<u8> {
        todo!()
    }
}
