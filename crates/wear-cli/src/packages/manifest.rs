//! `wear.toml` and `wear.lock`: reading, checking and changing them.

use super::source::{check_name, check_url, is_absolute, url_key};
use super::toml::{self, get, quote, Entry, Section, Value};
use super::version::{Version, Wanted};
use crate::args::nearest;
use crate::ui::tr;
use std::fmt::Write;
use std::path::Path;

pub const MANIFEST: &str = "wear.toml";
pub const LOCK: &str = "wear.lock";
/// The folder of the installed packages.
pub const MODULES: &str = "wear_modules";

/// Which state of a git repository is meant.
#[derive(Clone, Debug, PartialEq)]
pub enum At {
    Version(Wanted),
    Tag(String),
    Branch(String),
    Rev(String),
    /// Whatever the main branch is.
    Head,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// A folder, relative to the one of the `wear.toml` that says so.
    Path(String),
    Git { url: String, at: At },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Dependency {
    pub name: String,
    pub source: Source,
}

#[derive(Clone, Debug, Default)]
pub struct Manifest {
    /// Only packages need a name.
    pub name: Option<String>,
    pub version: Option<Version>,
    pub dependencies: Vec<Dependency>,
}

/// Something that is wrong in a line of the file.
type Read<T> = Result<T, toml::Problem>;

fn wrong<T>(line: usize, text: String) -> Read<T> {
    Err(toml::Problem { line, text })
}

/// Parts of the file stand in the message. It may come from a stranger and hold commands for the terminal.
fn printable(text: &str) -> String {
    text.replace(char::is_control, "")
}

fn text<'a>(entry: &'a Entry) -> Read<&'a str> {
    let key = &entry.key;
    match &entry.value {
        Value::Text(text) => Ok(text),
        _ => wrong(entry.lines.0, tr!("`{key}` must be a text in quotes", "`{key}` harus berupa teks dalam tanda kutip")),
    }
}

impl Manifest {
    /// `shown` is the name of the file in messages.
    pub fn parse(source: &str, shown: &str) -> Result<Manifest, String> {
        read_manifest(source).map_err(|p| format!("{shown}:{}: {}", p.line.max(1), printable(&p.text)))
    }

    pub fn read(file: &Path) -> Result<Manifest, String> {
        let shown = file.display().to_string();
        let text = std::fs::read_to_string(file).map_err(|e| tr!("cannot read {shown}: {e}", "tidak bisa membaca {shown}: {e}"))?;
        Manifest::parse(&text, &shown)
    }

    pub fn dependency(&self, name: &str) -> Option<&Dependency> {
        self.dependencies.iter().find(|d| d.name == name)
    }
}

fn read_manifest(source: &str) -> Read<Manifest> {
    let mut out = Manifest::default();
    for section in toml::parse(source)? {
        let path: Vec<&str> = section.path.iter().map(String::as_str).collect();
        match path.as_slice() {
            [] => {
                if let Some(entry) = section.entries.first() {
                    let key = &entry.key;
                    return wrong(entry.lines.0, tr!("`{key}` stands outside [package] and [dependencies]", "`{key}` berada di luar [package] dan [dependencies]"));
                }
            }
            ["package"] => read_package(&section, &mut out)?,
            ["dependencies"] => {
                for entry in &section.entries {
                    let Value::Table(parts) = &entry.value else {
                        let key = &entry.key;
                        return wrong(
                            entry.lines.0,
                            tr!(
                                "write `{key} = {{ git = \"https://...\", version = \"1.0\" }}` or `{key} = {{ path = \"../{key}\" }}`",
                                "tulis `{key} = {{ git = \"https://...\", version = \"1.0\" }}` atau `{key} = {{ path = \"../{key}\" }}`"
                            ),
                        );
                    };
                    out.dependencies.push(read_dependency(&entry.key, parts, entry.lines.0)?);
                }
            }
            ["dependencies", name] => out.dependencies.push(read_dependency(name, &section.entries, section.line)?),
            // Other tools may have tables of their own here.
            [name, ..] => {
                if let Some(near) = nearest(name, ["package", "dependencies"].into_iter()) {
                    return wrong(section.line, tr!("unknown table [{name}] (did you mean [{near}]?)", "tabel [{name}] tidak dikenal (maksudnya [{near}]?)"));
                }
            }
        }
        if section.is_list && matches!(path.first(), Some(&"package" | &"dependencies")) {
            return wrong(section.line, tr!("write this name in single brackets", "tulis nama ini dalam satu pasang kurung siku"));
        }
    }
    let mut names: Vec<&str> = out.dependencies.iter().map(|d| d.name.as_str()).collect();
    names.sort_unstable();
    if let Some(twice) = names.windows(2).find(|w| w[0] == w[1]) {
        let name = twice[0];
        return wrong(1, tr!("`{name}` is there twice", "`{name}` ada dua kali"));
    }
    Ok(out)
}

