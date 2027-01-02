//! Native and JavaScript support code of standard modules.
//!
//! A module `std/<name>.wr` may need code that cannot be written in WeaR. When a program imports the
//! module, its C part is appended to the C translation unit and its JavaScript part is put in front
//! of the generated ES module.

/// Support files of one standard module.
pub struct Support {
    pub module: &'static str,
    /// `runtime/c/<module>_native.c`
    pub c: Option<&'static str>,
    /// `runtime/js/<module>.js`
    pub js: Option<&'static str>,
    /// Extra linker arguments per operating system.
    pub linux: &'static [&'static str],
    pub macos: &'static [&'static str],
    pub windows: &'static [&'static str],
}

/// One entry per module with support code.
pub static MODULES: &[Support] = &[
    Support {
        module: "game",
        c: Some(include_str!("../../../runtime/c/game_native.c")),
        js: Some(include_str!("../../../runtime/js/game.js")),
        // SDL2, user32 and friends are opened at run time, so building a game needs no extra libraries.
        linux: &["-ldl", "-lm"],
        macos: &[],
        windows: &[],
    },
    Support {
        module: "gpu",
        c: None,
        js: Some(include_str!("../../../runtime/js/gpu.js")),
        linux: &[],
        macos: &[],
        windows: &[],
    },
    Support {
        module: "http",
        c: Some(include_str!("../../../runtime/c/http_native.c")),
        js: Some(include_str!("../../../runtime/js/http.js")),
        linux: &[],
        macos: &[],
        windows: &["-lws2_32"],
    },
    Support {
        module: "asyncio",
        c: None,
        js: Some(include_str!("../../../runtime/js/asyncio.js")),
        linux: &[],
        macos: &[],
        windows: &[],
    },
    Support {
        module: "_host",
        c: Some(include_str!("../../../runtime/c/_host_native.c")),
        js: Some(include_str!("../../../runtime/js/_host.js")),
        linux: &[],
        macos: &[],
        windows: &[],
    },
    Support {
        module: "_process",
        c: Some(include_str!("../../../runtime/c/_process_native.c")),
        js: None,
        linux: &[],
        macos: &[],
        windows: &[],
    },
    Support {
        module: "time",
        c: Some(include_str!("../../../runtime/c/time_native.c")),
        js: None,
        linux: &[],
        macos: &[],
        windows: &[],
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Linux,
    Macos,
    Windows,
}

impl Os {
    pub fn host() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Macos
        } else {
            Os::Linux
        }
    }
}

fn used<'a>(table: &'a [Support], modules: &'a [String]) -> impl Iterator<Item = &'a Support> {
    table.iter().filter(|s| modules.iter().any(|m| m == s.module))
}

/// The C unit followed by the native part of every module in `modules`.
pub fn append_c(source: String, modules: &[String]) -> String {
    append_c_from(MODULES, source, modules)
}

fn append_c_from(table: &[Support], mut source: String, modules: &[String]) -> String {
    for (support, code) in used(table, modules).filter_map(|s| Some((s, s.c?))) {
        source.push_str(&format!("\n/* ---- module {} ---- */\n{code}\n", support.module));
    }
    source
}

/// The ES module with the JavaScript part of every module in `modules` in front.
pub fn prepend_js(code: String, modules: &[String]) -> String {
    prepend_js_from(MODULES, code, modules)
}

fn prepend_js_from(table: &[Support], code: String, modules: &[String]) -> String {
    let mut out = String::new();
    for (support, js) in used(table, modules).filter_map(|s| Some((s, s.js?))) {
        out.push_str(&format!("// ---- module {} ----\n{js}\n", support.module));
    }
    out + &code
}

pub fn link_args(modules: &[String], os: Os) -> Vec<String> {
    used(MODULES, modules)
        .flat_map(|s| match os {
            Os::Linux => s.linux,
            Os::Macos => s.macos,
            Os::Windows => s.windows,
        })
        .map(|arg| arg.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &[Support] = &[
        Support { module: "game", c: Some("int g;"), js: Some("let g;"), linux: &[], macos: &[], windows: &[] },
        Support { module: "web", c: None, js: Some("let w;"), linux: &[], macos: &[], windows: &[] },
    ];

    #[test]
    fn only_imported_modules_are_added() {
        let modules = ["web".to_string(), "math".to_string()];
        assert_eq!(append_c_from(TABLE, "int main;".into(), &modules), "int main;");
        assert_eq!(prepend_js_from(TABLE, "main();".into(), &modules), "// ---- module web ----\nlet w;\nmain();");
        let all = ["web".to_string(), "game".to_string()];
        assert!(append_c_from(TABLE, "int main;".into(), &all).contains("int g;"));
        assert!(prepend_js_from(TABLE, "main();".into(), &[]) == "main();");
    }
}
