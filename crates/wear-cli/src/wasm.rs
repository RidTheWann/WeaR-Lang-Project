//! ES modules around compiled wasm. The loader and the glue are described in
//! `docs/spec/WASM_GLUE.md`.

use crate::build;
use crate::json::quote;
use crate::support;
use wear_ir::Program;

/// Defines `wear_instantiate(source, options)`; its last line exports the function.
pub const LOADER: &str = include_str!("../../../runtime/js/wasm_loader.js");

/// Where the module gets the wasm code from.
pub enum Source {
    /// A file next to the module.
    Neighbour(String),
    /// Part of the module text.
    Embedded(Vec<u8>),
}

/// Text of an ES module that runs the program, or that exports the functions of a library.
pub fn module(glue: Option<&str>, source: &Source, program: &Program, lib: bool) -> String {
    let source = match source {
        Source::Neighbour(name) => format!("new URL({}, import.meta.url)", quote(name)),
        Source::Embedded(data) => format!("\"data:application/wasm;base64,{}\"", build::base64(data)),
    };
    let loader = LOADER.trim_end();
    let loader = loader.rsplit_once('\n').filter(|(_, last)| last.starts_with("export ")).map_or(loader, |(text, _)| text);
    let mut options = String::new();
    if let Some(glue) = glue {
        options += &format!("glue: {}, ", glue.trim());
    }
    if lib {
        options += "library: true, ";
    }
    let mut out = format!(
        "{loader}\n\nconst wear_app = await wear_instantiate({source}, {{ {options}}});\nwear_app.run();\n"
    );
    if lib {
        // Every name can be exported this way, also reserved words.
        for (i, name) in program.funcs.iter().filter_map(|f| f.export.as_ref()).enumerate() {
            let key = quote(name);
            out += &format!("const wear_export_{i} = wear_app.exports[{key}];\nexport {{ wear_export_{i} as {name} }};\n");
        }
    }
    // `extern js` functions of standard modules use their support code.
    support::prepend_js(out, &program.std_modules)
}
