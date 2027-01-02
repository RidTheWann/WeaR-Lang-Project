//! Typed IR to MIR.
//!
//! What happens with references, and in which order, is exactly what `wear-backend-c/src/lower.rs` does, so the
//! analyses of that backend are used as they are. The difference: an expression is evaluated at once into registers,
//! so the questions C raises about the order of evaluation do not exist here.

mod build;
mod builtins;
mod call;
mod data;
mod emit;
mod expr;
mod func;
mod glue;
mod place;
mod stmt;
mod val;

use crate::layout::{align_up, Count, Layouts};
use crate::mir::{Class, Drop, Sym, MAX_FLOAT_RETS, MAX_INT_RETS};
use crate::rt::Rt;
use crate::Module;
use data::Data;
use glue::Gen;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use wear_backend_c::bits::BitSet;
use wear_backend_c::cursor::{self, Cursors};
use wear_backend_c::effects::{self, Effects};
use wear_backend_c::live::{self, LastUse};
use wear_backend_c::types::Types;
use wear_ir::*;
use wear_syntax::source::{SourceMap, Span};

/// What the functions of one program share.
pub struct Unit<'a> {
    pub p: &'a Program,
    pub t: &'a Types<'a>,
    pub fx: &'a Effects<'a>,
    pub lay: Layouts<'a>,
    pub map: &'a SourceMap,
    pub owned: Vec<BitSet>,
    pub cursors: Vec<Cursors>,
    pub last: Vec<LastUse>,
    /// Addresses of the foreign functions.
    pub externs: Vec<Sym>,
    pub globals: Vec<GlobalPlace>,
    /// Key types whose hashing or comparison can have effects.
    pub user_keys: BitSet,
    /// Classes in the order of their numbers.
    pub by_cid: Vec<ClassId>,
    pub data: RefCell<Data>,
    gens: RefCell<Gens>,
    cache: RefCell<Cache>,
    /// The program compares functions or asks for their names.
    fn_info: Cell<bool>,
}

#[derive(Clone, Copy)]
pub struct GlobalPlace {
    pub at: u32,
    /// The mark that it was assigned, for checked ones that are no pointers.
    pub set: Option<u32>,
}

/// Functions that are made on demand: what drops objects, adapters, tables of functions.
#[derive(Default)]
struct Gens {
    list: Vec<Gen>,
    numbers: HashMap<Gen, u32>,
}

/// Things in the data that are made once.
#[derive(Default)]
struct Cache {
    drops: HashMap<TypeId, Drop>,
    elems: HashMap<TypeId, u32>,
    entries: HashMap<TypeId, u32>,
    variants: HashMap<(EnumId, u32), u32>,
    closures: HashMap<FuncId, u32>,
    vtables: HashMap<SlotId, u32>,
    class_drops: Option<u32>,
    class_names: Option<u32>,
    zeros: Option<u32>,
}

