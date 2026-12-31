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

const HELLO: &str = "name = input()\nprint(f\"hi {name}\", args())\nif name == \"\": exit(3)\n";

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
        let got = dir.run(&["a.wr", "--target", target]);
        assert_eq!(got.status.code(), Some(3), "{target}: {}", text(&got.stderr));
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
        (&["build", "a.wr", "--target", "amiga"], "unknown target"),
        (&["build", "a.wr", "--relase"], "--release"),
        (&["build", "a.wr", "-o", "a.wr", "--target", "js"], "overwrite"),
        (&["build", "a.wr", "-o", "no/such/dir/x", "--target", "js"], "does not exist"),
        (&["run"], "which file"),
        (&["run", "a.wr", "--target"], "needs a value"),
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
        dir.write("libx.wr", "export def log(x: float) -> float: return x\n");
        let got = dir.run(&["build", "libx.wr", "--lib"]);
        assert!(text(&got.stderr).contains("the C library already has a function with this name"), "{}", text(&got.stderr));
        dir.write("libx.wr", "export def logs(x: float) -> float: return x\n");
        dir.ok(&["build", "libx.wr", "--lib"]);
        assert!(dir.0.join("libx.h").exists());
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
fn repl_prints_only_new_output() {
    if !has("node") {
        return;
    }
    let dir = Dir::new("repl");
    let mut child = dir.wear(&["repl", "--msg", "en"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let session = "x = 20\nprint(\"once\")\ndef twice(n):\n    return n * 2\n\ntwice(x) + 2\nx = \"no\" +\nundefined_name\n\
                   xs = [1]\nxs.append(2)\nxs\ndef twice(n):\n    return n * 3\n\ntwice(1)\n:quit\nprint(9)\n";
    child.stdin.take().unwrap().write_all(session.as_bytes()).unwrap();
    let got = child.wait_with_output().unwrap();
    assert_eq!(text(&got.stdout), "once\n42\n[1, 2]\n3\n", "{}", text(&got.stderr));
    let errors = text(&got.stderr);
    assert!(errors.contains("undefined_name") && errors.contains("<repl>:1:"), "{errors}");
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
    // An unknown library is the user's problem, not the compiler's.
    let got = dir.run(&["build", "a.wr", "-l", "surely_not_there"]);
    assert_eq!(got.status.code(), Some(1), "{}", text(&got.stderr));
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