fn read_package(section: &Section, out: &mut Manifest) -> Read<()> {
    if let Some(entry) = get(&section.entries, "name") {
        let name = text(entry)?;
        check_name(name).or_else(|why| wrong(entry.lines.0, why))?;
        out.name = Some(name.to_string());
    }
    if let Some(entry) = get(&section.entries, "version") {
        let version = text(entry)?;
        out.version = Version::parse(version);
        if out.version.is_none() {
            return wrong(entry.lines.0, tr!("'{version}' is not a version; it has three numbers: \"1.2.0\"", "'{version}' bukan versi; versi punya tiga angka: \"1.2.0\""));
        }
    }
    for key in ["description", "license"] {
        get(&section.entries, key).map_or(Ok(""), text)?;
    }
    Ok(())
}

fn read_dependency(name: &str, parts: &[Entry], line: usize) -> Read<Dependency> {
    check_name(name).or_else(|why| wrong(line, why))?;
    const KEYS: [&str; 6] = ["path", "git", "version", "tag", "branch", "rev"];
    let mut found: [Option<&str>; 6] = [None; 6];
    for entry in parts {
        let key = &entry.key;
        let Some(i) = KEYS.iter().position(|k| k == key) else {
            return wrong(entry.lines.0, tr!("`{key}` is not known here; there are path, git, version, tag, branch, rev", "`{key}` tidak dikenal di sini; yang ada: path, git, version, tag, branch, rev"));
        };
        let value = text(entry)?;
        if value.trim().is_empty() || value.contains(char::is_control) {
            return wrong(entry.lines.0, tr!("`{key}` is empty or has control characters", "`{key}` kosong atau berisi karakter kontrol"));
        }
        found[i] = Some(value);
    }
    let [path, git, states @ ..] = found;
    let source = match (path, git, states.iter().flatten().count()) {
        (Some(path), None, 0) => Source::Path(path.replace('\\', "/")),
        (Some(_), ..) => return wrong(line, tr!("`path` stands alone, without git, version, tag, branch or rev", "`path` berdiri sendiri, tanpa git, version, tag, branch, atau rev")),
        (None, None, _) => {
            return wrong(line, tr!("`{name}` needs `git = \"https://...\"` or `path = \"...\"`: there is no central list of packages", "`{name}` membutuhkan `git = \"https://...\"` atau `path = \"...\"`: tidak ada daftar paket pusat"));
        }
        (None, Some(_), 2..) => return wrong(line, tr!("give only one of version, tag, branch, rev", "beri satu saja dari version, tag, branch, rev")),
        (None, Some(url), _) => {
            check_url(url).or_else(|why| wrong(line, why))?;
            let [version, tag, branch, rev] = states;
            let at = match (version, tag, branch, rev) {
                (Some(v), ..) => At::Version(Wanted::parse(v).or_else(|why| wrong(line, why))?),
                (_, Some(tag), ..) => At::Tag(tag.to_string()),
                (_, _, Some(branch), _) => At::Branch(branch.to_string()),
                (.., Some(rev)) if is_commit(rev) => At::Rev(rev.to_ascii_lowercase()),
                (.., Some(rev)) => return wrong(line, tr!("`rev` is a commit such as 3f2a9c1, not `{rev}`", "`rev` adalah commit seperti 3f2a9c1, bukan `{rev}`")),
                _ => At::Head,
            };
            Source::Git { url: url.to_string(), at }
        }
    };
    Ok(Dependency { name: name.to_string(), source })
}

