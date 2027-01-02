//! Where the parts of every type are, in registers and in memory.
//!
//! A value is a list of *leaves*: numbers and pointers. A struct of two floats has two, a text has one, `none`
//! or a tuple is a mark and the leaves of the tuple. In memory the leaves lie at fixed offsets.

use crate::mir::Kind;
use std::cell::RefCell;
use std::rc::Rc;
use wear_backend_c::types::Types;
use wear_ir::*;

/// How a pointer is counted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Count {
    No,
    /// Every object has a count.
    Ref,
    /// Some objects are static and never counted: texts, enum values, functions.
    Fixed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Leaf {
    /// Byte offset from the start of the value.
    pub off: u32,
    pub kind: Kind,
    pub count: Count,
    /// A pointer that can be null.
    pub null: bool,
    /// Type of the object behind a counted pointer.
    pub ty: TypeId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub leaves: Vec<Leaf>,
    /// A multiple of the alignment, at least 1.
    pub size: u32,
    pub align: u32,
}

/// An object: its size, and the offset of every field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Object {
    pub size: u32,
    pub fields: Vec<u32>,
}

pub struct Layouts<'a> {
    t: &'a Types<'a>,
    types: RefCell<Vec<Option<Rc<Layout>>>>,
    classes: RefCell<Vec<Option<Rc<Object>>>>,
}

pub fn align_up(n: u32, align: u32) -> u32 {
    n.div_ceil(align) * align
}

/// `rc` and class number, or the tag of an enum value.
const HEADER: u32 = 8;
/// `rc`, code and drop function of a function value.
pub const CLOSURE_HEADER: u32 = 24;

impl<'a> Layouts<'a> {
    pub fn new(t: &'a Types<'a>) -> Self {
        Layouts {
            t,
            types: RefCell::new(vec![None; t.p.types.len()]),
            classes: RefCell::new(vec![None; t.p.classes.len()]),
        }
    }

    pub fn of(&self, t: TypeId) -> Rc<Layout> {
        if let Some(l) = &self.types.borrow()[t.0 as usize] {
            return l.clone();
        }
        let l = Rc::new(self.compute(t));
        self.types.borrow_mut()[t.0 as usize] = Some(l.clone());
        l
    }

    fn compute(&self, id: TypeId) -> Layout {
        let p = self.t.p;
        let one = |kind: Kind, count: Count| Layout {
            leaves: vec![Leaf { off: 0, kind, count, null: false, ty: id }],
            size: kind.size(),
            align: kind.size(),
        };
        match p.types.get(id) {
            Type::Unit => Layout { leaves: vec![], size: 1, align: 1 },
            Type::Bool => one(Kind::U8, Count::No),
            Type::Int(k) => one(int_kind(*k), Count::No),
            Type::Float(FloatKind::F64) => one(Kind::F64, Count::No),
            Type::Float(FloatKind::F32) => one(Kind::F32, Count::No),
            Type::Str | Type::Func { .. } => one(Kind::I64, Count::Fixed),
            Type::List(_) | Type::Dict(..) | Type::Set(_) | Type::Class(_) | Type::Weak(_) | Type::JsVal => {
                one(Kind::I64, Count::Ref)
            }
            Type::Ptr => one(Kind::I64, Count::No),
            Type::Enum(e) if p.enums[e.0 as usize].is_plain() => one(Kind::I32, Count::No),
            Type::Enum(_) => one(Kind::I64, Count::Fixed),
            Type::Optional(e) if self.t.is_ptr(*e) => {
                let mut l = (*self.of(*e)).clone();
                l.leaves[0].null = true;
                l
            }
            Type::Optional(e) => {
                let value = self.of(*e);
                let at = align_up(1, value.align);
                let has = Leaf { off: 0, kind: Kind::U8, count: Count::No, null: false, ty: id };
                // Without a value all leaves are zero.
                let rest = value.leaves.iter().map(|l| Leaf { off: l.off + at, null: true, ..*l });
                Layout {
                    leaves: [has].into_iter().chain(rest).collect(),
                    size: align_up(at + value.size, value.align),
                    align: value.align,
                }
            }
            Type::Tuple(ts) => self.sequence(ts.iter().copied()),
            Type::Struct(s) => self.sequence(p.structs[s.0 as usize].fields.iter().map(|f| f.ty)),
        }
    }

    fn sequence(&self, types: impl Iterator<Item = TypeId>) -> Layout {
        let (mut leaves, mut size, mut align) = (vec![], 0, 1);
        for t in types {
            let l = self.of(t);
            size = align_up(size, l.align);
            leaves.extend(l.leaves.iter().map(|x| Leaf { off: x.off + size, ..*x }));
            size += l.size;
            align = align.max(l.align);
        }
        Layout { leaves, size: align_up(size.max(1), align), align }
    }

