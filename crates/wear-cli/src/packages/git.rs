//! Reading packages out of git repositories with the `git` program of the system.
//!
//! Nothing is ever checked out: the files are read from the objects and written by [`super::store`], so neither hooks,
//! filters nor links of a repository have any effect.

use super::manifest::is_full_commit;
use super::source::{check_inner_path, check_url};
use super::store::Files;
use super::version::Version;
use crate::toolchain;
use crate::ui::{self, tr};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// What can go wrong, and what may help.
#[derive(Debug)]
pub struct Failure {
    pub text: String,
    pub help: Vec<String>,
    /// Git could not do its work. Trying the same with other packages would only take more time.
    pub is_final: bool,
}

impl From<String> for Failure {
    fn from(text: String) -> Failure {
        Failure { text, help: vec![], is_final: false }
    }
}

impl Failure {
    pub fn with(mut self, help: String) -> Failure {
        self.help.push(help);
        self
    }
}

pub type Done<T> = Result<T, Failure>;

/// The branches and tags of a repository on a server.
#[derive(Clone, Debug, Default)]
pub struct Remote {
    /// Name and commit of the main branch.
    pub head: Option<(Option<String>, String)>,
    pub branches: Vec<(String, String)>,
    pub tags: Vec<(String, String)>,
}

impl Remote {
    pub fn branch(&self, name: &str) -> Option<&str> {
        self.branches.iter().find(|b| b.0 == name).map(|b| b.1.as_str())
    }

    pub fn tag(&self, name: &str) -> Option<&str> {
        self.tags.iter().find(|t| t.0 == name).map(|t| t.1.as_str())
    }

    /// Tags that name a version, the newest first.
    pub fn versions(&self) -> Vec<(Version, &str)> {
        let mut found: Vec<(Version, &str)> = self.tags.iter().filter_map(|t| Some((Version::of_tag(&t.0)?, t.0.as_str()))).collect();
        found.sort_by(|a, b| b.cmp(a));
        found
    }

    /// Whether the numbers of the commits are SHA-256.
    fn is_sha256(&self) -> bool {
        let first = self.head.as_ref().map(|h| &h.1).or(self.branches.first().or(self.tags.first()).map(|b| &b.1));
        first.is_some_and(|commit| commit.len() == 64)
    }

    fn parse(listing: &str) -> Remote {
        let mut out = Remote::default();
        let mut head = None;
        for line in listing.lines() {
            let Some((left, name)) = line.split_once('\t') else { continue };
            if name.contains(char::is_control) {
                continue;
            }
            if let Some(target) = left.strip_prefix("ref: ") {
                if name == "HEAD" {
                    head = target.strip_prefix("refs/heads/").map(String::from);
                }
            } else if !is_full_commit(left) {
                continue;
            } else if name == "HEAD" {
                out.head = Some((None, left.to_string()));
            } else if let Some(branch) = name.strip_prefix("refs/heads/") {
                out.branches.push((branch.to_string(), left.to_string()));
            } else if let Some(tag) = name.strip_prefix("refs/tags/") {
                // `x^{}` is the commit that the tag object `x` stands for, and comes right after it.
                match (tag.strip_suffix("^{}"), out.tags.last_mut()) {
                    (Some(tag), Some(last)) if last.0 == tag => last.1 = left.to_string(),
                    _ => out.tags.push((tag.to_string(), left.to_string())),
                }
            }
        }
        if let Some(found) = &mut out.head {
            found.0 = head;
        }
        out
    }
}

/// A local repository without files, into which the wanted commits are fetched.
pub struct Repository {
    program: PathBuf,
    dir: PathBuf,
    url: String,
    /// `dir` is for commits with SHA-256 numbers.
    is_sha256: bool,
}

impl Repository {
    /// `dir` does not exist yet.
    pub fn new(url: &str, dir: PathBuf) -> Done<Repository> {
        check_url(url)?;
        let program = toolchain::find_program("git").ok_or_else(|| {
            let text = tr!("the program `git` was not found; packages are fetched with it", "program `git` tidak ditemukan; paket diambil dengan program itu");
            let help = vec![tr!("install it from https://git-scm.com", "pasang dari https://git-scm.com")];
            Failure { text, help, is_final: true }
        })?;
        let made = Repository { program, dir, url: url.to_string(), is_sha256: false };
        made.init("sha1")?;
        Ok(made)
    }

    fn init(&self, hash: &str) -> Done<()> {
        let mut cmd = self.plain();
        cmd.env("GIT_DEFAULT_HASH", hash).args(["init", "--quiet", "--bare", "--template="]).arg(&self.dir);
        self.finish(cmd, &[], &tr!("git could not make a folder", "git tidak bisa membuat folder")).map(|_| ())
    }

