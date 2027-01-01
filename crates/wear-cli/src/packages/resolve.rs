//! Chooses one version of every package that a project needs, directly or through other packages.
//!
//! What `wear.lock` says is kept as long as it fits. Otherwise the newest version is taken that is compatible with
//! everything that is asked for. The `wear.toml` of the project itself has the last word: a path, branch or commit there
//! decides.

use super::git::{Done, Failure, Remote, Repository};
use super::manifest::{is_full_commit, join, At, Dependency, Locked, LockedPlace, Manifest, Source, MANIFEST, MODULES};
use super::source::url_key;
use super::store::{Files, Stage};
use super::version::{Version, Wanted};
use crate::ui::{self, tr};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

/// Which packages may become newer although `wear.lock` has a version that fits.
#[derive(Clone, Debug, Default)]
pub enum Fresh {
    #[default]
    Nothing,
    All,
    Names(Vec<String>),
}

impl Fresh {
    fn has(&self, name: &str) -> bool {
        match self {
            Fresh::Nothing => false,
            Fresh::All => true,
            Fresh::Names(names) => names.iter().any(|n| n == name),
        }
    }
}

/// A state of a package that was read.
#[derive(Clone, Debug)]
pub struct Package {
    pub locked: Locked,
    dependencies: Vec<Dependency>,
    /// Where the files were written; None if they are in their place already.
    pub made: Option<PathBuf>,
}

/// Somebody who asks for a package, and for what.
#[derive(Clone, Debug)]
struct Wish {
    by: String,
    /// It stands in the `wear.toml` of the project.
    own: bool,
    source: Source,
}

/// The contents of one commit.
#[derive(Clone)]
struct Contents {
    name: String,
    commit: String,
    version: Option<Version>,
    dependencies: Vec<Dependency>,
    sha256: String,
    made: Option<PathBuf>,
}

/// Where to get a package.
#[derive(Clone, Debug, PartialEq)]
enum Choice {
    Path(String),
    Git { url: String, at: At, commit: String },
}

struct Known {
    repository: Repository,
    remote: Option<Remote>,
}

pub struct Resolver<'a> {
    project: &'a Path,
    lock: &'a [Locked],
    pub fresh: Fresh,
    pub quiet: bool,
    stage: Option<Stage>,
    servers: HashMap<String, Known>,
    read: HashMap<(String, String), Contents>,
}

/// Rounds after which the packages would never settle.
const ROUNDS: usize = 100;

