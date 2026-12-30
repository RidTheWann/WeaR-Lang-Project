//! One self-contained HTML page per program.

use crate::args::{Mode, Opts};
use crate::front::Unit;
use crate::serve::escape_html;
use crate::{build, run, wasm};

/// Shows what the program prints and has a canvas for games.
const SHELL: &str = include_str!("../../../runtime/js/shell.html");

pub fn page(unit: &Unit, mode: Mode, opts: &Opts) -> Result<String, i32> {
    let program = unit.program()?;
    let script = if opts.wasm {
        let (binary, glue) = run::wasm_binary(unit, mode, opts)?;
        let data = std::fs::read(&binary).map_err(|e| {
            let path = binary.display();
            crate::ui::error(&crate::ui::tr!("cannot read {path}: {e}", "tidak bisa membaca {path}: {e}"));
            crate::front::EXIT_COMPILE_ERROR
        })?;
        wasm::module(glue.as_deref(), &wasm::Source::Embedded(data), program, false)
    } else {
        build::emit_js(program, &unit.map, false).code
    };
    let title = unit.inputs.first().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned());
    Ok(fill(SHELL, &title.unwrap_or_default(), &script))
}

fn fill(shell: &str, title: &str, script: &str) -> String {
    // The title comes first: the program may contain the text of a placeholder.
    let shell = shell.replace("{{TITLE}}", &escape_html(title));
    match shell.split_once("{{SCRIPT}}") {
        Some((before, after)) => format!("{before}{}{after}", inline_script(script)),
        None => shell,
    }
}

/// Inside a page, `</script` ends the program, and `<!--` changes how the rest is read. In correct code
/// both occur only in strings, templates, regular expressions and comments, where `\x3C` means `<`.
fn inline_script(code: &str) -> String {
    let mut out = String::with_capacity(code.len() + 64);
    let mut rest = code;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        let end_tag = tail.get(..7).is_some_and(|t| t.eq_ignore_ascii_case("/script"));
        out.push_str(if end_tag || tail.starts_with("!--") { "\\x3C" } else { "<" });
        rest = tail;
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_has_the_placeholders() {
        assert!(SHELL.contains("{{TITLE}}"));
        assert_eq!(SHELL.matches("{{SCRIPT}}").count(), 1);
    }

    #[test]
    fn programs_cannot_break_out_of_the_page() {
        let page = fill("<title>{{TITLE}}</title><script>{{SCRIPT}}</script>", "a<b", "x = \"</SCRIPT><!--{{TITLE}}é</s\" + (1 < 2);");
        assert_eq!(page, "<title>a&lt;b</title><script>x = \"\\x3C/SCRIPT>\\x3C!--{{TITLE}}é</s\" + (1 < 2);</script>");
    }
}
