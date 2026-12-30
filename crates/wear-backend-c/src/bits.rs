//! Fixed-size bit set, used for sets of types and locals.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    pub fn contains(&self, i: usize) -> bool {
        self.words.get(i / 64).is_some_and(|w| w >> (i % 64) & 1 != 0)
    }

    /// Returns true when the element is new.
    pub fn insert(&mut self, i: usize) -> bool {
        if self.words.len() <= i / 64 {
            self.words.resize(i / 64 + 1, 0);
        }
        let old = self.words[i / 64];
        self.words[i / 64] |= 1 << (i % 64);
        old != self.words[i / 64]
    }

    pub fn remove(&mut self, i: usize) {
        if let Some(w) = self.words.get_mut(i / 64) {
            *w &= !(1 << (i % 64));
        }
    }

    /// Returns true when the set grew.
    pub fn union(&mut self, other: &BitSet) -> bool {
        if self.words.len() < other.words.len() {
            self.words.resize(other.words.len(), 0);
        }
        let mut grew = false;
        for (a, b) in self.words.iter_mut().zip(&other.words) {
            grew |= *b & !*a != 0;
            *a |= b;
        }
        grew
    }

    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.words.iter().enumerate().flat_map(|(n, &w)| (0..64).filter(move |b| w >> b & 1 != 0).map(move |b| n * 64 + b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_operations() {
        let mut a = BitSet::default();
        assert!(a.insert(3) && a.insert(130) && !a.insert(3));
        let mut b = BitSet::default();
        b.insert(64);
        assert!(b.union(&a) && !b.union(&a));
        assert_eq!(b.iter().collect::<Vec<_>>(), [3, 64, 130]);
        b.remove(64);
        assert!(!b.contains(64) && b.contains(130) && !b.contains(9999));
    }
}