impl<'a> Resolver<'a> {
    pub fn new(project: &'a Path, lock: &'a [Locked], quiet: bool) -> Resolver<'a> {
        Resolver { project, lock, fresh: Fresh::Nothing, quiet, stage: None, servers: HashMap::new(), read: HashMap::new() }
    }

    pub fn stage(&mut self) -> Done<&mut Stage> {
        if self.stage.is_none() {
            self.stage = Some(Stage::new(self.project)?);
        }
        self.stage.as_mut().ok_or_else(|| String::new().into())
    }

    fn known(&mut self, url: &str) -> Done<&mut Known> {
        let key = url_key(url);
        if !self.servers.contains_key(&key) {
            if !self.quiet {
                ui::note(&tr!("reading {url}", "membaca {url}"));
            }
            let dir = self.stage()?.path("git");
            self.servers.insert(key.clone(), Known { repository: Repository::new(url, dir)?, remote: None });
        }
        self.servers.get_mut(&key).ok_or_else(|| String::new().into())
    }

    /// The branches and tags of a repository.
    pub fn remote(&mut self, url: &str) -> Done<&Remote> {
        let known = self.known(url)?;
        if known.remote.is_none() {
            known.remote = Some(known.repository.remote()?);
        }
        known.remote.as_ref().ok_or_else(|| String::new().into())
    }

    /// All packages for the project whose `wear.toml` this is, in the order of their names.
    pub fn run(&mut self, manifest: &Manifest) -> Done<Vec<Package>> {
        let mut chosen: BTreeMap<String, (Choice, Package)> = BTreeMap::new();
        let mut restless = vec![];
        for _ in 0..ROUNDS {
            let wishes = self.wishes(manifest, &chosen);
            let mut changed = vec![];
            let mut problem = None;
            for (name, wishes) in &wishes {
                match self.settle(manifest, name, wishes, chosen.get(name).map(|c| &c.0)) {
                    Ok(None) => {}
                    Ok(Some(new)) => {
                        chosen.insert(name.clone(), new);
                        changed.push(name.clone());
                    }
                    Err(failure) if failure.is_final => return Err(failure),
                    // Perhaps the one who asks for this is replaced by another version in this round.
                    Err(failure) => {
                        problem.get_or_insert(failure);
                    }
                }
            }
            chosen.retain(|name, _| wishes.contains_key(name));
            match problem {
                _ if !changed.is_empty() => restless = changed,
                Some(failure) => return Err(failure),
                None => return Ok(chosen.into_values().map(|(_, package)| package).collect()),
            }
        }
        let names = restless.join("`, `");
        Err(Failure::from(tr!("the packages ask for each other's versions in a circle: `{names}`", "paket-paket saling meminta versi secara melingkar: `{names}`"))
            .with(tr!("a `rev` in the {MANIFEST} of the project decides which commit of a package is taken", "`rev` di {MANIFEST} proyek menentukan commit mana dari sebuah paket yang dipakai")))
    }

    /// The state of one package that suits `wishes`; None if it is the one that was chosen before.
    fn settle(&mut self, manifest: &Manifest, name: &str, wishes: &[Wish], before: Option<&Choice>) -> Done<Option<(Choice, Package)>> {
        if manifest.name.as_deref() == Some(name) {
            let by = &wishes[0].by;
            return Err(tr!("{by} needs the package `{name}`, which is this project", "{by} membutuhkan paket `{name}`, yaitu proyek ini").into());
        }
        let choice = self.choose(name, wishes)?;
        if before == Some(&choice) {
            return Ok(None);
        }
        let package = self.obtain(name, &choice).map_err(|f| self.blame(f, wishes))?;
        Ok(Some((choice, package)))
    }

    /// Everything that the project and the packages it reaches ask for.
    fn wishes(&self, manifest: &Manifest, chosen: &BTreeMap<String, (Choice, Package)>) -> BTreeMap<String, Vec<Wish>> {
        let mut out: BTreeMap<String, Vec<Wish>> = BTreeMap::new();
        for d in &manifest.dependencies {
            out.entry(d.name.clone()).or_default().push(Wish { by: MANIFEST.into(), own: true, source: d.source.clone() });
        }
        let mut seen: HashSet<&str> = HashSet::new();
        let mut open: VecDeque<&str> = manifest.dependencies.iter().map(|d| d.name.as_str()).collect();
        while let Some(name) = open.pop_front() {
            let Some((_, package)) = chosen.get(name).filter(|_| seen.insert(name)) else { continue };
            let by = format!("{} {}", package.locked.name, package.locked.version);
            for d in &package.dependencies {
                let mut source = d.source.clone();
                if let (Source::Path(path), LockedPlace::Path(base)) = (&mut source, &package.locked.place) {
                    *path = join(base, path);
                }
                out.entry(d.name.clone()).or_default().push(Wish { by: by.clone(), own: false, source });
                open.push_back(&d.name);
            }
        }
        out
    }

    /// Adds who wanted a package that cannot be had.
    fn blame(&self, failure: Failure, wishes: &[Wish]) -> Failure {
        match wishes.iter().find(|w| !w.own) {
            Some(w) if !wishes.iter().any(|w| w.own) => {
                let by = &w.by;
                failure.with(tr!("it is needed by {by}", "dibutuhkan oleh {by}"))
            }
            _ => failure,
        }
    }

    fn conflict(&self, name: &str, wishes: &[Wish]) -> Failure {
        let mut failure = Failure::from(tr!("the packages need different versions of `{name}` that do not go together", "paket-paket membutuhkan versi `{name}` yang tidak cocok satu sama lain"));
        let same_place = wishes.windows(2).all(|w| match (&w[0].source, &w[1].source) {
            (Source::Git { url: a, .. }, Source::Git { url: b, .. }) => url_key(a) == url_key(b),
            _ => false,
        });
        for w in wishes {
            let by = &w.by;
            let what = match &w.source {
                Source::Path(path) => path.clone(),
                Source::Git { at, .. } if same_place => at.shown(),
                Source::Git { url, at } => format!("{url} ({})", at.shown()),
            };
            failure = failure.with(tr!("{by} needs {what}", "{by} membutuhkan {what}"));
        }
        failure.with(tr!(
            "a `branch`, `rev` or `path` for `{name}` in the {MANIFEST} of the project decides for all of them",
            "`branch`, `rev`, atau `path` untuk `{name}` di {MANIFEST} proyek menentukan bagi semuanya"
        ))
    }

    fn choose(&mut self, name: &str, wishes: &[Wish]) -> Done<Choice> {
        let own = wishes.iter().find(|w| w.own);
        let decides = own.unwrap_or(&wishes[0]);
        let (url, at) = match &decides.source {
            Source::Path(path) => {
                let same = |w: &Wish| matches!(&w.source, Source::Path(p) if p == path);
                return if own.is_some() || wishes.iter().all(same) { Ok(Choice::Path(path.clone())) } else { Err(self.conflict(name, wishes)) };
            }
            Source::Git { url, at } => (url.clone(), at.clone()),
        };
        let locked = self.lock.iter().find(|l| l.name == name && l.is_from(&url) && !self.fresh.has(name)).map(|l| &l.place);
        let locked = match locked {
            Some(LockedPlace::Git { at, commit, .. }) => Some((at.clone(), commit.clone())),
            _ => None,
        };
        let of_tag = |at: &At| if let At::Tag(tag) = at { Version::of_tag(tag) } else { None };
        // The project can name another repository; then only version numbers mean something in both.
        let (mut others, mut elsewhere) = (vec![], vec![]);
        for w in wishes {
            match &w.source {
                Source::Git { url: other, at } if url_key(other) == url_key(&url) => others.push(at),
                Source::Git { at, .. } if own.is_some() => elsewhere.push(at),
                _ if own.is_some() => {}
                _ => return Err(self.conflict(name, wishes)),
            }
        }
        let is_exact = |at: &At| !matches!(at, At::Version(_)) && of_tag(at).is_none();
        if is_exact(&at) {
            if own.is_none() && others.iter().any(|o| **o != at) {
                return Err(self.conflict(name, wishes));
            }
            let commit = match locked {
                Some((then, commit)) if then == at => commit,
                _ => self.commit_of(&url, &at)?,
            };
            return Ok(Choice::Git { url, at, commit });
        }
        if others.iter().any(|o| is_exact(o)) {
            return Err(self.conflict(name, wishes));
        }
        // A tag is exactly that version, or a newer one if another package needs it.
        let wanted: Vec<Wanted> = others.iter().chain(&elsewhere).filter_map(|at| if let At::Version(w) = at { Some(w.clone()) } else { of_tag(at).map(Wanted::since) }).collect();
        if wanted.iter().any(|a| wanted.iter().any(|b| !a.overlaps(b))) {
            return Err(self.conflict(name, wishes));
        }
        let fits = |v: &Version| wanted.iter().all(|w| w.accepts(v));
        let tag = others.iter().filter_map(|at| of_tag(at).map(|v| (v, (*at).clone()))).max_by(|a, b| a.0.cmp(&b.0));
        if let Some((_, at)) = tag.filter(|(v, _)| fits(v)) {
            let commit = match locked {
                Some((then, commit)) if then == at => commit,
                _ => self.commit_of(&url, &at)?,
            };
            return Ok(Choice::Git { url, at, commit });
        }
        if let Some((at, commit)) = locked.filter(|(at, _)| of_tag(at).is_some_and(|v| fits(&v))) {
            return Ok(Choice::Git { url, at, commit });
        }
        let versions: Vec<(Version, String)> = self.remote(&url)?.versions().into_iter().map(|(v, t)| (v, t.to_string())).collect();
        let Some((_, tag)) = versions.iter().find(|(v, _)| fits(v)) else {
            let asked = others.iter().map(|at| at.shown()).collect::<Vec<_>>().join(", ");
            let failure = Failure::from(tr!("`{name}` has no version that fits {asked}", "`{name}` tidak punya versi yang cocok dengan {asked}"));
            return Err(self.blame(failure.with(known_versions(&url, &versions)), wishes));
        };
        let at = At::Tag(tag.clone());
        let commit = self.commit_of(&url, &at)?;
        Ok(Choice::Git { url, at, commit })
    }

    /// Asks the server which commit a tag or branch is now.
    pub fn commit_of(&mut self, url: &str, at: &At) -> Done<String> {
        let found = match at {
            At::Rev(rev) if is_full_commit(rev) => return Ok(rev.clone()),
            At::Rev(rev) => return self.known(url)?.repository.fetch(rev),
            At::Tag(tag) => self.remote(url)?.tag(tag).map(String::from),
            At::Branch(branch) => self.remote(url)?.branch(branch).map(String::from),
            At::Head => match &self.remote(url)?.head {
                Some((_, commit)) => return Ok(commit.clone()),
                None => return Err(no_head(url, self.remote(url)?)),
            },
            At::Version(_) => None,
        };
        let what = at.shown();
        found.ok_or_else(|| tr!("{url} has no {what}", "{url} tidak punya {what}").into())
    }

    /// Reads a package, from `wear_modules` if it is there as `wear.lock` describes it.
    fn obtain(&mut self, name: &str, choice: &Choice) -> Done<Package> {
        let (url, at, commit) = match choice {
            Choice::Path(path) => return self.folder(name, path),
            Choice::Git { url, at, commit } => (url, at, commit),
        };
        let expected = self.lock.iter().find(|l| l.name == name && l.is_from(url)).and_then(|l| match &l.place {
            LockedPlace::Git { commit: c, sha256, .. } if c == commit => Some(sha256.clone()),
            _ => None,
        });
        if let Some(sha256) = &expected {
            let files = Files::read(&self.project.join(MODULES).join(name)).filter(|f| f.sha256() == *sha256);
            if let Some(files) = files {
                return Ok(contents(&files, url, commit)?.package(url, at));
            }
        }
        let found = self.download(url, commit, at)?;
        if found.locked.name != name {
            let real = &found.locked.name;
            return Err(tr!("the package in {url} is called `{real}`, not `{name}`", "paket di {url} bernama `{real}`, bukan `{name}`").into());
        }
        if let (Some(expected), LockedPlace::Git { sha256, .. }) = (expected, &found.locked.place) {
            if expected != *sha256 && !self.fresh.has(name) {
                return Err(Failure::from(tr!(
                    "the contents of `{name}` are not the ones that wear.lock describes; nothing was installed",
                    "isi `{name}` bukan yang dicatat di wear.lock; tidak ada yang dipasang"
                ))
                .with(tr!("wear.lock: {expected}", "wear.lock: {expected}"))
                .with(tr!("{url}: {sha256}", "{url}: {sha256}"))
                .with(tr!("if wear.lock was changed by mistake, `wear update {name}` writes it anew", "kalau wear.lock berubah karena keliru, `wear update {name}` menulisnya kembali")));
            }
        }
        Ok(found)
    }

    /// Fetches a commit and writes its files next to the installed packages.
    pub fn download(&mut self, url: &str, commit: &str, at: &At) -> Done<Package> {
        let key = (url_key(url), commit.to_string());
        if let Some(known) = self.read.get(&key) {
            return Ok(known.clone().package(url, at));
        }
        let repository = &mut self.known(url)?.repository;
        let commit = repository.fetch(commit)?;
        let files = repository.files(&commit)?;
        let mut found = contents(&files, url, &commit)?;
        found.made = Some(self.stage()?.write(&found.name, &files)?);
        self.read.insert(key, found.clone());
        Ok(found.package(url, at))
    }

    /// A package that is used from the folder where it is.
    fn folder(&self, name: &str, path: &str) -> Done<Package> {
        let manifest = read_folder(self.project, path)?;
        let real = manifest.name.unwrap_or_default();
        if real != name {
            return Err(tr!("the package in {path} is called `{real}`, not `{name}`", "paket di {path} bernama `{real}`, bukan `{name}`").into());
        }
        let place = LockedPlace::Path(path.to_string());
        Ok(finished(name, manifest.version, place, manifest.dependencies, None))
    }

    /// Puts the packages into `wear_modules` and removes those that only the old `wear.lock` has.
    pub fn install(&mut self, packages: &[Package]) -> Done<()> {
        for p in packages {
            if let Some(made) = &p.made {
                self.stage()?.install(&p.locked.name, made)?;
            }
        }
        let stays = |name: &str| packages.iter().any(|p| p.locked.name == name && matches!(p.locked.place, LockedPlace::Git { .. }));
        let gone = self.lock.iter().filter(|l| matches!(l.place, LockedPlace::Git { .. }) && !stays(&l.name));
        for l in gone {
            if self.project.join(MODULES).join(&l.name).symlink_metadata().is_ok() {
                self.stage()?.uninstall(&l.name)?;
            }
        }
        Ok(())
    }
}

