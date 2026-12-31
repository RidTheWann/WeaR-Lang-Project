//! Packages: `wear add`, `remove`, `install`, `update` and `list`. docs/PACKAGES.md describes them for users.

pub mod lookup;
pub mod manifest;
mod git;
mod resolve;
mod source;
mod store;
mod toml;
mod version;

use crate::args::{nearest, Opts};
use crate::front::{EXIT_COMPILE_ERROR, EXIT_USAGE};
use crate::ui::{self, tr};
use git::{Done, Failure};
use manifest::{is_commit, is_full_commit, read_lock, with_dependency, without_dependency, write_lock, At, Locked, LockedPlace, Manifest, Source, LOCK, MANIFEST, MODULES};
use resolve::{known_versions, read_folder, Fresh, Package, Resolver};
use source::{is_absolute, parse_place, Place};
use std::path::{Path, PathBuf};
use store::write_file;
use version::{Version, Wanted};

pub use manifest::new_manifest;
pub use source::name_for;

fn usage(text: String) -> i32 {
    ui::error(&text);
    EXIT_USAGE
}

fn report(failure: Failure) -> i32 {
    ui::error(&failure.text);
    failure.help.iter().for_each(|h| ui::help(h));
    EXIT_COMPILE_ERROR
}

/// A project with its two files.
struct Project {
    root: PathBuf,
    /// Text of `wear.toml`.
    text: String,
    manifest: Manifest,
    lock: Vec<Locked>,
    lock_text: Option<String>,
}

impl Project {
    /// The project of the current folder. For `wear add` a folder without `wear.toml` becomes one.
    fn open(create: bool) -> Done<Project> {
        let here = std::env::current_dir().map_err(|e| Failure::from(e.to_string()))?;
        let Some(root) = lookup::project_of(&here) else {
            if !create {
                return Err(Failure::from(tr!("there is no {MANIFEST} here or in a folder above", "tidak ada {MANIFEST} di sini atau di folder atasnya"))
                    .with(tr!("`wear new name` makes a project, `wear add` turns this folder into one", "`wear new nama` membuat proyek, `wear add` menjadikan folder ini proyek")));
            }
            let name = here.file_name().map_or(String::new(), |n| name_for(&n.to_string_lossy()));
            let text = new_manifest(&name);
            let manifest = Manifest::parse(&text, MANIFEST)?;
            return Ok(Project { root: here, text, manifest, lock: vec![], lock_text: None });
        };
        let read = |name: &str| {
            std::fs::read_to_string(root.join(name)).map_err(|e| tr!("cannot read {name}: {e}", "tidak bisa membaca {name}: {e}"))
        };
        let text = read(MANIFEST)?;
        let manifest = Manifest::parse(&text, MANIFEST)?;
        let lock_text = if root.join(LOCK).exists() { Some(read(LOCK)?) } else { None };
        let lock = lock_text.as_ref().map_or(Ok(vec![]), |t| read_lock(t, LOCK))?;
        Ok(Project { root, text, manifest, lock, lock_text })
    }

    /// Installs what `resolver` finds for `text`, the new contents of `wear.toml`, and writes the two files.
    fn apply(&self, text: &str, resolver: &mut Resolver) -> Done<Vec<Package>> {
        let manifest = Manifest::parse(text, MANIFEST)?;
        let packages = resolver.run(&manifest)?;
        resolver.install(&packages)?;
        if text != self.text || !self.root.join(MANIFEST).exists() {
            write_file(&self.root.join(MANIFEST), text)?;
        }
        let locked: Vec<Locked> = packages.iter().map(|p| p.locked.clone()).collect();
        let lock = write_lock(&locked);
        // Version control may have changed the line ends.
        let same = self.lock_text.as_ref().is_some_and(|t| t.replace("\r\n", "\n") == lock);
        if !same && !(locked.is_empty() && self.lock_text.is_none()) {
            write_file(&self.root.join(LOCK), &lock)?;
        }
        Ok(packages)
    }

