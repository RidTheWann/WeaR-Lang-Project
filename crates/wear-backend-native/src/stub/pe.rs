//! Executables for Windows.
//!
//! Machine code does not know its system. So the runtime for Windows comes out of the C compiler as an ELF file like
//! the others, and only the functions of Windows are called in the way Windows wants it. [`cut`] makes sections of its
//! segments and writes the tables that tell the system which functions the runtime needs.
//!
//! ```text
//! headers   sections of the runtime   .idata   .weard (data)   .wear (code)
//! ```
//!
//! Windows wants every section to begin on the page behind the one before. That is why `.idata` is made longer than
//! what it contains: it ends where the data of the program begins, whose address is the same for all programs.
//!
//! Part of the build script, too.

use super::elf::{Image, Part, Runtime};

/// Address of the headers.
const IMAGE_BASE: u32 = 0x40_0000;
/// The runtime is linked to the page behind them.
pub const RUNTIME_BASE: u32 = IMAGE_BASE + PAGE;
const PAGE: u32 = 4096;
/// Sections begin at multiples of this in the file.
pub const BLOCK: usize = 512;

// What the runtime has for the linker, see `runtime/c/kilat_win.h`.
/// A text: for each library its name and the names of the functions, each with a zero byte, and one more zero byte.
pub const IMPORT_NAMES: &str = "wrk_import_names";
/// One pointer for each of the functions, and a null pointer behind the last one of each library.
pub const IMPORT_TABLE: &str = "wrk_import_table";

// Parts of the headers, as offsets in the file.
const SIGNATURE: usize = 0x80;
const FILE_HEADER: usize = SIGNATURE + 4;
const OPTIONAL: usize = FILE_HEADER + 20;
const OPTIONAL_SIZE: usize = 240;
const SECTIONS: usize = OPTIONAL + OPTIONAL_SIZE;
const SECTION: usize = 40;

// Flags of sections.
const CODE: u32 = 0x20;
const DATA: u32 = 0x40;
const EXECUTE: u32 = 0x2000_0000;
const READ: u32 = 0x4000_0000;
const WRITE: u32 = 0x8000_0000;

/// What DOS runs of a program for Windows. Every program has it, and virus scanners distrust unusual ones.
const DOS: &[u8] =
    b"\x0e\x1f\xba\x0e\x00\xb4\x09\xcd\x21\xb8\x01\x4c\xcd\x21This program cannot be run in DOS mode.\r\r\n$";

struct Section {
    name: &'static str,
    flags: u32,
    /// Distance from the start of the image.
    at: u32,
    /// In memory. What the file does not have is zero.
    size: u32,
    bytes: Vec<u8>,
}

fn header(name: &str, flags: u32, at: u32, size: u32, offset: usize, in_file: usize) -> [u8; SECTION] {
    let mut h = [0; SECTION];
    h[..name.len()].copy_from_slice(name.as_bytes());
    let in_file = in_file.next_multiple_of(BLOCK) as u32;
    for (i, word) in [size, at, in_file, offset as u32].into_iter().enumerate() {
        put32(&mut h, 8 + 4 * i, word);
    }
    put32(&mut h, 36, flags);
    h
}

fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

