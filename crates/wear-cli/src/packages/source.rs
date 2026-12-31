//! Names of packages and the places they come from. Everything that is given to git or used as a part of a path was
//! accepted here first.

use super::manifest::MODULES;
use crate::ui::tr;
use wear_syntax::dialect::Words;

/// Names of files and folders in every project.
const TAKEN: [&str; 3] = ["main", "mod", MODULES];

/// Whether `import name` can mean a package at all.
pub fn is_name(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_';
    name.len() <= 64 && name.starts_with(|c: char| c.is_ascii_lowercase()) && name.bytes().all(plain)
}

/// The first part of the name of a standard module.
pub fn is_standard(name: &str) -> bool {
    wear_sema::std_module_names().any(|m| m.split('/').next() == Some(name))
}

/// Explains why a package cannot have this name.
pub fn check_name(name: &str) -> Result<(), String> {
    if !is_name(name) {
        let name = name.escape_debug();
        return Err(tr!(
            "a package cannot be called `{name}`: use small letters a-z, digits and _, a letter first",
            "paket tidak bisa bernama `{name}`: pakai huruf kecil a-z, angka, dan _, diawali huruf"
        ));
    }
    if is_standard(name) {
        return Err(tr!(
            "a package cannot be called `{name}`: that is a module of the standard library",
            "paket tidak bisa bernama `{name}`: itu modul pustaka standar"
        ));
    }
    let is_word = Words::new(None).keyword(name).is_some_and(|(_, soft)| !soft);
    if is_word || TAKEN.contains(&name) || !is_portable(name) {
        return Err(tr!("a package cannot be called `{name}`: the name has another meaning", "paket tidak bisa bernama `{name}`: nama itu punya arti lain"));
    }
    Ok(())
}

/// A name for the package in the folder `folder`: `My-App` gives `my_app`.
pub fn name_for(folder: &str) -> String {
    let mut name = String::new();
    for c in folder.chars() {
        match c.to_ascii_lowercase() {
            c if c.is_ascii_lowercase() || c.is_ascii_digit() => name.push(c),
            _ if name.ends_with('_') || name.is_empty() => {}
            _ => name.push('_'),
        }
    }
    name.truncate(50);
    let name = name.trim_end_matches('_');
    let name = if name.is_empty() { "project" } else { name };
    if check_name(name).is_ok() { name.to_string() } else { format!("my_{name}") }
}

/// Whether a file or folder can have this name on every system, and stays where it is put.
pub fn is_portable(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end().to_ascii_lowercase();
    let numbered = |s: &str| {
        let number = s.strip_prefix("com").or(s.strip_prefix("lpt")).unwrap_or("");
        number.chars().count() == 1 && number.chars().all(|c| c.is_ascii_digit() || matches!(c, '¹' | '²' | '³'))
    };
    let device = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul" | "conin$" | "conout$") || numbered(&stem);
    let ends_well = !name.ends_with(['.', ' ']);
    let has_bad = name.contains(|c: char| c.is_control() || matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*'));
    !name.is_empty() && !device && ends_well && !has_bad
}

/// Checks the path of a file inside a package. It names something in the folder of the package on every system.
pub fn check_inner_path(path: &str) -> Result<(), String> {
    // Git's own folder, also under the short name that Windows makes for it.
    let is_git = |part: &str| part.eq_ignore_ascii_case(".git") || part.to_ascii_lowercase().starts_with("git~");
    if path.split('/').all(|part| is_portable(part) && !is_git(part)) {
        return Ok(());
    }
    let path = path.escape_debug();
    Err(tr!("the file name `{path}` is not allowed in a package", "nama berkas `{path}` tidak boleh ada di dalam paket"))
}

const SCHEMES: [&str; 5] = ["https", "http", "ssh", "git", "file"];

/// Whether this is how git writes a place on a server without `://`: `git@host:path`.
fn is_scp(url: &str) -> bool {
    let Some((host, path)) = url.split_once(':') else { return false };
    let host = host.rsplit_once('@').map_or(host, |(user, host)| if is_host(user) { host } else { "" });
    // One letter is a drive of Windows.
    host.len() > 1 && is_host(host) && !path.is_empty() && !path.starts_with(['-', ':'])
}

fn is_host(text: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_');
    text.starts_with(|c: char| c.is_ascii_alphanumeric()) && text.bytes().all(plain)
}

/// Accepts what git may be asked to read: `https://`, `http://`, `ssh://`, `git://`, `file://` and `user@host:path`.
/// Git knows more, among others `ext::command`, which runs a program.
pub fn check_url(url: &str) -> Result<(), String> {
    let shown = url.escape_debug();
    let wrong = || {
        Err(tr!(
            "`{shown}` is not the address of a git repository; it looks like https://github.com/owner/name",
            "`{shown}` bukan alamat repositori git; bentuknya seperti https://github.com/pemilik/nama"
        ))
    };
    if url.starts_with('-') || url.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return wrong();
    }
    let Some((scheme, rest)) = url.split_once("://") else { return if is_scp(url) { Ok(()) } else { wrong() } };
    if !SCHEMES.contains(&scheme) {
        return wrong();
    }
    if scheme == "file" {
        return if rest.starts_with('/') && rest.len() > 1 { Ok(()) } else { wrong() };
    }
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (user, host) = authority.rsplit_once('@').map_or((None, authority), |(u, h)| (Some(u), h));
    if user.is_some_and(|u| u.contains(':')) {
        return Err(tr!(
            "the address contains a password, which would be written into wear.toml; let git remember it (git help credentials)",
            "alamat itu berisi kata sandi, yang akan tertulis di wear.toml; simpan lewat git (git help credentials)"
        ));
    }
    let (name, port) = host.rsplit_once(':').filter(|(_, p)| p.bytes().all(|b| b.is_ascii_digit())).unwrap_or((host, ""));
    let good = is_host(name) || name.starts_with('[') && name.ends_with(']') && port.len() < 6;
    if good && user.is_none_or(is_host) && !path.trim_matches('/').is_empty() { Ok(()) } else { wrong() }
}