    /// Prints what is different now.
    fn tell(&self, packages: &[Package], quiet: bool) {
        if quiet {
            return;
        }
        let mut same = 0;
        for p in packages {
            let (name, new) = (&p.locked.name, shown_version(&p.locked));
            match self.lock.iter().find(|l| l.name == *name) {
                None => ui::outln(&tr!("added {name} {new}", "{name} {new} ditambahkan")),
                Some(old) if old.place != p.locked.place || old.version != p.locked.version => {
                    let old = shown_version(old);
                    ui::outln(&tr!("changed {name} {old} -> {new}", "{name} {old} -> {new} diganti"));
                }
                Some(_) if p.made.is_some() => ui::outln(&tr!("installed {name} {new}", "{name} {new} dipasang")),
                Some(_) => same += 1,
            }
        }
        for l in self.lock.iter().filter(|l| !packages.iter().any(|p| p.locked.name == l.name)) {
            let name = &l.name;
            ui::outln(&tr!("removed {name}", "{name} dihapus"));
        }
        if same > 0 && same == packages.len() && same == self.lock.len() {
            let s = if same == 1 { "" } else { "s" };
            ui::outln(&tr!("everything is in place ({same} package{s})", "semuanya sudah terpasang ({same} paket)"));
        }
    }
}

/// `1.2.0`, with the commit where the version says little.
fn shown_version(p: &Locked) -> String {
    let version = &p.version;
    match &p.place {
        LockedPlace::Git { at: At::Tag(tag), .. } if Version::of_tag(tag).is_some() => version.clone(),
        LockedPlace::Git { commit, .. } => format!("{version} ({})", commit.get(..10).unwrap_or(commit)),
        LockedPlace::Path(path) => format!("{version} ({path})"),
    }
}

/// `path`, typed in the folder `here`, as `wear.toml` in `root` has to write it.
fn from_root(path: &str, here: &Path, root: &Path) -> String {
    if is_absolute(path) {
        return wear_sema::normalize(path);
    }
    // The current folder is the one of the project or lies below it.
    let below = here.strip_prefix(root).map(|b| b.to_string_lossy().replace('\\', "/")).unwrap_or_default();
    let path = manifest::join(&below, path);
    if path.starts_with("../") { path } else { format!("./{path}") }
}

/// What to write into `wear.toml` for `wear add url@at`.
fn choose_state(resolver: &mut Resolver, url: &str, at: Option<&str>) -> Done<At> {
    let remote = resolver.remote(url)?.clone();
    let versions: Vec<(Version, String)> = remote.versions().into_iter().map(|(v, t)| (v, t.to_string())).collect();
    let Some(at) = at else {
        if let Some((newest, _)) = versions.iter().find(|(v, _)| v.is_release()) {
            return Ok(At::Version(Wanted::since(newest.clone())));
        }
        return match remote.head {
            Some((Some(branch), _)) => Ok(At::Branch(branch)),
            Some(_) => Ok(At::Head),
            None => Err(tr!("{url} is empty", "{url} kosong").into()),
        };
    };
    if let Some(wanted) = Wanted::parse(at).ok().filter(|w| versions.iter().any(|(v, _)| w.accepts(v))) {
        return Ok(At::Version(wanted));
    }
    if remote.tag(at).is_some() {
        return Ok(At::Tag(at.into()));
    }
    if remote.branch(at).is_some() {
        return Ok(At::Branch(at.into()));
    }
    if is_commit(at) {
        let rev = at.to_ascii_lowercase();
        return Ok(At::Rev(if is_full_commit(at) { rev } else { resolver.commit_of(url, &At::Rev(rev))? }));
    }
    let at = at.escape_debug();
    Err(Failure::from(tr!("{url} has no version, tag or branch `{at}`", "{url} tidak punya versi, tag, atau cabang `{at}`")).with(known_versions(url, &versions)))
}

// ----------------------------------------------------------------- commands

pub fn add(opts: &Opts) -> Result<i32, i32> {
    if opts.files.is_empty() {
        return Err(usage(tr!("usage: wear add <git address | owner/repo | folder>[@version]", "pemakaian: wear add <alamat git | pemilik/repo | folder>[@versi]")));
    }
    let project = Project::open(true).map_err(report)?;
    add_all(&project, opts).map_err(report)?;
    Ok(0)
}

