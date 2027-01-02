//! Constants, tables and global variables.

use crate::mir::Sym;
use std::collections::HashMap;
use std::rc::Rc;

/// Address of the data, `WRK_DATA_BASE` in `kilat.h`.
pub const DATA_BASE: u32 = 0x3000_0000;
/// The top bit of a count: the object is static.
pub const IMMORTAL: u32 = 0x8000_0000;
/// Offset of the bytes in a text object.
pub const TEXT: u32 = 32;

#[derive(Default)]
pub struct Data {
    pub bytes: Vec<u8>,
    pub pointers: Vec<(u32, Sym)>,
    texts: HashMap<Rc<str>, u32>,
}

/// Address of a place in the data.
pub fn address(offset: u32) -> i64 {
    (DATA_BASE + offset) as i64
}

impl Data {
    /// `size` zero bytes.
    pub fn space(&mut self, size: u32, align: u32) -> u32 {
        let at = (self.bytes.len() as u32).next_multiple_of(align);
        self.bytes.resize((at + size) as usize, 0);
        at
    }

    pub fn set(&mut self, at: u32, bytes: &[u8]) {
        self.bytes[at as usize..at as usize + bytes.len()].copy_from_slice(bytes);
    }

    pub fn set32(&mut self, at: u32, v: u32) {
        self.set(at, &v.to_le_bytes());
    }

    pub fn set64(&mut self, at: u32, v: i64) {
        self.set(at, &v.to_le_bytes());
    }

    /// Address of a symbol, as a 64-bit number.
    pub fn set_pointer(&mut self, at: u32, s: Sym) {
        match s {
            Sym::Data(n) => self.set64(at, address(n)),
            Sym::Abs(n) => self.set64(at, n as i64),
            s => self.pointers.push((at, s)),
        }
    }

    /// The text object with this text.
    pub fn text(&mut self, s: &str) -> u32 {
        if let Some(at) = self.texts.get(s) {
            return *at;
        }
        let at = self.space(TEXT + s.len() as u32 + 1, 8);
        self.set32(at, IMMORTAL);
        self.set64(at + 8, s.len() as i64);
        self.set64(at + 16, s.chars().count() as i64);
        self.set64(at + 24, s.len() as i64);
        self.set(at + TEXT, s.as_bytes());
        self.texts.insert(s.into(), at);
        at
    }

    /// The bytes of a text, followed by NUL.
    pub fn c_text(&mut self, s: &str) -> u32 {
        self.text(s) + TEXT
    }
}
