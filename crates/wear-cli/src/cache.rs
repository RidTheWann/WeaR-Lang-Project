//! On-disk cache of compiled programs, keyed by a hash of everything that influences the result.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Size at which old entries are removed.
const MAX_BYTES: u64 = 512 << 20;
/// Entries used more recently than this may belong to a program that is about to start.
const IN_USE: Duration = Duration::from_secs(600);
/// No C compiler takes this long.
const LEFTOVER: Duration = Duration::from_secs(6 * 3600);

/// Directory for cached programs, or None when no private directory can be created.
pub fn dir() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let home = var("XDG_CACHE_HOME")
        .or_else(|| if cfg!(windows) { var("LOCALAPPDATA") } else { None })
        .or_else(|| var("HOME").filter(|h| h.is_dir()).map(|h| h.join(".cache")));
    if let Some(dir) = home.map(|h| h.join("wear")) {
        if fs::create_dir_all(&dir).is_ok() && is_writable(&dir) {
            return Some(dir);
        }
    }
    let user = std::env::var("USER").unwrap_or_default();
    let user: String = user.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    private_dir(&std::env::temp_dir().join(format!("wear-cache-{user}")))
}

fn is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".probe-{}", std::process::id()));
    let ok = fs::write(&probe, b"").is_ok();
    let _ = fs::remove_file(probe);
    ok
}

/// The temp directory is shared: executables are only run from a directory that nobody else can
/// write to.
fn private_dir(dir: &Path) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        let _ = fs::DirBuilder::new().mode(0o700).create(dir);
        let meta = fs::symlink_metadata(dir).ok()?;
        let probe = dir.join(format!(".probe-{}", std::process::id()));
        fs::write(&probe, b"").ok()?;
        let mine = fs::metadata(&probe).ok()?.uid();
        let _ = fs::remove_file(&probe);
        if !meta.is_dir() || meta.uid() != mine || meta.mode() & 0o077 != 0 {
            return None;
        }
    }
    #[cfg(not(unix))]
    fs::create_dir_all(dir).ok()?;
    Some(dir.to_path_buf())
}

/// Whether the entry exists. It counts as recently used from now on, so that no other process removes it before it
/// has started.
pub fn claim(path: &Path) -> bool {
    let Ok(file) = fs::File::options().append(true).open(path) else { return path.is_file() };
    let _ = file.set_modified(SystemTime::now());
    path.is_file()
}

/// Removes the entries that were not used for the longest time, and what killed processes have left. Called only
/// after a new entry was written.
pub fn trim(dir: &Path) {
    remove_leftovers(dir, LEFTOVER);
    trim_to(dir, MAX_BYTES, IN_USE);
}

/// Directories in which a program was being compiled, see `build::compile_c`, or a package was put together.
pub fn remove_leftovers(dir: &Path, age: Duration) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(".wear-") || !name.ends_with(".part") {
            continue;
        }
        let modified = e.metadata().and_then(|m| m.modified());
        if modified.is_ok_and(|t| t.elapsed().is_ok_and(|a| a > age)) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