/// Turns a program into MIR. None: it uses a foreign function that `external` does not know.
pub fn program(p: &Program, map: &SourceMap, external: &dyn Fn(&str) -> Option<u32>) -> Option<Module> {
    let externs = p
        .externs
        .iter()
        .map(|x| Some(Sym::Abs(external(x.c.as_deref().filter(|c| c.starts_with("wr_"))?)?)))
        .collect::<Option<Vec<Sym>>>()?;
    let t = Types::new(p);
    let addressed = effects::addressed(p);
    let fx = Effects::new(&t, &addressed, false);
    let last: Vec<LastUse> = p.funcs.iter().map(|f| live::last_uses(&t, f)).collect();
    let cursors: Vec<Cursors> = p.funcs.iter().map(|f| cursor::cursors(&t, &fx, f)).collect();
    let owned = live::owned_params(&t, &last, &cursors, &wear_backend_c::fixed_signatures(p));
    let mut user_keys = BitSet::default();
    for k in p.key_ops.keys() {
        if fx.key_effects(*k).writes || fx.key_raises(*k) {
            user_keys.insert(k.0 as usize);
        }
    }
    let lay = Layouts::new(&t);
    let mut data = Data::default();
    data.space(glue::HEADER_SIZE, 8);
    let globals = p
        .globals
        .iter()
        .map(|g| {
            let l = lay.of(g.ty);
            let at = data.space(l.size, 8);
            let set = (g.needs_check && !t.is_ptr(g.ty)).then(|| data.space(1, 1));
            GlobalPlace { at, set }
        })
        .collect();
    let u = Unit {
        p,
        t: &t,
        fx: &fx,
        lay,
        map,
        owned,
        cursors,
        last,
        externs,
        globals,
        user_keys,
        by_cid: t.classes_by_cid(),
        data: RefCell::new(data),
        gens: RefCell::default(),
        cache: RefCell::default(),
        fn_info: Cell::new(false),
    };
    u.header();
    let mut funs = Vec::with_capacity(p.funcs.len() * 2);
    for i in 0..p.funcs.len() {
        funs.push(u.function(FuncId(i as u32)));
    }
    if u.fn_info.get() {
        u.function_table();
    }
    let mut next = 0;
    loop {
        let gen = match u.gens.borrow().list.get(next) {
            Some(g) => *g,
            None => break,
        };
        funs.push(u.generate(gen));
        next += 1;
    }
    let data = u.data.into_inner();
    let quiet = p.classes.iter().all(|c| c.del.is_none());
    Some(Module { funs, data: data.bytes, pointers: data.pointers, quiet })
}

/// Results that do not fit in registers are written to memory of the caller, whose address is the first argument.
fn is_big(u: &Unit, ret: TypeId) -> bool {
    let l = u.lay.of(ret);
    let floats = l.leaves.iter().filter(|l| l.kind.class() == Class::Float).count();
    floats > MAX_FLOAT_RETS || l.leaves.len() - floats > MAX_INT_RETS
}

impl<'a> Unit<'a> {
    pub fn loc(&self, span: Span) -> u32 {
        let Some(file) = self.map.files.get(span.file.0 as usize) else { return 0 };
        let line = file.line_starts.partition_point(|s| *s <= span.lo) as u32;
        span.file.0 << 20 | line & 0xF_FFFF
    }

    /// The function that `g` describes.
    pub fn gen(&self, g: Gen) -> Sym {
        let first = self.p.funcs.len() as u32;
        let gens = &mut *self.gens.borrow_mut();
        let list = &mut gens.list;
        let n = *gens.numbers.entry(g).or_insert_with(|| {
            list.push(g);
            list.len() as u32 - 1
        });
        Sym::Fun(first + n)
    }

    /// What happens to an object of this type without references.
    pub fn drop_of(&self, t: TypeId) -> Drop {
        if let Some(d) = self.cache.borrow().drops.get(&t) {
            return *d;
        }
        let d = match self.t.get(t) {
            Type::Str => Drop::Fun(Rt::wr_str_free.sym()),
            Type::List(_) => Drop::Fun(self.gen(Gen::DropList(self.elem(t)))),
            Type::Dict(..) | Type::Set(_) => Drop::Fun(self.gen(Gen::DropTable(self.entry(t)))),
            Type::Class(c) if self.t.cid[c.0 as usize] == self.t.last[c.0 as usize] => {
                Drop::Fun(self.gen(Gen::DropClass(*c)))
            }
            Type::Class(_) => Drop::Class(Sym::Data(self.class_drops())),
            Type::Enum(e) => Drop::Fun(self.gen(Gen::DropEnum(*e))),
            Type::Func { .. } => Drop::Closure,
            Type::Weak(_) => Drop::Fun(self.gen(Gen::FreeBlock(16))),
            Type::JsVal => Drop::Fun(self.gen(Gen::FreeBlock(8))),
            Type::Optional(e) => self.drop_of(*e),
            other => unreachable!("{other:?} has no count"),
        };
        self.cache.borrow_mut().drops.insert(t, d);
        d
    }

