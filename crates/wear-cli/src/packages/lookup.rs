//! Where the compiler finds packages: the project that the main file belongs to and what is installed there.

use super::manifest::{join, read_lock, LockedPlace, Manifest, LOCK, MANIFEST, MODULES};
use super::source::is_name;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use wear_sema::{normalize, Home};

/// Normalized absolute path of a file or folder, which does not have to exist.
fn absolute(path: &Path) -> Option<String> {
    std::path::absolute(path).ok().map(|p| normalize(&p.to_string_lossy()))
}

/// With one `/` at the end.
fn folder(path: &str) -> String {
    format!("{}/", path.trim_end_matches('/'))
}

/// The nearest folder at or above `dir` with a `wear.toml`. A package inside `wear_modules` belongs to the project that
/// has installed it.
pub fn project_of(dir: &Path) -> Option<PathBuf> {
    let dir = std::path::absolute(dir).ok()?;
    let is_installed = |d: &Path| d.parent().and_then(Path::file_name).is_some_and(|n| n == MODULES);
    let mut projects = dir.ancestors().filter(|d| d.join(MANIFEST).is_file());
    let first = projects.next()?;
    let outer = if is_installed(first) { projects.find(|d| !is_installed(d)) } else { None };
    Some(outer.unwrap_or(first).to_path_buf())
}

/// The project of a program that is being compiled. Paths are absolute, with `/` at the end of a folder.
struct Project {
    root: String,
    /// Name in its own `wear.toml`.
    name: Option<String>,
    /// Packages that are used from where they are.
    folders: Vec<(String, String)>,
    dependencies: Vec<String>,
    /// What is wrong with `wear.toml` or `wear.lock`.
    problem: Option<String>,
}

pub struct Lookup {
    /// The current folder, if files are named relative to it.
    base: Option<String>,
    project: Option<Project>,
    /// Without a project: a folder whose files can be imported from everywhere.
    start: Option<String>,
    /// The files that this depends on, until someone asks for them.
    pub inputs: RefCell<Vec<PathBuf>>,
}