fn trim_to(dir: &Path, limit: u64, in_use: Duration) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            meta.is_file().then_some((meta.modified().ok()?, meta.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= limit {
        return;
    }
    files.sort();
    for (time, size, path) in files {
        if total <= limit / 4 * 3 || time.elapsed().is_ok_and(|age| age < in_use) {
            break;
        }
        // Another process may have claimed it since the list was made.
        let claimed = fs::metadata(&path).and_then(|m| m.modified()).is_ok_and(|now| now != time);
        if !claimed && fs::remove_file(path).is_ok() {
            total -= size;
        }
    }
}

/// SHA-256 of the parts as a hexadecimal string. Every part is preceded by its length, so moving a
/// byte from one part to the next gives another key.
pub fn key(parts: &[&[u8]]) -> String {
    let mut data = vec![];
    for part in parts {
        data.extend_from_slice(&(part.len() as u64).to_le_bytes());
        data.extend_from_slice(part);
    }
    sha256_hex(&data)
}

/// Like [`key`], but several times faster. Nobody can gain anything from two inputs with the same key, they would only
/// confuse their own compiler, and by accident it does not happen with 128 bits.
pub fn quick_key(parts: &[&[u8]]) -> String {
    const K: [u64; 4] = [0xa076_1d64_78bd_642f, 0xe703_7ed1_a0b4_28db, 0x8ebc_6af0_9c88_c6e3, 0x5899_65cc_7537_4cc3];
    let fold = |a: u64, b: u64| {
        let p = a as u128 * b as u128;
        p as u64 ^ (p >> 64) as u64
    };
    let word = |b: &[u8]| {
        let mut w = [0; 8];
        w[..b.len()].copy_from_slice(b);
        u64::from_le_bytes(w)
    };
    let (mut x, mut y) = (K[2], K[3]);
    for part in parts {
        let n = part.len() as u64;
        (x, y) = (fold(x ^ n, K[0]), fold(y ^ n, K[1]));
        for block in part.chunks(16) {
            let (a, b) = (word(&block[..block.len().min(8)]), word(block.get(8..).unwrap_or(&[])));
            (x, y) = (fold(a ^ K[0], b ^ x), fold(a.rotate_left(32) ^ y, b ^ K[1]).wrapping_add(x));
        }
    }
    let (x, y) = (fold(x ^ K[2], y ^ K[0]), fold(y ^ K[3], x ^ K[1]));
    format!("{x:016x}{y:016x}")
}

pub fn sha256_hex(data: &[u8]) -> String {
    sha256(data).iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
        0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
        0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
        0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let full = data.len() / 64 * 64;
    let mut tail = data[full..].to_vec();
    tail.push(0x80);
    while tail.len() % 64 != 56 {
        tail.push(0);
    }
    tail.extend_from_slice(&(data.len() as u64 * 8).to_be_bytes());
    for block in data[..full].chunks_exact(64).chain(tail.chunks_exact(64)) {
        let mut w = [0u32; 64];
        for (word, bytes) in w.iter_mut().zip(block.chunks_exact(4)) {
            *word = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            v = [t1.wrapping_add(s0).wrapping_add(maj), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for (a, b) in h.iter_mut().zip(v) {
            *a = a.wrapping_add(b);
        }
    }
    let mut out = [0; 32];
    for (bytes, word) in out.chunks_exact_mut(4).zip(h) {
        bytes.copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_removes_the_oldest_entries() {
        let dir = std::env::temp_dir().join(format!("wear-trim-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for i in 0..10u64 {
            let file = fs::File::create(dir.join(format!("{i}"))).unwrap();
            file.set_len(100).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(1000 - i * 100)).unwrap();
        }
        let left = || fs::read_dir(&dir).unwrap().count();
        trim_to(&dir, 1000, Duration::ZERO);
        assert_eq!(left(), 10);
        trim_to(&dir, 400, Duration::from_secs(550));
        assert_eq!(left(), 5, "entries in use stay");
        assert!(claim(&dir.join("5")) && !claim(&dir.join("0")));
        trim_to(&dir, 400, Duration::ZERO);
        assert_eq!(left(), 3);
        assert!(dir.join("9").exists() && dir.join("5").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn leftovers_are_removed_when_they_are_old() {
        let dir = std::env::temp_dir().join(format!("wear-leftovers-{}", std::process::id()));
        for name in [".wear-7-0.part", "other.part", ".wear-8"] {
            fs::create_dir_all(dir.join(name).join("inside")).unwrap();
        }
        let left = || fs::read_dir(&dir).unwrap().count();
        remove_leftovers(&dir, Duration::from_secs(60));
        assert_eq!(left(), 3);
        std::thread::sleep(Duration::from_millis(20));
        remove_leftovers(&dir, Duration::ZERO);
        assert_eq!(left(), 2);
        assert!(!dir.join(".wear-7-0.part").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sha256_vectors() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(sha256_hex(&[b'a'; 1_000_000]), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn keys_depend_on_part_borders() {
        for key in [key, quick_key] {
            assert_ne!(key(&[b"ab", b"c"]), key(&[b"a", b"bc"]));
            assert_ne!(key(&[b"ab", b""]), key(&[b"ab"]));
            assert_eq!(key(&[b"ab"]), key(&[b"ab"]));
        }
    }

    #[test]
    fn every_bit_changes_the_quick_key() {
        let mut data: Vec<u8> = (0..100).collect();
        let mut seen = std::collections::HashSet::from([quick_key(&[&data])]);
        for i in 0..data.len() * 8 {
            data[i / 8] ^= 1 << (i % 8);
            assert!(seen.insert(quick_key(&[&data])), "bit {i}");
            data[i / 8] ^= 1 << (i % 8);
        }
        for n in 0..data.len() {
            assert!(seen.insert(quick_key(&[&data[..n]])), "length {n}");
        }
    }
}
