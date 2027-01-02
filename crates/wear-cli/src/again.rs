//! `wear run` of a program that did not change since it was compiled: nothing is read except the times of its files.
//!
//! Next to the program in the cache lies a record of everything it was made from. Its name depends on how the
//! program was asked for, see [`record_path`].

use crate::args::{self, Mode, Opts};
use crate::build::Kind;
use crate::cache;
use crate::kilat;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A file that was written this shortly before it was read can be written again without getting another time.
const SETTLED: Duration = Duration::from_secs(2);
const MAGIC: &str = "wear run 1";

/// What can be seen of a file without reading it: size and time of the last change in nanoseconds.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    size: u64,
    time: u128,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok()?;
    let time = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    Some(Stamp { size: meta.len(), time })
}

fn hash(path: &Path) -> Option<String> {
    Some(cache::quick_key(&[&fs::read(path).ok()?]))
}

/// One line of the record: the path, and its state or `-` for a file that does not exist.
struct Input {
    path: PathBuf,
    /// Stamp, hash of the contents, and whether the stamp alone proves that the contents are the same.
    state: Option<(Stamp, String, bool)>,
}

impl Input {
    fn look(path: &Path) -> Option<Input> {
        let path = path.to_path_buf();
        let Some(stamp) = stamp(&path) else { return Some(Input { path, state: None }) };
        let hash = if path.is_dir() { "directory".to_string() } else { hash(&path)? };
        let written = UNIX_EPOCH + Duration::from_nanos(u64::try_from(stamp.time).ok()?);
        let settled = SystemTime::now().duration_since(written).is_ok_and(|age| age > SETTLED);
        Some(Input { path, state: Some((stamp, hash, settled)) })
    }

    /// The file still has the same contents.
    fn same(&self) -> bool {
        match (&self.state, stamp(&self.path)) {
            (None, None) => true,
            (Some((old, text, settled)), Some(now)) => {
                *settled && *old == now || old.size == now.size && hash(&self.path).as_ref() == Some(text)
            }
            _ => false,
        }
    }

    fn write(&self) -> Option<String> {
        let path = self.path.to_str().filter(|p| !p.contains('\n'))?;
        Some(match &self.state {
            None => format!("- {path}\n"),
            Some((s, hash, settled)) => format!("{} {} {hash} {} {path}\n", s.size, s.time, *settled as u8),
        })
    }

    fn parse(line: &str) -> Option<Input> {
        if let Some(path) = line.strip_prefix("- ") {
            return Some(Input { path: path.into(), state: None });
        }
        let mut parts = line.splitn(5, ' ');
        let mut next = || parts.next();
        let stamp = Stamp { size: next()?.parse().ok()?, time: next()?.parse().ok()? };
        let state = Some((stamp, next()?.to_string(), next()? == "1"));
        Some(Input { path: next()?.into(), state })
    }
}

/// Another compiler, directory, file name, use (`what`) or option can make another program.
fn record_path(dir: &Path, main: &Path, opts: &Opts, what: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let compiler = stamp(&exe)?;
    let here = std::env::current_dir().ok()?;
    let key = cache::quick_key(&[
        exe.to_str()?.as_bytes(),
        &compiler.size.to_le_bytes(),
        &compiler.time.to_le_bytes(),
        here.to_str()?.as_bytes(),
        main.to_str()?.as_bytes(),
        opts.dialect.as_deref().unwrap_or("").as_bytes(),
        &[crate::front::is_strict() as u8],
        what.as_bytes(),
    ]);
    Some(dir.join(format!("{key}.run")))
}

/// Records exist only for programs of Kilat. With an option of wear among the arguments of the program, the front end
/// looks for a mistake.
fn applies(opts: &Opts) -> bool {
    let kind = Kind::parse(opts.target.as_deref());
    kind.is_ok_and(|k| kilat::wanted(&k, opts.mode.unwrap_or(Mode::Quick), opts))
        && !opts.args.iter().any(|a| args::is_known(a))
        && !crate::front::verifying()
}

