//! Prints the diagnostics and the IR of a program: `cargo run -p wear-sema --example sema file.wr`.

use wear_sema::{compile, Loader, Options, Target};
use wear_syntax::diag::Lang;
use wear_syntax::source::SourceMap;

struct Disk;

impl Loader for Disk {
    fn load(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
}

fn main() {
    let mut target = Target::Native;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--js" => target = Target::Js,
            "--wasm" => target = Target::Wasm,
            path => {
                let text = match std::fs::read_to_string(path) {
                    Ok(t) => t,
                    Err(e) => {
                        eprintln!("{path}: {e}");
                        continue;
                    }
                };
                let mut map = SourceMap::default();
                let main = map.add(path.to_string(), text);
                let options = Options { target, dialect: None, strict: false, tests: Default::default() };
                let diags = match compile(&mut map, main, &Disk, &options) {
                    Ok(out) => {
                        println!("{}", out.program.dump());
                        out.warnings
                    }
                    Err(d) => d,
                };
                for d in diags {
                    eprint!("{}", d.render(&map, Lang::En, false));
                }
            }
        }
    }
}