impl Lookup {
    pub fn new(main: &Path, start: Option<&Path>) -> Lookup {
        let base = if main.is_absolute() { None } else { absolute(Path::new(".")) };
        let project = project_of(main.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")));
        let inputs = project.iter().flat_map(|p| [p.join(MANIFEST), p.join(LOCK)]).collect();
        let start = start.and_then(absolute).map(|f| folder(&f));
        Lookup { base, project: project.and_then(|p| Project::read(&p)), start, inputs: RefCell::new(inputs) }
    }

    /// The short name of a file or folder, relative to the current folder if the main file is named like that.
    fn shown(&self, path: &str) -> String {
        let Some(base) = &self.base else { return path.to_string() };
        let folder = path.ends_with('/');
        let (from, to): (Vec<&str>, Vec<&str>) = (parts(base), parts(path));
        let same = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
        if same == 0 && !from.is_empty() {
            // Another drive.
            return path.to_string();
        }
        let up = from[same..].iter().map(|_| "..");
        let names: Vec<&str> = up.chain(to[same..].iter().copied()).collect();
        names.join("/") + if folder && !names.is_empty() { "/" } else { "" }
    }

    /// `../a/b.wr` is `b.wr` for a program that runs in `a`: a module must not be loaded under two names.
    pub fn tidy(&self, path: String) -> String {
        match &self.base {
            Some(base) if path.starts_with("../") => self.shown(&normalize(&format!("{base}/{path}"))),
            _ => path,
        }
    }

    /// The project or package that the file belongs to.
    pub fn home(&self, file: &str) -> Home {
        match self.package_of(file) {
            Some(folder) => Home::Package(self.shown(&folder)),
            None => {
                let root = self.project.as_ref().map(|p| &p.root).or(self.start.as_ref());
                root.map_or(Home::Nowhere, |f| Home::Project(self.shown(f)))
            }
        }
    }

    /// The folder of the package that the file belongs to, if it is not a file of the project itself.
    fn package_of(&self, file: &str) -> Option<String> {
        let project = self.project.as_ref()?;
        let path = match &self.base {
            Some(base) if !super::source::is_absolute(file) => normalize(&format!("{base}/{file}")),
            _ => file.to_string(),
        };
        let installed = path.strip_prefix(&project.modules()).and_then(|rest| rest.split_once('/')).map(|(name, _)| project.installed(name));
        // The project may lie inside a package that it uses, as an example does.
        let folders = project.folders.iter().map(|f| f.1.clone()).chain(installed).chain([project.root.clone()]);
        folders.filter(|f| path.starts_with(f)).max_by_key(String::len).filter(|f| *f != project.root)
    }

    /// The folder of a package.
    pub fn package(&self, name: &str) -> Option<String> {
        let project = self.project.as_ref()?;
        if !is_name(name) {
            return None;
        }
        if project.name.as_deref() == Some(name) {
            return Some(self.shown(&project.root));
        }
        if let Some((_, folder)) = project.folders.iter().find(|f| f.0 == name) {
            return Some(self.shown(folder));
        }
        let folder = self.shown(&project.installed(name));
        // `wear install` may put it there while `wear watch` waits.
        self.inputs.borrow_mut().push(PathBuf::from(&folder));
        Path::new(if folder.is_empty() { "." } else { &folder }).is_dir().then_some(folder)
    }

    /// Names of all packages that can be imported.
    pub fn names(&self) -> Vec<String> {
        let Some(project) = &self.project else { return vec![] };
        let installed = std::fs::read_dir(project.modules()).into_iter().flatten().flatten().filter(|e| e.path().is_dir());
        let mut names: Vec<String> = installed.filter_map(|e| e.file_name().into_string().ok()).filter(|n| is_name(n)).collect();
        names.extend(project.name.iter().cloned().chain(project.folders.iter().map(|f| f.0.clone())));
        names.sort();
        names.dedup();
        names
    }

    /// Whether the file is part of a package that was downloaded, so that nobody here can repair it.
    pub fn is_installed(&self, file: &str) -> bool {
        let modules = self.project.as_ref().map(Project::modules);
        modules.is_some_and(|m| self.package_of(file).is_some_and(|f| f.starts_with(&m)))
    }

    /// What to do when a module was not found.
    pub fn advice(&self, name: &str) -> Option<(String, String)> {
        let project = self.project.as_ref()?;
        if let Some(problem) = &project.problem {
            return Some((problem.clone(), problem.clone()));
        }
        // A package in a folder may have got a new dependency since the last `wear install`.
        let needs = |folder: &String| Manifest::read(&Path::new(folder).join(MANIFEST)).is_ok_and(|m| m.dependency(name).is_some());
        let known = || project.dependencies.iter().any(|d| d == name) || project.folders.iter().any(|f| needs(&f.1));
        (self.package(name).is_none() && known()).then(|| {
            (
                format!("the package `{name}` is not installed; run `wear install`"),
                format!("paket `{name}` belum dipasang; jalankan `wear install`"),
            )
        })
    }
}

fn parts(path: &str) -> Vec<&str> {
    path.split('/').filter(|p| !p.is_empty()).collect()
}

impl Project {
    fn read(root: &Path) -> Option<Project> {
        let root_path = absolute(root)?;
        let mut out = Project { root: folder(&root_path), name: None, folders: vec![], dependencies: vec![], problem: None };
        match Manifest::read(&root.join(MANIFEST)) {
            Ok(m) => {
                out.name = m.name;
                out.dependencies = m.dependencies.into_iter().map(|d| d.name).collect();
            }
            Err(e) => out.problem = Some(e),
        }
        let lock = root.join(LOCK);
        if let Ok(text) = std::fs::read_to_string(&lock) {
            match read_lock(&text, &lock.display().to_string()) {
                Ok(packages) => {
                    for p in packages {
                        if let LockedPlace::Path(path) = p.place {
                            out.folders.push((p.name, folder(&join(&root_path, &path))));
                        }
                    }
                }
                Err(e) => out.problem = out.problem.or(Some(e)),
            }
        }
        Some(out)
    }