    /// Git keeps commits with SHA-1 and SHA-256 numbers apart; which ones a repository has shows only when it is read.
    fn suit(&mut self, commit: &str) -> Done<()> {
        let is_sha256 = if is_full_commit(commit) { commit.len() == 64 } else { self.remote()?.is_sha256() };
        if is_sha256 && !self.is_sha256 {
            self.dir.set_extension("sha256");
            self.init("sha256")?;
            self.is_sha256 = true;
        }
        Ok(())
    }

    /// Git without anything that this process happens to have in its environment, in a hook for example.
    fn plain(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_COMMON_DIR",
                     "GIT_NAMESPACE", "GIT_PREFIX", "GIT_QUARANTINE_PATH"] {
            cmd.env_remove(name);
        }
        // Other transports run programs that the address names.
        cmd.env("GIT_ALLOW_PROTOCOL", "file:git:http:https:ssh").env("GIT_TERMINAL_PROMPT", "0");
        cmd
    }

    fn git(&self, args: &[&str]) -> Command {
        let mut cmd = self.plain();
        cmd.arg("--git-dir").arg(&self.dir).args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"]).args(args);
        cmd
    }

    /// Runs git with `input` and gives its output; `failed` says what did not work.
    fn finish(&self, mut cmd: Command, input: &[u8], failed: &str) -> Done<Vec<u8>> {
        let problem = |e: std::io::Error| Failure { text: format!("{failed}: {e}"), help: vec![], is_final: true };
        cmd.stdin(if input.is_empty() { Stdio::null() } else { Stdio::piped() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(problem)?;
        let pipe = child.stdin.take();
        let got = std::thread::scope(|s| {
            // Git answers while it still reads.
            s.spawn(move || pipe.map(|mut p| p.write_all(input)));
            child.wait_with_output()
        })
        .map_err(problem)?;
        if got.status.success() {
            return Ok(got.stdout);
        }
        let mut failure = Failure { text: failed.to_string(), help: vec![], is_final: true };
        let said = String::from_utf8_lossy(&got.stderr);
        // The server may send anything, also commands for the terminal.
        let clean = |l: &str| l.chars().filter(|c| !c.is_control()).collect::<String>();
        failure.help.extend(said.lines().map(clean).map(|l| l.trim_end().to_string()).filter(|l| !l.is_empty()).take(6).map(|l| format!("git: {l}")));
        Err(failure)
    }

    fn unreadable(&self) -> String {
        let url = &self.url;
        tr!("cannot read {url}", "tidak bisa membaca {url}")
    }

    pub fn remote(&self) -> Done<Remote> {
        let cmd = self.git(&["ls-remote", "--symref", "--", &self.url]);
        let listing = self.finish(cmd, &[], &self.unreadable()).map_err(|mut failure| {
            // GitHub asks for a password when a repository does not exist.
            if failure.help.iter().any(|h| h.contains("terminal prompts disabled")) {
                failure.help.push(tr!(
                    "either there is no such repository, or it is private: let git remember the password (git help credentials) or use its ssh address",
                    "repositori itu tidak ada, atau bersifat pribadi: simpan kata sandinya lewat git (git help credentials) atau pakai alamat ssh"
                ));
            }
            failure
        })?;
        Ok(Remote::parse(&String::from_utf8_lossy(&listing)))
    }

    /// Gets a commit and gives its full number.
    pub fn fetch(&mut self, commit: &str) -> Done<String> {
        self.suit(commit)?;
        let this = &*self;
        let fetch = |more: &[&str], what: &[&str]| {
            let start = ["fetch", "--quiet", "--no-tags", "--no-recurse-submodules", "--force"];
            let args = [&start[..], more, &["--", &this.url], what].concat();
            this.finish(this.git(&args), &[], &this.unreadable())
        };
        if is_full_commit(commit) && fetch(&["--depth", "1"], &[commit]).is_ok() {
            return self.resolve(commit);
        }
        // Old servers only give what a branch or tag names, and an abbreviated commit has to be looked up.
        fetch(&[], &["+refs/heads/*:refs/heads/*", "+refs/tags/*:refs/tags/*"])?;
        self.resolve(commit).map_err(|_| {
            let url = &self.url;
            let commit = commit.get(..10).unwrap_or(commit);
            tr!("there is no commit {commit} in {url} (any more)", "tidak ada (lagi) commit {commit} di {url}").into()
        })
    }

    fn resolve(&self, commit: &str) -> Done<String> {
        let wanted = format!("{commit}^{{commit}}");
        let out = self.finish(self.git(&["rev-parse", "--verify", "--quiet", &wanted]), &[], &self.unreadable())?;
        let out = String::from_utf8_lossy(&out).trim().to_string();
        if is_full_commit(&out) { Ok(out) } else { Err(self.unreadable().into()) }
    }

    /// All files of a commit that was fetched. Links are refused, for they could lead out of the package.
    pub fn files(&self, commit: &str) -> Done<Files> {
        let listing = self.finish(self.git(&["ls-tree", "-r", "-z", "--full-tree", commit]), &[], &self.unreadable())?;
        let mut paths = vec![];
        let mut wanted = String::new();
        for line in listing.split(|b| *b == 0).filter(|l| !l.is_empty()) {
            let line = std::str::from_utf8(line).map_err(|_| {
                Failure::from(tr!("a file name in the package is not UTF-8", "sebuah nama berkas di paket bukan UTF-8"))
            })?;
            let (Some((about, path)), url) = (line.split_once('\t'), &self.url) else { return Err(self.unreadable().into()) };
            let mut about = about.split(' ');
            let (mode, id) = (about.next().unwrap_or(""), about.nth(1).unwrap_or(""));
            check_inner_path(path)?;
            // What the package itself has installed is not part of it.
            if path.split('/').any(|p| p == super::manifest::MODULES) {
                continue;
            }
            match mode {
                "100644" | "100755" | "100664" => {
                    paths.push(path.to_string());
                    wanted += id;
                    wanted.push('\n');
                }
                "160000" => ui::note(&tr!("{url}: the submodule {path} is left out", "{url}: submodul {path} tidak diikutkan")),
                _ => return Err(tr!("the package contains the link `{path}`; links are not allowed in packages", "paket berisi tautan `{path}`; tautan tidak boleh ada di dalam paket").into()),
            }
        }
        if paths.is_empty() {
            return Ok(Files::default());
        }
        let blobs = self.finish(self.git(&["cat-file", "--batch"]), wanted.as_bytes(), &self.unreadable())?;
        read_blobs(&blobs, paths).ok_or_else(|| self.unreadable().into()).and_then(|files| Files::new(files).map_err(Failure::from))
    }
}

/// The output of `git cat-file --batch`: for every file a line `<id> blob <size>`, the contents and a line end.
fn read_blobs(mut from: &[u8], paths: Vec<String>) -> Option<Vec<(String, Vec<u8>)>> {
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let end = from.iter().position(|b| *b == b'\n')?;
        let head = std::str::from_utf8(&from[..end]).ok()?;
        let (kind, size) = head.split_once(' ')?.1.split_once(' ')?;
        let mut data = vec![0; size.parse().ok().filter(|n| kind == "blob" && *n <= from.len())?];
        from = &from[end + 1..];
        from.read_exact(&mut data).ok()?;
        from = from.strip_prefix(b"\n")?;
        out.push((path, data));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_of_a_server() {
        let (a, b, c) = ("a".repeat(40), "b".repeat(40), "c".repeat(40));
        let r = Remote::parse(&format!(
            "ref: refs/heads/trunk\tHEAD\n{a}\tHEAD\n{a}\trefs/heads/trunk\n{b}\trefs/heads/x/y\n{b}\trefs/pull/1/head\n{a}\trefs/tags/v1.0.0\n{b}\trefs/tags/v1.10.0\n{c}\trefs/tags/v1.10.0^{{}}\n\
             {c}\trefs/tags/v1.9.0\n{c}\trefs/tags/v2.0.0-rc.1\n{c}\trefs/tags/nightly\nnonsense\n12\trefs/heads/short\n{c}\trefs/tags/bad\u{1b}[31m\n"
        ));
        assert_eq!(r.head, Some((Some("trunk".into()), a.clone())));
        assert_eq!((r.branch("x/y"), r.branch("short"), r.tag("v1.10.0"), r.tag("nightly")), (Some(&*b), None, Some(&*c), Some(&*c)));
        assert_eq!(r.versions().iter().map(|v| v.1).collect::<Vec<_>>(), ["v2.0.0-rc.1", "v1.10.0", "v1.9.0", "v1.0.0"]);
        assert_eq!(r.tags.len(), 5);
        assert!(Remote::parse("").head.is_none() && !Remote::parse("").is_sha256() && !r.is_sha256());
        assert!(Remote::parse(&format!("{}\trefs/tags/v1.0.0\n", "a".repeat(64))).is_sha256());
    }

    #[test]
    fn contents_of_files() {
        let paths = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let got = read_blobs(b"12 blob 3\na\nb\n34 blob 0\n\n", paths(&["x", "y"])).unwrap();
        assert_eq!(got, [("x".to_string(), b"a\nb".to_vec()), ("y".to_string(), vec![])]);
        for bad in [&b"12 missing\n"[..], b"12 blob 9\nabc\n", b"12 tree 1\na\n", b"", b"12 blob 1\nab\n", b"12 blob 99999999999999\na\n"] {
            assert!(read_blobs(bad, paths(&["x"])).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn other_transports_never_reach_git() {
        let dir = std::env::temp_dir().join(format!("wear-never-{}", std::process::id()));
        for url in ["ext::sh -c touch% x", "-u./x", "/tmp"] {
            assert!(Repository::new(url, dir.clone()).is_err());
        }
        assert!(!dir.exists());
    }
}
