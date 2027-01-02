//! Parses the standard library, so that the compiler need not do it again for every program, see `wear_syntax::pack`.

use std::path::{Path, PathBuf};
use wear_syntax::diag::Lang;
use wear_syntax::pack::pack;
use wear_syntax::scan::Facts;
use wear_syntax::source::SourceMap;
use wear_syntax::{parse_module, ParseOptions};

fn main() {
    let folder = |name| PathBuf::from(std::env::var_os(name).expect("cargo sets it"));
    let (root, out) = (folder("CARGO_MANIFEST_DIR").join("../../std"), folder("OUT_DIR"));
    println!("cargo:rerun-if-changed={}", root.display());
    let mut names = vec![];
    modules(&root, "", &mut names);
    names.sort_by_key(|n| (n != "prelude", n.clone()));
    let mut code = format!("static STD: [Packed; {}] = [\n", names.len());
    let mut map = SourceMap::new();
    for (i, name) in names.iter().enumerate() {
        let text = std::fs::read_to_string(root.join(format!("{name}.wr"))).expect("the library can be read");
        let file = map.add(format!("std/{name}.wr"), text);
        let (module, diags) = parse_module(&map, file, &ParseOptions::default());
        if !diags.is_empty() {
            panic!("{}", diags.iter().map(|d| d.render(&map, Lang::En, false)).collect::<String>());
        }
        let facts = Facts::of(&module.body, &map.file(file).text);
        std::fs::write(out.join(format!("{i}.tree")), pack(&(facts, module.body), file)).expect("the result can be written");
        code += &format!(
            "    Packed::new({name:?}, include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../std/{name}.wr\")), \
             include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{i}.tree\"))),\n"
        );
    }
    std::fs::write(out.join("std.rs"), code + "];\n").expect("the result can be written");
}

/// Names of the modules in a folder and the folders in it: `os/path` for `os.path`.
fn modules(folder: &Path, before: &str, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(folder).expect("the folder of the library") {
        let path = entry.expect("a file of the library").path();
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        if path.is_dir() {
            modules(&path, &format!("{before}{name}/"), out);
        } else if path.extension().is_some_and(|e| e == "wr") {
            out.push(format!("{before}{name}"));
        }
    }
}
