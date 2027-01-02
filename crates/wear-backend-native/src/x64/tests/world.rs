//! What random programs see besides their own registers: memory with a fixed layout, and functions of a runtime
//! that is only made for the tests. The interpreter and the machine code use the same ones, one after the other.

use crate::mir::*;
use crate::rt::Rt;

/// Bytes of memory per thread.
pub const REGION: u32 = 1 << 16;

// The layout of a region.
const FREE_LISTS: u32 = 0;
const ERR: u32 = 0x180;
pub const TEXTS: u32 = 0x200;
/// Addresses of functions.
pub const TABLE: u32 = 0x280;
pub const TABLE_SIZE: u32 = 16;
/// Lengths for `Index`.
pub const LENS: u32 = 0x300;
/// Objects of 32 bytes: count, class, eight bytes that do not change while they live, address of the function that
/// ends their life.
pub const OBJECTS: u32 = 0x400;
pub const OBJECT_COUNT: u32 = 16;
/// Memory per class: integers, then `f64`, then `f32`.
const AREAS: u32 = 0x800;
const AREA: u32 = 0x400;
const HEAP: u32 = 0x4000;

/// The classes of memory with an area of their own.
pub const CLASSES: [Mem; 7] =
    [Mem::Any, Mem::Head, Mem::Elem, Mem::Field, Mem::Boxed, Mem::Global, Mem::Const];

pub const PARTS: [(u32, u32); 3] = [(0, 0x200), (0x200, 0x100), (0x300, 0x100)];

/// Offset of the area of a class in the region.
pub fn area(c: Mem) -> u32 {
    AREAS + CLASSES.iter().position(|x| *x == c).unwrap() as u32 * AREA
}

/// First number of the functions that are made up for the tests. They take the numbers of real ones that can do
/// anything, for the optimiser knows what the others do.
pub const MADE_UP: u16 = Rt::wr_sleep as u16;
/// Ends the life of an object.
pub const DROP: u16 = MADE_UP;

/// Type of a parameter or a result.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ty {
    Int(IntKind),
    F32,
    F64,
    /// Address of the area of a class.
    Area(Mem),
    Object { null: bool, fixed: bool },
    /// Address of 16 bytes that the function may read and write, at a multiple of this.
    Buffer(u32),
}

impl Ty {
    pub fn class(self) -> Class {
        if matches!(self, Ty::F32 | Ty::F64) { Class::Float } else { Class::Int }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sig {
    pub params: Vec<Ty>,
    pub rets: Vec<Ty>,
}

/// Something that happened and that nobody may change.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Call(u16, u64),
    Panic(String, u32),
    PanicIndex(i64, i64, u32),
}

/// The function does not return.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ended;

pub struct World<'a> {
    /// Address of the region.
    pub base: u64,
    pub externals: &'a [Sig],
    pub log: Vec<Event>,
    /// A rule that the code has broken.
    pub broken: Option<String>,
    heap: u32,
}

pub fn mix(h: u64, x: u64) -> u64 {
    let h = (h ^ x).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^ h >> 29
}

/// Bits of a value as far as they are defined. The sign and the contents of NaN depend on the order of operands.
pub fn clean(t: Ty, bits: u64) -> u64 {
    match t {
        Ty::F32 if f32::from_bits(bits as u32).is_nan() => f32::NAN.to_bits() as u64,
        Ty::F32 => bits as u32 as u64,
        Ty::F64 if f64::from_bits(bits).is_nan() => f64::NAN.to_bits(),
        _ => bits,
    }
}

pub fn peek<T: Copy>(at: u64) -> T {
    // SAFETY: addresses come from programs that only use the memory of their world.
    unsafe { (at as *const T).read_unaligned() }
}

pub fn poke<T: Copy>(at: u64, v: T) {
    // SAFETY: as above.
    unsafe { (at as *mut T).write_unaligned(v) }
}

pub const FLOATS: [f64; 24] = [
    0.0,
    -0.0,
    1.0,
    -1.0,
    0.5,
    -0.5,
    1.5,
    2.5,
    -2.5,
    1e10,
    -1e10,
    1e-310,
    f64::NAN,
    f64::INFINITY,
    f64::NEG_INFINITY,
    9223372036854775807.0,
    -9223372036854775808.0,
    18446744073709551615.0,
    2147483647.0,
    -2147483649.0,
    255.9,
    -128.5,
    0.49999999999999994,
    4503599627370497.5,
];

/// A value of a type, made from any number.
pub fn value(t: Ty, h: u64, base: u64) -> u64 {
    match t {
        Ty::Int(k) => extend(k, if h & 1 == 0 { h >> 1 } else { ((h >> 1) as i64 % 9) as u64 }),
        Ty::F64 if h & 3 != 0 => FLOATS[(h >> 2) as usize % FLOATS.len()].to_bits(),
        Ty::F64 => ((h >> 2) as i64 as f64 / 1e12).to_bits(),
        Ty::F32 if h & 3 != 0 => (FLOATS[(h >> 2) as usize % FLOATS.len()] as f32).to_bits() as u64,
        Ty::F32 => ((h >> 2) as i64 as f32 / 1e12).to_bits() as u64,
        Ty::Area(c) => base + area(c) as u64,
        Ty::Object { null: true, .. } if h & 7 == 0 => 0,
        // Every fourth object is static.
        Ty::Object { fixed, .. } => {
            let n = (h >> 3) % OBJECT_COUNT as u64;
            let n = if fixed || n % 4 != 3 { n } else { n - 1 };
            base + OBJECTS as u64 + 32 * n
        }
        Ty::Buffer(_) => unreachable!("only the caller has room"),
    }
}