/// The compiled program, if nothing it was made from has changed.
pub fn find(main: &Path, opts: &Opts, what: &str) -> Option<PathBuf> {
    if !applies(opts) {
        return None;
    }
    let dir = cache::dir()?;
    let record = record_path(&dir, main, opts, what)?;
    let text = fs::read_to_string(&record).ok()?;
    let mut lines = text.lines();
    if lines.next()? != MAGIC {
        return None;
    }
    let program = dir.join(lines.next()?);
    let inputs: Vec<Input> = lines.map(Input::parse).collect::<Option<_>>()?;
    if !inputs.iter().all(Input::same) || !cache::claim(&program) {
        return None;
    }
    cache::claim(&record);
    // Files that were new then are not any more, and some have only got another time.
    let plain = |i: &Input| matches!(&i.state, Some((old, _, true)) if stamp(&i.path) == Some(*old)) || i.state.is_none();
    if !inputs.iter().all(plain) {
        let now: Option<Vec<Input>> = inputs.iter().map(|i| Input::look(&i.path)).collect();
        // Only if nothing has changed since the comparison above.
        let unchanged = |a: &Input, b: &Input| a.state.as_ref().map(|s| &s.1) == b.state.as_ref().map(|s| &s.1);
        if let Some(now) = now.filter(|now| now.iter().zip(&inputs).all(|(a, b)| unchanged(a, b))) {
            store(&record, &program, &now);
        }
    }
    Some(program)
}

/// What the files were like before the compiler read them.
pub struct Before {
    time: SystemTime,
}

pub fn before() -> Before {
    Before { time: SystemTime::now() }
}

/// Remembers what `program` was made from. Programs with warnings are compiled every time, so that nobody
/// misses them.
pub fn remember(main: &Path, opts: &Opts, what: &str, inputs: &[PathBuf], before: &Before, program: &Path) {
    if !applies(opts) {
        return;
    }
    let Some(record) = cache::dir().and_then(|dir| record_path(&dir, main, opts, what)) else { return };
    let Some(inputs) = inputs.iter().map(|p| Input::look(p)).collect::<Option<Vec<_>>>() else { return };
    // A file that was changed while the compiler was working may not be the one it has read.
    let limit = before.time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    if inputs.iter().all(|i| i.state.as_ref().is_none_or(|s| s.0.time < limit)) {
        store(&record, program, &inputs);
    }
}

fn store(record: &Path, program: &Path, inputs: &[Input]) {
    let Some(name) = program.file_name().and_then(|n| n.to_str()) else { return };
    let Some(lines) = inputs.iter().map(Input::write).collect::<Option<String>>() else { return };
    let part = record.with_extension(format!("run{}", std::process::id()));
    if fs::write(&part, format!("{MAGIC}\n{name}\n{lines}")).is_ok() {
        let _ = fs::rename(&part, record);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_can_be_read_again() {
        let stamp = Stamp { size: 12, time: 1_700_000_000_123_456_789 };
        for state in [None, Some((stamp, "abc".to_string(), true)), Some((stamp, "def".to_string(), false))] {
            let input = Input { path: "a dir/with spaces.wr".into(), state };
            let line = input.write().unwrap();
            let again = Input::parse(line.trim_end()).unwrap();
            assert_eq!(again.path, input.path);
            assert_eq!(again.write(), Some(line));
        }
        assert!(Input::parse("12 x").is_none());
    }

    #[test]
    fn changes_are_noticed() {
        let file = std::env::temp_dir().join(format!("wear-again-{}", std::process::id()));
        let _ = fs::remove_file(&file);
        let missing = Input::look(&file).unwrap();
        assert!(missing.same());
        fs::write(&file, "one").unwrap();
        assert!(!missing.same());
        // Just written: the time proves nothing yet, so the contents are compared.
        let fresh = Input::look(&file).unwrap();
        assert!(fresh.same() && !fresh.state.as_ref().unwrap().2);
        let time = fs::metadata(&file).unwrap().modified().unwrap();
        fs::write(&file, "two").unwrap();
        fs::File::options().write(true).open(&file).unwrap().set_modified(time).unwrap();
        assert!(!fresh.same());
        // Old enough: the same time is enough, and another time with the same contents is no change.
        let old = SystemTime::now() - Duration::from_secs(100);
        fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
        let settled = Input::look(&file).unwrap();
        assert!(settled.same() && settled.state.as_ref().unwrap().2);
        fs::write(&file, "two").unwrap();
        assert!(settled.same());
        fs::write(&file, "three").unwrap();
        assert!(!settled.same());
        fs::remove_file(&file).unwrap();
        assert!(!settled.same());
    }
}
