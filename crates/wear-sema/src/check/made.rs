//! The classes of which the program creates objects, and what it asks about all objects below some class: virtual methods
//! and the texts of objects. Each of both has to meet the other, whichever comes first.

use crate::ty::{DeclId, Ty, TyK, Types};
use wear_syntax::map::{HashMap, HashSet};

/// Places in a list that only changes at its end, by the classes that they have to do with.
#[derive(Default)]
pub struct Places {
    of: HashMap<DeclId, Vec<usize>>,
    /// Those of which the declarations alone do not tell it.
    open: Vec<usize>,
    /// What was added, in this order.
    log: Vec<(usize, Option<DeclId>)>,
}

impl Places {
    pub fn add(&mut self, at: usize, class: Option<DeclId>) {
        match class {
            Some(d) => self.of.entry(d).or_default().push(at),
            None => self.open.push(at),
        }
        self.log.push((at, class));
    }

    /// Forgets the places from `len` on.
    pub fn truncate(&mut self, len: usize) {
        while self.log.last().is_some_and(|l| l.0 >= len) {
            match self.log.pop() {
                Some((_, Some(d))) => _ = self.of.get_mut(&d).and_then(Vec::pop),
                _ => _ = self.open.pop(),
            }
        }
    }

    pub fn all(&self) -> Vec<usize> {
        let mut all: Vec<usize> = self.log.iter().map(|l| l.0).collect();
        all.dedup();
        all
    }

    /// The places that may have to do with one of the classes, in order.
    pub fn find(&self, classes: &[DeclId]) -> Vec<usize> {
        let mut found = self.open.clone();
        found.extend(classes.iter().filter_map(|d| self.of.get(d)).flatten());
        found.sort_unstable();
        found.dedup();
        found
    }
}

/// Classes in the order in which they were found.
#[derive(Default)]
pub struct Made {
    all: Vec<Ty>,
    /// Those that will not change any more.
    plain: HashSet<Ty>,
    /// The places of the others.
    open: Vec<usize>,
    /// By the classes above.
    below: Places,
}

impl Made {
    pub fn len(&self) -> usize {
        self.all.len()
    }

    pub fn all(&self) -> &[Ty] {
        &self.all
    }

    /// `line`: the declarations of the class and everything above it, if these tell of what it is a subtype.
    pub fn push(&mut self, class: Ty, line: Option<&[DeclId]>, types: &Types) {
        let at = self.all.len();
        match types.is_plain(class) {
            true => _ = self.plain.insert(class),
            false => self.open.push(at),
        }
        match line {
            Some(line) => line.iter().for_each(|d| self.below.add(at, Some(*d))),
            None => self.below.add(at, None),
        }
        self.all.push(class);
    }

    /// Forgets all but the first ones.
    pub fn truncate(&mut self, len: usize) {
        for class in self.all.drain(len..) {
            self.plain.remove(&class);
        }
        self.open.retain(|i| *i < len);
        self.below.truncate(len);
    }

    /// `class`: as `Types::zonk` gives it.
    pub fn contains(&self, class: Ty, types: &mut Types) -> bool {
        let same = |a: Ty, types: &Types| matches!((types.kind_ref(a), types.kind_ref(class)), (TyK::Nom(a, _), TyK::Nom(b, _)) if a == b);
        self.plain.contains(&class) || self.open.iter().map(|i| self.all[*i]).any(|c| c == class || same(c, types) && types.zonk(c) == class)
    }

    /// Those that may be below the class.
    pub fn below(&self, class: DeclId) -> Vec<Ty> {
        self.below.find(&[class]).into_iter().map(|i| self.all[i]).collect()
    }
}
