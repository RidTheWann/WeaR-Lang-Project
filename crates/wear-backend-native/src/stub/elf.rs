//! Reads the executable that the C compiler made of the runtime, and cuts it into a form with room for a program.
//!
//! Part of the build script, too, so it uses nothing but the standard library.
//!
//! The result has the same segments at the same addresses, and a new table of program headers inside the file. Its
//! last two entries are for the code and the data of a program, which [`super::Stub::link`] appends. What only tools
//! need is gone: section headers, symbols, notes.

use std::borrow::Cow;

/// Name of the table of addresses in the C file that [`super::cc`] writes. Its first entry stands for everything that
/// this variant of the runtime does not have.
pub const NAMES: &str = "wrk_names";
/// Name of the constant in whose place the program headers go.
pub const HEADERS: &str = "wrk_headers";

/// Bytes of a program header.
pub const HEADER: usize = 56;
/// Bytes of an entry of a symbol table.
pub const SYMBOL: usize = 24;

pub const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_TLS: u32 = 7;
const PT_GNU_STACK: u32 = 0x6474_e551;

/// The runtime, ready for [`super::Stub`].
pub struct Image {
    /// An executable without section headers.
    pub file: Cow<'static, [u8]>,
    /// Where in the file the two program headers of the program belong.
    pub headers: usize,
    /// One for each name that was asked for; 0: this variant does not have it.
    pub addresses: Cow<'static, [u32]>,
    /// The functions of the runtime as entries of a symbol table, which refer to section 1 and to `names`.
    pub symbols: Cow<'static, [u8]>,
    pub names: Cow<'static, [u8]>,
    /// Path of the dynamic linker, empty for programs without one.
    pub loader: Cow<'static, str>,
    /// The oldest version of glibc that has everything the runtime uses.
    pub glibc: (u32, u32),
}

/// One program header.
#[derive(Default)]
pub struct Segment {
    pub kind: u32,
    pub flags: u32,
    pub offset: u64,
    pub address: u64,
    pub file_size: u64,
    pub size: u64,
    pub align: u64,
}

impl Segment {
    pub fn bytes(&self) -> [u8; HEADER] {
        let mut b = [0; HEADER];
        b[..4].copy_from_slice(&self.kind.to_le_bytes());
        b[4..8].copy_from_slice(&self.flags.to_le_bytes());
        let words = [self.offset, self.address, self.address, self.file_size, self.size, self.align];
        for (i, word) in words.iter().enumerate() {
            b[8 + i * 8..16 + i * 8].copy_from_slice(&word.to_le_bytes());
        }
        b
    }
}

/// Numbers and texts at offsets that come from the file itself. Outside of it everything is 0.
struct File<'a>(&'a [u8]);

impl<'a> File<'a> {
    fn bytes<const N: usize>(&self, at: usize) -> [u8; N] {
        let found = at.checked_add(N).and_then(|end| self.0.get(at..end));
        found.map_or([0; N], |b| b.try_into().unwrap_or([0; N]))
    }
    fn u16(&self, at: usize) -> usize {
        u16::from_le_bytes(self.bytes(at)) as usize
    }
    fn u32(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.bytes(at))
    }
    fn u64(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.bytes(at))
    }
    fn usize(&self, at: usize) -> usize {
        self.u64(at) as usize
    }
    /// A text that ends with a zero byte.
    fn text(&self, at: usize) -> &'a [u8] {
        let rest = self.0.get(at..).unwrap_or(&[]);
        rest.split(|b| *b == 0).next().unwrap_or(&[])
    }

    fn segments(&self) -> Vec<Segment> {
        let table = self.usize(32);
        let headers = (0..self.u16(56)).map(|i| table + i * self.u16(54));
        let segment = |at| Segment {
            kind: self.u32(at),
            flags: self.u32(at + 4),
            offset: self.u64(at + 8),
            address: self.u64(at + 16),
            file_size: self.u64(at + 32),
            size: self.u64(at + 40),
            align: self.u64(at + 48),
        };
        headers.map(segment).collect()
    }

    /// Name, entry in the symbol table.
    fn symbols(&self) -> Vec<(&'a [u8], usize)> {
        const SHT_SYMTAB: u32 = 2;
        let table = self.usize(40);
        let header = |i: usize| table + i * self.u16(58);
        let Some(symbols) = (0..self.u16(60)).map(header).find(|h| self.u32(h + 4) == SHT_SYMTAB) else {
            return vec![];
        };
        let names = self.usize(header(self.u32(symbols + 40) as usize) + 24);
        let (at, size) = (self.usize(symbols + 24), self.usize(symbols + 32));
        let entries = (at..at + size).step_by(SYMBOL);
        entries.map(|e| (self.text(names + self.u32(e) as usize), e)).collect()
    }
}

pub fn is_x86_64(file: &[u8]) -> bool {
    const X86_64: usize = 62;
    file.starts_with(b"\x7fELF\x02\x01") && File(file).u16(18) == X86_64
}