    /// The same as a function that takes the object.
    pub fn drop_fn(&self, t: TypeId) -> Sym {
        match self.drop_of(t) {
            Drop::Fun(s) => s,
            Drop::Class(_) => self.gen(Gen::DropAny),
            Drop::Closure => self.gen(Gen::DropFn),
        }
    }

    /// A value of one of the types can contain `own`.
    fn deep(&self, types: &[TypeId], own: TypeId) -> bool {
        types.iter().any(|t| self.t.reach[t.0 as usize].contains(own.0 as usize))
    }

    /// The `wrk_elem` of a list type.
    pub fn elem(&self, list: TypeId) -> u32 {
        if let Some(at) = self.cache.borrow().elems.get(&list) {
            return *at;
        }
        let Type::List(e) = *self.t.get(list) else { unreachable!("elements of {list:?}") };
        // The drop function of the elements can need this description itself.
        let at = self.data.borrow_mut().space(24, 8);
        self.cache.borrow_mut().elems.insert(list, at);
        let l = self.lay.of(e);
        let counted: Vec<_> = l.leaves.iter().filter(|l| l.count != Count::No).collect();
        let (kind, retain, release) = match (&counted[..], l.leaves.len()) {
            ([], _) => (0, None, None),
            ([one], 1) => (if one.count == Count::Fixed { 2 } else { 1 }, None, Some(self.drop_fn(one.ty))),
            _ => (3, Some(self.gen(Gen::RetainParts(e))), Some(self.gen(Gen::ReleaseParts(e)))),
        };
        let deep = self.deep(&[e], list);
        let d = &mut *self.data.borrow_mut();
        d.set32(at, l.size);
        d.set(at + 4, &[kind, deep as u8]);
        retain.into_iter().for_each(|f| d.set_pointer(at + 8, f));
        release.into_iter().for_each(|f| d.set_pointer(at + 16, f));
        at
    }

    /// The `wrk_entry` of a dict or set type.
    pub fn entry(&self, table: TypeId) -> u32 {
        if let Some(at) = self.cache.borrow().entries.get(&table) {
            return *at;
        }
        let at = self.data.borrow_mut().space(64, 8);
        self.cache.borrow_mut().entries.insert(table, at);
        let (k, v) = match self.t.get(table) {
            Type::Dict(k, v) => (*k, Some(*v)),
            Type::Set(k) => (*k, None),
            other => unreachable!("entries of {other:?}"),
        };
        let parts: Vec<TypeId> = [k].into_iter().chain(v).collect();
        let counted = parts.iter().any(|t| self.t.is_rc(*t));
        let (val, size) = self.entry_layout(table);
        let way = self.key_way(k);
        let missing = match self.t.get(k) {
            Type::Int(IntKind::U64) => 2,
            Type::Int(_) => 1,
            Type::Float(FloatKind::F64) => 3,
            Type::Float(FloatKind::F32) => 4,
            Type::Bool => 5,
            Type::Str => 6,
            _ => 0,
        };
        let entry_fns =
            counted.then(|| (self.gen(Gen::RetainEntry(table)), self.gen(Gen::ReleaseEntry(table))));
        let by_address = way == KeyWay::User;
        let key_fns = (by_address && self.t.is_rc(k))
            .then(|| (self.gen(Gen::RetainParts(k)), self.gen(Gen::ReleaseParts(k))));
        let ops = by_address.then(|| (self.gen(Gen::HashKey(k)), self.gen(Gen::EqKeys(k))));
        let deep = self.deep(&parts, table);
        let d = &mut *self.data.borrow_mut();
        d.set32(at, size);
        d.set32(at + 4, val);
        d.set(at + 8, &[deep as u8, self.user_keys.contains(k.0 as usize) as u8, missing]);
        for (at, pair) in [(at + 16, entry_fns), (at + 32, key_fns), (at + 48, ops)] {
            if let Some((a, b)) = pair {
                d.set_pointer(at, a);
                d.set_pointer(at + 8, b);
            }
        }
        at
    }

