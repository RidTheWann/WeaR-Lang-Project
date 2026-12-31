//! Finding and driving external tools: C compilers, wasm clang, JavaScript engines.

use crate::proc;
use crate::support::Os;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Looks a program up in PATH, or takes it as a path when it contains a separator.
pub fn find_program(name: &str) -> Option<PathBuf> {
    let is_program = |p: &Path| {
        let Ok(meta) = p.metadata() else { return false };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            meta.is_file() && meta.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        meta.is_file()
    };
    let candidates = |base: PathBuf| -> Vec<PathBuf> {
        if cfg!(windows) && base.extension().is_none() {
            ["exe", "cmd", "bat"].iter().map(|ext| base.with_extension(ext)).collect()
        } else {
            vec![base]
        }
    };
    if name.contains('/') || (cfg!(windows) && name.contains('\\')) {
        return candidates(PathBuf::from(name)).into_iter().find(|p| is_program(p));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).flat_map(|dir| candidates(dir.join(name))).find(|p| is_program(p))
}

/// Text that changes when the program is replaced by another version. Asking for `--version` would
/// cost more than starting a cached program.
pub fn fingerprint(program: &Path) -> String {
    let real = program.canonicalize().unwrap_or_else(|_| program.to_path_buf());
    let Ok(meta) = real.metadata() else { return real.display().to_string() };
    let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    format!("{}|{}|{}", real.display(), meta.len(), modified.unwrap_or_default().as_nanos())
}

/// First line of `<program> --version`.
pub fn version_line(program: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    let got = proc::capture(cmd, b"", Duration::from_secs(20)).ok()?;
    got.out().lines().next().map(|l| l.trim().to_string()).filter(|l| got.code == Some(0) && !l.is_empty())
}

// -------------------------------------------------------------- C compilers

#[derive(Clone, Debug)]
pub struct Cc {
    pub program: PathBuf,
    /// Arguments that select the compiler and target (`cc -target x86_64-windows-gnu` for zig).
    pub prefix: Vec<String>,
    pub is_gcc: bool,
    /// Known to accept options that only clang has. False for a `cc` of unknown origin.
    pub is_clang: bool,
    pub os: Os,
    /// Compiles for another system than this one.
    pub cross: bool,
    /// clang that uses the linker and the C library of Visual Studio.
    pub is_msvc: bool,
}

impl Cc {
    fn new(program: PathBuf, prefix: &[&str], os: Os, cross: bool) -> Cc {
        // `cc` is usually a link to one of the two; the file it leads to tells which.
        let real = program.canonicalize().unwrap_or_else(|_| program.clone());
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let is_gcc = prefix.is_empty()
            && (name(&real).contains("gcc") || name(&program).contains("gcc"))
            && !(cfg!(target_os = "macos") && !cross);
        let is_clang = !is_gcc && (!prefix.is_empty() || name(&real).contains("clang") || cfg!(target_os = "macos"));
        let is_msvc = cfg!(windows) && !cross && !is_gcc && version_line(&program, &["-dumpmachine"]).is_some_and(|t| t.contains("msvc"));
        Cc { program, prefix: prefix.iter().map(|s| s.to_string()).collect(), is_gcc, is_clang, os, cross, is_msvc }
    }

    pub fn command(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.prefix);
        cmd
    }

    pub fn fingerprint(&self) -> String {
        format!("{}|{}", fingerprint(&self.program), self.prefix.join(" "))
    }
}

/// Which of the usual compilers is taken. On Windows gcc is MinGW, which brings all it needs along, while clang
/// needs Visual Studio.
const NATIVE: [&str; 3] = if cfg!(windows) { ["gcc", "clang", "cc"] } else { ["clang", "gcc", "cc"] };

/// The C compiler for this machine: `--cc`, `WEAR_CC`, `CC`, then clang, gcc, cc, zig.
pub fn native_cc(requested: Option<&str>) -> Option<Cc> {
    let host = |p: PathBuf| Cc::new(p, &[], Os::host(), false);
    if let Some(name) = requested {
        return find_program(name).map(host);
    }
    let from_env = ["WEAR_CC", "CC"].iter().filter_map(|v| std::env::var(v).ok()).find_map(|v| find_program(&v));
    from_env
        .or_else(|| NATIVE.iter().find_map(|n| find_program(n)))
        .map(host)
        .or_else(|| find_program("zig").map(|p| Cc::new(p, &["cc"], Os::host(), false)))
}