fn add_all(project: &Project, opts: &Opts) -> Done<()> {
    let here = std::env::current_dir().map_err(|e| Failure::from(e.to_string()))?;
    let mut resolver = Resolver::new(&project.root, &project.lock, opts.quiet);
    let mut text = project.text.clone();
    let mut names = vec![];
    for word in &opts.files {
        let (name, source) = match parse_place(word, &|p| Path::new(p).join(MANIFEST).is_file())? {
            Place::Folder(path) => {
                let path = from_root(&path, &here, &project.root);
                let found = read_folder(&project.root, &path)?;
                (found.name.unwrap_or_default(), Source::Path(path))
            }
            Place::Git(url, at) => {
                let at = choose_state(&mut resolver, &url, at.as_deref())?;
                let commit = match &at {
                    At::Version(w) => {
                        let versions = resolver.remote(&url)?.versions();
                        let tag = versions.iter().find(|(v, _)| w.accepts(v)).map(|(_, t)| At::Tag(t.to_string()));
                        resolver.commit_of(&url, tag.as_ref().unwrap_or(&at))?
                    }
                    at => resolver.commit_of(&url, at)?,
                };
                let found = resolver.download(&url, &commit, &at)?;
                (found.locked.name, Source::Git { url, at })
            }
        };
        if project.manifest.name.as_ref() == Some(&name) {
            return Err(tr!("`{name}` is the name of this project", "`{name}` adalah nama proyek ini").into());
        }
        text = with_dependency(&text, &name, &source)?;
        names.push(name);
    }
    resolver.fresh = Fresh::Names(names.clone());
    let packages = project.apply(&text, &mut resolver)?;
    project.tell(&packages, opts.quiet);
    if !opts.quiet {
        let name = &names[0];
        ui::note(&tr!("use it with `import {name}`", "pakai dengan `impor {name}`"));
    }
    Ok(())
}

pub fn remove(opts: &Opts) -> Result<i32, i32> {
    if opts.files.is_empty() {
        return Err(usage(tr!("usage: wear remove <name>", "pemakaian: wear remove <nama>")));
    }
    let project = Project::open(false).map_err(report)?;
    let mut text = project.text.clone();
    for name in &opts.files {
        let Some(new) = without_dependency(&text, name) else {
            let mut message = tr!("`{name}` is not in the [dependencies] of {MANIFEST}", "`{name}` tidak ada di [dependencies] pada {MANIFEST}");
            if let Some(near) = nearest(name, project.manifest.dependencies.iter().map(|d| d.name.as_str())) {
                message += &tr!(" (did you mean {near}?)", " (maksudnya {near}?)");
            }
            ui::error(&message);
            return Err(EXIT_COMPILE_ERROR);
        };
        text = new;
    }
    let mut resolver = Resolver::new(&project.root, &project.lock, opts.quiet);
    let packages = project.apply(&text, &mut resolver).map_err(report)?;
    project.tell(&packages, opts.quiet);
    for p in packages.iter().filter(|p| opts.files.contains(&p.locked.name)) {
        let name = &p.locked.name;
        let by = packages.iter().filter(|o| o.locked.dependencies.contains(name)).map(|o| o.locked.name.as_str()).collect::<Vec<_>>().join(", ");
        ui::note(&tr!("{name} stays because {by} needs it", "{name} tetap ada karena dibutuhkan {by}"));
    }
    Ok(0)
}