fn get32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Makes an [`Image`] for Windows of a linked runtime. The program begins at the address `limit`.
pub fn cut(file: &[u8], limit: u32) -> Result<Image, String> {
    let r = Runtime::read(file, limit)?;
    let mut sections = sections(&r, file)?;
    let idata = imports(&r, file, &mut sections, limit)?;
    // The first place that it names is that of the lists, which follow the descriptions of the libraries.
    let libraries = (idata.at, get32(&idata.bytes, 0) - idata.at);
    sections.push(idata);
    let (table, _, table_size) = r.find(IMPORT_TABLE)?;

    let headers = SECTIONS + SECTION * sections.len();
    let size_of_headers = (headers + 2 * SECTION).next_multiple_of(BLOCK);
    let mut out = vec![0; size_of_headers];
    write_dos(&mut out);
    out[SIGNATURE..FILE_HEADER].copy_from_slice(b"PE\0\0");
    const X86_64: u16 = 0x8664;
    put16(&mut out, FILE_HEADER, X86_64);
    put16(&mut out, FILE_HEADER + 2, sections.len() as u16 + 2);
    put16(&mut out, FILE_HEADER + 16, OPTIONAL_SIZE as u16);
    // Has to be loaded at its address; an executable; can use more than 2 GiB.
    put16(&mut out, FILE_HEADER + 18, 1 | 2 | 0x20);

    const PE32_PLUS: u16 = 0x20B;
    put16(&mut out, OPTIONAL, PE32_PLUS);
    put32(&mut out, OPTIONAL + 16, r.entry() as u32 - IMAGE_BASE);
    put32(&mut out, OPTIONAL + 20, sections[0].at);
    put64(&mut out, OPTIONAL + 24, IMAGE_BASE as u64);
    put32(&mut out, OPTIONAL + 32, PAGE);
    put32(&mut out, OPTIONAL + 36, BLOCK as u32);
    // The system and its console are Windows Vista (6.0) or newer.
    put16(&mut out, OPTIONAL + 40, 6);
    put16(&mut out, OPTIONAL + 48, 6);
    put32(&mut out, OPTIONAL + 60, size_of_headers as u32);
    const CONSOLE: u16 = 3;
    put16(&mut out, OPTIONAL + 68, CONSOLE);
    // Data is never executed; fine with several people at one machine.
    put16(&mut out, OPTIONAL + 70, 0x100 | 0x8000);
    // Address space and memory at the start, for the stack and for the heap of the system.
    for (i, v) in [128 << 20, 64 << 10, 1 << 20, 4 << 10].into_iter().enumerate() {
        put64(&mut out, OPTIONAL + 72 + 8 * i, v);
    }
    const DIRECTORIES: u32 = 16;
    put32(&mut out, OPTIONAL + 108, DIRECTORIES);
    for (i, (at, size)) in [(1, libraries), (12, (table as u32 - IMAGE_BASE, table_size as u32))] {
        put32(&mut out, OPTIONAL + 112 + 8 * i, at);
        put32(&mut out, OPTIONAL + 116 + 8 * i, size);
    }

    for (i, s) in sections.iter().enumerate() {
        let h = header(s.name, s.flags, s.at, s.size, out.len(), s.bytes.len());
        out[SECTIONS + i * SECTION..][..SECTION].copy_from_slice(&h);
        out.extend_from_slice(&s.bytes);
        out.resize(out.len().next_multiple_of(BLOCK), 0);
    }
    let (symbols, names) = r.functions();
    Ok(Image {
        file: out.into(),
        headers,
        addresses: r.addresses()?.into(),
        symbols: symbols.into(),
        names: names.into(),
        loader: "".into(),
        glibc: (0, 0),
    })
}

fn write_dos(out: &mut [u8]) {
    out[..2].copy_from_slice(b"MZ");
    // Bytes on the last page, pages, size of this header, most memory, stack, table of relocations: what linkers write.
    for (at, v) in [(2, 0x90), (4, 3), (8, 4), (12, 0xFFFF), (16, 0xB8), (24, 0x40)] {
        put16(out, at, v);
    }
    put32(out, 60, SIGNATURE as u32);
    out[64..64 + DOS.len()].copy_from_slice(DOS);
}

/// The segments of the runtime as sections.
fn sections(r: &Runtime, file: &[u8]) -> Result<Vec<Section>, String> {
    const PT_DYNAMIC: u32 = 2;
    const PT_TLS: u32 = 7;
    if r.segments.iter().any(|s| [PT_DYNAMIC, PT_TLS].contains(&s.kind)) {
        return Err("the runtime for Windows needs libraries or variables of threads of another system".into());
    }
    let mut sections: Vec<Section> = vec![];
    for s in r.loaded() {
        let (name, flags) = match (s.flags & 1 != 0, s.flags & 2 != 0) {
            (true, false) => (".text", CODE | EXECUTE | READ),
            (false, false) => (".rdata", DATA | READ),
            (false, true) => (".data", DATA | READ | WRITE),
            (true, true) => return Err("the code of the runtime can be changed".into()),
        };
        // A segment begins somewhere on a page, and the file has the bytes before it.
        let before = s.address as u32 % PAGE;
        let at = (s.address as u32 - before).wrapping_sub(IMAGE_BASE);
        match sections.last_mut() {
            None if at == RUNTIME_BASE - IMAGE_BASE => {}
            None => return Err(format!("the runtime begins at {:#x} in place of {RUNTIME_BASE:#x}", s.address)),
            Some(last) if last.at + last.size > at => return Err(format!("{name} begins on a page of the one before")),
            Some(last) => last.size = at - last.at,
        }
        let mut bytes = vec![0; before as usize];
        bytes.extend_from_slice(&file[s.offset as usize..(s.offset + s.file_size) as usize]);
        sections.push(Section { name, flags, at, size: before + s.size as u32, bytes });
    }
    if sections.is_empty() { Err("nothing to load".into()) } else { Ok(sections) }
}

