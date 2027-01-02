//! Sets of small numbers, such as the variables that have a value at some point of the program. Copying one and comparing
//! two of them costs next to nothing, also in a script with thousands of variables.

#[derive(Clone, Default)]
pub struct Bits(Vec<u64>);

impl Bits {
    pub fn insert(&mut self, i: usize) {
        if self.0.len() <= i / 64 {
            self.0.resize(i / 64 + 1, 0);
        }
        self.0[i / 64] |= 1 << (i % 64);
    }

    pub fn remove(&mut self, i: usize) {
        if let Some(w) = self.0.get_mut(i / 64) {
            *w &= !(1 << (i % 64));
        }
    }

    pub fn contains(&self, i: usize) -> bool {
        self.0.get(i / 64).is_some_and(|w| w >> (i % 64) & 1 == 1)
    }

    /// Everything that is in the other set, too.
    pub fn extend(&mut self, other: &Bits) {
        if self.0.len() < other.0.len() {
            self.0.resize(other.0.len(), 0);
        }
        self.0.iter_mut().zip(&other.0).for_each(|(a, b)| *a |= b);
    }

    /// Only what is in both sets.
    pub fn retain(&mut self, other: &Bits) {
        self.0.truncate(other.0.len());
        self.0.iter_mut().zip(&other.0).for_each(|(a, b)| *a &= b);
    }

    /// Nothing that is in the other set.
    pub fn subtract(&mut self, other: &Bits) {
        self.0.iter_mut().zip(&other.0).for_each(|(a, b)| *a &= !b);
    }

    /// All numbers up to the largest one of this set.
    pub fn filled(&self) -> Bits {
        Bits(vec![u64::MAX; self.0.len()])
    }
}

#[cfg(test)]
mod tests {
    use super::Bits;

    fn of(numbers: &[usize]) -> Bits {
        let mut bits = Bits::default();
        numbers.iter().for_each(|n| bits.insert(*n));
        bits
    }

    fn all(bits: &Bits) -> Vec<usize> {
        (0..1000).filter(|i| bits.contains(*i)).collect()
    }

    #[test]
    fn sets() {
        let (short, long) = (of(&[1, 63, 64]), of(&[63, 64, 65, 700]));
        for (a, b) in [(&short, &long), (&long, &short)] {
            let mut both = a.clone();
            both.retain(b);
            assert_eq!(all(&both), [63, 64]);
            let mut any = a.clone();
            any.extend(b);
            assert_eq!(all(&any), [1, 63, 64, 65, 700]);
            assert!((0..65).all(|i| a.filled().contains(i)));
        }
        let mut rest = long.clone();
        rest.subtract(&short);
        assert_eq!(all(&rest), [65, 700]);
        rest.remove(700);
        rest.remove(9999);
        assert_eq!(all(&rest), [65]);
    }
}
