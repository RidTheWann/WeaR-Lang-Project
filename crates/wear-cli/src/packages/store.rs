//! The folder `wear_modules`: complete packages that appear and disappear in one step.

use super::manifest::MODULES;
use super::source::check_inner_path;
use crate::cache;
use crate::ui::tr;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// The files of a package, sorted by their path with `/` between the names.
#[derive(Debug, Default, PartialEq)]
pub struct Files(Vec<(String, Vec<u8>)>);

impl Files {
    pub fn new(mut files: Vec<(String, Vec<u8>)>) -> Result<Files, String> {
        files.sort();
        // Windows and macOS take `A` and `a` for one file, or one folder.
        let mut seen: HashMap<String, &str> = HashMap::new();
        for (path, _) in &files {
            for end in path.match_indices('/').map(|(i, _)| i).chain([path.len()]) {
                let name = &path[..end];
                if seen.insert(name.to_lowercase(), name).is_some_and(|other| other != name) {
                    return Err(tr!("two names in the package differ only in small and capital letters: {name}", "dua nama di dalam paket hanya berbeda huruf besar dan kecil: {name}"));
                }
            }
        }
        Ok(Files(files))
    }

    pub fn get(&self, path: &str) -> Option<&[u8]> {
        self.0.iter().find(|f| f.0 == path).map(|f| f.1.as_slice())
    }

    /// What is in a folder. None if there is something that no package contains, such as a link.
    pub fn read(dir: &Path) -> Option<Files> {
        fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, Vec<u8>)>) -> Option<()> {
            for entry in std::fs::read_dir(dir).ok()? {
                let entry = entry.ok()?;
                let path = format!("{prefix}{}", entry.file_name().to_str()?);
                let kind = entry.file_type().ok()?;
                if kind.is_dir() {
                    walk(&entry.path(), &format!("{path}/"), out)?;
                } else if kind.is_file() {
                    out.push((path, std::fs::read(entry.path()).ok()?));
                } else {
                    return None;
                }
            }
            Some(())
        }
        let mut files = vec![];
        if !dir.symlink_metadata().ok()?.is_dir() {
            return None;
        }
        walk(dir, "", &mut files)?;
        files.sort();
        Some(Files(files))
    }

    /// SHA-256 of the list that `sha256sum` prints for the sorted files: `<hash>  <path>` in every line.
    pub fn sha256(&self) -> String {
        let list: String = self.0.iter().map(|(path, data)| format!("{}  {path}\n", cache::sha256_hex(data))).collect();
        cache::sha256_hex(list.as_bytes())
    }

    /// Writes everything into the new folder `dir`.
    fn write(&self, dir: &Path) -> Result<(), String> {
        let fail = |path: &Path, e: std::io::Error| {
            let path = path.display();
            tr!("cannot write {path}: {e}", "tidak bisa menulis {path}: {e}")
        };
        std::fs::create_dir(dir).map_err(|e| fail(dir, e))?;
        for (path, data) in &self.0 {
            check_inner_path(path)?;
            let file = path.split('/').fold(dir.to_path_buf(), |at, part| at.join(part));
            let folder = file.parent().unwrap_or(dir);
            std::fs::create_dir_all(folder).map_err(|e| fail(folder, e))?;
            let made = std::fs::File::create_new(&file).and_then(|mut f| std::io::Write::write_all(&mut f, data));
            made.map_err(|e| fail(&file, e))?;
        }
        Ok(())
    }
}

/// Removes a folder with everything in it, also with files that are write-protected as those of git are.
pub fn remove_tree(dir: &Path) {
    #[cfg(windows)]
    fn unlock(dir: &Path) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(meta) = entry.path().symlink_metadata() else { continue };
            if meta.is_dir() {
                unlock(&entry.path());
            } else if meta.permissions().readonly() {
                let mut permissions = meta.permissions();
                permissions.set_readonly(false);
                let _ = std::fs::set_permissions(entry.path(), permissions);
            }
        }
    }
    #[cfg(windows)]
    if std::fs::remove_dir_all(dir).is_ok() {
        return;
    } else {
        unlock(dir);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Replaces a file in one step.
pub fn write_file(path: &Path, text: &str) -> Result<(), String> {
    let part = path.with_extension(format!("part{}", std::process::id()));
    std::fs::write(&part, text).and_then(|_| std::fs::rename(&part, path)).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        let path = path.display();
        tr!("cannot write {path}: {e}", "tidak bisa menulis {path}: {e}")
    })
}