/// Names accepted by `--target` for another operating system.
pub const SYSTEMS: &[(&str, Os, &[&str], &str)] = &[
    ("windows", Os::Windows, &["x86_64-w64-mingw32-gcc", "x86_64-w64-mingw32-clang"], "x86_64-windows-gnu"),
    ("linux", Os::Linux, &["x86_64-linux-musl-gcc", "x86_64-linux-gnu-gcc"], "x86_64-linux-musl"),
    ("linux-arm64", Os::Linux, &["aarch64-linux-gnu-gcc", "aarch64-linux-musl-gcc"], "aarch64-linux-musl"),
    ("macos", Os::Macos, &["arm64-apple-darwin-clang", "o64-clang"], "aarch64-macos"),
    ("macos-x64", Os::Macos, &["x86_64-apple-darwin-clang"], "x86_64-macos"),
];

/// The C compiler for the system called `name` in [`SYSTEMS`].
pub fn system_cc(name: &str, requested: Option<&str>) -> Option<Cc> {
    let (_, os, compilers, triple) = SYSTEMS.iter().find(|s| s.0 == name)?;
    let is_host = match name {
        "windows" => cfg!(windows),
        "linux" => cfg!(all(target_os = "linux", target_arch = "x86_64")),
        "linux-arm64" => cfg!(all(target_os = "linux", target_arch = "aarch64")),
        "macos" => cfg!(all(target_os = "macos", target_arch = "aarch64")),
        _ => cfg!(all(target_os = "macos", target_arch = "x86_64")),
    };
    if is_host {
        return native_cc(requested);
    }
    if let Some(name) = requested {
        return find_program(name).map(|p| Cc::new(p, &[], *os, true));
    }
    compilers
        .iter()
        .find_map(|n| find_program(n))
        .map(|p| Cc::new(p, &[], *os, true))
        .or_else(|| find_program("zig").map(|p| Cc::new(p, &["cc", "-target", triple], *os, true)))
}

/// A clang that can produce wasm32. Apple's clang cannot, so several candidates are asked.
pub fn wasm_cc(requested: Option<&str>) -> Option<Cc> {
    let wrap = |p: PathBuf| Cc::new(p, &["--target=wasm32-unknown-unknown"], Os::Linux, true);
    if let Some(name) = requested {
        return find_program(name).map(wrap);
    }
    let mut names = vec!["clang".to_string()];
    names.extend((14..=24).rev().map(|v| format!("clang-{v}")));
    for brew in ["/opt/homebrew/opt", "/usr/local/opt"] {
        let versions = (14..=24).rev().map(|v| format!("{brew}/llvm@{v}/bin/clang"));
        names.extend([format!("{brew}/llvm/bin/clang")].into_iter().chain(versions));
    }
    let env = std::env::var("WEAR_WASM_CC").ok();
    env.into_iter()
        .chain(names)
        .filter_map(|n| find_program(&n))
        .find(|p| {
            let mut cmd = Command::new(p);
            cmd.arg("--print-targets");
            proc::capture(cmd, b"", Duration::from_secs(20)).is_ok_and(|got| got.out().contains("wasm32"))
        })
        .map(wrap)
}

// ------------------------------------------------------- JavaScript engines

#[derive(Clone, Debug)]
pub struct JsEngine {
    pub name: &'static str,
    pub program: PathBuf,
    args: Vec<String>,
}

impl JsEngine {
    /// Command that runs the ES module `file`; program arguments can be added after it.
    pub fn command(&self, file: &Path) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.args).arg(file);
        cmd
    }

    /// For modules that load WebAssembly: Node would run a loop in code that is called only once, such
    /// as the top level of a program, in its quick and unoptimised form until the end.
    pub fn for_wasm(mut self) -> JsEngine {
        if self.name == "node" {
            self.args.push("--no-liftoff".into());
        }
        self
    }
}

pub fn js_engine() -> Option<JsEngine> {
    let find = |name: &'static str, args: Vec<String>| {
        find_program(name).map(|program| JsEngine { name, program, args })
    };
    find("node", node_stack_args())
        .or_else(|| find("bun", vec![]))
        .or_else(|| find("deno", ["run", "-A", "--quiet"].map(String::from).to_vec()))
}

/// Node limits recursion to about 1 MB of stack although the system usually provides 8 MB. Raising
/// the limit above the real size would crash, so it is only done when the size is known.
fn node_stack_args() -> Vec<String> {
    let limits = std::fs::read_to_string("/proc/self/limits").unwrap_or_default();
    let soft = limits.lines().find_map(|l| l.strip_prefix("Max stack size")?.split_whitespace().next());
    let bytes = match soft {
        Some("unlimited") => u64::MAX,
        Some(n) => n.parse().unwrap_or(0),
        None => 0,
    };
    if bytes >= 8 << 20 { vec!["--stack-size=5800".into()] } else { vec![] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_programs_in_path() {
        assert!(find_program("surely-not-a-program-name").is_none());
        assert!(find_program("/").is_none());
        if cfg!(unix) {
            let sh = find_program("sh").expect("every unix has sh");
            assert!(sh.is_absolute());
            assert!(fingerprint(&sh).contains('|'));
        }
    }
}
