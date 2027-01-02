//! Names of variables, functions, types and modules.
//!
//! Every text exists once for the whole process, so that a name is as small as a number: it is copied without counting
//! references, two names are compared by their places, and the hash of the text is known. What the names of all programs
//! take is never given back; an editor session with thousands of changes collects some hundred kilobytes.

use crate::map::of_bytes;
use std::borrow::Borrow;
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};

#[derive(Clone, Copy)]
pub struct Name(&'static Entry);

struct Entry {
    hash: u64,
    text: &'static str,
}

impl Name {
    pub fn new(text: &str) -> Name {
        Names::lock().get(text)
    }

    pub fn as_str(self) -> &'static str {
        self.0.text
    }
}

/// What can be looked up by name. A [`Name`] needs no work for that.
pub trait AsName {
    fn as_name(&self) -> Name;
}

impl AsName for Name {
    #[inline]
    fn as_name(&self) -> Name {
        *self
    }
}

impl AsName for str {
    fn as_name(&self) -> Name {
        Name::new(self)
    }
}

impl AsName for String {
    fn as_name(&self) -> Name {
        Name::new(self)
    }
}

/// All names. Who needs many of them locks the table once.
pub struct Names(MutexGuard<'static, Table>);

static TABLE: Mutex<Table> = Mutex::new(Table { slots: vec![], count: 0, text: &mut [], entries: &mut [] });

struct Table {
    /// The entry of a text is in the first place from its hash on where it fits, or it does not exist yet. The number
    /// of places is a power of two.
    slots: Vec<Option<&'static Entry>>,
    count: usize,
    /// Space for the next texts and entries.
    text: &'static mut [u8],
    entries: &'static mut [Entry],
}

impl Names {
    pub fn lock() -> Names {
        // A panic cannot leave the table half changed: an entry is complete before it gets its place.
        Names(TABLE.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn get(&mut self, text: &str) -> Name {
        self.hashed(text, of_bytes(text.as_bytes()))
    }

    /// The same for who knows the hash already.
    #[inline]
    pub(crate) fn hashed(&mut self, text: &str, hash: u64) -> Name {
        let t = &mut *self.0;
        if t.count * 2 >= t.slots.len() {
            t.grow();
        }
        let mask = t.slots.len() - 1;
        let mut at = hash as usize & mask;
        while let Some(e) = t.slots[at] {
            if e.hash == hash && e.text == text {
                return Name(e);
            }
            at = (at + 1) & mask;
        }
        let e = t.entry(text, hash);
        t.slots[at] = Some(e);
        t.count += 1;
        Name(e)
    }
}

impl Table {
    #[cold]
    fn grow(&mut self) {
        let size = (self.slots.len() * 2).max(4096);
        let old = std::mem::replace(&mut self.slots, vec![None; size]);
        for e in old.into_iter().flatten() {
            let mut at = e.hash as usize & (size - 1);
            while self.slots[at].is_some() {
                at = (at + 1) & (size - 1);
            }
            self.slots[at] = Some(e);
        }
    }

    fn entry(&mut self, text: &str, hash: u64) -> &'static Entry {
        if self.text.len() < text.len() {
            self.text = vec![0; text.len().max(16 << 10)].leak();
        }
        if self.entries.is_empty() {
            self.entries = (0..512).map(|_| Entry { hash: 0, text: "" }).collect::<Vec<_>>().leak();
        }
        let (own, rest) = std::mem::take(&mut self.text).split_at_mut(text.len());
        self.text = rest;
        own.copy_from_slice(text.as_bytes());
        let text = std::str::from_utf8(own).unwrap_or_default();
        let (first, rest) = std::mem::take(&mut self.entries).split_first_mut().expect("there is space for an entry");
        self.entries = rest;
        *first = Entry { hash, text };
        first
    }
}

/// Writes a number. Names with a number at the end are made so often that `format!` would show in the running time.
pub fn push_number(out: &mut String, n: usize) {
    if n >= 10 {
        push_number(out, n / 10);
    }
    out.push((b'0' + (n % 10) as u8) as char);
}

pub fn numbered(start: &str, n: usize) -> String {
    let mut out = String::with_capacity(start.len() + 8);
    out.push_str(start);
    push_number(&mut out, n);
    out
}

impl Deref for Name {
    type Target = str;
    #[inline]
    fn deref(&self) -> &str {
        self.0.text
    }
}

impl PartialEq for Name {
    #[inline]
    fn eq(&self, other: &Name) -> bool {
        std::ptr::eq(self.0, other.0)
    }
}

impl Eq for Name {}

impl Hash for Name {
    /// Gives the hasher of [`crate::map`] what it gets from a `str` with the same text, so that the maps there find a
    /// name by its text. Other hashers do not.
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.0.hash);
        state.write_u8(0xff);
    }
}

impl PartialOrd for Name {
    fn partial_cmp(&self, other: &Name) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// By the alphabet.
impl Ord for Name {
    fn cmp(&self, other: &Name) -> Ordering {
        if self == other { Ordering::Equal } else { self.0.text.cmp(other.0.text) }
    }
}

impl Borrow<str> for Name {
    #[inline]
    fn borrow(&self) -> &str {
        self.0.text
    }
}

impl AsRef<str> for Name {
    fn as_ref(&self) -> &str {
        self.0.text
    }
}

impl From<&str> for Name {
    fn from(text: &str) -> Name {
        Name::new(text)
    }
}

impl From<String> for Name {
    fn from(text: String) -> Name {
        Name::new(&text)
    }
}

/// The text of a name as the value of a program.
impl From<Name> for Rc<str> {
    fn from(name: Name) -> Rc<str> {
        name.0.text.into()
    }
}

impl Default for Name {
    fn default() -> Name {
        Name::new("")
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Debug::fmt(self.0.text, f)
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Display::fmt(self.0.text, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::{HashMap, HashSet};

    #[test]
    fn one_text_is_one_name() {
        let names: Vec<Name> = (0..10_000).map(|i| format!("name{i}").into()).collect();
        for (i, n) in names.iter().enumerate() {
            assert_eq!(**n, *format!("name{i}"));
            assert_eq!(*n, Name::new(&format!("name{i}")));
        }
        assert_eq!(names.iter().collect::<HashSet<_>>().len(), names.len());
        let other = std::thread::spawn(|| Name::new("name77")).join().unwrap();
        assert_eq!(other, names[77]);
    }

    #[test]
    fn maps_find_names_by_text() {
        let map: HashMap<Name, usize> = ["a", "", "a_long_name_of_a_function", "ü"].into_iter().map(|n| (n.into(), n.len())).collect();
        assert!(["a", "", "a_long_name_of_a_function", "ü"].iter().all(|n| map.get(*n) == Some(&n.len())));
        let pairs: HashSet<(usize, Name)> = [(1, "x".into())].into_iter().collect();
        assert!(pairs.contains(&(1, Name::new("x"))) && !pairs.contains(&(2, Name::new("x"))));
    }

    #[test]
    fn numbers_are_written_as_usual() {
        for n in [0, 7, 10, 99, 100, 1234567890, usize::MAX] {
            assert_eq!(numbered("x", n), format!("x{n}"));
        }
    }

    #[test]
    fn order_is_that_of_the_text() {
        let mut v: Vec<Name> = ["b", "a", "ab", "B"].map(Name::new).to_vec();
        v.sort();
        assert_eq!(format!("{v:?}"), r#"["B", "a", "ab", "b"]"#);
    }
}