/// The first segment that is loaded. It contains the code of the runtime.
pub fn first_loaded(file: &[u8]) -> Segment {
    File(file).segments().into_iter().find(|s| s.kind == PT_LOAD).unwrap_or_default()
}

/// Makes an [`Image`] of a linked runtime. Everything of it has to lie below `limit`, where the program begins.
pub fn cut(mut file: Vec<u8>, limit: u64) -> Result<Image, String> {
    if !is_x86_64(&file) {
        return Err("the C compiler did not make a program for x86-64 Linux".into());
    }
    let f = File(&file);
    const EXEC: usize = 2;
    if f.u16(16) != EXEC {
        return Err("the C compiler made a position independent program in spite of -no-pie".into());
    }
    let mut segments = f.segments();
    let loaded = |s: &&Segment| s.kind == PT_LOAD;
    let first = segments.iter().find(loaded).ok_or("nothing to load")?;
    let bias = first.address.wrapping_sub(first.offset);
    let end = segments.iter().filter(loaded).map(|s| s.offset + s.file_size).max().unwrap_or(0) as usize;
    if segments.iter().filter(loaded).any(|s| s.address + s.size > limit) {
        return Err(format!("the runtime reaches the address {limit:#x}, where the program begins"));
    }
    let offset_of = |address: u64| {
        let holds = |s: &&Segment| s.kind == PT_LOAD && (s.address..s.address + s.file_size).contains(&address);
        segments.iter().find(holds).map(|s| (address - s.address + s.offset) as usize)
    };

    let symbols = f.symbols();
    let find = |name: &str| {
        let (_, entry) = symbols.iter().find(|(n, _)| *n == name.as_bytes()).ok_or(format!("'{name}' is missing"))?;
        let at = offset_of(f.u64(entry + 8)).ok_or(format!("'{name}' is not in the file"))?;
        Ok::<_, String>((at, f.usize(entry + 16)))
    };
    let (table, size) = find(NAMES)?;
    let mut addresses: Vec<u32> = (table..table + size).step_by(8).map(|at| f.u32(at)).collect();
    let missing = addresses.remove(0);
    addresses.iter_mut().filter(|a| **a == missing).for_each(|a| *a = 0);

    let (mut out, mut names) = (vec![], vec![0]);
    for (name, entry) in symbols.iter().filter(|(_, e)| f.0[e + 4] & 15 == 2 && f.u16(e + 6) != 0) {
        out.extend_from_slice(&symbol(names.len() as u32, 1, f.u64(entry + 8), f.u64(entry + 16)));
        names.extend_from_slice(name);
        names.push(0);
    }

    let interpreter = segments.iter().find(|s| s.kind == PT_INTERP);
    let loader = interpreter.map_or(String::new(), |s| String::from_utf8_lossy(f.text(s.offset as usize)).into_owned());
    // Functions have names such as `pow@GLIBC_2.29`; the versions are texts of their own.
    let version = |text: &[u8]| {
        let (major, minor) = std::str::from_utf8(text).ok()?.strip_prefix("GLIBC_")?.split_once('.')?;
        Some((major.parse().ok()?, minor.split('.').next()?.parse().ok()?))
    };
    let glibc = file[..end].split(|b| *b == 0).filter_map(version).max().unwrap_or((0, 0));

    // The new table of program headers. The system tells the dynamic linker its address, on older versions under the
    // assumption that the distance between addresses and offsets is that of the first segment.
    let (headers, room) = find(HEADERS)?;
    if offset_of(bias.wrapping_add(headers as u64)) != Some(headers) {
        return Err(format!("'{HEADERS}' is not where the system can find it"));
    }
    segments.retain(|s| [PT_LOAD, PT_DYNAMIC, PT_INTERP, PT_TLS, PT_GNU_STACK].contains(&s.kind));
    let count = segments.len() + 2;
    if count * HEADER > room {
        return Err(format!("no room for {count} program headers"));
    }
    for (i, s) in segments.iter().enumerate() {
        file[headers + i * HEADER..][..HEADER].copy_from_slice(&s.bytes());
    }
    file.truncate(end);
    file[32..40].copy_from_slice(&(headers as u64).to_le_bytes());
    file[56..58].copy_from_slice(&(count as u16).to_le_bytes());
    for field in [40..48, 60..62, 62..64] {
        file[field].fill(0); // no section headers
    }
    Ok(Image {
        file: file.into(),
        headers: headers + (count - 2) * HEADER,
        addresses: addresses.into(),
        symbols: out.into(),
        names: names.into(),
        loader: loader.into(),
        glibc,
    })
}

/// An entry of a symbol table for a function.
pub fn symbol(name: u32, section: u16, address: u64, size: u64) -> [u8; SYMBOL] {
    const LOCAL_FUNCTION: u8 = 2;
    let mut b = [0; SYMBOL];
    b[..4].copy_from_slice(&name.to_le_bytes());
    b[4] = LOCAL_FUNCTION;
    b[6..8].copy_from_slice(&section.to_le_bytes());
    b[8..16].copy_from_slice(&address.to_le_bytes());
    b[16..].copy_from_slice(&size.to_le_bytes());
    b
}
