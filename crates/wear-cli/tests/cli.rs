//! End-to-end tests of the command line interface.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// A temporary directory that is removed at the end of the test.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("wear-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }
    fn wear(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_wear"));
        cmd.args(args).current_dir(&self.0).env_remove("WEAR_LANG").env("LC_ALL", "C").env("NO_COLOR", "1");
        cmd
    }
    fn run(&self, args: &[&str]) -> Output {
        self.wear(args).stdin(Stdio::null()).output().unwrap()
    }
    /// Runs successfully and returns stdout.
    fn ok(&self, args: &[&str]) -> String {
        let got = self.run(args);
        assert!(got.status.success(), "wear {args:?}: {:?}\n{}", got.status, text(&got.stderr));
        text(&got.stdout)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Kills the process when the test ends, also when it fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn has(program: &str) -> bool {
    Command::new(program).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

fn has_cc() -> bool {
    has("clang") || has("gcc") || has("cc")
}

fn has_wasm() -> bool {
    has("node")
        && has("wasm-ld")
        && Command::new("clang").arg("--print-targets").output().is_ok_and(|o| text(&o.stdout).contains("wasm32"))
}

const HELLO: &str = "try: name = input()\nexcept EOFError: name = \"\"\nprint(f\"hi {name}\", args())\nif name == \"\": exit(3)\n";

#[test]
fn run_passes_input_arguments_and_status() {
    let dir = Dir::new("run");
    dir.write("a.wr", HELLO);
    let mut targets = vec![];
    if has_cc() {
        targets.push("native");
    }
    if has("node") {
        targets.push("js");
    }
    if has_wasm() {
        targets.push("wasm");
    }
    for target in targets {
        let mut child = dir
            .wear(&["run", "--target", target, "a.wr", "x", "--y"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all("Budi\n".as_bytes()).unwrap();
        let got = child.wait_with_output().unwrap();
        assert_eq!(text(&got.stdout), "hi Budi ['x', '--y']\n", "{target}");
        assert_eq!(got.status.code(), Some(0), "{target}");
        let got = dir.run(&["--target", target, "a.wr"]);
        assert_eq!(got.status.code(), Some(3), "{target}: {}", text(&got.stderr));
    }
}

/// As with `python3 file.py -v`: options behind the file name are for the program, also those that wear has.
#[test]
fn options_after_the_file_belong_to_the_program() {
    if !has_cc() && !has("node") {
        return;
    }
    let dir = Dir::new("arguments");
    dir.write("a.wr", "import sys\nprint(sys.argv[1:])\n");
    for (args, shown) in [
        (&["a.wr", "-l", "file.txt"][..], "['-l', 'file.txt']\n"),
        (&["run", "a.wr", "-q", "-v", "--debug", "--help", "x"], "['-q', '-v', '--debug', '--help', 'x']\n"),
        (&["run", "a.wr", "--", "--target", "x", "--"], "['--target', 'x', '--']\n"),
        (&["--debug", "a.wr", "--release"], "['--release']\n"),
    ] {
        let got = dir.run(args);
        assert_eq!((text(&got.stdout).as_str(), text(&got.stderr).as_str()), (shown, ""), "{args:?}");
    }
    dir.write("b.wr", "print(1)\n");
    let got = dir.run(&["run", "b.wr", "--release", "x"]);
    assert_eq!(text(&got.stdout), "1\n");
    assert!(text(&got.stderr).contains("--release went to the program"), "{}", text(&got.stderr));
    assert_eq!(text(&dir.run(&["run", "b.wr", "x"]).stderr), "");
    dir.write("test.wr", "import unittest\nclass T(unittest.TestCase):\n    def test_a(self): self.assertEqual(1, 1)\nunittest.main()\n");
    let got = dir.run(&["run", "test.wr", "-v"]);
    assert!(text(&got.stderr).contains("test_a") && got.status.success(), "{}", text(&got.stderr));
    for command in ["run", "watch", "bench", "build"] {
        assert!(dir.ok(&[command, "--help"]).contains("usage:"), "{command}");
    }
}

/// The cache must notice changes in everything that the C compiler reads.
#[test]
fn changed_c_files_and_libraries_are_compiled_again() {
    if !cfg!(target_os = "linux") || !has("cc") || !has("ar") {
        return;
    }
    let dir = Dir::new("stale");
    dir.write("a.wr", "extern c def triple(x: int) -> int\nprint(triple(10))\n");
    dir.write("helper.c", "#include \"factor.h\"\nlong long triple(long long x) { return FACTOR * x; }\n");
    let library = || {
        for (tool, args) in [("cc", &["-c", "helper.c", "-o", "helper.o"][..]), ("ar", &["rc", "libhelper.a", "helper.o"])] {
            assert!(Command::new(tool).args(args).current_dir(&dir.0).status().unwrap().success());
        }
    };
    for factor in ["3", "4"] {
        dir.write("factor.h", &format!("#define FACTOR {factor}\n"));
        assert_eq!(dir.ok(&["run", "--cflags", "helper.c", "a.wr"]), format!("{factor}0\n"));
        library();
        assert_eq!(dir.ok(&["run", "-l", "helper", "--cflags", "-L.", "a.wr"]), format!("{factor}0\n"));
    }
}

#[test]
fn wrong_usage_is_status_2() {
    let dir = Dir::new("usage");
    dir.write("a.wr", "print(1)\n");
    for (args, needle) in [
        (&["frobnicate"][..], "unknown command"),
        (&["buidl", "a.wr"], "did you mean 'build'"),
        (&["build"], "usage"),
        (&["check"], "main.wr"),
        (&["build", "--msg", "id"], "pemakaian: wear build"),
        (&["build", "a.wr", "b.wr"], "unexpected argument 'b.wr'"),
        (&["build", "a.wr", "--target", "amiga"], "unknown target"),
        (&["build", "a.wr", "--relase"], "--release"),
        (&["build", "a.wr", "-o", "a.wr", "--target", "js"], "overwrite"),
        (&["build", "a.wr", "-o", "no/such/dir/x", "--target", "js"], "does not exist"),
        (&["run"], "which file"),
        (&["run", "--target"], "needs a value"),
        (&["--release", "build", "a.wr"], "options go after the command"),
        (&["translate", "a.wr", "--to", "klingon"], "unknown language"),
        (&["--lang", "klingon", "run", "a.wr"], "unknown dialect"),
        (&["--msg", "xx", "help"], "en or id"),
    ] {
        let got = dir.run(args);
        assert_eq!(got.status.code(), Some(2), "{args:?}: {}", text(&got.stderr));
        assert!(text(&got.stderr).contains(needle), "{args:?}: {}", text(&got.stderr));
    }
}

#[test]
fn compile_errors_are_status_1() {
    let dir = Dir::new("errors");
    dir.write("bad.wr", "x = 1\nprint(y)\n");
    let got = dir.run(&["run", "bad.wr"]);
    assert_eq!(got.status.code(), Some(1));
    let shown = text(&got.stderr);
    assert!(shown.starts_with("error: ") && shown.contains("bad.wr:2:7"), "{shown}");
    let got = dir.run(&["check", "bad.wr", "--json"]);
    assert_eq!(got.status.code(), Some(1));
    let json = text(&got.stdout);
    assert!(json.starts_with("{\"ok\":false") && json.contains("\"line\":2,\"col\":7"), "{json}");
    let got = dir.run(&["run", "missing.wr"]);
    assert_eq!(got.status.code(), Some(1));
    assert!(text(&got.stderr).contains("file not found: missing.wr"));
    dir.write("good.wr", "print(1)\n");
    assert_eq!(dir.ok(&["check", "good.wr"]), "no errors\n");
}

#[test]
fn an_unknown_name_is_one_error() {
    let dir = Dir::new("unknown");
    dir.write("a.wr", "print(width)\nprint(width + width)\nprint(height)\ny = width\n");
    let got = dir.run(&["check", "a.wr"]);
    let shown = text(&got.stderr);
    assert!(shown.contains("a.wr:1:7") && shown.contains("note: also in lines 2, 4\n"), "{shown}");
    assert!(shown.contains("unknown name `height`") && shown.ends_with("2 errors\n"), "{shown}");
    // Editors mark every place.
    let json = text(&dir.run(&["check", "a.wr", "--json"]).stdout);
    assert_eq!(json.matches("\"en\":\"unknown name").count(), 5, "{json}");
}

#[test]
fn exported_types_are_checked_for_every_c_target() {
    let dir = Dir::new("export");
    dir.write("lib.wr", "export def total(xs: list[int]) -> int: return sum(xs)\n");
    let all: [&[&str]; 3] = [&["--lib"], &["--target", "wasm"], &["--lib", "--target", "wasm"]];
    for &options in if has_wasm() { &all[..] } else { &all[..1] } {
        for (lang, word) in [("en", "error: "), ("id", "galat: ")] {
            let got = dir.run(&[&["build", "lib.wr", "--msg", lang], options].concat());
            let shown = text(&got.stderr);
            assert_eq!(got.status.code(), Some(1), "{options:?}: {shown}");
            assert!(shown.starts_with(word) && shown.contains("lib.wr:1:") && shown.contains("total"), "{options:?}: {shown}");
        }
    }
}

#[test]
fn messages_follow_the_language_settings() {
    let dir = Dir::new("lang");
    dir.write("en.wr", "print(missing_name)\n");
    dir.write("id.wr", "fungsi f(x):\n    kembalikan x\n\ncetak(tidak_ada)\n");
    let first = |cmd: &mut Command| text(&cmd.output().unwrap().stderr).lines().next().unwrap_or("").to_string();
    assert!(first(&mut dir.wear(&["check", "en.wr"])).starts_with("error: "));
    assert!(first(&mut dir.wear(&["check", "id.wr"])).starts_with("galat: "), "language of the program");
    assert!(first(&mut dir.wear(&["check", "id.wr", "--msg", "en"])).starts_with("error: "));
    assert!(first(dir.wear(&["check", "en.wr"]).env("WEAR_LANG", "id")).starts_with("galat: "));
    assert!(first(dir.wear(&["check", "en.wr"]).env("LC_ALL", "id_ID.UTF-8")).starts_with("galat: "));
    assert!(dir.ok(&["help"]).contains("usage:"));
    let help = dir.wear(&["help"]).env("WEAR_LANG", "id").output().unwrap();
    assert!(text(&help.stdout).contains("pemakaian:"));
}

#[test]
fn build_makes_files_for_every_target() {
    let dir = Dir::new("build");
    dir.write("app.wr", "print(6 * 7)\n");
    let run = |cmd: &mut Command| text(&cmd.current_dir(&dir.0).output().unwrap().stdout);
    dir.ok(&["build", "app.wr", "--target", "c"]);
    assert!(dir.read("app.c").contains("int main"));
    dir.ok(&["build", "app.wr", "--target", "web", "-o", "page.html"]);
    let page = dir.read("page.html");
    assert!(page.to_lowercase().starts_with("<!doctype html>") && !page.contains("src=\"http"), "{}", &page[..200.min(page.len())]);
    dir.ok(&["build", "app.wr", "--target", "js"]);
    if has("node") {
        assert_eq!(run(Command::new("node").arg("app.mjs")), "42\n");
    }
    if has_cc() {
        for options in [&[][..], &["--minimal"], &["--debug"], &["--native-cpu"]] {
            dir.ok(&[&["build", "app.wr", "-o", "app1"], options].concat());
            assert_eq!(run(&mut Command::new(dir.0.join("app1"))), "42\n", "{options:?}");
        }
    }
    if has_wasm() {
        dir.ok(&["build", "app.wr", "--target", "wasm", "-o", "w.wasm"]);
        assert!(dir.0.join("w.wasm").exists());
        assert_eq!(run(Command::new("node").arg("w.mjs")), "42\n");
        dir.ok(&["build", "app.wr", "--target", "web", "--wasm", "-o", "wasm.html"]);
        assert!(dir.read("wasm.html").contains("AGFzbQ"), "embedded wasm code");
    }
}

#[test]
fn libraries_can_be_used_from_c_and_javascript() {
    let dir = Dir::new("lib");
    dir.write("geo.wr", "export def area(w: float, h: float) -> float: return w * h\nexport def hello(name: str) -> str: return \"hi \" + name\n\
               seen: dict[str, list[str]] = {}\nexport def note(k: str, v: str) -> int:\n    if k not in seen: seen[k] = []\n    \
               seen[k].append(v)\n    return len(\"\".join(seen[k]))\n");
    if has("node") {
        dir.ok(&["build", "geo.wr", "--lib", "--target", "js"]);
        assert!(dir.read("geo.d.mts").contains("area"));
        dir.write("use.mjs", "import { area, hello } from './geo.mjs';\nconsole.log(area(2, 3.5), hello('é'));\n");
        let got = Command::new("node").arg("use.mjs").current_dir(&dir.0).output().unwrap();
        assert_eq!(text(&got.stdout), "7 hi é\n", "{}", text(&got.stderr));
    }
    if has_wasm() {
        dir.ok(&["build", "geo.wr", "--lib", "--target", "wasm", "-o", "geow.mjs"]);
        dir.write("usew.mjs", "import { area, hello } from './geow.mjs';\nconsole.log(area(2, 3.5), hello('é'));\n");
        let got = Command::new("node").arg("usew.mjs").current_dir(&dir.0).output().unwrap();
        assert_eq!(text(&got.stdout), "7 hi é\n", "{}", text(&got.stderr));
    }
    if has_wasm() {
        dir.write("taken.wr", "export def memory() -> int: return 1\n");
        let got = dir.run(&["build", "taken.wr", "--lib", "--target", "wasm"]);
        assert!(text(&got.stderr).contains("'memory' cannot be the name of an exported wasm function"), "{}", text(&got.stderr));
    }
    if cfg!(target_os = "linux") && has("cc") {
        dir.write(
            "use.c",
            "#include <stdio.h>\n#include \"geo.h\"\nint main(void) {\n  const char *s = hello(\"C\");\n  \
             printf(\"%g %s \", area(2, 3.5), s);\n  wr_free(s);\n  for (int i = 0; i < 100; i++) note(\"k\", \"some text\");\n  \
             printf(\"%d\\n\", (int)note(\"k\", \"\"));\n  return 0;\n}\n",
        );
        for cc in ["gcc", "clang"].into_iter().filter(|cc| has(cc)) {
            dir.ok(&["build", "geo.wr", "--lib", "--cc", cc]);
            let status = Command::new(cc)
                .args(["use.c", "-o", "use", "-L.", "-lgeo", "-Wl,-rpath,$ORIGIN"])
                .current_dir(&dir.0)
                .status()
                .unwrap();
            assert!(status.success());
            let got = Command::new(dir.0.join("use")).output().unwrap();
            assert_eq!(text(&got.stdout), "7 hi C 900\n", "{cc}");
        }
        if has("x86_64-w64-mingw32-gcc") {
            dir.ok(&["build", "geo.wr", "--lib", "--target", "windows"]);
            let dll = std::fs::read(dir.0.join("geo.dll")).unwrap();
            let names = |name: &str| dll.windows(name.len()).any(|w| w == name.as_bytes());
            assert!(names("geo.dll\0"), "programs look for a DLL under the name inside it");
        }
        dir.write("libx.wr", "export def log(x: float) -> float: return x\n");
        let got = dir.run(&["build", "libx.wr", "--lib"]);
        assert!(text(&got.stderr).contains("the C library already has a function with this name"), "{}", text(&got.stderr));
        dir.write("libx.wr", "export def logs(x: float) -> float: return x\n");
        dir.ok(&["build", "libx.wr", "--lib"]);
        assert!(dir.0.join("libx.h").exists());
    }
}

/// Names that JavaScript reserves, default values and `bytes` in libraries.
#[test]
fn declarations_are_valid_typescript() {
    if !has("node") {
        return;
    }
    let dir = Dir::new("dts");
    dir.write("words.wr", "struct Point:\n    x: int = 0\nexport def pick(value: int, default: int = 7) -> int: return value * 10 + default\n\
               export def delete(n: int) -> int: return n\n");
    let use_it = "import { pick, delete as del } from './words.mjs';\nconsole.log(pick(1), pick(1, 2), del(3));\n";
    dir.write("use.mjs", use_it);
    for target in ["js", "wasm"].into_iter().filter(|t| *t == "js" || has_wasm()) {
        dir.ok(&["build", "words.wr", "--lib", "--target", target]);
        let dts = dir.read("words.d.mts");
        for needle in [
            "/** Default values: default_ = 7 */\nexport function pick(value: number, default_?: number): number;",
            "declare function delete_(n: number): number;\nexport { delete_ as delete };",
        ] {
            assert!(dts.contains(needle), "{target}: {dts}");
        }
        let got = Command::new("node").arg("use.mjs").current_dir(&dir.0).output().unwrap();
        assert_eq!(text(&got.stdout), "17 12 3\n", "{target}: {}", text(&got.stderr));
    }
    dir.write("types.wr", "struct Point:\n    x: int = 0\nclass Map: pass\nexport def double(data: bytes) -> bytes: return data * 2\n\
               export def x(p: Point) -> int: return p.x\nexport def same(m: Map) -> Map: return m\n");
    dir.ok(&["build", "types.wr", "--lib", "--target", "js"]);
    let dts = dir.read("types.d.mts");
    for needle in ["double(data: Uint8Array | Iterable<number>): Uint8Array;", "interface Point {", "x(p: Point)", "same(m: Map_): Map_"] {
        assert!(dts.contains(needle), "{needle}: {dts}");
    }
    dir.write("types_use.mjs", "import { double } from './types.mjs';\nconsole.log(double(new Uint8Array([1, 255])));\n");
    let got = Command::new("node").arg("types_use.mjs").current_dir(&dir.0).output().unwrap();
    assert_eq!(text(&got.stdout), "Uint8Array(4) [ 1, 255, 1, 255 ]\n", "{}", text(&got.stderr));
    if has("tsc") {
        dir.write("a.ts", use_it);
        dir.write("b.ts", "import { x, same, type Point } from './types.mjs';\nconst p: Point = { x: 1 };\nx(p); same;\n");
        let options = ["--noEmit", "--strict", "--module", "nodenext", "--target", "es2022", "a.ts", "b.ts"];
        let got = Command::new("tsc").args(options).current_dir(&dir.0).output().unwrap();
        // Only the types of node are unknown.
        let errors: Vec<String> = text(&got.stdout).lines().filter(|l| !l.contains("'console'")).map(String::from).collect();
        assert!(errors.is_empty(), "{errors:?}");
    }
}

/// `--target c`: right with the options that people use.
#[test]
fn c_source_needs_no_special_options() {
    let dir = Dir::new("portable");
    dir.write(
        "wrap.wr",
        "def bigger(x: int) -> bool: return x + 1 > x\ndef small(x: i32) -> bool: return x * 2 > x\nprint(bigger(int(\"9223372036854775807\")), \
         small(i32(int(\"2147483647\"))), -int(\"-9223372036854775808\") < 0)\n",
    );
    let got = dir.run(&["build", "wrap.wr", "--target", "c"]);
    assert!(text(&got.stderr).contains("cc -O2 wrap.c -lm"), "{}", text(&got.stderr));
    assert!(dir.read("wrap.c").starts_with("/* cc -O2 wrap.c -lm */"));
    for cc in ["gcc", "clang"].into_iter().filter(|cc| cfg!(unix) && has(cc)) {
        assert!(Command::new(cc).args(["-O2", "wrap.c", "-o", "wrap", "-lm"]).current_dir(&dir.0).status().unwrap().success());
        let got = Command::new(dir.0.join("wrap")).output().unwrap();
        assert_eq!(text(&got.stdout), "false false true\n", "{cc}");
    }
}

#[test]
fn files_that_are_not_utf8_are_rejected_and_left_alone() {
    let dir = Dir::new("encoding");
    let latin1 = b"# caf\xe9\ndef f(): pass\n";
    std::fs::write(dir.0.join("old.wr"), latin1).unwrap();
    dir.write("main.wr", "import \"old.wr\"\nprint(1)\n");
    for args in [&["run", "old.wr"][..], &["check", "old.wr"], &["fmt", "old.wr"], &["translate", "old.wr", "--to", "id"], &["run", "main.wr"]] {
        let got = dir.run(args);
        assert_eq!(got.status.code(), Some(1), "{args:?}");
        let shown = text(&got.stderr);
        assert!(shown.contains("old.wr is not UTF-8 text (line 1)"), "{args:?}: {shown}");
    }
    assert_eq!(std::fs::read(dir.0.join("old.wr")).unwrap(), latin1, "the file must not change");
}

#[test]
fn fmt_check_and_translate() {
    let dir = Dir::new("fmt");
    dir.write("a.wr", "x=1\nif x>0:\n  print( x )\n");
    assert_eq!(dir.run(&["fmt", "--check", "a.wr"]).status.code(), Some(1));
    dir.ok(&["fmt", "a.wr"]);
    let formatted = dir.read("a.wr");
    assert_eq!(formatted, "x = 1\nif x > 0:\n    print(x)\n");
    dir.ok(&["fmt", "--check", "."]);
    let translated = dir.ok(&["translate", "a.wr", "--to", "id"]);
    assert!(translated.contains("jika x > 0:"), "{translated}");
    dir.ok(&["translate", "a.wr", "--to", "id", "-o", "b.wr"]);
    dir.ok(&["check", "b.wr"]);
}

#[test]
fn new_projects_run_in_both_languages() {
    let dir = Dir::new("new");
    dir.ok(&["new", "app"]);
    dir.ok(&["new", "aplikasi", "--msg", "id"]);
    assert_eq!(dir.run(&["new", "app"]).status.code(), Some(1), "must not overwrite");
    if has_cc() || has("node") {
        assert!(dir.ok(&["run", "app"]).starts_with("Hello, world!\n"));
        let got = dir.wear(&["run"]).current_dir(dir.0.join("aplikasi")).output().unwrap();
        assert!(text(&got.stdout).starts_with("Halo, dunia!\n"), "{}", text(&got.stderr));
    }
}

#[test]
fn check_and_build_use_the_project_entry_point() {
    let dir = Dir::new("entry");
    dir.ok(&["new", "app", "--msg", "id"]);
    assert_eq!(dir.ok(&["check", "app"]), "tidak ada galat\n");
    dir.ok(&["build", "app", "--target", "web"]);
    assert!(dir.read("main.html").contains("Halo"));
    let got = dir.run(&["build", "app", "--target", "js", "-o", "app/main.wr"]);
    assert_eq!(got.status.code(), Some(2));
    assert!(text(&got.stderr).contains("overwrite"));

    dir.write("main.wr", "import util\nprint(util.value())\n");
    dir.write("util.wr", "def value(): return 'from util'\n");
    dir.write("other.wr", "print(missing)\n");
    assert_eq!(dir.ok(&["check"]), "no errors\n");
    dir.ok(&["check", ".", "util.wr", "app"]);
    dir.ok(&["build", "--target", "js"]);
    assert!(dir.read("main.mjs").contains("from util"));
    dir.ok(&["build", ".", "--target", "js", "-o", "out.mjs"]);
    assert!(dir.read("out.mjs").contains("from util"));
}

#[test]
fn check_reports_each_missing_or_invalid_entry() {
    let dir = Dir::new("entries");
    std::fs::create_dir(dir.0.join("empty")).unwrap();
    dir.write("main.wr", "print(missing)\n");
    let got = dir.run(&["check", "--json"]);
    assert_eq!(got.status.code(), Some(1));
    assert!(text(&got.stdout).contains("\"file\":\"main.wr\""));
    let got = dir.run(&["check", "--json", "empty", "main.wr"]);
    let json = text(&got.stdout).replace("\\\\", "/");
    assert_eq!(got.status.code(), Some(1));
    assert!(json.contains("\"file\":\"empty/main.wr\"") && json.contains("\"file\":\"main.wr\""), "{json}");
    let got = dir.run(&["build", "empty", "--msg", "id"]);
    assert_eq!(got.status.code(), Some(1));
    let error = text(&got.stderr);
    assert!(error.contains("berkas tidak ditemukan") && error.contains("main.wr"), "{error}");
}

#[test]
fn repl_prints_only_new_output() {
    if !has("node") {
        return;
    }
    let dir = Dir::new("repl");
    let mut child = dir.wear(&["repl", "--msg", "en"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let session = "x = 20\nprint(\"once\")\ndef twice(n):\n    return n * 2\n\ntwice(x) + 2\nx = \"no\" +\nundefined_name\n\
                   xs = [1]\nxs.append(2)\nxs\nys = []\nz = none\ny = 1 - \"a\"\nys\nys.append(\"a\")\nys\nz = 2.5\nz\ndef twice(n):\n    return n * 3\n\ntwice(1)\n:quit\nprint(9)\n";
    child.stdin.take().unwrap().write_all(session.as_bytes()).unwrap();
    let got = child.wait_with_output().unwrap();
    assert_eq!(text(&got.stdout), "once\n42\n[1, 2]\n[]\n['a']\n2.5\n3\n", "{}", text(&got.stderr));
    let errors = text(&got.stderr);
    assert!(errors.contains("undefined_name") && errors.contains("<repl>:1:"), "{errors}");
    // The open types of earlier entries are no mistakes, and they do not hide others.
    assert!(!errors.contains("is not known") && errors.contains("y = 1 - \"a\""), "{errors}");
}

#[test]
fn bench_reports_times() {
    let dir = Dir::new("bench");
    dir.write("a.wr", "print(sum([1, 2, 3]))\n");
    if has_cc() || has("node") {
        let out = dir.ok(&["bench", "a.wr", "-n", "3"]);
        assert!(out.contains("3 runs") && out.contains("median"), "{out}");
    }
}

#[test]
fn tests_of_a_project() {
    if !has_cc() {
        return;
    }
    let dir = Dir::new("tests");
    std::fs::create_dir_all(dir.0.join("lib")).unwrap();
    dir.write("lib/sums.wr", "seen = [0]\ndef add(a, b): return a + b\ntest \"adds\":\n    seen[0] += 1\n    assert add(1, 2) == 3\ntest \"is alone\": assert seen == [0]\n");
    dir.write("plain.wr", "print(\"no tests here\")\n");
    let good = dir.ok(&["test"]);
    assert!(good.contains("lib/sums.wr  2 tests") || good.contains("lib\\sums.wr  2 tests"), "{good}");
    assert!(good.contains("2 passed") && !good.contains("plain"), "{good}");

    // The tests are not a part of the program, but they are checked.
    dir.write(
        "app.wr",
        "import asyncio\nprint(\"hello\")\ndef half(n): return n / 2\ntest \"wrong\": assert half(3) == 2\ndef test_right(): assert half(4) == 2\n\
         test \"waits\":\n    await asyncio.sleep(0.001)\ntest \"leaves\": exit(0)\nif __name__ == \"__main__\": print(\"main\")\n",
    );
    assert_eq!(dir.ok(&["run", "app.wr"]), "hello\nmain\n");
    let got = dir.run(&["test", "app.wr"]);
    let out = text(&got.stdout);
    assert_eq!(got.status.code(), Some(1), "{out}");
    for part in ["app.wr  4 tests", "wrong\n      hello\n", "assertion failed: half(3) == 2", "left:  1.5", "the program ended before the test did", "2 passed, 2 failed"] {
        assert!(out.contains(part), "{part}:\n{out}");
    }
    assert!(!out.contains("main") && !out.contains("test_right"), "{out}");
    let chosen = dir.ok(&["test", "-v", "right"]);
    assert!(chosen.contains("test_right") && chosen.contains("1 passed"), "{chosen}");
    if has("node") {
        let both = dir.ok(&["test", "--target", "native,js", "waits"]);
        assert!(both.contains("[native]") && both.contains("[js]") && both.contains("2 passed"), "{both}");
    }
    dir.write("bad.wr", "test \"typed\":\n    x: int = \"a\"\n");
    assert_eq!(dir.run(&["check", "bad.wr"]).status.code(), Some(1));
    assert_eq!(dir.run(&["run", "bad.wr"]).status.code(), Some(0));
    let got = dir.run(&["test", "bad.wr"]);
    assert!(text(&got.stdout).contains("cannot assign") && got.status.code() == Some(1), "{}", text(&got.stdout));
    assert_eq!(dir.run(&["test", "no such test"]).status.code(), Some(1));
}

/// What `wear test` says and its status; every time is `#`.
fn tested(dir: &Dir, args: &[&str]) -> (Option<i32>, String) {
    let got = dir.run(&[&["test"], args].concat());
    let words = text(&got.stdout).replace('\\', "/");
    let lines = words.lines().map(|line| match line.strip_suffix(" ms").and_then(|l| l.rsplit_once(' ')) {
        Some((before, _)) => format!("{before} # ms\n"),
        None => format!("{line}\n"),
    });
    (got.status.code(), lines.collect::<String>() + &text(&got.stderr))
}

#[test]
fn failed_asserts_show_why() {
    if !has_cc() {
        return;
    }
    let dir = Dir::new("asserts");
    dir.write(
        "why.wr",
        r#"def half(n): return n / 2
def rule(n: int): assert n < 3 and n > 0, f"n is {n}"
def fail() -> int: raise ValueError("no number")
class Box:
    name: str?
    def __init__(self, name: str?): self.name = name
test "both": assert half(3) == half(4)
test "text": assert half(3) == 2, "not half"
test "chain": assert 1 < half(6) < 3
test "any condition": rule(5)
test "in": assert half(4) in [half(2), 7]
test "type": assert type(half(3)) == int
test "none": assert Box("a").name is none
test "spaces": assert "  ".join(["a", "b"]) == "a   b"
test "lines":
    assert (["a", "b"]  # a remark
        |> "  ".join
        |> len) == 3
test "error": assert fail() == 3
test "caught":
    try: rule(9)
    except AssertionError as e: assert str(e) == "n is 8"
"#,
    );
    let (status, out) = tested(&dir, &["why.wr"]);
    let want = r#"✗ why.wr  11 tests, # ms
  ✗ both
      panic: assertion failed: half(3) == half(4)
        left:  1.5
        right: 2.0
        at why.wr:7
  ✗ text
      panic: assertion failed: not half
        half(3) == 2
        left:  1.5
        at why.wr:8
  ✗ chain
      panic: assertion failed: 1 < half(6) < 3
        half(6): 3.0
        at why.wr:9
  ✗ any condition
      error: AssertionError: n is 5
        n < 3 and n > 0
        at why.wr:2
  ✗ in
      panic: assertion failed: half(4) in [half(2), 7]
        left:  2.0
        right: [1.0, 7.0]
        at why.wr:11
  ✗ type
      panic: assertion failed: type(half(3)) == int
        left:  float
        at why.wr:12
  ✗ none
      panic: assertion failed: Box("a").name is none
        left:  'a'
        at why.wr:13
  ✗ spaces
      panic: assertion failed: "  ".join(["a", "b"]) == "a   b"
        left:  'a  b'
        at why.wr:14
  ✗ lines
      panic: assertion failed: (["a", "b"] |> "  ".join |> len) == 3
        left:  4
        at why.wr:16
  ✗ error
      error: ValueError: no number
        at why.wr:3
  ✗ caught
      panic: assertion failed: str(e) == "n is 8"
        left:  'n is 9'
        at why.wr:22

0 passed, 11 failed in # ms
"#;
    assert_eq!((status, out.as_str()), (Some(1), want), "{out}");
}

/// What `wear test` adds to an `assert` changes nothing about the program.
#[test]
fn asserts_mean_the_same_in_tests() {
    if !has_cc() {
        return;
    }
    let dir = Dir::new("same");
    dir.write(
        "same.wr",
        r#"count = [0]
def bump() -> int:
    count[0] += 1
    return count[0]
def same(x): return x
def nothing(): pass
def fail() -> int: raise ValueError("x")
# Names that the report needs belong to the program here.
def repr(x: int) -> int: return x
def str(x: int) -> int: return x
class Shape: pass
class Circle(Shape):
    def __init__(self, r: int): self.r = r
def make() -> Shape: return Circle(2)
def area(c: Circle) -> int: return 3 * c.r
class File:
    opened = 0
    def __init__(self): File.opened += 1
    def __del__(self): File.opened -= 1
    def __eq__(self, o): return true
class Cat:
    def sound(self): return "meow"
class Cow:
    def sound(self): return "mooo"

def order():
    assert count[0] != bump()
    assert [bump()] != [bump()]
def types():
    assert type((1, 2)) == tuple and type(b"a") == bytes
    s = make()
    assert type(s) == Circle
    assert area(s) == 6
def objects():
    assert File() == File()
    assert File.opened == 0
def ranges(): assert same(5) in range(10 ** 12)
def values():
    for v in ((1, 2), (3, 4, 5)): assert same(v) == v
    for a in [Cat(), Cow()]: assert len(a.sound()) == 4
def nones():
    assert nothing() == none
    assert nothing() is none
    try: assert fail() == 3
    except ValueError: return
    assert false
def texts():
    try: assert same(1) == 2, "one is not two"
    except AssertionError as e: assert e.args == ("one is not two",)
def call_all():
    for f in [order, types, objects, ranges, values, nones, texts]: f()

test "order": order()
test "types": types()
test "objects": objects()
test "ranges": ranges()
test "values": values()
test "nones": nones()
test "texts": texts()
if __name__ == "__main__":
    call_all()
    print("the same")
"#,
    );
    assert_eq!(dir.ok(&["run", "same.wr"]), "the same\n");
    assert_eq!(tested(&dir, &["same.wr"]), (Some(0), "✓ same.wr  7 tests, # ms\n\n7 passed in # ms\n".to_string()));
}

#[test]
fn what_counts_as_a_test() {
    if !has_cc() {
        return;
    }
    let dir = Dir::new("counts");
    dir.write(
        "all.wr",
        r#"import functools, sys, unittest
from contextlib import contextmanager
def twice(f):
    @functools.wraps(f)
    def inner():
        f()
        f()
    return inner
@twice
def test_decorated(): assert 1 == 2
def test_star(*args): assert 1 == 3
def test_default(n=4): assert 1 == n
def test_needs(n): assert false
@contextmanager
def test_context(): yield 1
def test_steps():
    yield 1
    assert 1 == 5
test "steps":
    yield 1
    assert 1 == 6
test "a class of its own":
    class P:
        count = 5
        def __init__(self): self.x = P.count
    with test_context() as n: assert P().x == n + 4
test "writes and ends":
    print("a last word", file=sys.stderr)
    sys.exit(5)
test "ends like a test that has passed": sys.exit(86)
class TestAdd(unittest.TestCase):
    def test_add(self): self.assertEqual(1 + 2, 3)
    def test_wrong(self): self.assertEqual(1 + 2, 4)
class TestMore(TestAdd):
    def test_more(self): self.assertTrue(true)
if __name__ == "__main__": unittest.main()
"#,
    );
    let (status, out) = tested(&dir, &["-v"]);
    assert_eq!(status, Some(1), "{out}");
    for part in [
        "✗ all.wr  9 tests",
        "✗ test_decorated\n      error: AssertionError\n        1 == 2\n        at all.wr:10\n",
        "✗ test_star\n      panic: assertion failed: 1 == 3\n",
        "✗ test_default\n      panic: assertion failed: 1 == n\n        right: 4\n",
        "✗ test_steps\n      error: AssertionError\n        1 == 5\n",
        "✗ steps\n      error: AssertionError\n        1 == 6\n",
        "✓ a class of its own",
        "✗ writes and ends\n      a last word\n      the program ended with status 5\n",
        "✗ ends like a test that has passed\n      the program ended with status 86\n",
        "✗ unittest\n      ",
        "Ran 5 tests",
        "1 passed, 8 failed",
    ] {
        assert!(out.contains(part), "{part}:\n{out}");
    }
    // Some of the methods, all of a class, none at all
    let (status, out) = tested(&dir, &["-v", "all.wr", "TestAdd.test_add"]);
    assert_eq!((status, out.as_str()), (Some(0), "✓ all.wr  1 test, # ms\n  ✓ unittest TestAdd.test_add  # ms\n\n1 passed in # ms\n"));
    let (status, out) = tested(&dir, &["all.wr", "TestMore"]);
    assert!(status == Some(1) && out.contains("Ran 3 tests") && out.contains("FAIL: test_wrong"), "{out}");
    let (status, out) = tested(&dir, &["all.wr", "nothing like that"]);
    assert!(status == Some(1) && out.contains("no test matches"), "{out}");

    // Mistakes in a test that never runs, and in where it stands
    for (program, message) in [
        ("test \"a\":\n    return\n    missing(1)\n", "unknown function `missing`"),
        ("test \"a\"\n    pass\n", "expected `:` or `{` after the `test` line"),
        ("test f\"a {1}\":\n    pass\n", "the name of a test is a plain text without values"),
        ("class A:\n    test \"a\": pass\n", "a test stands at the top of a file, not inside something else"),
        ("def f(): return 1, 2\ntest \"a\": assert (f(), \"text\")\n", "this `assert` never fails"),
        ("test \"adds two\":\n    x: int = \"a\"\n", "cannot assign a value of type `str`"),
    ] {
        dir.write("wrong.wr", program);
        let (status, out) = tested(&dir, &["wrong.wr"]);
        let fails = !message.ends_with("never fails");
        assert!(out.contains(message) && (status == Some(1)) == fails && !out.contains("while compiling"), "{program}{out}");
    }
}

#[test]
fn tests_are_found_in_folders() {
    if !has_cc() {
        return;
    }
    let dir = Dir::new("folders");
    for folder in ["shop", "tests", "build", ".hidden"] {
        std::fs::create_dir_all(dir.0.join(folder)).unwrap();
    }
    dir.write("shop/prices.wr", "def price() -> int: return 10\n");
    // From the folder of the program, and from the one beside it
    dir.write("shop/cart.wr", "from shop.prices import price\ndef total() -> int: return 3 * price()\ntest \"three things\": assert total() == 30\n");
    dir.write("tests/cart_test.wr", "from shop.cart import total\ndef test_total(): assert total() == 30\n");
    for other in ["build/made.wr", ".hidden/own.wr"] {
        dir.write(other, "test \"foreign\": assert false\n");
    }
    dir.write("draft.wr", "def unfinished(:\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&dir.0, dir.0.join("shop/loop")).unwrap();
    let want = "✓ shop/cart.wr  1 test, # ms\n✓ tests/cart_test.wr  1 test, # ms\n\n2 passed in # ms\n";
    let note = "note: draft.wr has syntax errors and was not looked at\n";
    assert_eq!(tested(&dir, &[]), (Some(0), format!("{want}{note}")));
    assert!(tested(&dir, &["build"]).1.contains("✗ build/made.wr"));

    // With something that looks like a test, a mistake in the file is an error.
    dir.write("draft.wr", "def test_it(:\n");
    let (status, out) = tested(&dir, &[]);
    assert!(status == Some(1) && out.contains("✗ draft.wr\n  error: ") && out.contains("2 passed, 1 file with errors"), "{out}");
    std::fs::remove_file(dir.0.join("draft.wr")).unwrap();

    // Every file in its own language, also when it need not be compiled again
    dir.write("salah.wr", "uji \"salah\":\n    pastikan 1 + 1 == 3\nuji \"benar\": pastikan benar\n");
    let once = tested(&dir, &["salah.wr"]);
    assert!(once.1.contains("2 uji") && once.1.contains("1 lulus, 1 gagal dalam"), "{}", once.1);
    assert_eq!(tested(&dir, &["salah.wr"]), once);
    assert!(tested(&dir, &[]).1.contains("3 passed, 1 failed in"), "most files are in English");
}

/// A test that does not end, one that leaves a program behind, and one that the user interrupts.
#[cfg(unix)]
#[test]
fn tests_leave_nothing_behind() {
    if !has_cc() {
        return;
    }
    let dir = Dir::new("behind");
    dir.write(
        "slow.wr",
        "import os, subprocess, time\n\
         test \"loops\":\n    print(\"about to loop\")\n    while true: pass\n\
         test \"helper\":\n    subprocess.run(\"sleep 30 & echo $! > helper.txt\", shell=True)\n\
         test \"waits\":\n    with open(\"waits.txt\", \"w\") as f: f.write(str(os.getpid()))\n    while true: time.sleep(0.05)\n",
    );
    let gone = |file: &str| {
        let pid = dir.read(file).trim().to_string();
        let alive = || Command::new("kill").args(["-0", &pid]).stderr(Stdio::null()).status().unwrap().success();
        // Whoever takes care of it then needs a moment.
        (0..100).any(|_| !alive() || { std::thread::sleep(Duration::from_millis(20)); false })
    };
    let (status, out) = tested(&dir, &["--timeout", "1", "slow.wr", "loops"]);
    assert!(status == Some(1) && out.contains("about to loop\n      stopped: it ran for more than 1 s\n"), "{out}");
    let start = Instant::now();
    assert_eq!(tested(&dir, &["slow.wr", "helper"]).0, Some(0));
    assert!(start.elapsed() < Duration::from_secs(20) && gone("helper.txt"));
    for signal in ["-INT", "-TERM", "-HUP"] {
        let _ = std::fs::remove_file(dir.0.join("waits.txt"));
        let mut run = Running(dir.wear(&["test", "slow.wr", "waits"]).stdin(Stdio::null()).stdout(Stdio::null()).spawn().unwrap());
        let start = Instant::now();
        while std::fs::read_to_string(dir.0.join("waits.txt")).unwrap_or_default().is_empty() {
            assert!(start.elapsed() < Duration::from_secs(60), "the test does not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(Command::new("kill").args([signal, &run.0.id().to_string()]).status().unwrap().success());
        assert!(!run.0.wait().unwrap().success());
        assert!(gone("waits.txt"), "{signal}");
    }
}

#[test]
fn submodules_of_a_package_get_a_hint() {
    let dir = Dir::new("package");
    std::fs::create_dir_all(dir.0.join("pkg")).unwrap();
    dir.write("pkg/mod.wr", "def hello(): return 1\n");
    dir.write("pkg/util.wr", "def f(): return 2\n");
    dir.write("a.wr", "from pkg import hello, util\nprint(util.f())\n");
    let shown = text(&dir.run(&["check", "a.wr"]).stderr);
    assert!(shown.contains("write `import pkg.util as util`"), "{shown}");
    dir.write("a.wr", "from pkg import hello\nimport pkg.util as util\nprint(util.f() + hello())\n");
    dir.ok(&["check", "a.wr"]);
}

#[test]
fn emit_shows_the_stages() {
    let dir = Dir::new("emit");
    dir.write("a.wr", "print(6 * 7)\n");
    for (stage, needle) in [("--ast", "Binary"), ("--hir", ""), ("--c", "int main"), ("--js", "")] {
        let out = dir.ok(&["emit", stage, "a.wr"]);
        assert!(!out.is_empty() && out.contains(needle), "{stage}");
    }
}

fn get(port: u16, path: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) {
            write!(stream, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
            let mut reply = vec![];
            stream.read_to_end(&mut reply).unwrap();
            return text(&reply);
        }
        assert!(Instant::now() < deadline, "the server does not answer");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn serve_rebuilds_the_page() {
    let dir = Dir::new("serve");
    dir.write("a.wr", "print(\"first version\")\n");
    dir.write("data.txt", "beside");
    let port = 20000 + (std::process::id() % 20000) as u16;
    let _server = Running(
        dir.wear(&["serve", "a.wr", "--port", &port.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap(),
    );
    let page = get(port, "/");
    assert!(page.starts_with("HTTP/1.1 200") && page.contains("first version"), "{}", &page[..page.len().min(500)]);
    let stamp = get(port, "/__wear/stamp");
    dir.write("a.wr", "print(oops)\n");
    let page = get(port, "/");
    assert!(page.contains("Compile error") && page.contains("oops"), "{page}");
    assert_ne!(get(port, "/__wear/stamp"), stamp);
    assert!(get(port, "/data.txt").ends_with("beside"));
    assert!(get(port, "/../a.wr").starts_with("HTTP/1.1 404"));
}

#[test]
fn watch_runs_again_after_a_change() {
    if !has_cc() && !has("node") {
        return;
    }
    let dir = Dir::new("watch");
    dir.write("lib.wr", "def value(): return 1\n");
    dir.write("a.wr", "import \"lib.wr\"\nprint(\"value\", value())\n");
    let log = std::fs::File::create(dir.0.join("log")).unwrap();
    let _watch = Running(dir.wear(&["watch", "a.wr"]).stdout(log).stderr(Stdio::null()).spawn().unwrap());
    let wait_for = |needle: &str| {
        let deadline = Instant::now() + Duration::from_secs(40);
        while !dir.read("log").contains(needle) {
            assert!(Instant::now() < deadline, "no {needle:?} in {:?}", dir.read("log"));
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    wait_for("value 1");
    dir.write("lib.wr", "def value(): return 20\n");
    wait_for("value 20");
}

#[test]
fn language_server_session() {
    let dir = Dir::new("lsp");
    let uri = "file:///tmp/none/main.wr";
    let frame = |body: String| format!("Content-Length: {}\r\n\r\n{body}", body.len());
    let request = |id: u32, method: &str, params: &str| {
        frame(format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"{method}\",\"params\":{params}}}"))
    };
    let notify = |method: &str, params: &str| {
        frame(format!("{{\"jsonrpc\":\"2.0\",\"method\":\"{method}\",\"params\":{params}}}"))
    };
    let doc = format!("\"textDocument\":{{\"uri\":\"{uri}\"}}");
    let source = "class Dog:\\n    name: str\\n    def bark(self): print(self.name)\\n\\nd = Dog( \\\"Rex\\\" )\\nprint(d.nam)\\n@cache\\ndef twice(n: int) -> int:\\n    return n * 2\\n";
    let input = [
        request(1, "initialize", "{}"),
        notify("initialized", "{}"),
        notify("textDocument/didOpen", &format!("{{\"textDocument\":{{\"uri\":\"{uri}\",\"languageId\":\"wear\",\"version\":1,\"text\":\"{source}\"}}}}")),
        request(2, "textDocument/documentSymbol", &format!("{{{doc}}}")),
        request(3, "textDocument/hover", &format!("{{{doc},\"position\":{{\"line\":4,\"character\":5}}}}")),
        request(4, "textDocument/completion", &format!("{{{doc},\"position\":{{\"line\":5,\"character\":8}}}}")),
        request(5, "textDocument/formatting", &format!("{{{doc},\"options\":{{}}}}")),
        request(6, "textDocument/nonsense", "{}"),
        request(8, "textDocument/hover", &format!("{{{doc},\"position\":{{\"line\":7,\"character\":5}}}}")),
        request(7, "shutdown", "null"),
        notify("exit", "null"),
    ]
    .concat();
    let mut child = dir.wear(&["lsp", "--stdio"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let got = child.wait_with_output().unwrap();
    let out = text(&got.stdout);
    assert!(got.status.success(), "{out}");
    for needle in [
        "\"documentFormattingProvider\":true",
        "textDocument/publishDiagnostics",
        "\"start\":{\"line\":5,",
        "\"name\":\"bark\",\"kind\":6",
        "class Dog",
        "\"label\":\"name\"",
        "Dog(\\\"Rex\\\")",
        "-32601",
        "```wear\\ndef twice(n: int) -> int\\n```",
    ] {
        assert!(out.contains(needle), "{needle} is missing in {out}");
    }
}

/// Asks the language server about places in the first file, each marked with `|` in a copy of it, and returns the
/// answers. The other files are only on disk.
fn ask_server(dir: &Dir, files: &[(&str, &str)], questions: &[(&str, &str)]) -> Vec<String> {
    for (name, content) in files {
        dir.write(name, content);
    }
    let frame = |body: String| format!("Content-Length: {}\r\n\r\n{body}", body.len());
    let quoted = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n"));
    let path = dir.0.canonicalize().unwrap().join(files[0].0).to_string_lossy().replace('\\', "/");
    let uri = format!("file:///{}", path.trim_start_matches("//?/").trim_start_matches('/'));
    let mut input = frame("{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"initialize\",\"params\":{}}".into());
    for (i, (method, marked)) in questions.iter().enumerate() {
        let at = marked.find('|').unwrap();
        let (line, column) = (marked[..at].matches('\n').count(), at - marked[..at].rfind('\n').map_or(0, |n| n + 1));
        let document = format!("\"textDocument\":{{\"uri\":\"{uri}\",\"text\":{}}}", quoted(&marked.replacen('|', "", 1)));
        input += &frame(format!("{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{{document}}}}}"));
        input += &frame(format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":\"textDocument/{method}\",\"params\":{{{document},\"position\":{{\"line\":{line},\"character\":{column}}}}}}}",
            i + 1
        ));
    }
    let mut child = dir.wear(&["lsp"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = text(&child.wait_with_output().unwrap().stdout);
    let answer = |i: usize| out.split("Content-Length: ").find(|m| m.contains(&format!("\"id\":{i},"))).unwrap_or("").to_string();
    (1..=questions.len()).map(answer).collect()
}

#[test]
fn language_server_knows_scopes_and_types() {
    let dir = Dir::new("lsp_names");
    let util = "# Doubles a number.\ndef twice(n: int) -> int: return n * 2\n\nclass Shape:\n    name: str\n    def area(self) -> float: return 0.0\n";
    let main = "import math\nimport util\nfrom util import Shape, twice\nclass City:\n    name: str\ndef greet(name: str) -> str:\n    return \"Hi \" + name\ndef f(xs: list[Shape]) -> float:\n    jumlah = 0.0\n    for x in xs:\n        jumlah += x.area()\n    return jumlah\n";
    // Each question: the method, what follows `main`, what the answer must have and what it must not have.
    let cases: &[(&str, &str, &[&str], &[&str])] = &[
        ("completion", "math.|", &["\"sqrt\"", "\"pi\""], &["\"append\"", "\"name\""]),
        ("completion", "print(math.|", &["\"sqrt\""], &["\"append\""]),
        ("completion", "util.|", &["\"twice\"", "\"Shape\""], &["\"sqrt\"", "\"City\""]),
        ("completion", "Shape(\"a\").|", &["\"name\"", "\"area\""], &["\"append\""]),
        ("completion", "f([]).|", &["\"floor\""], &["\"append\"", "\"name\""]),
        ("completion", "\"a b\".split().|", &["\"append\""], &["\"upper\"", "\"name\""]),
        ("completion", "# a.|", &[], &["\"append\""]),
        ("completion", "def g(zebra: int):\n    |", &["\"zebra\"", "\"greet\"", "\"Shape\"", "\"while\""], &["\"jumlah\",\"kind\":6"]),
        ("hover", "print(math.sq|rt(2.0))", &["def sqrt(x: float) -> float"], &[]),
        ("hover", "print(twi|ce(2))", &["def twice(n: int) -> int\\n", "Doubles a number."], &["return"]),
        ("hover", "print(no|pe)", &["\"result\":null"], &[]),
        ("definition", "twi|ce(2)", &["util.wr", "\"line\":1,\"character\":4"], &[]),
        ("definition", "util.twi|ce(2)", &["util.wr", "\"line\":1,\"character\":4"], &[]),
        ("definition", "Shape(\"a\").na|me", &["util.wr", "\"line\":4,\"character\":4"], &[]),
        ("definition", "greet(na|me=\"b\")", &["main.wr", "\"line\":5,\"character\":10"], &[]),
        ("definition", "math.sq|rt(1.0)", &["\"result\":null"], &[]),
    ];
    let texts: Vec<(&str, String)> = cases.iter().map(|c| (c.0, format!("{main}{}\n", c.1))).collect();
    let mut questions: Vec<(&str, &str)> = texts.iter().map(|(m, t)| (*m, t.as_str())).collect();
    // The field `name` of `City` has nothing to do with the parameter, and `jumlah` is not `sum` here.
    let parameter = main.replace("\"Hi \" + name", "\"Hi \" + na|me");
    let local = main.replace("return jumlah", "return jum|lah");
    questions.extend([("definition", parameter.as_str()), ("hover", local.as_str())]);
    let answers = ask_server(&dir, &[("main.wr", main), ("util.wr", util)], &questions);
    for ((_, code, with, without), answer) in cases.iter().zip(&answers) {
        assert!(!answer.is_empty(), "{code}: no answer");
        with.iter().for_each(|w| assert!(answer.contains(w), "{code}: {w} is missing in {answer}"));
        without.iter().for_each(|w| assert!(!answer.contains(w), "{code}: {w} is too much in {answer}"));
    }
    let [.., parameter, local] = &answers[..] else { panic!() };
    assert!(parameter.contains("\"line\":5,\"character\":10"), "{parameter}");
    assert!(local.contains("jumlah = 0.0") && local.contains("`float`"), "{local}");
}

#[test]
fn language_server_knows_packages() {
    let dir = Dir::new("lsp_packages");
    std::fs::create_dir_all(dir.0.join("wear_modules/colors")).unwrap();
    std::fs::create_dir_all(dir.0.join("src")).unwrap();
    dir.write("wear.toml", "[package]\nname = \"app\"\n");
    dir.write("wear_modules/colors/mod.wr", "from colors.codes import code\n# Red text.\ndef red(s: str) -> str: return code() + s\n");
    dir.write("wear_modules/colors/codes.wr", "def code() -> str: return \"31\"\n");
    let main = "import colors\nimport colors.codes\nprint(colors.red(\"a\"))\n";
    let questions = [
        ("definition", main.replace("red(", "re|d(")),
        ("definition", format!("{main}print(colors.codes.co|de())\n")),
        ("hover", main.replace("red(", "re|d(")),
        ("completion", format!("{main}colors.|\n")),
        ("completion", format!("{main}import co|\n")),
        ("definition", format!("{main}colors.no|ne()\n")),
    ];
    let questions: Vec<(&str, &str)> = questions.iter().map(|(m, t)| (*m, t.as_str())).collect();
    let answers = ask_server(&dir, &[("src/main.wr", main)], &questions);
    for (answer, needle) in answers.iter().zip(["wear_modules/colors/mod.wr", "wear_modules/colors/codes.wr", "Red text.", "\"red\"", "\"colors\"", "\"result\":null"]) {
        assert!(answer.contains(needle), "{needle} is missing in {answer}");
    }
    // A file of the package sees its own files and the package.
    let inner = "from colors.codes import code\nimport colors\nimport codes\nprint(co|de())\n";
    let answers = ask_server(&dir, &[("wear_modules/colors/extra.wr", "")], &[("definition", inner)]);
    assert!(answers[0].contains("wear_modules/colors/codes.wr"), "{}", answers[0]);
}

#[test]
fn vscode_extension_uses_the_server() {
    if !has("node") {
        return;
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/test_vscode.mjs");
    let got = Command::new("node").arg(script).env("WEAR", env!("CARGO_BIN_EXE_wear")).output().unwrap();
    assert!(got.status.success(), "{}{}", text(&got.stdout), text(&got.stderr));
}

#[test]
fn generated_c_that_does_not_compile_is_an_internal_error() {
    if !has_cc() {
        return;
    }
    let dir = Dir::new("ice");
    dir.write("a.wr", "print(1)\n");
    let got = dir.run(&["build", "a.wr", "--cflags", "-Dreturn=@"]);
    let shown = text(&got.stderr);
    assert_eq!(got.status.code(), Some(70), "{shown}");
    let path = shown.lines().find_map(|l| l.strip_prefix("note: generated C file: ")).expect("path of the C file");
    assert!(Path::new(path).exists());
    let _ = std::fs::remove_file(path);
    // Mistakes of the user are not the compiler's.
    dir.write("bad.c", "int x = ;\n");
    dir.write("twice.c", "int main(void) { return 0; }\n");
    let mut mistakes = vec![
        (vec!["-l", "surely_not_there"], "could not be linked"),
        (vec!["--cflags", "bad.c"], "bad.c:1:9"),
        (vec!["--cflags", "twice.c"], "rejected a file or an option of --cflags"),
        (vec!["--cflags", "none.c"], "none.c"),
        (vec!["--cflags", "-march=bogus"], "bogus"),
    ];
    if cfg!(target_os = "linux") {
        mistakes.push((vec!["-o", "/proc/hello"], "cannot write /proc/hello"));
    }
    for (options, needle) in mistakes {
        let got = dir.run(&[&["build", "a.wr"], &options[..]].concat());
        let shown = text(&got.stderr);
        assert_eq!(got.status.code(), Some(1), "{options:?}: {shown}");
        assert!(shown.contains(needle) && !shown.contains("internal"), "{options:?}: {shown}");
    }
    let left: Vec<_> = std::fs::read_dir(&dir.0).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with('.')).collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn games_run_without_a_window() {
    if !has_cc() {
        return;
    }
    let dir = Dir::new("game");
    // The keys "+" and "=" are one place on the keyboard; the last picture is also kept after `quit`.
    dir.write(
        "keys.wr",
        "import game\n\
         game.window(\"Keys\", 40, 20)\n\
         n = 0\n\
         def frame(dt: float):\n    \
             global n\n    \
             n += 1\n    \
             held = [k for k in [\"=\", \"+\", \"W\", \"w\", \"left\", \"Left\"] if game.key_down(k)]\n    \
             if held: print(n, held)\n    \
             game.clear(game.RED)\n    \
             if n == 6: game.quit()\n\
         game.run(frame)\n\
         try:\n    \
             game.key_down(\"return\")\n\
         except ValueError as e:\n    \
             print(e)\n",
    );
    let game = |file: &str, frames: &str| {
        let mut cmd = dir.wear(&["run", file]);
        cmd.env("WEAR_GAME_HEADLESS", frames).env("WEAR_GAME_KEYS", "+@0-1,W@1-2,left@2-3,nokey@0-1").env("WEAR_GAME_SHOT", "shot.ppm");
        let got = cmd.stdin(Stdio::null()).output().unwrap();
        assert!(got.status.success(), "{file}: {}", text(&got.stderr));
        text(&got.stdout)
    };
    let lines = game("keys.wr", "100");
    let lines: Vec<&str> = lines.lines().map(|l| l.split_once(' ').map_or(l, |(_, held)| held)).collect();
    assert_eq!(lines, ["['=', '+']", "['W', 'w']", "['left', 'Left']", "there is no key named 'return'"], "{lines:?}");
    let shot = std::fs::read(dir.0.join("shot.ppm")).expect("the last picture");
    assert!(shot.starts_with(b"P6\n40 20\n") && shot.ends_with(&[231, 76, 60]), "{} bytes", shot.len());

    // The pixels of an image go away with it.
    if cfg!(target_os = "linux") {
        dir.write(
            "images.wr",
            "import game\n\
             game.window(\"Images\", 40, 20)\n\
             def frame(dt: float):\n    \
                 for i in range(20): game.Image(128, 128).draw(i, 0)\n\
             game.run(frame)\n\
             for line in open(\"/proc/self/status\"):\n    \
                 if line.startswith(\"VmHWM\"): print(line.split()[1])\n",
        );
        let kb: u64 = game("images.wr", "150").trim().parse().expect("a number");
        assert!(kb < 60_000, "{kb} KB for images that are gone");
    }
}

#[test]
fn programs_for_a_page_say_so() {
    let dir = Dir::new("page");
    dir.write("page.wr", "import web\nweb.body().add(web.create(\"p\", \"hi\"))\n");
    dir.write("play.wr", "import game\ngame.window(\"G\", 40, 20)\ngame.run(lambda dt: None)\n");
    let got = dir.run(&["check", "page.wr"]);
    let shown = text(&got.stdout) + &text(&got.stderr);
    assert!(shown.contains("`wear serve` or `wear build --target web`"), "{shown}");
    if has("node") {
        for file in ["page.wr", "play.wr"] {
            let got = dir.run(&["run", "--target", "js", file]);
            let shown = text(&got.stderr);
            assert_eq!(got.status.code(), Some(1), "{shown}");
            assert!(shown.contains("there is no page") && shown.contains("`wear serve`"), "{file}: {shown}");
        }
    }
    // Nobody wrote the call of a handler, so the message says what it looks like.
    dir.write("handler.wr", "import web\ndef clicked(event): print(\"clicked\")\nweb.create(\"button\", \"ok\").on(\"click\", clicked)\n");
    for (lang, needle) in [("en", "it is called without arguments here"), ("id", "di sini ia dipanggil tanpa argumen")] {
        let got = dir.run(&["check", "handler.wr", "--target", "web", "--msg", lang]);
        let shown = text(&got.stdout) + &text(&got.stderr);
        assert!(shown.contains(needle), "{shown}");
    }
}

const SHADER: &str = "import gpu
import math

struct V:
    x: float
    y: float
    def __add__(self, o: V) -> V: return V(self.x + o.x, self.y + o.y)

const SHIFT = V(0.25, 0.5)

def wave(x: float) -> float:
    var s = 0.0
    for i in range(1, 9):
        if i == 3: continue
        s += math.sin(x * i) / i
    return s

def picture(x: float, y: float) -> gpu.Pixel:
    p = V(x / gpu.width(), y / gpu.height()) + SHIFT
    t = gpu.sample(0, p.x, p.y)
    return gpu.Pixel(wave(p.x) ** 2, min(t.g, gpu.value(3)), -7 // 2, 1)

if gpu.open(64, 64): gpu.draw(gpu.shader(picture))
";

#[test]
fn shaders_are_translated_for_the_graphics_processor() {
    let dir = Dir::new("gpu");
    dir.write("app.wr", SHADER);
    dir.ok(&["build", "app.wr", "--target", "web", "-o", "page.html"]);
    let page = dir.read("page.html");
    for part in ["#version 300 es", "wr_sample(v", "wr_value(", "sin((", "gl_FragCoord.x, gl_FragCoord.y", "continue;"] {
        assert!(page.contains(part), "{part}");
    }
    // The same name in two modules stands for two shaders.
    dir.write("other.wr", "import gpu\ndef picture(x: float, y: float) -> gpu.Pixel: return gpu.Pixel(0.125, 0, 0, 1)\n");
    dir.write("two.wr", &format!("import other\n{SHADER}\ngpu.draw(gpu.shader(other.picture))\n"));
    dir.ok(&["build", "two.wr", "--target", "web", "-o", "two.html"]);
    assert_eq!(dir.read("two.html").matches("wear_gpu.code.set(\"picture").count(), 2);
}

#[test]
fn gpu_run_waits_for_the_graphics_processor() {
    if !has("node") {
        return;
    }
    let dir = Dir::new("gpu-run");
    dir.write(
        "app.wr",
        "import gpu\nvar n = 0\ndef frame(dt: float):\n    global n\n    n += 1\n    if n == 2: gpu.open(8, 8)\n    \
         if n == 6: raise Error(\"end\")\n    print(n, dt, gpu.load())\nprint(gpu.calm())\ngpu.run(frame)\n",
    );
    // A page with a clock of our own: 100 ms for each picture of the screen, and a fence that is late once.
    dir.write(
        "page.mjs",
        "let next = null, now = 0, asked = 0; const on = {};
const gl = new Proxy({ TIMEOUT_EXPIRED: 1, clientWaitSync: () => (++asked === 1 ? 1 : 2), fenceSync: () => ({}) }, { get: (o, k) => o[k] ?? (() => ({})) });
const canvas = { style: {}, getContext: () => gl, addEventListener: (n, f) => { on[n] = f; } };
globalThis.document = { createElement: () => canvas, body: { append() {} }, addEventListener: (n, f) => { on[n] = f; } };
globalThis.requestAnimationFrame = (f) => { next = f; };
globalThis.matchMedia = () => ({ matches: true });
await import('./app.mjs');
const tick = (ms) => { const f = next; next = null; now += ms; f(now); };
tick(100); tick(100); tick(100); tick(100);
on.visibilitychange(); tick(60000);
on.webglcontextlost(); tick(100);
tick(100);
",
    );
    dir.ok(&["build", "app.wr", "--target", "js", "-o", "app.mjs"]);
    let got = Command::new("node").arg("page.mjs").current_dir(&dir.0).output().unwrap();
    assert_eq!(text(&got.stdout), "true\n1 0.0 0.0\n2 0.1 0.0\n3 0.2 200.0\n4 0.25 200.0\n5 0.1 0.0\n", "{}", text(&got.stderr));
    assert!(text(&got.stderr).contains("Error: end"), "{}", text(&got.stderr));
    // Without a page nothing happens.
    dir.write("bare.wr", "import gpu\ngpu.run(lambda dt: print(dt))\nprint(gpu.open(8, 8), gpu.load(), gpu.calm())\n");
    dir.ok(&["build", "bare.wr", "--target", "js", "-o", "bare.mjs"]);
    let got = Command::new("node").arg("bare.mjs").current_dir(&dir.0).output().unwrap();
    assert_eq!(text(&got.stdout), "false 0.0 false\n", "{}", text(&got.stderr));
}

#[test]
fn what_a_shader_cannot_do_is_an_error() {
    let dir = Dir::new("gpu-errors");
    for (body, message) in [
        ("    xs = [x, y]\n    return gpu.Pixel(xs[0], 0, 0, 1)", "the graphics processor only knows numbers"),
        ("    print(x)\n    return gpu.Pixel(x, 0, 0, 1)", "the graphics processor cannot print"),
        ("    return gpu.Pixel(down(x), 0, 0, 1)", "a function for the graphics processor cannot call itself"),
        ("    return gpu.Pixel(count, 0, 0, 1)", "`count` is a variable"),
    ] {
        let text = format!(
            "import gpu\nvar count = 1.0\ndef down(x: float) -> float: return x if x < 1 else down(x - 1)\n\
             def f(x: float, y: float) -> gpu.Pixel:\n{body}\ndef more():\n    global count\n    count += 1\n\
             more()\nif gpu.open(9, 9): gpu.draw(gpu.shader(f))\n"
        );
        dir.write("app.wr", &text);
        let got = dir.run(&["check", "app.wr", "--target", "web", "--msg", "en"]);
        let shown = String::from_utf8_lossy(&got.stderr).into_owned() + &String::from_utf8_lossy(&got.stdout);
        assert!(!got.status.success() && shown.contains(message), "{message}\n{shown}");
    }
}

#[test]
fn gpu_derivatives_need_neighbouring_pixels() {
    let dir = Dir::new("gpu-vertex");
    dir.write(
        "app.wr",
        "import gpu
def derivative(x: float) -> float: return gpu.slope_x(x)
def corner(index: int) -> gpu.Vertex:
    return gpu.Vertex(derivative(float(index)), 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0)
def color(v: gpu.Vertex) -> gpu.Pixel: return gpu.Pixel(v.x, 0, 0, 1)
if gpu.open(4, 4): gpu.draw(gpu.mesh_shader(corner, color), count=3)
",
    );
    let got = dir.run(&["check", "app.wr", "--target", "web", "--msg", "en"]);
    let shown = text(&got.stderr);
    assert!(!got.status.success() && shown.contains("require a pixel shader") && shown.contains("app.wr:2:"), "{shown}");
}

#[test]
fn selftest_shards_partition_the_filtered_cases() {
    let dir = Dir::new("shards");
    std::fs::create_dir(dir.0.join("fail")).unwrap();
    // Deliberately create files in a different order from their names.
    for name in ["c", "b", "other", "a", "e", "d"] {
        let prefix = if name == "other" { "" } else { "part_" };
        dir.write(&format!("fail/{prefix}{name}.wr"), "print(unknown_variable)\n");
    }
    let run = |spec: &str| {
        let output = dir.ok(&["selftest", "fail", "part_", "--shard", spec, "--verbose"]);
        output.lines().filter_map(|l| l.strip_prefix("ok   ")).map(|l| l.split_whitespace().next().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(run("1/2"), ["fail/part_a.wr", "fail/part_c.wr", "fail/part_e.wr"]);
    assert_eq!(run("2/2"), ["fail/part_b.wr", "fail/part_d.wr"]);
    assert_eq!(run("1/1").len(), 5);
    for spec in ["", "0/2", "1/0", "2/1", "1/6", "1", "x/2", "1/2/3"] {
        let output = dir.run(&["selftest", "fail", "part_", "--shard", spec]);
        assert!(!output.status.success() && text(&output.stderr).contains("--shard"), "{spec}");
    }
}
