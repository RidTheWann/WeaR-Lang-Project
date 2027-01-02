//! Interned types.

use wear_syntax::map::HashMap;

/// Index into [`TypeTable`]. Equal ids mean equal types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypeId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClassId(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StructId(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EnumId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum IntKind {
    I8,
    I16,
    I32,
    /// The type called `int`.
    I64,
    U8,
    U16,
    U32,
    U64,
}

impl IntKind {
    pub fn bits(self) -> u32 {
        match self {
            IntKind::I8 | IntKind::U8 => 8,
            IntKind::I16 | IntKind::U16 => 16,
            IntKind::I32 | IntKind::U32 => 32,
            IntKind::I64 | IntKind::U64 => 64,
        }
    }
    pub fn signed(self) -> bool {
        matches!(self, IntKind::I8 | IntKind::I16 | IntKind::I32 | IntKind::I64)
    }
    pub fn min(self) -> i128 {
        if self.signed() { -(1i128 << (self.bits() - 1)) } else { 0 }
    }
    pub fn max(self) -> i128 {
        if self.signed() { (1i128 << (self.bits() - 1)) - 1 } else { (1i128 << self.bits()) - 1 }
    }
    /// Source name: `int` for I64, otherwise `i8`, `u32`, ...
    pub fn name(self) -> &'static str {
        match self {
            IntKind::I8 => "i8",
            IntKind::I16 => "i16",
            IntKind::I32 => "i32",
            IntKind::I64 => "int",
            IntKind::U8 => "u8",
            IntKind::U16 => "u16",
            IntKind::U32 => "u32",
            IntKind::U64 => "u64",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FloatKind {
    F32,
    /// The type called `float`.
    F64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    /// Result type of functions that return nothing. Never the type of a variable.
    Unit,
    Bool,
    Int(IntKind),
    Float(FloatKind),
    /// Immutable UTF-8 text. Reference counted.
    Str,
    /// Reference types with identity: assignment shares, `copy()` copies.
    List(TypeId),
    Dict(TypeId, TypeId),
    Set(TypeId),
    /// Immutable value type, at least one element.
    Tuple(Vec<TypeId>),
    /// Never nested. Payload is any type except Unit and Optional.
    Optional(TypeId),
    /// Closure or function value.
    Func { params: Vec<TypeId>, ret: TypeId },
    /// Reference type with single inheritance.
    Class(ClassId),
    /// Value type, copied on assignment.
    Struct(StructId),
    Enum(EnumId),
    /// Weak reference to a class instance.
    Weak(ClassId),
    /// Raw C pointer (native only), an opaque machine word.
    Ptr,
    /// Opaque JavaScript value (js and wasm only).
    JsVal,
}

/// Interner. The primitive types have fixed ids.
#[derive(Clone, Debug)]
pub struct TypeTable {
    types: Vec<Type>,
    ids: HashMap<Type, TypeId>,
}

impl TypeTable {
    pub const UNIT: TypeId = TypeId(0);
    pub const BOOL: TypeId = TypeId(1);
    pub const INT: TypeId = TypeId(2);
    pub const FLOAT: TypeId = TypeId(3);
    pub const STR: TypeId = TypeId(4);

    pub fn new() -> Self {
        let mut t = TypeTable { types: vec![], ids: HashMap::default() };
        assert_eq!(t.intern(Type::Unit), Self::UNIT);
        assert_eq!(t.intern(Type::Bool), Self::BOOL);
        assert_eq!(t.intern(Type::Int(IntKind::I64)), Self::INT);
        assert_eq!(t.intern(Type::Float(FloatKind::F64)), Self::FLOAT);
        assert_eq!(t.intern(Type::Str), Self::STR);
        t
    }

    pub fn intern(&mut self, ty: Type) -> TypeId {
        if let Some(&id) = self.ids.get(&ty) {
            return id;
        }
        let id = TypeId(self.types.len() as u32);
        self.types.push(ty.clone());
        self.ids.insert(ty, id);
        id
    }

    /// Id of an already interned type.
    pub fn find(&self, ty: &Type) -> Option<TypeId> {
        self.ids.get(ty).copied()
    }

    pub fn get(&self, id: TypeId) -> &Type {
        &self.types[id.0 as usize]
    }

    pub fn len(&self) -> usize {
        self.types.len()
    }

    pub fn is_empty(&self) -> bool {
        self.types.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (TypeId, &Type)> {
        self.types.iter().enumerate().map(|(i, t)| (TypeId(i as u32), t))
    }
}

impl Default for TypeTable {
    fn default() -> Self {
        Self::new()
    }
}