/// The section `.idata`: the functions of libraries that the system looks up when it loads the program, and where it
/// puts their addresses. Also writes what the table of addresses contains until then.
fn imports(r: &Runtime, file: &[u8], sections: &mut [Section], limit: u32) -> Result<Section, String> {
    let (_, names, size) = r.find(IMPORT_NAMES)?;
    let mut texts = file[names..names + size].split(|b| *b == 0);
    let mut libraries: Vec<(&[u8], Vec<&[u8]>)> = vec![];
    while let Some(library) = texts.next().filter(|t| !t.is_empty()) {
        libraries.push((library, texts.by_ref().take_while(|t| !t.is_empty()).collect()));
    }
    if libraries.is_empty() {
        return Err(format!("'{IMPORT_NAMES}' is empty"));
    }
    let (table, _, table_size) = r.find(IMPORT_TABLE)?;
    let slots: usize = libraries.iter().map(|(_, functions)| functions.len() + 1).sum();
    if slots * 8 != table_size {
        let has = table_size / 8;
        return Err(format!("'{IMPORT_TABLE}' has {has} entries, and '{IMPORT_NAMES}' has names for {slots}"));
    }

    let last = sections.last().ok_or("nothing to load")?;
    let at = (last.at + last.size).next_multiple_of(PAGE);
    // A description for each library and an empty one, a list for each library, then texts.
    const DESCRIPTION: usize = 20;
    let lists = (DESCRIPTION * (libraries.len() + 1)).next_multiple_of(8);
    let mut bytes = vec![0; lists + 8 * slots];
    let mut slot = 0;
    for (i, (library, functions)) in libraries.iter().enumerate() {
        let (list, place) = (at as usize + lists + 8 * slot, table as usize - IMAGE_BASE as usize + 8 * slot);
        for function in functions {
            // In front of the name there is room for a guess where the library has it.
            let text = text(&mut bytes, &[b"\0\0", *function].concat());
            put64(&mut bytes, lists + 8 * slot, (at as usize + text) as u64);
            slot += 1;
        }
        slot += 1;
        let name = at as usize + text(&mut bytes, library);
        for (k, word) in [list, 0, 0, name, place].into_iter().enumerate() {
            put32(&mut bytes, DESCRIPTION * i + 4 * k, word as u32);
        }
    }

    let place = table as u32 - IMAGE_BASE;
    let holds = |s: &&mut Section| s.flags & WRITE != 0 && (s.at..s.at + s.bytes.len() as u32).contains(&place);
    let s = sections.iter_mut().find(holds).ok_or(format!("'{IMPORT_TABLE}' has to be a variable with a value"))?;
    s.bytes[(place - s.at) as usize..][..table_size].copy_from_slice(&bytes[lists..lists + table_size]);
    Ok(Section { name: ".idata", flags: DATA | READ, at, size: limit - IMAGE_BASE - at, bytes })
}

/// Appends a text with a zero byte at an even place, which it returns.
fn text(bytes: &mut Vec<u8>, text: &[u8]) -> usize {
    let at = bytes.len();
    bytes.extend_from_slice(text);
    bytes.push(0);
    bytes.resize(bytes.len().next_multiple_of(2), 0);
    at
}

/// Writes the headers that [`cut`] has made room for, and how long everything is.
pub fn finish(file: &mut [u8], headers: usize, data: &Part, code: &Part) {
    let parts = [(".weard", DATA | READ | WRITE, data), (".wear", CODE | EXECUTE | READ, code)];
    for (i, (name, flags, part)) in parts.into_iter().enumerate() {
        let h = header(name, flags, part.address - IMAGE_BASE, part.size as u32, part.offset, part.size);
        file[headers + i * SECTION..][..SECTION].copy_from_slice(&h);
    }
    for (at, kind) in [(OPTIONAL + 4, CODE), (OPTIONAL + 8, DATA)] {
        let all = (SECTIONS..headers + 2 * SECTION).step_by(SECTION);
        let size = all.filter(|h| get32(file, h + 36) & kind != 0).map(|h| get32(file, h + 16)).sum();
        put32(file, at, size);
    }
    let end = code.address + code.size as u32 - IMAGE_BASE;
    put32(file, OPTIONAL + 56, end.next_multiple_of(PAGE));
}