/// The number of a commit, or the beginning of one.
pub fn is_commit(text: &str) -> bool {
    (7..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// All digits of it, for SHA-1 and SHA-256.
pub fn is_full_commit(text: &str) -> bool {
    is_commit(text) && matches!(text.len(), 40 | 64)
}

impl At {
    /// `tag = "v1.2.0"`, or nothing for the main branch.
    fn entry(&self) -> Option<(&'static str, String)> {
        match self {
            At::Version(v) => Some(("version", v.to_string())),
            At::Tag(t) => Some(("tag", t.clone())),
            At::Branch(b) => Some(("branch", b.clone())),
            At::Rev(r) => Some(("rev", r.clone())),
            At::Head => None,
        }
    }

    /// For people.
    pub fn shown(&self) -> String {
        match self {
            At::Version(v) => v.to_string(),
            At::Tag(t) => t.clone(),
            At::Branch(b) => tr!("branch {b}", "cabang {b}"),
            At::Rev(r) => tr!("commit {}", "commit {}", r.get(..10).unwrap_or(r)),
            At::Head => tr!("the main branch", "cabang utama"),
        }
    }
}

impl Source {
    /// The right side of a line in `[dependencies]`.
    pub fn to_toml(&self) -> String {
        match self {
            Source::Path(path) => format!("{{ path = {} }}", quote(path)),
            Source::Git { url, at } => match at.entry() {
                Some((key, value)) => format!("{{ git = {}, {key} = {} }}", quote(url), quote(&value)),
                None => format!("{{ git = {} }}", quote(url)),
            },
        }
    }
}

// ------------------------------------------------------- changing wear.toml

/// The line end that the file uses.
fn newline(source: &str) -> &'static str {
    if source.contains("\r\n") { "\r\n" } else { "\n" }
}

/// Lines `first..=last` of the file, counted from 1, replaced by `new`.
fn replace_lines(source: &str, first: usize, last: usize, new: &str) -> String {
    let mut out = String::new();
    for (i, line) in source.split_inclusive('\n').enumerate() {
        if i + 1 == first {
            out += new;
        }
        if !(first..=last).contains(&(i + 1)) {
            out += line;
        }
    }
    out
}

/// The lines of the text that say something about the dependency.
fn lines_of(source: &str, name: &str) -> Read<Option<(usize, usize)>> {
    let doc = toml::parse(source)?;
    for section in &doc {
        let path: Vec<&str> = section.path.iter().map(String::as_str).collect();
        if path == ["dependencies"] {
            if let Some(entry) = get(&section.entries, name) {
                return Ok(Some(entry.lines));
            }
        }
        if path == ["dependencies", name] {
            let last = section.entries.last().map_or(section.line, |e| e.lines.1);
            return Ok(Some((section.line, last)));
        }
    }
    Ok(None)
}

/// The file without the dependency; None if it has no such line.
pub fn without_dependency(source: &str, name: &str) -> Option<String> {
    let (first, last) = lines_of(source, name).ok()??;
    Some(replace_lines(source, first, last, ""))
}

/// The file with a new or changed dependency. Everything else in it stays as it is.
pub fn with_dependency(source: &str, name: &str, value: &Source) -> Result<String, String> {
    const MARK: char = '\u{feff}';
    if let Some(rest) = source.strip_prefix(MARK) {
        return Ok(format!("{MARK}{}", with_dependency(rest, name, value)?));
    }
    let end = newline(source);
    let line = format!("{name} = {}{end}", value.to_toml());
    let fail = |p: toml::Problem| format!("{MANIFEST}:{}: {}", p.line, p.text);
    let mut source = source.to_string();
    if let Some((first, last)) = lines_of(&source, name).map_err(fail)? {
        let is_table = source.lines().nth(first - 1).is_some_and(|l| l.trim_start().starts_with('['));
        if !is_table {
            return Ok(replace_lines(&source, first, last, &line));
        }
        source = replace_lines(&source, first, last, "");
    }
    if !source.is_empty() && !source.ends_with('\n') {
        source += end;
    }
    let doc = toml::parse(&source).map_err(fail)?;
    match doc.iter().find(|s| s.path == ["dependencies"]) {
        Some(section) => {
            let after = section.entries.last().map_or(section.line, |e| e.lines.1);
            if after >= source.split_inclusive('\n').count() {
                return Ok(source + &line);
            }
            Ok(replace_lines(&source, after + 1, after, &line))
        }
        None => {
            let gap = if source.is_empty() { "" } else { end };
            Ok(format!("{source}{gap}[dependencies]{end}{line}"))
        }
    }
}

/// The file of a new project.
pub fn new_manifest(name: &str) -> String {
    format!("[package]\nname = {}\nversion = \"0.1.0\"\ndescription = \"\"\nlicense = \"\"\n\n[dependencies]\n", quote(name))
}

// ---------------------------------------------------------------- wear.lock

/// A package that was chosen.
#[derive(Clone, Debug, PartialEq)]
pub struct Locked {
    pub name: String,
    pub version: String,
    pub place: LockedPlace,
    /// Names of the packages that it needs.
    pub dependencies: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LockedPlace {
    /// Relative to the folder of the project.
    Path(String),
    Git { url: String, at: At, commit: String, sha256: String },
}

impl Locked {
    /// Whether it comes from this repository.
    pub fn is_from(&self, address: &str) -> bool {
        matches!(&self.place, LockedPlace::Git { url, .. } if url_key(url) == url_key(address))
    }
}

pub fn read_lock(source: &str, shown: &str) -> Result<Vec<Locked>, String> {
    parse_lock(source).map_err(|p| {
        let (line, text) = (p.line.max(1), printable(&p.text));
        tr!(
            "{shown}:{line}: {text}; get the file back from version control, or delete it and run `wear install`",
            "{shown}:{line}: {text}; kembalikan berkas itu dari kontrol versi, atau hapus lalu jalankan `wear install`"
        )
    })
}

/// The format that this program writes.
const LOCK_VERSION: i64 = 1;

fn parse_lock(source: &str) -> Read<Vec<Locked>> {
    let doc = toml::parse(source)?;
    let newer = || tr!("the file was written by a newer version of wear", "berkas ditulis oleh versi wear yang lebih baru");
    match doc.first().and_then(|top| get(&top.entries, "version")) {
        Some(Entry { value: Value::Number(LOCK_VERSION), .. }) => {}
        Some(entry) => return wrong(entry.lines.0, newer()),
        None => return wrong(1, tr!("`version = 1` is missing", "`version = 1` tidak ada")),
    }
    let mut out: Vec<Locked> = vec![];
    for section in doc.iter().skip(1) {
        if section.path != ["package"] || !section.is_list {
            return wrong(section.line, newer());
        }
        let part = |key: &str| get(&section.entries, key).map(text).transpose();
        let need = |key: &str| {
            part(key)?.map(String::from).ok_or_else(|| toml::Problem { line: section.line, text: tr!("`{key}` is missing", "`{key}` tidak ada") })
        };
        let name = need("name")?;
        check_name(&name).or_else(|why| wrong(section.line, why))?;
        if out.iter().any(|p| p.name == name) {
            return wrong(section.line, tr!("`{name}` is there twice", "`{name}` ada dua kali"));
        }
        let place = match part("path")? {
            Some(path) => LockedPlace::Path(path.replace('\\', "/")),
            None => {
                let (url, commit, sha256) = (need("git")?, need("commit")?, need("sha256")?);
                check_url(&url).or_else(|why| wrong(section.line, why))?;
                if !is_full_commit(&commit) {
                    return wrong(section.line, tr!("`{commit}` is not a commit", "`{commit}` bukan commit"));
                }
                let at = match (part("tag")?, part("branch")?, part("rev")?) {
                    (Some(tag), ..) => At::Tag(tag.into()),
                    (_, Some(branch), _) => At::Branch(branch.into()),
                    (.., Some(rev)) => At::Rev(rev.into()),
                    _ => At::Head,
                };
                LockedPlace::Git { url, at, commit, sha256 }
            }
        };
        let list = get(&section.entries, "dependencies").map(|e| &e.value);
        let names = match list {
            Some(Value::List(items)) => items.iter().filter_map(|v| if let Value::Text(t) = v { Some(t.clone()) } else { None }).collect(),
            _ => vec![],
        };
        out.push(Locked { name, version: need("version")?, place, dependencies: names });
    }
    Ok(out)
}

pub fn write_lock(packages: &[Locked]) -> String {
    let mut out = String::from("# Written by wear; keep it with your program. `wear install` gets exactly these packages.\nversion = 1\n");
    for p in packages {
        let _ = write!(out, "\n[[package]]\nname = {}\nversion = {}\n", quote(&p.name), quote(&p.version));
        match &p.place {
            LockedPlace::Path(path) => {
                let _ = writeln!(out, "path = {}", quote(path));
            }
            LockedPlace::Git { url, at, commit, sha256 } => {
                let _ = writeln!(out, "git = {}", quote(url));
                if let Some((key, value)) = at.entry() {
                    let _ = writeln!(out, "{key} = {}", quote(&value));
                }
                let _ = writeln!(out, "commit = {}\nsha256 = {}", quote(commit), quote(sha256));
            }
        }
        if !p.dependencies.is_empty() {
            let names: Vec<String> = p.dependencies.iter().map(|d| quote(d)).collect();
            let _ = writeln!(out, "dependencies = [{}]", names.join(", "));
        }
    }
    out
}

/// `path`, said in a file in the folder `base`. The result is absolute if one of the two is.
pub fn join(base: &str, path: &str) -> String {
    let joined = if is_absolute(path) { path.to_string() } else { format!("{base}/{path}") };
    let joined = if base.is_empty() && !is_absolute(path) { path.to_string() } else { joined };
    wear_sema::normalize(&joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# my program\n[package]\nname = \"app\"\nversion = \"0.1.0\"\nauthors = [\"Budi\"]\n\n[dependencies]\n# drawing\ncolors = { git = \"https://e.org/c\", version = \"1.2\" }   # soon 2.0\ntools = { path = \"..\\\\tools\" }\n\n[dependencies.words]\ngit = \"https://e.org/t\"\ntag = \"v1.0.0\"\n\n[extra]\nx = 1\n";

    fn parse(text: &str) -> Manifest {
        Manifest::parse(text, "wear.toml").unwrap_or_else(|e| panic!("{e}\n{text}"))
    }

    fn git(url: &str, at: At) -> Source {
        Source::Git { url: url.into(), at }
    }

    #[test]
    fn a_manifest() {
        let m = parse(SAMPLE);
        assert_eq!((m.name.as_deref(), m.version.map(|v| v.to_string()).as_deref()), (Some("app"), Some("0.1.0")));
        assert_eq!(m.dependencies.iter().map(|d| (d.name.as_str(), d.source.clone())).collect::<Vec<_>>(), [
            ("colors", git("https://e.org/c", At::Version(Wanted::parse("1.2").unwrap()))),
            ("tools", Source::Path("../tools".into())),
            ("words", git("https://e.org/t", At::Tag("v1.0.0".into()))),
        ]);
        assert!(parse("").dependencies.is_empty());
        assert_eq!(parse(&new_manifest("app")).name.as_deref(), Some("app"));
    }

    #[test]
    fn mistakes_in_a_manifest() {
        for (source, message) in [
            ("[package]\nname = \"My App\"", "wear.toml:2: a package cannot be called"),
            ("[package]\nname = \"json\"", "standard library"),
            ("[package]\nname = 1", "wear.toml:2: `name` must be a text"),
            ("[package]\nversion = \"1.0\"", "three numbers"),
            ("[package]\nlicense = []", "`license` must be a text"),
            ("name = \"x\"", "outside [package]"),
            ("[dependancies]\n", "did you mean [dependencies]?"),
            ("[[package]]\nname = \"x\"", "single brackets"),
            ("[dependencies]\nx = \"1.0\"", "wear.toml:2: write `x = { git"),
            ("[dependencies]\nx = { version = \"1.0\" }", "no central list"),
            ("[dependencies]\nx = { git = \"https://a/b\", tag = \"a\", rev = \"1234567\" }", "only one of"),
            ("[dependencies]\nx = { path = \"a\", tag = \"b\" }", "stands alone"),
            ("[dependencies]\nx = { git = \"ext::sh -c id\" }", "not the address"),
            ("[dependencies]\nx = { git = \"https://a/b\", brnch = \"b\" }", "`brnch` is not known"),
            ("[dependencies]\nx = { git = \"https://a/b\", rev = \"--x\" }", "`rev` is a commit"),
            ("[package]\nversion = \"\\u001b[31m1\"", "'[31m1' is not a version"),
            ("[dependencies]\nx = { path = \"\" }", "empty"),
            ("[dependencies]\nos = { path = \"a\" }", "standard library"),
            ("[dependencies]\n\"../x\" = { path = \"a\" }", "cannot be called"),
            ("[dependencies]\nx = { path = \"a\" }\n[dependencies.x]\npath = \"b\"", "twice"),
        ] {
            let e = Manifest::parse(source, "wear.toml").expect_err(source);
            assert!(e.contains(message) && !e.contains(char::is_control), "{source}: {e}");
        }
    }

    #[test]
    fn changes_leave_the_rest_alone() {
        let new = git("https://e.org/n", At::Branch("main".into()));
        let line = "= { git = \"https://e.org/n\", branch = \"main\" }\n";
        let added = with_dependency(SAMPLE, "fresh", &new).unwrap();
        assert_eq!(added, SAMPLE.replace("tools\" }\n", &format!("tools\" }}\nfresh {line}")));
        let changed = with_dependency(SAMPLE, "colors", &new).unwrap();
        assert_eq!(changed, SAMPLE.replace("colors = { git = \"https://e.org/c\", version = \"1.2\" }   # soon 2.0\n", &format!("colors {line}")));
        let table = with_dependency(SAMPLE, "words", &new).unwrap();
        assert!(!table.contains("[dependencies.words]") && table.contains(&format!("tools\" }}\nwords {line}")) && table.contains("[extra]\nx = 1"), "{table}");
        assert_eq!(parse(&table).dependencies.len(), 3);
        for name in ["colors", "tools", "words"] {
            let less = without_dependency(SAMPLE, name).unwrap();
            assert_eq!(parse(&less).dependencies.len(), 2);
            assert!(less.contains("# drawing") && less.contains("authors") && !less.contains(&format!("{name} =")));
        }
        assert_eq!(without_dependency(SAMPLE, "none"), None);
        for (before, after) in [
            ("", "[dependencies]\nx "),
            ("[package]\nname = \"a\"", "[package]\nname = \"a\"\n\n[dependencies]\nx "),
            ("[dependencies]", "[dependencies]\nx "),
            ("[dependencies]\n\n[package]\n", "[dependencies]\nx "),
            ("[package]\r\n\r\n[dependencies]\r\n", "[package]\r\n\r\n[dependencies]\r\nx "),
            ("\u{feff}[dependencies.x]\npath = \"a\"\n", "\u{feff}[dependencies]\nx "),
        ] {
            let got = with_dependency(before, "x", &new).unwrap();
            assert!(got.starts_with(after), "{before:?}: {got:?}");
            assert_eq!(parse(&got).dependencies.len(), 1);
            assert_eq!(got.contains("}\r\n"), before.contains('\r'));
        }
    }

    #[test]
    fn a_lock_comes_back() {
        let commit = "0123456789abcdef0123456789abcdef01234567".to_string();
        let place = |at: At| LockedPlace::Git { url: "https://e.org/x".into(), at, commit: commit.clone(), sha256: "ab".into() };
        let package = |name: &str, place: LockedPlace| Locked { name: name.into(), version: "1.0.0".into(), place, dependencies: vec![] };
        let mut all = vec![
            package("a", place(At::Tag("v1.0.0".into()))),
            package("b", place(At::Branch("a \"b\"".into()))),
            package("c", place(At::Rev("0123456".into()))),
            package("d", place(At::Head)),
            package("e", LockedPlace::Path("../e".into())),
        ];
        all[0].dependencies = vec!["b".into(), "c".into()];
        let text = write_lock(&all);
        assert_eq!(read_lock(&text, "wear.lock").unwrap(), all);
        assert_eq!(read_lock(&write_lock(&[]), "wear.lock").unwrap(), []);
        for bad in [text.replace("name = \"a\"", "name = \"../a\""), text.replace("https://e", "ext::e"), text.replace("version = 1\n", "version = 2\n"),
                    text.replace("name = \"b\"", "name = \"a\""), text.replacen("commit = \"0", "commit = \"-", 1), String::new(), "<<<<<<< HEAD\n".into()] {
            let e = read_lock(&bad, "wear.lock").unwrap_err();
            assert!(e.starts_with("wear.lock:") && e.contains("wear install"), "{e}");
        }
    }

    #[test]
    fn joined_paths() {
        assert_eq!(join("", "../tools"), "../tools");
        assert_eq!(join("../tools", "../more/./x"), "../more/x");
        assert_eq!(join("../tools", "/abs/x"), "/abs/x");
        assert_eq!(join("/abs/x", "../y"), "/abs/y");
        assert_eq!(join("D:/abs/x", "../y"), "D:/abs/y");
        assert_eq!(join("a", ".."), "");
    }
}