/// The newest versions of a package in one line.
pub fn known_versions(url: &str, versions: &[(Version, String)]) -> String {
    let some = versions.iter().take(5).map(|v| v.1.as_str()).collect::<Vec<_>>().join(", ");
    if some.is_empty() {
        return tr!("{url} has no tags like v1.2.0", "{url} tidak punya tag seperti v1.2.0");
    }
    tr!("the newest versions in {url} are {some}", "versi terbaru di {url} adalah {some}")
}

/// The server does not say which branch is the main one: there is nothing at all, or its name has another branch.
pub fn no_head(url: &str, remote: &Remote) -> Failure {
    let branches: Vec<&str> = remote.branches.iter().map(|b| b.0.as_str()).take(5).collect();
    let Some(first) = branches.first() else { return tr!("{url} is empty", "{url} kosong").into() };
    let list = branches.join(", ");
    Failure::from(tr!("{url} does not say which of its branches is the main one: {list}", "{url} tidak menyebutkan mana cabang utamanya: {list}"))
        .with(tr!("name the branch you want, as in {url}@{first}", "sebutkan cabang yang diinginkan, seperti {url}@{first}"))
}

fn no_name(place: &str) -> Failure {
    tr!("the {MANIFEST} in {place} has no `name` in [package]", "{MANIFEST} di {place} tidak punya `name` di [package]").into()
}