/// The low bits as a value of an integer kind.
pub fn extend(k: IntKind, v: u64) -> u64 {
    match k {
        IntKind::I8 => v as i8 as u64,
        IntKind::I16 => v as i16 as u64,
        IntKind::I32 => v as i32 as u64,
        IntKind::I64 | IntKind::U64 => v,
        IntKind::U8 => v as u8 as u64,
        IntKind::U16 => v as u16 as u64,
        IntKind::U32 => v as u32 as u64,
    }
}

impl<'a> World<'a> {
    pub fn new(base: u64, externals: &'a [Sig]) -> World<'a> {
        World { base, externals, log: vec![], broken: None, heap: HEAP }
    }

    /// Everything as it was before the program. `table`: addresses of functions.
    pub fn reset(&mut self, seed: u64, table: &[u64]) {
        self.log.clear();
        self.broken = None;
        self.heap = HEAP;
        for i in (0..REGION).step_by(8) {
            poke(self.base + i as u64, 0u64);
        }
        let mut h = seed;
        let mut next = || {
            h = mix(h, 0x1234_5678_9abc_def1);
            h
        };
        poke(self.base + ERR as u64, (next() % 2) * 77);
        for i in 0..8 {
            let text = [b'm', b's', b'g', b'0' + i as u8, 0];
            poke(self.base + (TEXTS + 16 * i) as u64, text);
        }
        for (i, a) in table.iter().enumerate() {
            poke(self.base + TABLE as u64 + 8 * i as u64, *a);
        }
        for i in 0..16 {
            // Positions are numbers from 0 to 7, which fit in the addresses of `Gen::addr`.
            poke(self.base + LENS as u64 + 8 * i, if i % 2 == 0 { next() % 9 } else { 8 - next() % 3 });
        }
        for i in 0..OBJECT_COUNT as u64 {
            let p = self.base + OBJECTS as u64 + 32 * i;
            let count = (next() % 3) as u32 + 1;
            poke(p, if i % 4 == 3 { count | 1 << 31 } else { count });
            poke(p + 4, (next() % TABLE_SIZE as u64) as u32);
            poke(p + 16, table[i as usize % table.len()]);
        }
        for c in CLASSES {
            let at = self.base + area(c) as u64;
            for (i, t) in [Ty::Int(IntKind::I64), Ty::F64, Ty::F32].into_iter().enumerate() {
                let (from, size) = PARTS[i];
                let step = if t == Ty::F32 { 4 } else { 8 };
                for off in (from..from + size).step_by(step) {
                    let v = value(t, next(), self.base);
                    if step == 4 { poke(at + off as u64, v as u32) } else { poke(at + off as u64, v) }
                }
            }
        }
    }

    /// Address of a function or a variable of the runtime. `stubs`: where the functions start.
    pub fn runtime(base: u64, stubs: u64, n: u16) -> u64 {
        match n {
            n if n == Rt::wr_free_lists as u16 => base + FREE_LISTS as u64,
            n if n == Rt::wr_err as u16 => base + ERR as u64,
            n => stubs + 32 * n as u64,
        }
    }

    /// The memory with floats as far as they are defined.
    pub fn memory(&self) -> Vec<u64> {
        let mut all: Vec<u64> = (0..REGION).step_by(8).map(|i| peek(self.base + i as u64)).collect();
        for c in CLASSES {
            let (from, size) = PARTS[1];
            for x in all[((area(c) + from) / 8) as usize..][..size as usize / 8].iter_mut() {
                *x = clean(Ty::F64, *x);
            }
            let (from, size) = PARTS[2];
            for x in all[((area(c) + from) / 8) as usize..][..size as usize / 8].iter_mut() {
                *x = clean(Ty::F32, *x) | clean(Ty::F32, *x >> 32) << 32;
            }
        }
        all
    }

    pub fn alloc(&mut self, size: u32) -> u64 {
        let list = self.base + FREE_LISTS as u64 + 8 * class_of(size) as u64;
        let p: u64 = peek(list);
        if !(self.base..self.base + REGION as u64 - 8).contains(&p) {
            return self.refill(class_of(size));
        }
        poke(list, peek::<u64>(p));
        p
    }

    pub fn free(&mut self, p: u64, size: u32) {
        let list = self.base + FREE_LISTS as u64 + 8 * class_of(size) as u64;
        poke(p, peek::<u64>(list));
        poke(list, p);
    }

    /// Returns a block and puts another one on the list.
    fn refill(&mut self, class: usize) -> u64 {
        let size = CLASS_SIZES[class];
        let p = self.base + self.heap as u64;
        self.heap += 2 * size;
        if self.heap > REGION {
            // Programs that need more go in circles through the same memory, both in the same way.
            self.heap = HEAP;
            return self.base + HEAP as u64;
        }
        poke(self.base + FREE_LISTS as u64 + 8 * class as u64, p + size as u64);
        poke(p + size as u64, 0u64);
        p
    }

    /// Calls a function of the runtime. Arguments as the caller passes them, results as the callee leaves them.
    pub fn call(&mut self, n: u16, args: &mut dyn FnMut(&[Ty]) -> Vec<u64>) -> Result<Vec<u64>, Ended> {
        const INT: Ty = Ty::Int(IntKind::I64);
        let is = |f: Rt| n == f as u16;
        if is(Rt::wr_panic) {
            let a = args(&[INT, INT]);
            let text: Vec<u8> = (0..40).map(|i| peek(a[0] + i)).take_while(|c| *c != 0).collect();
            self.log.push(Event::Panic(String::from_utf8_lossy(&text).into_owned(), a[1] as u32));
            return Err(Ended);
        }
        if is(Rt::wr_panic_index) {
            let a = args(&[INT, INT, INT]);
            self.log.push(Event::PanicIndex(a[0] as i64, a[1] as i64, a[2] as u32));
            return Err(Ended);
        }
        if is(Rt::wr_alloc_refill) {
            let a = args(&[INT]);
            return Ok(vec![self.refill(a[0] as usize)]);
        }
        if is(Rt::wrk_checked_alloc) {
            let a = args(&[INT]);
            return Ok(vec![self.alloc(a[0] as u32)]);
        }
        if is(Rt::wrk_checked_free) {
            let a = args(&[INT, INT]);
            self.free(a[0], a[1] as u32);
            return Ok(vec![]);
        }
        if is(Rt::wrk_checked_retain) || is(Rt::wrk_checked_release) {
            let p = args(&[INT])[0];
            if p == 0 || peek::<u32>(p) >> 31 != 0 {
                self.broken = Some(format!("count of {p:#x} changed"));
                return Err(Ended);
            }
            let by = if is(Rt::wrk_checked_retain) { 1 } else { u32::MAX };
            let count = peek::<u32>(p).wrapping_add(by);
            poke(p, count);
            // Only the lowest byte of a `bool` is defined.
            return Ok(vec![0xabcd_ef00 | (count == 0) as u64]);
        }
        let Some(sig) = n.checked_sub(MADE_UP).and_then(|k| self.externals.get(k as usize)) else {
            self.broken = Some(format!("call of the function {n}"));
            return Err(Ended);
        };
        let a = args(&sig.params);
        self.external(n, sig, &a)
    }

    fn external(&mut self, n: u16, sig: &Sig, args: &[u64]) -> Result<Vec<u64>, Ended> {
        let mut h = n as u64;
        for (t, a) in sig.params.iter().zip(args) {
            h = mix(h, clean(*t, *a));
            if let Ty::Buffer(align) = t {
                if a % *align as u64 != 0 {
                    self.broken = Some(format!("{a:#x} is no multiple of {align}"));
                    return Err(Ended);
                }
                // The address may be anything, what lies there counts.
                h = mix(n as u64, mix(peek(*a), peek(*a + 8)));
                poke(*a, h);
                poke(*a + 8, h ^ 5);
            }
        }
        self.log.push(Event::Call(n, h));
        if n == DROP {
            poke(args[0], (h >> 7) as u32 % 3 + 1);
            poke(args[0] + 8, h);
            return Ok(vec![]);
        }
        // Changes memory, which a load must not miss.
        match h >> 40 & 7 {
            0 => {
                let c = CLASSES[(h >> 50) as usize % 6];
                poke(self.base + area(c) as u64 + 8 * (h >> 55 & 63), h);
            }
            1 => poke(self.base + LENS as u64 + 8 * (h >> 50 & 15), h >> 55 & 7),
            2 => poke(self.base + ERR as u64, h & 1),
            _ => {}
        }
        Ok(sig
            .rets
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let v = value(*t, mix(h, i as u64), self.base);
                // The upper bits of short results are anything.
                match t {
                    Ty::Int(k) if k.bits() < 64 => v ^ h << k.bits(),
                    _ => v,
                }
            })
            .collect())
    }
}

/// Bytes of the blocks in each size class: steps of 8 up to 128, of 16 up to 256, of 32 up to 512, of 64 up to 1024.
pub const CLASS_SIZES: [u32; 40] = {
    let mut sizes = [0; 40];
    let (mut i, mut size) = (0, 0);
    while i < 40 {
        size += if i < 16 {
            8
        } else if i < 24 {
            16
        } else if i < 32 {
            32
        } else {
            64
        };
        sizes[i] = size;
        i += 1;
    }
    sizes
};

fn class_of(size: u32) -> usize {
    CLASS_SIZES.iter().position(|s| *s >= size).expect("size of a small block")
}
