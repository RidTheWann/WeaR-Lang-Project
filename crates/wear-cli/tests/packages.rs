//! End-to-end tests of packages. The repositories are made here, in temporary folders; nothing uses the network.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// A folder with projects and repositories that is removed at the end of the test.
struct World(PathBuf);

impl World {
    /// None without git.
    fn new(name: &str) -> Option<World> {
        if Command::new("git").arg("--version").output().is_err() {
            return None;
        }
        let dir = std::env::temp_dir().join(format!("wear-packages-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Some(World(dir))
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        text(&std::fs::read(self.0.join(name)).unwrap_or_else(|e| panic!("{name}: {e}")))
    }

    fn has(&self, name: &str) -> bool {
        self.0.join(name).symlink_metadata().is_ok()
    }

    /// Settings of the machine must not change anything.
    fn clean(&self, cmd: &mut Command, folder: &str) {
        cmd.current_dir(self.0.join(folder)).stdin(Stdio::null());
        cmd.env("GIT_CONFIG_GLOBAL", self.0.join("no-config")).env("GIT_CONFIG_NOSYSTEM", "1");
        for who in ["AUTHOR", "COMMITTER"] {
            cmd.env(format!("GIT_{who}_NAME"), "Test").env(format!("GIT_{who}_EMAIL"), "test@example.org");
        }
        cmd.env_remove("WEAR_LANG").env("LC_ALL", "C").env("NO_COLOR", "1");
    }

    fn git(&self, folder: &str, args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        self.clean(&mut cmd, folder);
        let got = cmd.args(args).output().unwrap();
        assert!(got.status.success(), "git {args:?}: {}", text(&got.stderr));
        text(&got.stdout).trim().to_string()
    }

    fn command(&self, folder: &str, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_wear"));
        self.clean(&mut cmd, folder);
        cmd.args(args);
        cmd
    }

    fn wear(&self, folder: &str, args: &[&str]) -> Output {
        self.command(folder, args).output().unwrap()
    }

    /// Runs successfully; gives stdout and stderr.
    fn ok(&self, folder: &str, args: &[&str]) -> String {
        let got = self.wear(folder, args);
        let all = text(&got.stdout) + &text(&got.stderr);
        assert!(got.status.success(), "wear {args:?}: {:?}\n{all}", got.status);
        all
    }

    /// Fails with status 1; gives the message.
    fn fails(&self, folder: &str, args: &[&str]) -> String {
        let got = self.wear(folder, args);
        assert_eq!(got.status.code(), Some(1), "wear {args:?}\n{}{}", text(&got.stdout), text(&got.stderr));
        text(&got.stderr)
    }

    fn url(&self, repository: &str) -> String {
        let path = self.0.join(repository).to_string_lossy().replace('\\', "/");
        format!("file:///{}", path.trim_start_matches("//?/").trim_start_matches('/'))
    }

    /// Commits a state of the package `name` and gives the commit. `needs` are lines of `[dependencies]`.
    fn release(&self, name: &str, tag: Option<&str>, needs: &str, code: &str) -> String {
        if !self.has(&format!("{name}/.git")) {
            std::fs::create_dir_all(self.0.join(name)).unwrap();
            self.git(name, &["init", "-q"]);
            self.git(name, &["symbolic-ref", "HEAD", "refs/heads/trunk"]);
        }
        self.write(&format!("{name}/wear.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[dependencies]\n{needs}\n"));
        self.write(&format!("{name}/mod.wr"), code);
        self.git(name, &["add", "-A"]);
        self.git(name, &["commit", "-q", "--allow-empty", "-m", "state"]);
        if let Some(tag) = tag {
            self.git(name, &["tag", "-a", tag, "-m", tag]);
        }
        self.git(name, &["rev-parse", "HEAD"])
    }

    fn needs(&self, name: &str, state: &str) -> String {
        format!("{name} = {{ git = \"{}\", {state} }}\n", self.url(name))
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn has(program: &str) -> bool {
    Command::new(program).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

fn targets() -> Vec<&'static str> {
    let mut out = vec![];
    if has("clang") || has("gcc") || has("cc") {
        out.push("native");
    }
    if has("node") {
        out.push("js");
        let wasm = Command::new("clang").arg("--print-targets").output().is_ok_and(|o| text(&o.stdout).contains("wasm32"));
        if wasm && has("wasm-ld") {
            out.push("wasm");
        }
    }
    out
}

fn says(number: u32) -> String {
    format!("def number() -> int: return {number}\n")
}

#[test]
fn the_life_of_a_package() {
    let Some(w) = World::new("life") else { return };
    w.release("colors", Some("v1.0.0"), "", &says(100));
    w.release("colors", Some("v1.1.0"), "", &says(110));
    let beta = w.release("colors", Some("v2.0.0-beta"), "", &says(200));
    let url = w.url("colors");
    std::fs::create_dir(w.0.join("app")).unwrap();
    let out = w.ok("app", &["add", &url]);
    assert!(out.contains("added colors 1.1.0") && out.contains("import colors"), "{out}");
    let toml = w.read("app/wear.toml");
    assert!(toml.contains(&format!("colors = {{ git = \"{url}\", version = \"1.1.0\" }}")) && toml.contains("name = \"app\""), "{toml}");
    assert!(w.read("app/wear.lock").contains("tag = \"v1.1.0\""));
    assert!(w.read("app/wear_modules/colors/mod.wr").contains("110") && !w.has("app/wear_modules/colors/.git"));
    assert_eq!(w.read("app/wear_modules/.gitignore"), "*\n");
    w.write("app/main.wr", "import colors\nprint(colors.number())\n");
    w.ok("app", &["check", "main.wr"]);

    // A newer version changes nothing until somebody asks for it.
    w.release("colors", Some("v1.2.0"), "", &says(120));
    let lock = w.read("app/wear.lock");
    std::fs::remove_dir_all(w.0.join("app/wear_modules")).unwrap();
    let missing = w.fails("app", &["check", "main.wr"]);
    assert!(missing.contains("module `colors` not found") && missing.contains("run `wear install`"), "{missing}");
    assert!(w.ok("app", &["list"]).contains("not installed"));
    assert!(w.ok("app", &["install"]).contains("installed colors 1.1.0"));
    assert_eq!(w.read("app/wear.lock"), lock);
    assert!(w.ok("app", &["install"]).contains("everything is in place (1 package)"));
    assert!(w.ok("app", &["update"]).contains("changed colors 1.1.0 -> 1.2.0"));
    assert!(w.read("app/wear_modules/colors/mod.wr").contains("120"));
    let list = w.ok("app", &["list"]);
    assert!(list.starts_with("colors  1.2.0  file:///") && list.contains(" v1.2.0 ("), "{list}");

    // Every way to name a state.
    let head = w.release("colors", None, "", &says(999));
    for (at, line, number) in [
        ("1.0", "version = \"1.0\"", 120),
        ("v1.0.0", "tag = \"v1.0.0\"", 100),
        ("trunk", "branch = \"trunk\"", 999),
        ("2.0.0-beta", "version = \"2.0.0-beta\"", 200),
        (&beta[..9], &format!("rev = \"{beta}\""), 200),
        (&head, &format!("rev = \"{head}\""), 999),
    ] {
        w.ok("app", &["add", &format!("{url}@{at}")]);
        assert!(w.read("app/wear.toml").contains(line), "{at}: {}", w.read("app/wear.toml"));
        assert!(w.read("app/wear_modules/colors/mod.wr").contains(&number.to_string()), "{at}");
    }
    let unknown = w.fails("app", &["add", &format!("{url}@3.0")]);
    assert!(unknown.contains("no version, tag or branch `3.0`") && unknown.contains("v2.0.0-beta, v1.2.0, v1.1.0, v1.0.0"), "{unknown}");

    // A branch moves only with `update`.
    w.ok("app", &["add", &format!("{url}@trunk"), "-q"]);
    w.release("colors", None, "", &says(1000));
    w.ok("app", &["install"]);
    assert!(w.read("app/wear_modules/colors/mod.wr").contains("999"));
    w.ok("app", &["update", "colors"]);
    assert!(w.read("app/wear_modules/colors/mod.wr").contains("1000"));

    assert!(w.fails("app", &["remove", "color"]).contains("did you mean colors?"));
    assert!(w.fails("app", &["update", "color"]).contains("no package `color`"));
    assert!(w.ok("app", &["remove", "colors"]).contains("removed colors"));
    assert!(!w.has("app/wear_modules/colors") && !w.read("app/wear.toml").contains("colors"));
    assert_eq!(w.ok("app", &["list"]), "no packages\n");
    let out = w.wear("app", &["install", "colors"]);
    assert!(out.status.code() == Some(2) && text(&out.stderr).contains("wear add colors"));
    assert!(w.fails(".", &["install"]).contains("there is no wear.toml"));
}

#[test]
fn install_verifies_the_contents() {
    let Some(w) = World::new("verify") else { return };
    w.release("colors", Some("v1.0.0"), "", &says(100));
    w.ok(".", &["new", "app", "-q"]);
    w.ok("app", &["add", &w.url("colors")]);
    let lock = w.read("app/wear.lock");

    // Changes in the installed package do not stay.
    w.write("app/wear_modules/colors/mod.wr", &says(666));
    w.write("app/wear_modules/colors/more.wr", "");
    let out = w.ok("app", &["install"]);
    assert!(out.contains("installed colors 1.0.0") && out.contains("was replaced"), "{out}");
    assert!(w.read("app/wear_modules/colors/mod.wr").contains("100") && !w.has("app/wear_modules/colors/more.wr"));

    // Other contents than those of the lock are not installed.
    let sum = lock.lines().find(|l| l.starts_with("sha256")).unwrap();
    let other = lock.replace(sum, &format!("sha256 = \"{}\"", "0".repeat(64)));
    w.write("app/wear.lock", &other);
    let message = w.fails("app", &["install"]);
    assert!(message.contains("the contents of `colors` are not the ones that wear.lock describes"), "{message}");
    assert_eq!(w.read("app/wear.lock"), other);
    assert!(w.has("app/wear_modules/colors/mod.wr"));
    w.ok("app", &["update"]);
    assert_eq!(w.read("app/wear.lock"), lock);

    // The tag may move, the lock does not.
    w.release("colors", None, "", &says(200));
    w.git("colors", &["tag", "-f", "v1.0.0"]);
    std::fs::remove_dir_all(w.0.join("app/wear_modules")).unwrap();
    w.ok("app", &["install"]);
    assert!(w.read("app/wear_modules/colors/mod.wr").contains("100"));
    let gone = lock.replacen("commit = \"", "commit = \"f", 1);
    let commit = gone.lines().find(|l| l.starts_with("commit")).unwrap();
    w.write("app/wear.lock", &gone.replace(commit, &format!("{}\"", &commit[..commit.len() - 2])));
    std::fs::remove_dir_all(w.0.join("app/wear_modules")).unwrap();
    assert!(w.fails("app", &["install"]).contains("there is no commit f"));
    assert!(!w.has("app/wear_modules"), "nothing is left of an installation that failed");

    // Line ends that version control changed are no other lock.
    w.write("app/wear.lock", &lock.replace('\n', "\r\n"));
    w.ok("app", &["install"]);
    assert!(std::fs::read_to_string(w.0.join("app/wear.lock")).unwrap().contains("\r\n"));
    w.write("app/wear.lock", "<<<<<<< HEAD\n");
    assert!(w.fails("app", &["install"]).contains("wear.lock:1:"));
}

#[test]
fn packages_need_packages() {
    let Some(w) = World::new("needs") else { return };
    w.release("words", Some("v1.0.0"), "", &says(100));
    w.release("words", Some("v1.4.0"), "", &says(140));
    w.release("words", Some("v1.5.0"), "", &says(150));
    w.release("words", Some("v2.0.0"), "", &says(200));
    let use_text = "import words\ndef number() -> int: return words.number()\n";
    w.release("old", Some("v1.0.0"), &w.needs("words", "tag = \"v1.0.0\""), use_text);
    w.release("new", Some("v1.0.0"), &w.needs("words", "tag = \"v1.4.0\""), use_text);
    w.release("next", Some("v1.0.0"), &w.needs("words", "version = \"2.0\""), use_text);
    let version = |w: &World| {
        let lock = w.read("app/wear.lock");
        let text = lock.split("[[package]]").find(|p| p.contains("name = \"words\"")).unwrap_or("").to_string();
        text.lines().find_map(|l| l.strip_prefix("tag = ")).unwrap_or("").to_string()
    };
    w.ok(".", &["new", "app"]);
    w.ok("app", &["add", &w.url("old")]);
    assert_eq!(version(&w), "\"v1.0.0\"");
    // The newer of the two is compatible with both.
    let out = w.ok("app", &["add", &w.url("new")]);
    assert!(out.contains("added new 1.0.0") && out.contains("changed words 1.0.0 -> 1.4.0"), "{out}");
    assert!(w.ok("app", &["list"]).contains("needed by new, old"));
    w.write("app/a.wr", "import old, new\nprint(old.number(), new.number())\n");
    if let Some(target) = targets().first() {
        assert_eq!(w.ok("app", &["run", "--target", target, "a.wr"]), "140 140\n");
    }

    // 2.0 does not go together with 1.x.
    let (toml, lock) = (w.read("app/wear.toml"), w.read("app/wear.lock"));
    let message = w.fails("app", &["add", &w.url("next")]);
    for needle in ["different versions of `words`", "old 1.0.0 needs v1.0.0", "new 1.0.0 needs v1.4.0", "next 1.0.0 needs 2.0", "decides for all"] {
        assert!(message.contains(needle), "{needle}: {message}");
    }
    assert_eq!((w.read("app/wear.toml"), w.read("app/wear.lock"), w.has("app/wear_modules/next")), (toml.clone(), lock, false));

    // The project itself has the last word.
    let commit = w.git("words", &["rev-parse", "v1.5.0^{commit}"]);
    w.write("app/wear.toml", &format!("{toml}{}{}", w.needs("words", &format!("rev = \"{commit}\"")), w.needs("next", "version = \"1\"")));
    w.ok("app", &["install"]);
    assert!(w.read("app/wear_modules/words/mod.wr").contains("150"));
    w.ok("app", &["remove", "next", "words"]);
    assert_eq!(version(&w), "\"v1.4.0\"");

    // What nobody needs any more goes away.
    let out = w.ok("app", &["remove", "old", "new"]);
    assert!(out.contains("removed words") && !w.has("app/wear_modules/words"), "{out}");

    // Packages that need each other are fine, one that needs the project is not.
    w.release("ping", Some("v1.0.0"), &w.needs("pong", "version = \"1.0\""), "");
    w.release("pong", Some("v1.0.0"), &w.needs("ping", "version = \"1.0\""), "");
    w.ok("app", &["add", &w.url("ping")]);
    assert!(w.has("app/wear_modules/pong"));
    w.release("odd", Some("v1.0.0"), "app = { git = \"https://example.org/app\" }", "");
    assert!(w.fails("app", &["add", &w.url("odd")]).contains("which is this project"));

    // Two places for one name.
    w.git(".", &["clone", "-q", "words", "fork"]);
    w.release("other", Some("v1.0.0"), &w.needs("words", "tag = \"v1.4.0\"").replace("/words\"", "/fork\""), "");
    w.ok("app", &["add", &w.url("old")]);
    let message = w.fails("app", &["add", &w.url("other")]);
    assert!(message.contains("/fork (v1.4.0)") && message.contains("/words (v1.0.0)"), "{message}");
    w.write("app/wear.toml", &format!("{}{}", w.read("app/wear.toml"), w.needs("words", "version = \"1.0\"").replace("/words\"", "/fork\"")));
    w.ok("app", &["add", &w.url("other")]);
    assert_eq!(version(&w), "\"v1.4.0\"");
    assert!(w.read("app/wear.lock").contains("/fork\""));

    // A mistake in a package names it.
    w.release("broken", Some("v1.0.0"), &w.needs("words", "version = \"9.0\""), "");
    w.release("wrong", Some("v1.0.0"), "json = { git = \"https://example.org/x\" }", "");
    // Another address does not hide that the versions do not fit.
    let message = w.fails("app", &["add", &w.url("broken")]);
    assert!(message.contains("wear.toml needs") && message.contains("broken 1.0.0 needs") && message.contains("/words (9.0)"), "{message}");
    w.ok("app", &["remove", "words", "other", "old"]);
    let message = w.fails("app", &["add", &w.url("broken")]);
    assert!(message.contains("`words` has no version that fits 9.0") && message.contains("it is needed by broken 1.0.0"), "{message}");
    assert!(w.fails("app", &["add", &w.url("wrong")]).contains("standard library"));
}

/// What a version asks for that is replaced in the end must not count, whatever the packages are called.
#[test]
fn replaced_versions_ask_for_nothing() {
    let Some(w) = World::new("replaced") else { return };
    for (from, with) in [("base", "chart"), ("chart", "base")] {
        for old in ["base", "chart", "menu", "app"] {
            let _ = std::fs::remove_dir_all(w.0.join(old));
        }
        w.release(from, Some("v1.0.0"), "", &says(100));
        w.release(from, Some("v2.0.0"), "", &says(200));
        w.release(with, Some("v1.2.0"), &w.needs(from, "version = \"1.0\""), "");
        w.release(with, Some("v1.5.0"), &w.needs(from, "version = \"2.0\""), "");
        w.release("menu", Some("v1.0.0"), &(w.needs(with, "tag = \"v1.2.0\"") + &w.needs(from, "version = \"1.0\"")), "");
        w.write("app/wear.toml", &format!("[dependencies]\n{}{}", w.needs(with, "version = \"1\""), w.needs("menu", "version = \"1\"")));
        let out = w.ok("app", &["install"]);
        assert!(out.contains(&format!("added {with} 1.2.0")) && out.contains(&format!("added {from} 1.0.0")), "{out}");
        assert!(w.ok("app", &["update"]).contains("everything is in place (3 packages)"));
    }
}

/// Repositories that are not like most others.
#[test]
fn unusual_repositories() {
    let Some(w) = World::new("unusual") else { return };
    w.ok(".", &["new", "app"]);
    // The main branch of a server often has another name than the one that was pushed.
    w.release("colors", None, "", &says(1));
    w.git(".", &["init", "-q", "--bare", "-b", "master", "server"]);
    w.git("colors", &["push", "-q", "../server", "trunk"]);
    let message = w.fails("app", &["add", &w.url("server")]);
    assert!(message.contains("which of its branches is the main one: trunk") && message.contains("server@trunk"), "{message}");
    w.ok("app", &["add", &format!("{}@trunk", w.url("server"))]);
    // Commits with SHA-256 numbers, which older versions of git do not know.
    let mut cmd = Command::new("git");
    w.clean(&mut cmd, ".");
    if cmd.args(["init", "-q", "--object-format=sha256", "wide"]).output().unwrap().status.success() {
        let commit = w.release("wide", Some("v1.0.0"), "", &says(2));
        assert_eq!(commit.len(), 64);
        w.ok("app", &["add", &w.url("wide")]);
        assert!(w.read("app/wear.lock").contains(&format!("commit = \"{commit}\"")));
        std::fs::remove_dir_all(w.0.join("app/wear_modules")).unwrap();
        w.ok("app", &["install"]);
        w.write("app/wear.toml", &format!("[dependencies]\n{}", w.needs("wide", &format!("rev = \"{}\"", &commit[..8]))));
        w.ok("app", &["install"]);
        assert!(w.read("app/wear_modules/wide/mod.wr").contains("return 2"));
    }
}

/// `import` finds packages from every file, for every target, and inside packages.
#[test]
fn imports_find_packages() {
    let Some(w) = World::new("imports") else { return };
    w.release("words", Some("v1.0.0"), "", "def twice(s: str) -> str: return s + s\n");
    let code = "import words\nimport colors.codes\nfrom colors.codes import RED\nimport helper\nimport \"local.wr\"\n\
                class Color:\n    def __init__(self, name: str): self.name = name\n    def show(self) -> str: return words.twice(self.name) + RED + helper.where() + local()\n\
                def where() -> str: return __name__\n";
    w.write("colors/codes.wr", "RED = \"[red]\"\nexport def name() -> str: return __name__\n");
    w.write("colors/helper.wr", "def where() -> str: return \" helper of colors\"\n");
    w.write("colors/local.wr", "def local() -> str: return \"!\"\n");
    w.write("colors/deep/mod.wr", "import helper\nfrom colors.codes import RED\ndef dive() -> str: return RED + helper.where()\n");
    w.release("colors", Some("v1.0.0"), &w.needs("words", "version = \"1.0\""), code);
    w.ok(".", &["new", "app"]);
    w.ok("app", &["add", &w.url("colors")]);
    // The program has a file of the same name as one in the package; each sees its own.
    w.write("app/helper.wr", "import colors\ndef where() -> str: return \"helper of app, \" + colors.where()\n");
    let main = "import colors\nimport colors.codes\nimport colors.deep as deep\nfrom colors import Color, where as origin\nfrom words import *\nimport helper\n\
                print(Color(\"ab\").show(), colors.Color(\"x\").name, colors.codes.RED, deep.dive(), twice(\"y\"), helper.where(), origin())\n";
    let shown = "abab[red] helper of colors! x [red] [red] helper of colors yy helper of app, colors colors\n";
    // A part makes the package itself known as well, and both have the names that Python gives them.
    w.write("app/part.wr", "import colors.codes\nprint(colors.codes.RED, colors.where(), colors.codes.name())\n");
    w.write("app/start.wr", main);
    w.write("app/tests/inner/start.wr", main);
    for target in targets() {
        assert_eq!(w.ok("app", &["run", "--target", target, "start.wr"]), shown, "{target}");
        assert_eq!(w.ok("app", &["run", "--target", target, "part.wr"]), "[red] colors colors.codes\n", "{target}");
        if target == "native" {
            assert_eq!(w.ok("app", &["run", "--debug", "start.wr"]), shown, "native-debug");
        }
    }
    let Some(target) = targets().first().copied() else { return };
    // From other folders, also by an absolute path.
    let absolute = w.0.join("app/start.wr").to_string_lossy().into_owned();
    for (folder, file) in [(".", "app/start.wr"), ("app/tests/inner", "start.wr"), ("app/tests", "inner/start.wr"), ("colors", "../app/start.wr"), (".", &absolute)] {
        assert_eq!(w.ok(folder, &["run", "--target", target, file]), shown, "{file} in {folder}");
    }
    w.ok("app", &["build", "start.wr", "--target", "web"]);
    assert!(w.read("app/start.html").contains("[red]"));
    // What a package exports is not part of the library, unless the library is the package.
    w.write("app/part.wr", "import colors.codes\nexport def shown() -> str: return colors.codes.name()\n");
    w.ok("app", &["build", "part.wr", "--target", "js", "--lib"]);
    assert!(w.read("app/part.d.mts").contains("shown") && !w.read("app/part.d.mts").contains("name()"), "{}", w.read("app/part.d.mts"));
    w.ok("colors", &["build", "codes.wr", "--target", "js", "--lib"]);
    assert!(w.read("colors/codes.d.mts").contains("name()"));
    // The files of a package can be checked where they are.
    w.ok("app", &["check", "wear_modules/colors/mod.wr", "wear_modules/colors/deep/mod.wr"]);
    w.ok("app/wear_modules/colors", &["check", "mod.wr", "deep/mod.wr"]);
    w.ok("app/wear_modules/colors/deep", &["check", "mod.wr"]);
    w.ok("app/wear_modules/colors", &["install"]);
    assert!(!w.has("app/wear_modules/colors/wear.lock"), "the packages belong to the project");

    // The own files come first, the standard library is never hidden.
    w.write("app/words.wr", "def twice(s: str) -> str: return \"own\"\n");
    w.write("app/own.wr", "from words import twice\nfrom colors import Color\nprint(twice(\"a\"), Color(\"b\").show())\n");
    assert_eq!(w.ok("app", &["run", "--target", target, "own.wr"]), "own bb[red] helper of colors!\n");
    w.write("app/wear_modules/json/mod.wr", "def dumps(x: int) -> str: return \"hidden\"\n");
    w.write("app/std.wr", "import json\nprint(json.dumps(1))\n");
    assert_eq!(w.ok("app", &["run", "--target", target, "std.wr"]), "1\n");

    // The name of a missing module, and a module that the package only has as a file.
    w.write("app/bad.wr", "import colors.none\n");
    assert!(w.fails("app", &["check", "bad.wr"]).contains("module `colors.none` not found"));
    w.write("app/bad.wr", "from colors import deep\n");
    assert!(w.fails("app", &["check", "bad.wr"]).contains("write `import colors.deep as deep`"));
    w.write("app/bad.wr", "import colours\n");
    assert!(w.fails("app", &["check", "bad.wr"]).contains("did you mean `colors`?"));
    w.write("app/wear.toml", "[package\n");
    w.write("app/bad.wr", "import nowhere\n");
    assert!(w.fails("app", &["check", "bad.wr"]).contains("wear.toml:1: expected `]`"));
}

#[test]
fn packages_see_only_themselves() {
    let Some(w) = World::new("inside") else { return };
    w.write("app/secret.wr", "def secret() -> int: return 1\n");
    w.write("app/wear.toml", "");
    w.write("app/main.wr", "import nosy\n");
    for (code, message) in [
        ("import secret\n", "module `secret` not found"),
        ("import \"../../secret.wr\"\n", "file \"../../secret.wr\" not found"),
        ("import \"secret.wr\"\n", "a package can only import files in its own folder"),
        ("import \"/etc/passwd\"\n", "file \"/etc/passwd\" not found"),
    ] {
        w.write("app/wear_modules/nosy/mod.wr", code);
        let got = w.fails("app", &["check", "main.wr"]);
        assert!(got.contains(message) && got.contains("wear_modules/nosy/mod.wr:1:"), "{code}: {got}");
    }
    // A warning about the package would not help anybody here.
    let warns = "class A: pass\ndef f() -> int:\n    if A(): return 1\n    return 2\n";
    w.write("app/wear_modules/nosy/mod.wr", warns);
    assert_eq!(w.ok("app", &["check", "main.wr"]), "no errors\n");
    assert!(w.ok("app", &["check", "wear_modules/nosy/mod.wr"]).contains("warning"));
}

#[test]
fn folders_as_packages() {
    let Some(w) = World::new("folders") else { return };
    w.ok(".", &["new", "Tool-Box"]);
    w.ok(".", &["new", "app"]);
    w.write("low/wear.toml", "[package]\nname = \"low\"\n");
    w.write("low/mod.wr", &says(1));
    w.ok("Tool-Box", &["add", "../low"]);
    // A new project is a package already.
    let out = w.ok("app", &["add", "../Tool-Box"]);
    assert!(out.contains("added tool_box 0.1.0 (../Tool-Box)") && out.contains("added low 0.0.0 (../low)"), "{out}");
    assert!(!w.has("app/wear_modules"), "folders are used where they are");
    w.write("app/a.wr", "import tool_box, low\nprint(tool_box.greet(\"Budi\"), low.number())\n");
    let Some(target) = targets().first().copied() else { return };
    assert_eq!(w.ok("app", &["run", "--target", target, "a.wr"]), "Hello, Budi! 1\n");
    w.write("low/mod.wr", &says(2));
    assert_eq!(w.ok("app", &["run", "--target", target, "a.wr"]), "Hello, Budi! 2\n");
    assert!(w.ok("app", &["install"]).contains("everything is in place"));
    assert!(w.ok("app", &["list"]).contains("../low, needed by tool_box"));
    // Below the project, typed in another folder.
    w.write("app/libs/near/wear.toml", "[package]\nname = \"near\"\n");
    w.write("app/libs/near/mod.wr", &says(3));
    w.ok("app/libs", &["add", "near"]);
    assert!(w.read("app/wear.toml").contains("near = { path = \"./libs/near\" }"));
    w.write("app/libs/b.wr", "import near as n\nprint(n.number())\n");
    w.write("app/b.wr", "import near\nprint(near.number())\n");
    assert_eq!(w.ok("app", &["run", "--target", target, "b.wr"]), "3\n");
    // The own name of the project, from a test in a folder of its own.
    w.write("app/tests/t.wr", "from app import greet\nprint(greet(\"test\"))\n");
    assert_eq!(w.ok("app/tests", &["run", "--target", target, "t.wr"]), "Hello, test!\n");
    // A package in a folder needs something new.
    w.write("extra/wear.toml", "[package]\nname = \"extra\"\n");
    w.write("extra/mod.wr", &says(5));
    w.ok("low", &["add", "../extra"]);
    w.write("low/mod.wr", "import extra\ndef number() -> int: return extra.number()\n");
    let missing = w.fails("app", &["check", "a.wr"]);
    assert!(missing.contains("module `extra` not found") && missing.contains("run `wear install`"), "{missing}");
    assert!(w.ok("app", &["install"]).contains("added extra 0.0.0"));
    assert_eq!(w.ok("app", &["run", "--target", target, "a.wr"]), "Hello, Budi! 5\n");

    assert!(w.fails("app", &["add", "../nothing"]).contains("there is no package in ../nothing"));
    assert!(w.fails("app", &["add", "."]).contains("the name of this project"));
    // A package that others download cannot need a folder of its author.
    w.git("Tool-Box", &["init", "-q"]);
    w.git("Tool-Box", &["add", "-A"]);
    w.git("Tool-Box", &["commit", "-q", "-m", "x"]);
    assert!(w.fails("app", &["add", &w.url("Tool-Box")]).contains("can only need packages from git"));
}

/// Nothing in a repository or an address may run a program or write outside the folder of the package.
#[test]
fn hostile_packages() {
    let Some(w) = World::new("hostile") else { return };
    w.ok(".", &["new", "app"]);
    let toml = w.read("app/wear.toml");
    let mark = w.0.join("mark");
    let touch = mark.to_string_lossy().replace('\\', "/");
    for word in [format!("ext::sh -c touch% {touch}"), format!("--upload-pack=touch {touch}"), "ext::x/y".into(), "ssh://-oProxyCommand=x/y".into(), "fd::3".into()] {
        let got = w.wear("app", &["add", "--", &word]);
        assert_eq!(got.status.code(), Some(1), "{word}: {}", text(&got.stderr));
        assert!(text(&got.stderr).contains("is not the address of a git repository"), "{word}: {}", text(&got.stderr));
    }
    w.release("evil", Some("v1.0.0"), &format!("x = {{ git = \"ext::sh -c touch% {touch}\" }}"), "");
    assert!(w.fails("app", &["add", &w.url("evil")]).contains("is not the address"));

    // Trees that git itself does not make: raw objects with a chosen name.
    let id = {
        w.write("evil/blob", "evil\n");
        w.git("evil", &["hash-object", "-w", "blob"])
    };
    let raw: Vec<u8> = (0..id.len()).step_by(2).map(|i| u8::from_str_radix(&id[i..i + 2], 16).unwrap()).collect();
    let toml_id = {
        w.write("evil/toml", "[package]\nname = \"evil\"\n");
        w.git("evil", &["hash-object", "-w", "toml"])
    };
    let raw_toml: Vec<u8> = (0..id.len()).step_by(2).map(|i| u8::from_str_radix(&toml_id[i..i + 2], 16).unwrap()).collect();
    for (mode, name, message) in [
        ("100644", "../mark", "is not allowed in a package"),
        ("100644", "/mark", "is not allowed in a package"),
        ("100644", "..\\mark", "is not allowed in a package"),
        ("100644", "C:mark", "is not allowed in a package"),
        ("100644", ".git", "is not allowed in a package"),
        ("100644", "aux.wr", "is not allowed in a package"),
        ("120000", "link", "links are not allowed"),
        ("120000", "sub", "links are not allowed"),
        ("100644", "WEAR.TOML", "only in small and capital letters"),
    ] {
        let mut tree = format!("{mode} {name}\0").into_bytes();
        tree.extend(&raw);
        tree.extend(b"100644 wear.toml\0");
        tree.extend(&raw_toml);
        std::fs::write(w.0.join("evil/tree"), tree).unwrap();
        let tree = w.git("evil", &["hash-object", "-t", "tree", "-w", "--literally", "tree"]);
        let commit = w.git("evil", &["commit-tree", &tree, "-m", "x"]);
        w.git("evil", &["update-ref", "refs/heads/bad", &commit]);
        let got = w.fails("app", &["add", &format!("{}@bad", w.url("evil"))]);
        assert!(got.contains(message), "{name}: {got}");
        assert!(!w.has("app/wear_modules"), "{name}");
    }
    assert!(!mark.exists() && !w.has("app/mark"));
    // The message shows a part of the file, but not commands for the terminal.
    w.write("evil/wear.toml", "[package]\nname = \"evil\"\nversion = \"\\u001b]0;x\\u0007\"\n");
    w.git("evil", &["commit", "-q", "-m", "x", "--", "wear.toml"]);
    let message = w.fails("app", &["add", &format!("{}@trunk", w.url("evil"))]);
    assert!(message.contains("is not a version") && !message.contains('\u{1b}'), "{message:?}");
    assert_eq!((w.read("app/wear.toml"), w.has("app/wear.lock")), (toml, false));

    // The lock is checked like everything else.
    let sum = "0".repeat(64);
    let lock = |name: &str, git: &str| format!("version = 1\n[[package]]\nname = \"{name}\"\nversion = \"1.0.0\"\ngit = \"{git}\"\ncommit = \"{}\"\nsha256 = \"{sum}\"\n", "1".repeat(40));
    for bad in [lock("../../x", "https://example.org/x"), lock("x", &format!("ext::sh -c touch% {touch}"))] {
        w.write("app/wear.lock", &bad);
        assert!(w.fails("app", &["install"]).contains("wear.lock:2:"));
    }
    assert!(!mark.exists());
    // What is replaced in `wear_modules` is deleted. A link must not lead that to other folders.
    #[cfg(unix)]
    {
        w.release("colors", Some("v1.0.0"), "", &says(1));
        w.write("mine/colors/precious", "");
        std::fs::remove_file(w.0.join("app/wear.lock")).unwrap();
        std::os::unix::fs::symlink(w.0.join("mine"), w.0.join("app/wear_modules")).unwrap();
        assert!(w.fails("app", &["add", &w.url("colors")]).contains("wear_modules is a link"));
        assert!(w.has("mine/colors/precious"));
    }
}

#[test]
fn a_failed_installation_changes_nothing() {
    let Some(w) = World::new("atomic") else { return };
    w.release("colors", Some("v1.0.0"), "", &says(100));
    w.ok(".", &["new", "app"]);
    w.ok("app", &["add", &w.url("colors")]);
    w.release("colors", Some("v1.1.0"), "", &says(110));
    let before = (w.read("app/wear.toml"), w.read("app/wear.lock"), w.read("app/wear_modules/colors/mod.wr"));
    let state = |w: &World| (w.read("app/wear.toml"), w.read("app/wear.lock"), w.read("app/wear_modules/colors/mod.wr"));
    // The first package can be read, the second cannot.
    let message = w.fails("app", &["add", &format!("{}@1.1", w.url("colors")), &w.url("nothing")]);
    assert!(message.contains("cannot read file:///") && message.contains("git: "), "{message}");
    assert_eq!(state(&w), before);
    // What a killed run has left does not disturb.
    w.write("app/wear_modules/.wear-1-0.part/colors-1/mod.wr", "half");
    w.write("app/wear_modules/.wear-1-0.part/git-1/HEAD", "half");
    w.ok("app", &["install"]);
    assert_eq!(state(&w), before);
    w.write("app/a.wr", "import colors\nprint(colors.number())\n");
    w.ok("app", &["check", "a.wr"]);
    // Not a package at all.
    w.git("app", &["init", "-q", "../plain"]);
    w.write("plain/x.txt", "x");
    w.git("plain", &["add", "-A"]);
    w.git("plain", &["commit", "-q", "-m", "x"]);
    assert!(w.fails("app", &["add", &w.url("plain")]).contains("is not a package: it has no wear.toml"));
    w.git("app", &["init", "-q", "--bare", "../empty"]);
    assert!(w.fails("app", &["add", &w.url("empty")]).contains("is empty"));
    assert_eq!(state(&w), before);
    // Without git there is a hint, but what is installed goes on working.
    let mut cmd = w.command("app", &["update"]);
    let got = cmd.env("PATH", w.0.join("none")).output().unwrap();
    assert!(got.status.code() == Some(1) && text(&got.stderr).contains("`git` was not found"), "{}", text(&got.stderr));
    assert!(w.command("app", &["install"]).env("PATH", w.0.join("none")).output().unwrap().status.success());
}

#[test]
fn a_hook_of_git_does_not_disturb() {
    let Some(w) = World::new("hook") else { return };
    w.release("colors", Some("v1.0.0"), "", &says(100));
    w.ok(".", &["new", "app"]);
    w.git("app", &["init", "-q"]);
    let mut cmd = w.command("app", &["add", &w.url("colors")]);
    let git = w.0.join("app/.git");
    let got = cmd.env("GIT_DIR", &git).env("GIT_INDEX_FILE", git.join("index")).env("GIT_WORK_TREE", w.0.join("app")).output().unwrap();
    assert!(got.status.success(), "{}", text(&got.stderr));
    // Installed packages are not for version control, the rest is.
    w.git("app", &["add", "-A"]);
    let files = w.git("app", &["ls-files"]);
    assert_eq!(files, ".gitignore\nREADME.md\nmain.wr\nwear.lock\nwear.toml");
    // `wear fmt .` leaves packages alone.
    w.write("app/wear_modules/colors/mod.wr", "x  =  1\n");
    w.ok("app", &["fmt", "."]);
    assert_eq!(w.read("app/wear_modules/colors/mod.wr"), "x  =  1\n");
}

#[test]
fn watch_notices_an_installation() {
    let Some(w) = World::new("watch") else { return };
    let Some(target) = targets().first().copied() else { return };
    w.release("colors", Some("v1.0.0"), "", &says(4711));
    w.ok(".", &["new", "app"]);
    w.write("app/a.wr", "import colors\nprint(colors.number())\n");
    let log = std::fs::File::create(w.0.join("log")).unwrap();
    let mut watch = w.command("app", &["watch", "--target", target, "a.wr"]).stdout(log.try_clone().unwrap()).stderr(log).spawn().unwrap();
    let wait_for = |needle: &str| {
        let deadline = Instant::now() + Duration::from_secs(40);
        while !w.read("log").contains(needle) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        w.read("log").contains(needle)
    };
    let missing = wait_for("not found");
    w.ok("app", &["add", &w.url("colors")]);
    let found = wait_for("4711");
    // The two files of the project stay the same when only the package is missing.
    std::fs::remove_dir_all(w.0.join("app/wear_modules")).unwrap();
    let gone = wait_for("run `wear install`");
    w.ok("app", &["install"]);
    let deadline = Instant::now() + Duration::from_secs(40);
    while w.read("log").matches("4711").count() < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = watch.kill();
    let _ = watch.wait();
    assert!(missing && found && gone && w.read("log").matches("4711").count() == 2, "{}", w.read("log"));
}

#[test]
fn messages_in_indonesian() {
    let Some(w) = World::new("pesan") else { return };
    w.release("warna", Some("v1.0.0"), "", &says(1));
    w.ok(".", &["new", "aplikasi", "--msg", "id"]);
    let out = w.ok("aplikasi", &["add", &w.url("warna"), "--msg", "id"]);
    assert!(out.contains("warna 1.0.0 ditambahkan") && out.contains("impor warna"), "{out}");
    assert!(w.ok("aplikasi", &["remove", "warna", "--msg", "id"]).contains("warna dihapus"));
    assert!(w.fails("aplikasi", &["add", "--msg", "id", "--", "-x"]).contains("bukan alamat repositori git"));
}