/// The `wear.toml` of a package in a folder on this machine.
pub fn read_folder(project: &Path, path: &str) -> Done<Manifest> {
    let file = project.join(path).join(MANIFEST);
    if !file.is_file() {
        let name = file.parent().and_then(|p| p.canonicalize().ok()).and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()));
        return Err(match name {
            Some(name) => tr!(
                "there is no package in {path}: it has no {MANIFEST}. The file needs at least these lines:\n\n[package]\nname = \"{name}\"\n",
                "tidak ada paket di {path}: tidak ada {MANIFEST}. Isinya paling sedikit:\n\n[package]\nname = \"{name}\"\n"
            ),
            None => tr!("there is no package in {path}: the folder does not exist", "tidak ada paket di {path}: foldernya tidak ada"),
        }
        .into());
    }
    let manifest = Manifest::read(&file)?;
    if manifest.name.is_none() { Err(no_name(path)) } else { Ok(manifest) }
}

/// Reads what was fetched from `url` or installed from there.
fn contents(files: &Files, url: &str, commit: &str) -> Done<Contents> {
    let Some(text) = files.get(MANIFEST) else {
        return Err(tr!("{url} is not a package: it has no {MANIFEST}", "{url} bukan paket: tidak ada {MANIFEST}").into());
    };
    let manifest = Manifest::parse(&String::from_utf8_lossy(text), &format!("{url} {MANIFEST}"))?;
    let name = manifest.name.ok_or_else(|| no_name(url))?;
    if let Some(d) = manifest.dependencies.iter().find(|d| matches!(d.source, Source::Path(_))) {
        let other = &d.name;
        return Err(tr!(
            "`{name}` needs `{other}` from a folder; a package from git can only need packages from git",
            "`{name}` membutuhkan `{other}` dari sebuah folder; paket dari git hanya bisa membutuhkan paket dari git"
        )
        .into());
    }
    let (version, dependencies) = (manifest.version, manifest.dependencies);
    Ok(Contents { name, commit: commit.into(), version, dependencies, sha256: files.sha256(), made: None })
}

impl Contents {
    fn package(self, url: &str, at: &At) -> Package {
        // Not everybody remembers to change the number in `wear.toml` as well.
        let version = if let At::Tag(tag) = at { Version::of_tag(tag) } else { None };
        let place = LockedPlace::Git { url: url.into(), at: at.clone(), commit: self.commit, sha256: self.sha256 };
        finished(&self.name, version.or(self.version), place, self.dependencies, self.made)
    }
}

fn finished(name: &str, version: Option<Version>, place: LockedPlace, dependencies: Vec<Dependency>, made: Option<PathBuf>) -> Package {
    let version = version.map_or("0.0.0".to_string(), |v| v.to_string());
    let mut names: Vec<String> = dependencies.iter().map(|d| d.name.clone()).collect();
    names.sort();
    Package { locked: Locked { name: name.into(), version, place, dependencies: names }, dependencies, made }
}