/// The same for every spelling of an address: `git@github.com:a/b.git` and `https://github.com/a/b`.
pub fn url_key(url: &str) -> String {
    let tidy = |path: &str| path.trim_matches('/').trim_end_matches(".git").trim_end_matches('/').to_string();
    let (host, path) = match url.split_once("://") {
        Some(("file", path)) => return format!("file:///{}", tidy(path)),
        Some((_, rest)) => rest.split_once('/').unwrap_or((rest, "")),
        None => url.split_once(':').unwrap_or((url, "")),
    };
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h).to_ascii_lowercase();
    let path = tidy(path);
    // GitHub does not distinguish `A/b` and `a/b`.
    let path = if host == "github.com" { path.to_ascii_lowercase() } else { path };
    format!("{host}/{path}")
}

/// What stands behind `wear add`.
#[derive(Debug, PartialEq)]
pub enum Place {
    Folder(String),
    /// The address, and what followed the `@`.
    Git(String, Option<String>),
}

pub fn is_absolute(path: &str) -> bool {
    let b = path.as_bytes();
    path.starts_with(['/', '\\']) || b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\')
}

/// Understands `./folder`, `owner/repo`, `host.org/owner/repo` and every address of [`check_url`], the last ones also
/// with `@version`. `is_package` tells whether a folder on this machine is a package.
pub fn parse_place(word: &str, is_package: &dyn Fn(&str) -> bool) -> Result<Place, String> {
    let looks_like_folder = is_absolute(word) || word.starts_with(['.', '~']) || word.contains('\\');
    if is_package(word) || looks_like_folder {
        return Ok(Place::Folder(word.replace('\\', "/")));
    }
    // The `@` of `git@host:path` belongs to the address.
    let path_start = match word.split_once("://") {
        Some((scheme, rest)) => scheme.len() + 3 + rest.find('/').unwrap_or(rest.len()),
        None if is_scp(word) => word.find(':').unwrap_or(0),
        None => 0,
    };
    let (place, at) = match word[path_start..].find('@') {
        Some(i) => (&word[..path_start + i], Some(&word[path_start + i + 1..])),
        None => (word, None),
    };
    if at.is_some_and(str::is_empty) {
        return Err(tr!("the version after `@` is missing: {word}", "versi setelah `@` tidak ada: {word}"));
    }
    let parts: Vec<&str> = place.split('/').collect();
    let plain = parts.iter().all(|p| is_host(p));
    let url = match parts.as_slice() {
        [owner, _] if plain && !owner.contains(['.', '_']) => format!("https://github.com/{}", place.trim_end_matches(".git")),
        [host, _, _, ..] if plain && host.contains('.') => format!("https://{place}"),
        _ => place.to_string(),
    };
    if plain && parts.len() == 1 {
        return Err(tr!(
            "no folder `{place}` with a wear.toml here, and there is no central list of packages: give the address of a git repository, `owner/name` on GitHub, or a folder",
            "tidak ada folder `{place}` berisi wear.toml di sini, dan tidak ada daftar paket pusat: beri alamat repositori git, `pemilik/nama` di GitHub, atau sebuah folder"
        ));
    }
    check_url(&url)?;
    Ok(Place::Git(url, at.map(String::from)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for good in ["colors", "a", "x2", "wear_colors", "warna", "catch"] {
            assert_eq!(check_name(good), Ok(()), "{good}");
        }
        for bad in ["", "Colors", "wear-colors", "2x", "_x", "a.b", "a/b", "..", "é", "json", "os", "urllib", "class", "fungsi", "import", "main", "mod", "wear_modules",
                    "con", "nul", "com1", &"a".repeat(65), "a b", "a\n"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        for (folder, name) in [("app", "app"), ("My-App", "my_app"), ("wear--colors!", "wear_colors"), ("2048", "my_2048"), ("json", "my_json"), ("音", "project"),
                               ("_x", "x"), ("class", "my_class"), ("a.b c", "a_b_c")] {
            assert_eq!(name_for(folder), name);
            assert_eq!(check_name(name), Ok(()));
        }
    }

    #[test]
    fn paths_inside_a_package() {
        for good in ["mod.wr", "a/b/c.wr", ".gitignore", "a b.txt", "é.wr", "..a", "console.wr", "com10.wr", "com.wr", "comé.wr"] {
            assert_eq!(check_inner_path(good), Ok(()), "{good}");
        }
        for bad in ["", "/etc/passwd", "../x", "a/../b", "a//b", "a/", "./a", "C:/x", "C:x", "a\\..\\b", "x:stream", ".git/config", "a/.GIT/hooks/x", "git~1/x", "aux.wr",
                    "a/NUL", "com¹.txt", "lpt3", "CONIN$", "what?.txt", "a*", "<b>", "\"q\"", "a|b", "x.", "x ", "a\u{1}", "a\0"] {
            assert!(check_inner_path(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn addresses() {
        for good in ["https://github.com/a/b", "http://localhost:8080/x.git", "ssh://git@host.org:22/a/b", "git://host/x", "file:///tmp/a%20b",
                     "file:///C:/repos/x", "git@github.com:a/b.git", "host.org:a", "https://[::1]:80/x", "https://user@host/x"] {
            assert_eq!(check_url(good), Ok(()), "{good}");
        }
        for bad in ["", "-x", "--upload-pack=touch x", "ext::sh -c id", "ext::sh", "fd::17", "https::x", "https://", "https://host", "https://host/", "https://-oProxy/x",
                    "ssh://-oProxyCommand=x/y", "ssh://a@-x/y", "-x@host:y", "host:-x", "host::x", "ftp://host/x", "file://host", "file://", "/tmp/x", "C:/x", "c:x", "a/b",
                    "https://a b/c", "https://a/b\nc", "https://user:secret@host/x", "HTTPS://host/x", "javascript:x y"] {
            assert!(check_url(bad).is_err(), "{bad:?}");
        }
        let same = ["https://github.com/a/b", "https://GitHub.com/a/b.git", "http://github.com/a/b/", "git@github.com:a/b.git", "ssh://git@github.com/A/b"];
        same.iter().for_each(|u| assert_eq!(url_key(u), "github.com/a/b", "{u}"));
        assert_eq!(url_key("file:///tmp/x.git"), "file:///tmp/x");
        assert_ne!(url_key("https://github.com/a/b"), url_key("https://github.com/a/c"));
    }

    #[test]
    fn places() {
        let place = |word: &str| parse_place(word, &|p| p == "lib" || p == "./a@b" || p == "own/tools");
        let git = |url: &str, at: Option<&str>| Ok(Place::Git(url.into(), at.map(String::from)));
        assert_eq!(place("budi/colors"), git("https://github.com/budi/colors", None));
        assert_eq!(place("budi/colors.git@1.2"), git("https://github.com/budi/colors", Some("1.2")));
        assert_eq!(place("budi/colors@feature/x@y"), git("https://github.com/budi/colors", Some("feature/x@y")));
        assert_eq!(place("gitlab.com/a/b/c@v1.0.0"), git("https://gitlab.com/a/b/c", Some("v1.0.0")));
        assert_eq!(place("https://user@host/a@main"), git("https://user@host/a", Some("main")));
        assert_eq!(place("git@github.com:a/b"), git("git@github.com:a/b", None));
        assert_eq!(place("git@github.com:a/b@v2"), git("git@github.com:a/b", Some("v2")));
        assert_eq!(place("file:///tmp/a@1"), git("file:///tmp/a", Some("1")));
        for folder in ["../x", "./a@b", ".", "/abs", "lib", "own/tools", "C:/x"] {
            assert_eq!(place(folder), Ok(Place::Folder(folder.into())));
        }
        assert_eq!(place("..\\x\\y"), Ok(Place::Folder("../x/y".into())));
        for bad in ["colors", "colors@1.2", "a/b@", "-x/y", "a/-b", "ext::sh -c id", "a b/c", "", "@", "--x"] {
            assert!(place(bad).is_err(), "{bad:?}: {:?}", place(bad));
        }
    }
}