pub fn install(opts: &Opts) -> Result<i32, i32> {
    if let Some(word) = opts.files.first() {
        ui::error(&tr!("`wear install` takes no names: it installs what {MANIFEST} and {LOCK} say", "`wear install` tidak menerima nama: yang dipasang adalah isi {MANIFEST} dan {LOCK}"));
        ui::help(&tr!("a new package comes with `wear add {word}`", "paket baru ditambahkan dengan `wear add {word}`"));
        return Err(EXIT_USAGE);
    }
    let project = Project::open(false).map_err(report)?;
    let mut resolver = Resolver::new(&project.root, &project.lock, opts.quiet);
    let changed: Vec<&str> = project.lock.iter().filter(|l| is_changed(&project.root, l)).map(|l| l.name.as_str()).collect();
    let packages = project.apply(&project.text, &mut resolver).map_err(report)?;
    for name in changed.iter().filter(|n| packages.iter().any(|p| p.locked.name == **n && p.made.is_some())) {
        ui::note(&tr!(
            "{MODULES}/{name} was not what {LOCK} describes and was replaced; to change a package use a `path`",
            "{MODULES}/{name} tidak sama dengan catatan {LOCK} dan sudah diganti; untuk mengubah paket gunakan `path`"
        ));
    }
    if packages.is_empty() && !opts.quiet {
        ui::outln(&tr!("no packages", "tidak ada paket"));
    }
    project.tell(&packages, opts.quiet);
    Ok(0)
}

/// Whether an installed package has other contents than `wear.lock` says.
fn is_changed(root: &Path, l: &Locked) -> bool {
    let LockedPlace::Git { sha256, .. } = &l.place else { return false };
    let dir = root.join(MODULES).join(&l.name);
    dir.symlink_metadata().is_ok() && store::Files::read(&dir).is_none_or(|f| f.sha256() != *sha256)
}

pub fn update(opts: &Opts) -> Result<i32, i32> {
    let project = Project::open(false).map_err(report)?;
    let known = |name: &str| project.manifest.dependency(name).is_some() || project.lock.iter().any(|l| l.name == name);
    if let Some(name) = opts.files.iter().find(|n| !known(n)) {
        ui::error(&tr!("the project has no package `{name}`", "proyek ini tidak punya paket `{name}`"));
        return Err(EXIT_COMPILE_ERROR);
    }
    let mut resolver = Resolver::new(&project.root, &project.lock, opts.quiet);
    resolver.fresh = if opts.files.is_empty() { Fresh::All } else { Fresh::Names(opts.files.clone()) };
    let packages = project.apply(&project.text, &mut resolver).map_err(report)?;
    project.tell(&packages, opts.quiet);
    Ok(0)
}

pub fn list(opts: &Opts) -> Result<i32, i32> {
    if let Some(word) = opts.files.first() {
        return Err(usage(tr!("unexpected argument '{word}'", "argumen '{word}' tidak diharapkan")));
    }
    let project = Project::open(false).map_err(report)?;
    let mut rows: Vec<[String; 3]> = vec![];
    for d in &project.manifest.dependencies {
        if !project.lock.iter().any(|l| l.name == d.name) {
            rows.push([d.name.clone(), "-".into(), missing()]);
        }
    }
    for l in &project.lock {
        let from = match &l.place {
            LockedPlace::Path(path) => path.clone(),
            LockedPlace::Git { url, at, commit, .. } => {
                let commit = commit.get(..10).unwrap_or(commit);
                let at = if matches!(at, At::Rev(_)) { String::new() } else { format!("{} ", at.shown()) };
                format!("{url} {at}({commit})")
            }
        };
        let there = match &l.place {
            LockedPlace::Path(path) => project.root.join(path).join(MANIFEST).is_file(),
            LockedPlace::Git { .. } => project.root.join(MODULES).join(&l.name).is_dir(),
        };
        let mut about = from;
        if project.manifest.dependency(&l.name).is_none() {
            let by = project.lock.iter().filter(|o| o.dependencies.contains(&l.name)).map(|o| o.name.as_str()).collect::<Vec<_>>().join(", ");
            about += &tr!(", needed by {by}", ", dibutuhkan {by}");
        }
        if !there {
            about = format!("{about}: {}", missing());
        }
        rows.push([l.name.clone(), l.version.clone(), about]);
    }
    if rows.is_empty() {
        ui::outln(&tr!("no packages", "tidak ada paket"));
        return Ok(0);
    }
    rows.sort();
    let width = |i: usize| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0);
    let (first, second) = (width(0), width(1));
    for [name, version, about] in &rows {
        ui::outln(&format!("{name:<first$}  {version:<second$}  {about}"));
    }
    Ok(0)
}

fn missing() -> String {
    tr!("not installed, run `wear install`", "belum dipasang, jalankan `wear install`")
}