fn cannot_create(path: &Path, e: std::io::Error) -> String {
    let path = path.display();
    tr!("cannot create {path}: {e}", "tidak bisa membuat {path}: {e}")
}

/// Folders of runs that were stopped are removed after this time.
const LEFTOVER: Duration = Duration::from_secs(3600);

/// A folder inside `wear_modules` where packages are put together. It disappears with this value.
pub struct Stage {
    modules: PathBuf,
    dir: PathBuf,
    count: usize,
    /// `wear_modules` was made for this.
    is_new: bool,
}

impl Stage {
    pub fn new(project: &Path) -> Result<Stage, String> {
        static NUMBER: AtomicUsize = AtomicUsize::new(0);
        let modules = project.join(MODULES);
        // What is replaced is deleted, so a project from somebody else must not name another folder here.
        if modules.is_symlink() {
            let modules = modules.display();
            return Err(tr!("{modules} is a link; packages are only written into a folder of the project", "{modules} adalah tautan; paket hanya ditulis ke folder di dalam proyek"));
        }
        let is_new = !modules.exists();
        std::fs::create_dir_all(&modules).map_err(|e| cannot_create(&modules, e))?;
        // Another process that had the same number and was stopped may have left a folder.
        let dir = loop {
            let dir = modules.join(format!(".wear-{}-{}.part", std::process::id(), NUMBER.fetch_add(1, Ordering::Relaxed)));
            match std::fs::create_dir(&dir) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                made => break made.map(|_| dir.clone()).map_err(|e| cannot_create(&dir, e))?,
            }
        };
        if is_new {
            // The packages can be had again with `wear install`, so version control need not keep them.
            std::fs::write(modules.join(".gitignore"), "*\n").map_err(|e| cannot_create(&modules, e))?;
        }
        cache::remove_leftovers(&modules, LEFTOVER);
        Ok(Stage { modules, dir, count: 0, is_new })
    }

    /// A path in the folder that nothing has yet.
    pub fn path(&mut self, name: &str) -> PathBuf {
        self.count += 1;
        self.dir.join(format!("{name}-{}", self.count))
    }

    pub fn write(&mut self, name: &str, files: &Files) -> Result<PathBuf, String> {
        let dir = self.path(name);
        files.write(&dir)?;
        Ok(dir)
    }

    /// Makes the folder `from` the installed package. What was there before is removed.
    pub fn install(&mut self, name: &str, from: &Path) -> Result<(), String> {
        let place = self.modules.join(name);
        let fail = |e: std::io::Error| {
            let place = place.display();
            tr!("cannot replace {place}: {e}", "tidak bisa mengganti {place}: {e}")
        };
        let old = self.path("old");
        let had = place.symlink_metadata().is_ok();
        if had {
            std::fs::rename(&place, &old).map_err(fail)?;
        }
        std::fs::rename(from, &place).map_err(|e| {
            if had {
                let _ = std::fs::rename(&old, &place);
            }
            fail(e)
        })
    }

    pub fn uninstall(&mut self, name: &str) -> Result<(), String> {
        let place = self.modules.join(name);
        if place.symlink_metadata().is_err() {
            return Ok(());
        }
        let old = self.path("old");
        std::fs::rename(&place, old).map_err(|e| {
            let place = place.display();
            tr!("cannot remove {place}: {e}", "tidak bisa menghapus {place}: {e}")
        })
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        remove_tree(&self.dir);
        let left = std::fs::read_dir(&self.modules).map_or(0, |d| d.flatten().filter(|e| e.file_name() != ".gitignore").count());
        if self.is_new && left == 0 {
            remove_tree(&self.modules);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &str)]) -> Files {
        Files::new(list.iter().map(|(p, t)| (p.to_string(), t.as_bytes().to_vec())).collect()).unwrap()
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wear-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn hash_of_the_contents() {
        // printf 'a\n' > mod.wr; mkdir sub; printf 'b' > sub/x.wr; sha256sum mod.wr sub/x.wr | sha256sum
        let f = files(&[("sub/x.wr", "b"), ("mod.wr", "a\n")]);
        assert_eq!(f.sha256(), "fe47fa976c24d53623ec8d6c5a7a2bfe4d2c670f10df1b5bab4f2f5f4d77bca0");
        assert_eq!(f.get("mod.wr"), Some(&b"a\n"[..]));
        assert_ne!(f.sha256(), files(&[("mod.wr", "a\n"), ("sub/y.wr", "b")]).sha256());
        for (one, two, is_good) in [("A.wr", "a.wr", false), ("A/x.wr", "a/y.wr", false), ("a/B/x", "a/b", false), ("a/x.wr", "a/y.wr", true), ("a/b", "b/A", true)] {
            assert_eq!(Files::new([one, two].map(|p| (p.to_string(), vec![])).to_vec()).is_ok(), is_good, "{one} {two}");
        }
    }

    #[test]
    fn a_package_appears_in_one_step() {
        let project = folder("stage");
        let modules = project.join(MODULES);
        let list = files(&[("mod.wr", "a\n"), ("sub/x.wr", "b")]);
        {
            let mut stage = Stage::new(&project).unwrap();
            let made = stage.write("colors", &list).unwrap();
            assert!(!modules.join("colors").exists());
            stage.install("colors", &made).unwrap();
            let next = stage.write("colors", &files(&[("mod.wr", "new")])).unwrap();
            stage.install("colors", &next).unwrap();
            assert!(stage.install("colors", &modules.join("none")).is_err());
        }
        assert_eq!(Files::read(&modules.join("colors")), Some(files(&[("mod.wr", "new")])));
        assert_eq!(std::fs::read_dir(&modules).unwrap().count(), 2, "only the package and .gitignore");
        Stage::new(&project).unwrap().uninstall("colors").unwrap();
        assert!(!modules.join("colors").exists() && modules.exists());
        std::fs::remove_dir_all(&modules).unwrap();
        drop(Stage::new(&project).unwrap());
        assert!(!modules.exists(), "a run that installs nothing leaves nothing");
        // Folders that stopped runs with the same process number have left.
        let mut first = Stage::new(&project).unwrap();
        let number: usize = first.dir.to_string_lossy().trim_end_matches(".part").rsplit('-').next().unwrap().parse().unwrap();
        for i in number + 1..number + 20 {
            std::fs::create_dir_all(modules.join(format!(".wear-{}-{i}.part/colors-1/x", std::process::id()))).unwrap();
        }
        first.write("colors", &list).unwrap();
        Stage::new(&project).unwrap().write("colors", &list).unwrap();
        assert!(files(&[("../x", "")]).write(&project.join("bad")).is_err());
        std::fs::remove_dir_all(&project).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn links_are_no_part_of_a_package() {
        let dir = folder("links");
        std::fs::create_dir(dir.join("p")).unwrap();
        std::fs::write(dir.join("p/mod.wr"), "a").unwrap();
        std::os::unix::fs::symlink(dir.join("p"), dir.join("q")).unwrap();
        assert!(Files::read(&dir.join("p")).is_some() && Files::read(&dir.join("q")).is_none());
        std::os::unix::fs::symlink("/etc/passwd", dir.join("p/x")).unwrap();
        assert!(Files::read(&dir.join("p")).is_none());
        // A project from somebody else must not reach other folders through its `wear_modules`.
        std::os::unix::fs::symlink(dir.join("p"), dir.join(MODULES)).unwrap();
        assert!(Stage::new(&dir).is_err_and(|e| e.contains("is a link")) && dir.join("p/mod.wr").is_file());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
