//! Names of the functions for debuggers and profilers: a symbol table, and the section headers that lead to it.

use super::elf::{symbol, SYMBOL};

/// A range of the file.
#[derive(Clone, Copy)]
pub struct Place {
    pub offset: usize,
    pub size: usize,
}

/// Code that is loaded at `address`.
pub struct Code {
    pub name: &'static str,
    pub address: u32,
    pub place: Place,
}

/// Collects symbols.
pub struct Symbols {
    entries: Vec<u8>,
    names: Vec<u8>,
}

impl Symbols {
    /// Starts with a finished table, see [`super::elf::Image`].
    pub fn new(entries: &[u8], names: &[u8]) -> Symbols {
        Symbols { entries: [&[0; SYMBOL], entries].concat(), names: names.to_vec() }
    }

    /// `section` is the number of its code in the list for [`Symbols::write`], from 1 on.
    pub fn add(&mut self, name: &str, section: u16, address: u32, size: usize) {
        self.entries.extend_from_slice(&symbol(self.names.len() as u32, section, address as u64, size as u64));
        self.names.extend_from_slice(name.as_bytes());
        self.names.push(0);
    }

    /// Appends everything to an executable without section headers.
    pub fn write(self, file: &mut Vec<u8>, parts: &[Code]) {
        const PROGBITS: u32 = 1;
        const SYMTAB: u32 = 2;
        const STRTAB: u32 = 3;
        let count = (self.entries.len() / SYMBOL) as u32;
        let symbols = append(file, &self.entries);
        let names = append(file, &self.names);
        let text_of_names = parts.len() as u32 + 2;

        let mut headers = Headers { bytes: vec![0; HEADER], names: vec![0] };
        for c in parts {
            const LOADED_CODE: u64 = 2 | 4;
            headers.add(c.name, [PROGBITS, 0, 0], [LOADED_CODE, c.address as u64, 16, 0], c.place);
        }
        // All symbols are local, so the first one that is not has the number `count`.
        headers.add(".symtab", [SYMTAB, text_of_names, count], [0, 0, 8, SYMBOL as u64], symbols);
        headers.add(".strtab", [STRTAB, 0, 0], [0, 0, 1, 0], names);
        let own = ".shstrtab";
        let size = headers.names.len() + own.len() + 1;
        headers.add(own, [STRTAB, 0, 0], [0, 0, 1, 0], Place { offset: file.len().next_multiple_of(8), size });
        append(file, &headers.names);

        let table = append(file, &headers.bytes);
        let number = (headers.bytes.len() / HEADER) as u16;
        file[40..48].copy_from_slice(&(table.offset as u64).to_le_bytes());
        for (at, value) in [(58, HEADER as u16), (60, number), (62, number - 1)] {
            file[at..at + 2].copy_from_slice(&value.to_le_bytes());
        }
    }
}

/// Bytes of a section header.
const HEADER: usize = 64;

struct Headers {
    bytes: Vec<u8>,
    names: Vec<u8>,
}

impl Headers {
    fn add(
        &mut self,
        name: &str,
        [kind, link, info]: [u32; 3],
        [flags, address, align, entry]: [u64; 4],
        place: Place,
    ) {
        let half = |b: &mut Vec<u8>, n: u32| b.extend_from_slice(&n.to_le_bytes());
        let b = &mut self.bytes;
        half(b, self.names.len() as u32);
        half(b, kind);
        for word in [flags, address, place.offset as u64, place.size as u64] {
            b.extend_from_slice(&word.to_le_bytes());
        }
        half(b, link);
        half(b, info);
        for word in [align, entry] {
            b.extend_from_slice(&word.to_le_bytes());
        }
        self.names.extend_from_slice(name.as_bytes());
        self.names.push(0);
    }
}

fn append(file: &mut Vec<u8>, bytes: &[u8]) -> Place {
    file.resize(file.len().next_multiple_of(8), 0);
    file.extend_from_slice(bytes);
    Place { offset: file.len() - bytes.len(), size: bytes.len() }
}

/// Name, address and size of each entry of a symbol table.
pub fn entries<'a>(entries: &'a [u8], names: &'a [u8]) -> impl Iterator<Item = (&'a [u8], u32, usize)> {
    entries.chunks_exact(SYMBOL).map(|e| {
        let word = |at: usize| u32::from_le_bytes([e[at], e[at + 1], e[at + 2], e[at + 3]]);
        let name = names[word(0) as usize..].split(|b| *b == 0).next().unwrap_or(&[]);
        (name, word(8), word(16) as usize)
    })
}