    /// Offset of the value in an entry, and the size of an entry.
    pub fn entry_layout(&self, table: TypeId) -> (u32, u32) {
        let (k, v) = match self.t.get(table) {
            Type::Dict(k, v) => (*k, Some(*v)),
            Type::Set(k) => (*k, None),
            other => unreachable!("entries of {other:?}"),
        };
        let key = if self.key_way(k) == KeyWay::User { self.lay.of(k).size } else { 8 };
        let val = 8 + align_up(key, 8);
        (val, val + v.map_or(0, |v| align_up(self.lay.of(v).size, 8)))
    }

    /// How a key of this type is passed to the functions of the runtime.
    pub fn key_way(&self, k: TypeId) -> KeyWay {
        match self.t.get(k) {
            Type::Int(_) | Type::Bool => KeyWay::Int,
            Type::Float(_) => KeyWay::Float,
            Type::Str => KeyWay::Str,
            _ => KeyWay::User,
        }
    }

    /// The static object of a variant without payload.
    pub fn variant(&self, e: EnumId, v: u32) -> u32 {
        *self.cache.borrow_mut().variants.entry((e, v)).or_insert_with(|| {
            let d = &mut *self.data.borrow_mut();
            let at = d.space(8, 8);
            d.set32(at, data::IMMORTAL);
            d.set32(at + 4, v);
            at
        })
    }

    /// The static function value of a function.
    pub fn closure_of(&self, f: FuncId) -> u32 {
        if let Some(at) = self.cache.borrow().closures.get(&f) {
            return *at;
        }
        let code = self.gen(Gen::Thunk(f));
        let d = &mut *self.data.borrow_mut();
        let at = d.space(24, 8);
        d.set32(at, data::IMMORTAL);
        d.set_pointer(at + 8, code);
        self.cache.borrow_mut().closures.insert(f, at);
        at
    }

    /// Table with the implementations of a slot, by class number from that of the slot's class.
    pub fn vtable(&self, s: SlotId) -> u32 {
        if let Some(at) = self.cache.borrow().vtables.get(&s) {
            return *at;
        }
        let found = self.implementations(s, self.p.slots[s.0 as usize].class);
        let d = &mut *self.data.borrow_mut();
        let at = d.space(found.len() as u32 * 8, 8);
        for (i, f) in found.iter().enumerate() {
            if let Some(f) = f {
                d.set_pointer(at + i as u32 * 8, Sym::Fun(f.0));
            }
        }
        self.cache.borrow_mut().vtables.insert(s, at);
        at
    }

    /// Implementations of a slot for receivers of class `c`, by class number.
    pub fn implementations(&self, s: SlotId, c: ClassId) -> Vec<Option<FuncId>> {
        let (first, last) = (self.t.cid[c.0 as usize] as usize, self.t.last[c.0 as usize] as usize);
        self.by_cid[first..=last]
            .iter()
            .map(|c| self.p.classes[c.0 as usize].vtable.get(s.0 as usize).copied().flatten())
            .collect()
    }

    /// Table with the drop functions of all classes, by class number.
    pub fn class_drops(&self) -> u32 {
        if let Some(at) = self.cache.borrow().class_drops {
            return at;
        }
        let at = self.data.borrow_mut().space(self.by_cid.len() as u32 * 8, 8);
        self.cache.borrow_mut().class_drops = Some(at);
        for (i, c) in self.by_cid.iter().enumerate() {
            let f = self.gen(Gen::DropClass(*c));
            self.data.borrow_mut().set_pointer(at + i as u32 * 8, f);
        }
        at
    }

    /// Zero bytes for reading the value of a key that is missing.
    pub fn zeros(&self, size: u32) -> u32 {
        let d = &mut *self.data.borrow_mut();
        if size > 64 {
            return d.space(size, 8);
        }
        *self.cache.borrow_mut().zeros.get_or_insert_with(|| d.space(64, 8))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyWay {
    Int,
    Float,
    Str,
    /// By address, with functions of the program for hashing and comparing.
    User,
}
