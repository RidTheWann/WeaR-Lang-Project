//! Which words stand in the text of a module.
//!
//! Many passes are only for programs that say a certain word somewhere. There are about eighty such questions, and the
//! answer to most is no. One way through the text makes that known for all of them.

/// The groups of three letters that occur in a text.
pub struct Letters {
    /// One bit for every number that [`place`] gives.
    seen: [u64; 1024],
}

/// Where the group of letters in the lower three bytes is noted. Some groups share a place.
fn place(group: u32) -> (usize, u64) {
    let n = (group & 0xff_ffff).wrapping_mul(0x9e37_79b1) >> 16;
    (n as usize >> 6, 1 << (n & 63))
}

impl Letters {
    /// Only looks at every second group: one of the first two of a word is among them.
    pub fn of(text: &str) -> Letters {
        let mut seen = [0; 1024];
        let mut note = |group| {
            let (i, bit) = place(group);
            seen[i] |= bit;
        };
        let (blocks, rest) = text.as_bytes().as_chunks::<4>();
        let mut last = None;
        for b in blocks {
            let here = u32::from_le_bytes(*b);
            if let Some(last) = last {
                note(last >> 16 | here << 16);
            }
            note(here);
            last = Some(here);
        }
        // The text may end in the middle of a block.
        let (high, rest) = (last.unwrap_or(0) >> 16, [rest.first(), rest.get(1), rest.get(2)].map(|b| b.copied().unwrap_or(0) as u32));
        note(high | rest[0] << 16);
        note(rest[0] | rest[1] << 8 | rest[2] << 16);
        Letters { seen }
    }

    /// Whether the word stands in `text`, the one that the letters are of.
    pub fn say(&self, text: &str, word: &str) -> bool {
        self.may_say(word.as_bytes()) && text.contains(word)
    }

    fn may_say(&self, word: &[u8]) -> bool {
        if word.len() < 4 {
            return true;
        }
        let seen = |g: &[u8]| {
            let (i, bit) = place(u32::from_le_bytes([g[0], g[1], g[2], 0]));
            self.seen[i] & bit != 0
        };
        word.windows(3).step_by(2).all(seen) || word.windows(3).skip(1).step_by(2).all(seen)
    }
}

#[cfg(test)]
mod tests {
    use super::Letters;

    #[test]
    fn every_word_is_found_at_every_place() {
        let text = "def f(x: int) -> \"Räder\":\n    return x ** 2  # 日本語\n";
        for end in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
            let letters = Letters::of(&text[..end]);
            for from in (0..end).filter(|i| text.is_char_boundary(*i)) {
                for to in (from + 1..=end).filter(|i| text.is_char_boundary(*i)) {
                    assert!(letters.say(&text[..end], &text[from..to]), "{from}..{to} of {end}");
                }
            }
        }
    }

    #[test]
    fn other_words_are_not() {
        let text = "class Point:\n    x: int\n    y: int\n";
        let letters = Letters::of(text);
        for word in ["Enum", "yield", "x: float", "classes", "int\n\n"] {
            assert!(!letters.say(text, word), "{word}");
        }
        assert!(!letters.may_say(b"singledispatch"));
        assert!(!Letters::of("").say("", "Enum"));
    }
}