    fn modules(&self) -> String {
        format!("{}{MODULES}/", self.root)
    }

    fn installed(&self, name: &str) -> String {
        format!("{}{name}/", self.modules())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(base: Option<&str>, root: &str) -> Lookup {
        let folders = vec![("tools".to_string(), "/w/tools/".to_string())];
        let project = Project { root: root.into(), name: Some("app".into()), folders, dependencies: vec!["gone".into()], problem: None };
        Lookup { base: base.map(String::from), project: Some(project), start: None, inputs: RefCell::default() }
    }

    #[test]
    fn names_of_files() {
        let l = lookup(Some("/w/app/tests"), "/w/app/");
        for (long, short) in [
            ("/w/app/tests/a.wr", "a.wr"),
            ("/w/app/tests/", ""),
            ("/w/app/", "../"),
            ("/w/app/mod.wr", "../mod.wr"),
            ("/w/tools/", "../../tools/"),
            ("/w/app/tests/x/y.wr", "x/y.wr"),
        ] {
            assert_eq!(l.shown(long), short);
        }
        assert_eq!(l.tidy("../tests/a.wr".into()), "a.wr");
        assert_eq!(l.tidy("../../app/b.wr".into()), "../b.wr");
        assert_eq!(l.tidy("a/b.wr".into()), "a/b.wr");
        assert_eq!(l.tidy("/w/app/tests/a.wr".into()), "/w/app/tests/a.wr");
        let l = lookup(None, "/w/app/");
        assert_eq!((l.shown("/w/app/"), l.tidy("/w/x.wr".into())), ("/w/app/".to_string(), "/w/x.wr".to_string()));
        assert_eq!(lookup(Some("C:/w/app"), "D:/x/").shown("D:/x/"), "D:/x/");
    }

    #[test]
    fn homes_of_files() {
        let l = lookup(Some("/w/app/wear_modules/colors"), "/w/app/");
        assert_eq!(l.home("mod.wr"), Home::Package(String::new()));
        assert_eq!(l.home("sub/x.wr"), Home::Package(String::new()));
        assert_eq!(l.home("../text/mod.wr"), Home::Package("../text/".into()));
        assert_eq!(l.home("../../main.wr"), Home::Project("../../".into()));
        assert_eq!(l.home("../../../tools/a.wr"), Home::Package("../../../tools/".into()));
        assert!(l.is_installed("mod.wr") && !l.is_installed("../../../tools/a.wr") && !l.is_installed("../../main.wr"));
        let l = lookup(Some("/w/app"), "/w/app/");
        assert_eq!(l.home("main.wr"), Home::Project(String::new()));
        assert_eq!(l.home("wear_modules/colors/mod.wr"), Home::Package("wear_modules/colors/".into()));
        assert!(l.is_installed("wear_modules/colors/mod.wr") && !l.is_installed("main.wr"));
        assert_eq!((l.package("app"), l.package("tools")), (Some(String::new()), Some("../tools/".into())));
        assert_eq!((l.package("none"), l.package("../x"), l.package("Tools")), (None, None, None));
        assert!(l.advice("gone").is_some_and(|a| a.0.contains("wear install")) && l.advice("other").is_none());
        let l = lookup(Some("/w/tools/examples"), "/w/tools/examples/");
        assert_eq!((l.home("main.wr"), l.home("../mod.wr")), (Home::Project(String::new()), Home::Package("../".into())));
        let l = lookup(None, "/w/app/");
        assert_eq!(l.home("/w/app/wear_modules/colors/mod.wr"), Home::Package("/w/app/wear_modules/colors/".into()));
        assert_eq!(l.package("tools"), Some("/w/tools/".into()));
    }
}
