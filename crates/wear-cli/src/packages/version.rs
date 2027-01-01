//! Semantic versions (<https://semver.org>) and the versions that a package accepts.

use crate::ui::tr;
use std::cmp::Ordering;
use std::fmt;

/// Part of `beta.2`; numbers come before words.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Word(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    numbers: [u64; 3],
    /// `beta.2` of `1.0.0-beta.2`; empty for a release.
    pre: Vec<Part>,
}

/// A number without a sign and without zeros in front.
fn number(text: &str) -> Option<u64> {
    let plain = text.bytes().all(|b| b.is_ascii_digit()) && (text.len() == 1 || !text.starts_with('0'));
    if plain { text.parse().ok() } else { None }
}

impl Version {
    pub fn parse(text: &str) -> Option<Version> {
        let (version, parts) = Version::parse_part(text)?;
        (parts == 3).then_some(version)
    }

    /// Also `1` and `1.2`; the second value is how many numbers there were.
    fn parse_part(text: &str) -> Option<(Version, usize)> {
        let (text, build) = text.split_once('+').map_or((text, None), |(t, b)| (t, Some(b)));
        let word = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if build.is_some_and(|b| !b.split('.').all(word)) {
            return None;
        }
        let (numbers, pre) = text.split_once('-').map_or((text, None), |(n, p)| (n, Some(p)));
        let found = numbers.split('.').map(number).collect::<Option<Vec<u64>>>()?;
        let parts = found.len();
        if parts > 3 || (pre.is_some() || build.is_some()) && parts < 3 {
            return None;
        }
        let part = |w: &str| {
            let digits = w.bytes().all(|b| b.is_ascii_digit());
            if digits { number(w).map(Part::Number) } else { word(w).then(|| Part::Word(w.to_string())) }
        };
        let pre = pre.map_or(Some(vec![]), |p| p.split('.').map(|w| if w.is_empty() { None } else { part(w) }).collect())?;
        let at = |i: usize| found.get(i).copied().unwrap_or(0);
        Some((Version { numbers: [at(0), at(1), at(2)], pre }, parts))
    }

    /// The version that a tag names: `v1.2.0` or `1.2.0`.
    pub fn of_tag(tag: &str) -> Option<Version> {
        Version::parse(tag.strip_prefix('v').unwrap_or(tag))
    }

    pub fn is_release(&self) -> bool {
        self.pre.is_empty()
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Version) -> Ordering {
        // `1.0.0-beta` comes before `1.0.0`.
        let key = |v: &Version| (v.numbers, v.pre.is_empty());
        key(self).cmp(&key(other)).then_with(|| self.pre.cmp(&other.pre))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Version) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.numbers;
        write!(f, "{major}.{minor}.{patch}")?;
        for (i, part) in self.pre.iter().enumerate() {
            f.write_str(if i == 0 { "-" } else { "." })?;
            match part {
                Part::Number(n) => write!(f, "{n}")?,
                Part::Word(w) => f.write_str(w)?,
            }
        }
        Ok(())
    }
}

/// `version = "1.2"`: this version and every newer one that does not break programs. As in cargo and npm (`^1.2`) the
/// first number that is not 0 stays the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub from: Version,
    /// How many numbers were written.
    parts: usize,
}

impl Wanted {
    pub fn parse(text: &str) -> Result<Wanted, String> {
        let bare = text.strip_prefix('^').unwrap_or(text);
        let (from, parts) = Version::parse_part(bare).ok_or_else(|| {
            tr!(
                "'{text}' is not a version; write \"1.2.0\" for 1.2.0 and everything compatible, or `tag = ...` for exactly one",
                "'{text}' bukan versi; tulis \"1.2.0\" untuk 1.2.0 dan semua yang cocok, atau `tag = ...` untuk tepat satu versi"
            )
        })?;
        Ok(Wanted { from, parts })
    }

    /// Everything that is compatible with `version`.
    pub fn since(version: Version) -> Wanted {
        Wanted { from: version, parts: 3 }
    }

    /// The first version that is too new.
    fn end(&self) -> [u64; 3] {
        let [major, minor, patch] = self.from.numbers;
        match (major, minor, self.parts) {
            (0, 0, 3) => [0, 0, patch.saturating_add(1)],
            (0, 0, 2) => [0, 1, 0],
            (0, 1.., _) => [0, minor.saturating_add(1), 0],
            _ => [major.saturating_add(1), 0, 0],
        }
    }

    pub fn accepts(&self, version: &Version) -> bool {
        // Nobody gets a test version who did not ask for one.
        let tested = version.is_release() || !self.from.is_release() && version.numbers == self.from.numbers;
        tested && *version >= self.from && version.numbers < self.end()
    }

