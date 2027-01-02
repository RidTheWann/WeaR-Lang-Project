//! Hash maps and sets for the compiler: those of the standard library with a hasher made for short keys.
//!
//! The keys are names, places and numbers from the program that is being compiled, so nothing is gained from a hasher
//! that protects against keys chosen by an attacker. The order of the entries depends only on what was inserted.

use std::hash::{BuildHasher, BuildHasherDefault, Hash, Hasher};

pub type HashMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<Fast>>;
pub type HashSet<K> = std::collections::HashSet<K, BuildHasherDefault<Fast>>;

/// The hash under which these tables keep a key, for a table of one's own.
pub fn hash_of(key: &impl Hash) -> u64 {
    BuildHasherDefault::<Fast>::default().hash_one(key)
}

/// Multiplies what it is given into one number.
#[derive(Clone, Copy, Default)]
pub struct Fast(u64);

const FACTOR: u64 = 0xf135_7aea_2e62_a9c5;

impl Fast {
    #[inline]
    fn add(&mut self, n: u64) {
        self.0 = self.0.wrapping_add(n).wrapping_mul(FACTOR);
    }
}

impl Hasher for Fast {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        self.add(of_bytes(bytes));
    }
    #[inline]
    fn write_u8(&mut self, n: u8) {
        self.add(n as u64);
    }
    #[inline]
    fn write_u16(&mut self, n: u16) {
        self.add(n as u64);
    }
    #[inline]
    fn write_u32(&mut self, n: u32) {
        self.add(n as u64);
    }
    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.add(n);
    }
    #[inline]
    fn write_usize(&mut self, n: usize) {
        self.add(n as u64);
    }
    #[inline]
    fn finish(&self) -> u64 {
        // The product is best at the top, and the tables look at the bottom first.
        self.0.rotate_left(26)
    }
}

/// One number for a text. `Name` keeps it, so it has to be the one that `write` adds for the same bytes.
#[inline]
pub(crate) fn of_bytes(bytes: &[u8]) -> u64 {
    fn eight(b: &[u8]) -> u64 {
        b.first_chunk().map_or(0, |b| u64::from_le_bytes(*b))
    }
    fn four(b: &[u8]) -> u64 {
        b.first_chunk().map_or(0, |b| u32::from_le_bytes(*b) as u64)
    }
    fn fold(a: u64, b: u64) -> u64 {
        let all = (a ^ 0x2d35_8dcc_aa6c_78a5) as u128 * (b ^ 0x8bb8_4b93_962e_acc9) as u128;
        all as u64 ^ (all >> 64) as u64
    }
    let n = bytes.len();
    let mut rest = bytes;
    let mut sum = n as u64;
    while rest.len() > 16 {
        sum = fold(eight(rest) ^ sum, eight(&rest[8..]));
        rest = &rest[16..];
    }
    // The last bytes, some of them twice, instead of a loop over single ones.
    let (a, b) = match rest.len() {
        8.. => (eight(rest), eight(&rest[rest.len() - 8..])),
        4..=7 => (four(rest), four(&rest[rest.len() - 4..])),
        len @ 1..=3 => ((rest[0] as u64) << 16 | (rest[len / 2] as u64) << 8 | rest[len - 1] as u64, 0),
        0 => (0, 0),
    };
    fold(a ^ sum, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_differ() {
        let mut seen = HashSet::default();
        for a in 0..40u8 {
            for b in b'a'..=b'z' {
                let text = vec![b; a as usize];
                assert!(seen.insert(of_bytes(&text)) || a == 0);
            }
        }
        assert_ne!(of_bytes(b"ab"), of_bytes(b"ba"));
        assert_ne!(of_bytes(b"abcdefgh12345678x"), of_bytes(b"abcdefgh12345678y"));
    }

    #[test]
    fn small_numbers_spread() {
        let low = (0..1024u32).map(|n| {
            let mut h = Fast::default();
            h.write_u32(n);
            h.finish() & 1023
        });
        assert!(low.collect::<HashSet<u64>>().len() > 500);
    }
}