    /// Member `i` of a struct or tuple: its type, the number of its first leaf, and its byte offset.
    pub fn member(&self, whole: TypeId, i: usize) -> (TypeId, usize, u32) {
        let p = self.t.p;
        let types: Vec<TypeId> = match p.types.get(whole) {
            Type::Tuple(ts) => ts.clone(),
            Type::Struct(s) => p.structs[s.0 as usize].fields.iter().map(|f| f.ty).collect(),
            other => unreachable!("member of {other:?}"),
        };
        let (mut first, mut off) = (0, 0);
        for (n, t) in types.iter().enumerate() {
            let l = self.of(*t);
            off = align_up(off, l.align);
            if n == i {
                return (*t, first, off);
            }
            first += l.leaves.len();
            off += l.size;
        }
        unreachable!("no such member")
    }

    /// Fields behind a header of `start` bytes.
    fn object(&self, start: u32, types: impl Iterator<Item = TypeId>) -> Object {
        let mut size = start;
        let mut fields = vec![];
        for t in types {
            let l = self.of(t);
            size = align_up(size, l.align);
            fields.push(size);
            size += l.size;
        }
        Object { size, fields }
    }

    /// The object of a class. The fields of the base class are where they are in its own objects. Classes with
    /// `__del__` have the mark `made` right behind the fields of the class that introduces it.
    pub fn class(&self, c: ClassId) -> Rc<Object> {
        if let Some(o) = &self.classes.borrow()[c.0 as usize] {
            return o.clone();
        }
        let class = &self.t.p.classes[c.0 as usize];
        let (start, mut fields) = match class.base {
            Some(b) => {
                let base = self.class(b);
                (base.size, base.fields.clone())
            }
            // `weak`, see wr_wobj
            None if self.t.weak[c.0 as usize] => (HEADER + 8, vec![]),
            None => (HEADER, vec![]),
        };
        let own = self.object(start, class.fields[fields.len()..].iter().map(|f| f.ty));
        fields.extend(own.fields);
        let mut size = own.size;
        if self.introduces_del(c) {
            size += 1;
        }
        let o = Rc::new(Object { size, fields });
        self.classes.borrow_mut()[c.0 as usize] = Some(o.clone());
        o
    }

    fn introduces_del(&self, c: ClassId) -> bool {
        let classes = &self.t.p.classes;
        let class = &classes[c.0 as usize];
        class.del.is_some() && class.base.is_none_or(|b| classes[b.0 as usize].del.is_none())
    }

    /// Offset of the mark that the constructor of the object came to its end. Only classes with `__del__` have it.
    pub fn made(&self, mut c: ClassId) -> Option<u32> {
        let classes = &self.t.p.classes;
        classes[c.0 as usize].del?;
        while !self.introduces_del(c) {
            c = classes[c.0 as usize].base?;
        }
        Some(self.class(c).size - 1)
    }

    /// The object of an enum value with a payload.
    pub fn variant(&self, e: EnumId, v: u32) -> Object {
        let fields = &self.t.p.enums[e.0 as usize].variants[v as usize].fields;
        self.object(HEADER, fields.iter().map(|f| f.ty))
    }

    /// A function value with its captured variables. Shared ones are pointers to their cells.
    pub fn closure(&self, f: &Func) -> Object {
        let (mut size, mut fields) = (CLOSURE_HEADER, vec![]);
        for c in &f.captures {
            let l = &f.locals[c.0 as usize];
            let (bytes, align) = if l.boxed {
                (8, 8)
            } else {
                let l = self.of(l.ty);
                (l.size, l.align)
            };
            size = align_up(size, align);
            fields.push(size);
            size += bytes;
        }
        Object { size, fields }
    }

    /// The cell of a shared variable: its size and the offset of the value behind the count.
    pub fn cell(&self, t: TypeId) -> (u32, u32) {
        let l = self.of(t);
        let at = align_up(4, l.align);
        (at + l.size, at)
    }
}

pub fn int_kind(k: IntKind) -> Kind {
    match k {
        IntKind::I8 => Kind::I8,
        IntKind::I16 => Kind::I16,
        IntKind::I32 => Kind::I32,
        IntKind::I64 | IntKind::U64 => Kind::I64,
        IntKind::U8 => Kind::U8,
        IntKind::U16 => Kind::U16,
        IntKind::U32 => Kind::U32,
    }
}