    /// Whether some version could satisfy both.
    pub fn overlaps(&self, other: &Wanted) -> bool {
        self.from.numbers < other.end() && other.from.numbers < self.end()
    }
}

impl fmt::Display for Wanted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, _] = self.from.numbers;
        match self.parts {
            1 => write!(f, "{major}"),
            2 => write!(f, "{major}.{minor}"),
            _ => write!(f, "{}", self.from),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap_or_else(|| panic!("{text}"))
    }

    #[test]
    fn versions_are_read_and_written() {
        for text in ["0.0.0", "1.2.3", "10.20.30", "1.0.0-alpha", "1.0.0-alpha.1", "1.0.0-0.3.7", "1.0.0-x-y.z"] {
            assert_eq!(v(text).to_string(), text);
        }
        assert_eq!(v("1.2.3+build.7").to_string(), "1.2.3");
        for bad in ["", "1", "1.2", "1.2.3.4", "01.2.3", "1.2.x", "1.2.3-", "1.2.3-a..b", "1.2.3-01", "1.2.3+", "-1.2.3", "+1.2.3",
                    "1.2.3 ", "v1.2.3", "1.2.99999999999999999999", "1..3", "1.2.3-é"] {
            assert_eq!(Version::parse(bad), None, "{bad:?}");
        }
        assert_eq!(Version::of_tag("v1.2.3"), Some(v("1.2.3")));
        assert_eq!(Version::of_tag("1.2.3"), Some(v("1.2.3")));
        // A tag that moves with every release says nothing about one version.
        assert_eq!((Version::of_tag("v1"), Version::of_tag("vv1.2.3"), Version::of_tag("release-1.2.3")), (None, None, None));
    }

    /// The order in section 11 of the standard.
    #[test]
    fn versions_are_ordered() {
        let order = ["0.9.9", "1.0.0-alpha", "1.0.0-alpha.1", "1.0.0-alpha.beta", "1.0.0-beta", "1.0.0-beta.2", "1.0.0-beta.11", "1.0.0-rc.1",
                     "1.0.0", "1.0.1", "1.2.0", "1.10.0", "2.0.0"];
        for pair in order.windows(2) {
            assert!(v(pair[0]) < v(pair[1]), "{pair:?}");
        }
    }

    #[test]
    fn compatible_versions() {
        let cases = [
            ("1.2.3", &["1.2.3", "1.2.4", "1.3.0", "1.99.0"][..], &["1.2.2", "2.0.0", "0.9.0", "2.0.0-beta", "1.3.0-beta"][..]),
            ("^1.2", &["1.2.0", "1.9.9"], &["1.1.9", "2.0.0"]),
            ("1", &["1.0.0", "1.9.0"], &["0.9.0", "2.0.0"]),
            ("0.2.3", &["0.2.3", "0.2.9"], &["0.2.2", "0.3.0", "1.0.0"]),
            ("0.2", &["0.2.0", "0.2.9"], &["0.1.9", "0.3.0"]),
            ("0.0.3", &["0.0.3"], &["0.0.2", "0.0.4", "0.1.0"]),
            ("0.0", &["0.0.0", "0.0.9"], &["0.1.0"]),
            ("0", &["0.0.1", "0.9.0"], &["1.0.0"]),
            ("1.0.0-beta.2", &["1.0.0-beta.2", "1.0.0-rc.1", "1.0.0", "1.4.0"], &["1.0.0-beta.1", "1.1.0-beta.3", "2.0.0"]),
        ];
        for (wanted, good, bad) in cases {
            let wanted = Wanted::parse(wanted).unwrap();
            good.iter().for_each(|g| assert!(wanted.accepts(&v(g)), "{wanted} accepts {g}"));
            bad.iter().for_each(|b| assert!(!wanted.accepts(&v(b)), "{wanted} does not accept {b}"));
        }
        for bad in ["", "*", ">=1.2", "~1.2", "=1.2.3", "1.x", "v1.2.0", "1.2-beta", "1.2.3.4", "^^1"] {
            assert!(Wanted::parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(["1", "^1.2", "1.2.3-rc.1"].map(|t| Wanted::parse(t).unwrap().to_string()), ["1", "1.2", "1.2.3-rc.1"]);
    }

    #[test]
    fn wishes_that_can_be_joined() {
        let overlap = |a: &str, b: &str| Wanted::parse(a).unwrap().overlaps(&Wanted::parse(b).unwrap());
        assert!(overlap("1.2", "1.9.3") && overlap("1.9.3", "1.2") && overlap("0.3.1", "0.3.8") && overlap("0", "0.5"));
        assert!(!overlap("1.2", "2.0") && !overlap("0.3", "0.4") && !overlap("0.0.1", "0.0.2") && !overlap("2", "1"));
    }
}
