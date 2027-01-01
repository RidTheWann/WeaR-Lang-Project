//! Readable text form of a program, for debugging and tests, and the table of builtins.

use crate::hir::*;
use crate::types::*;
use std::fmt::Write;

/// Every builtin with its name in library source (without the leading `__`), argument types and
/// result type. The codes:
///
/// `s i f b` = str, int, float, bool; `n` any int kind or bool; `x` any float kind; `L` list[T];
/// `Z` list[str]; `B` list[u8]; `D` dict[K, V]; `S` set[T]; `T K V` elements of those; `R` any reference;
/// `F` a function; `C` class instance; `W` weak reference to `C`; `*` repeats the previous code one or more times;
/// `?` makes the previous code optional; results also `-` (nothing) and `!` (does not return).
pub const BUILTINS: &[(Builtin, &str, &str, &str)] = {
    use Builtin::*;
    &[
        (StrLen, "str_len", "s", "i"),
        (StrConcat, "str_concat", "ss*", "s"),
        (StrEq, "str_eq", "ss", "b"),
        (StrCmp, "str_cmp", "ss", "i"),
        (StrIndex, "str_index", "si", "s"),
        (StrSlice, "str_slice", "sii", "s"),
        (StrFind, "str_find", "ssi", "i"),
        (StrRFind, "str_rfind", "ss", "i"),
        (StrReplace, "str_replace", "sss", "s"),
        (StrSplit, "str_split", "ss", "Z"),
        (StrSplitWs, "str_split_ws", "s", "Z"),
        (StrJoin, "str_join", "sZ", "s"),
        (StrUpper, "str_upper", "s", "s"),
        (StrLower, "str_lower", "s", "s"),
        (StrStrip, "str_strip", "ssi", "s"),
        (StrStartsWith, "str_starts_with", "ss", "b"),
        (StrEndsWith, "str_ends_with", "ss", "b"),
        (StrRepeat, "str_repeat", "si", "s"),
        (StrOrd, "str_ord", "s", "i"),
        (StrChr, "str_chr", "i", "s"),
        (StrOffEnd, "str_off_end", "s", "i"),
        (StrOffNext, "str_off_next", "si", "i"),
        (StrOffChar, "str_off_char", "si", "s"),
        (StrParseInt, "str_parse_int", "s", "i?"),
        (StrParseFloat, "str_parse_float", "s", "f?"),
        (IntToStr, "int_to_str", "n", "s"),
        (FloatToStr, "float_to_str", "x", "s"),
        (FloatToFixed, "float_to_fixed", "fi", "s"),
        (BoolToStr, "bool_to_str", "b", "s"),
        (ListLen, "list_len", "L", "i"),
        (ListPush, "list_push", "LT", "-"),
        (ListPop, "list_pop", "L", "T"),
        (ListInsert, "list_insert", "LiT", "-"),
        (ListRemoveAt, "list_remove_at", "Li", "T"),
        (ListClear, "list_clear", "L", "-"),
        (ListSlice, "list_slice", "Lii", "L"),
        (ListConcat, "list_concat", "LL", "L"),
        (ListExtend, "list_extend", "LL", "-"),
        (ListRepeat, "list_repeat", "Li", "L"),
        (ListCopy, "list_copy", "L", "L"),
        (ListReverse, "list_reverse", "L", "-"),
        (ListSwap, "list_swap", "Lii", "-"),
        (ListReserve, "list_reserve", "Li", "-"),
        (DictLen, "dict_len", "D", "i"),
        (DictGet, "dict_get", "DK", "V?"),
        (DictHas, "dict_has", "DK", "b"),
        (DictRemove, "dict_remove", "DK", "b"),
        (DictClear, "dict_clear", "D", "-"),
        (DictCopy, "dict_copy", "D", "D"),
        (DictNext, "dict_next", "Di", "i"),
        (DictKeyAt, "dict_key_at", "Di", "K"),
        (DictValueAt, "dict_value_at", "Di", "V"),
        (SetLen, "set_len", "S", "i"),
        (SetAdd, "set_add", "ST", "-"),
        (SetHas, "set_has", "ST", "b"),
        (SetRemove, "set_remove", "ST", "b"),
        (SetClear, "set_clear", "S", "-"),
        (SetCopy, "set_copy", "S", "S"),
        (SetNext, "set_next", "Si", "i"),
        (SetAt, "set_at", "Si", "T"),
        (RefEq, "ref_eq", "RR", "b"),
        (SameFn, "same_fn", "FF", "b"),
        (FnName, "fn_name", "F", "s"),
        (FnIsClass, "fn_is_class", "F", "b"),
        (FnId, "fn_id", "F", "i"),
        (FnOf, "fn_of", "i", "F"),
        (RefShared, "ref_shared", "R", "b"),
        (WeakNew, "weak_new", "C", "W"),
        (WeakGet, "weak_get", "W", "C?"),
        (ClassName, "class_name", "C", "s"),
        (HashInt, "hash_int", "n", "i"),
        (HashFloat, "hash_float", "f", "i"),
        (HashStr, "hash_str", "s", "i"),
        (HashRef, "hash_ref", "C", "i"),
        (HashFn, "hash_fn", "F", "i"),
        (RefId, "ref_id", "R", "i"),
        (HashCombine, "hash_combine", "ii", "i"),
        (Sqrt, "sqrt", "f", "f"),
        (Sin, "sin", "f", "f"),
        (Cos, "cos", "f", "f"),
        (Tan, "tan", "f", "f"),
        (Asin, "asin", "f", "f"),
        (Acos, "acos", "f", "f"),
        (Atan, "atan", "f", "f"),
        (Atan2, "atan2", "ff", "f"),
        (Sinh, "sinh", "f", "f"),
        (Cosh, "cosh", "f", "f"),
        (Tanh, "tanh", "f", "f"),
        (Exp, "exp", "f", "f"),
        (Log, "log", "f", "f"),
        (Log2, "log2", "f", "f"),
        (Log10, "log10", "f", "f"),
        (Pow, "pow", "ff", "f"),
        (Floor, "floor", "f", "f"),
        (Ceil, "ceil", "f", "f"),
        (Trunc, "trunc", "f", "f"),
        (RoundEven, "round_even", "f", "f"),
        (Abs, "abs", "f", "f"),
        (TimeNow, "time_now", "", "f"),
        (TimeMono, "time_mono", "", "f"),
        (Sleep, "sleep", "f", "-"),
        (ReadLine, "read_line", "b", "s?"),
        (ReadFile, "read_file", "s", "s?"),
        (WriteFile, "write_file", "ssi", "b"),
        (ReadBytes, "read_bytes", "s", "B?"),
        (WriteBytes, "write_bytes", "sBi", "b"),
        (FileExists, "file_exists", "s", "b"),
        (RemoveFile, "remove_file", "s", "b"),
        (MakeDir, "make_dir", "s", "b"),
        (ListDir, "list_dir", "s", "Z?"),
        (FileError, "file_error", "", "i"),
        (Args, "args", "", "Z"),
        (Env, "env", "s", "s?"),
        (Entropy, "entropy", "", "i"),
        (Exit, "exit", "i", "!"),
        (Panic, "panic", "s", "!"),
        (SiteSet, "site_set", "i", "-"),
        (SiteRaise, "site_raise", "Ci", "-"),
        (SiteOf, "site_of", "C", "s"),
        (SiteAt, "site_at", "C", "i"),
    ]
};

/// Position of a builtin in [`BUILTINS`].
pub fn builtin_info(b: Builtin) -> &'static (Builtin, &'static str, &'static str, &'static str) {
    // The table is in declaration order; the search is only a fallback for a table that is not.
    match BUILTINS.get(b as usize) {
        Some(e) if e.0 == b => e,
        _ => BUILTINS.iter().find(|e| e.0 == b).unwrap_or(&BUILTINS[0]),
    }
}

impl Program {
    /// Source form of a type.
    pub fn type_name(&self, t: TypeId) -> String {
        match self.types.get(t) {
            Type::Unit => "none".into(),
            Type::Bool => "bool".into(),
            Type::Int(k) => k.name().into(),
            Type::Float(FloatKind::F64) => "float".into(),
            Type::Float(FloatKind::F32) => "f32".into(),
            Type::Str => "str".into(),
            Type::List(a) => format!("list[{}]", self.type_name(*a)),
            Type::Dict(k, v) => format!("dict[{}, {}]", self.type_name(*k), self.type_name(*v)),
            Type::Set(a) => format!("set[{}]", self.type_name(*a)),
            Type::Tuple(ts) => {
                let ts: Vec<String> = ts.iter().map(|t| self.type_name(*t)).collect();
                if ts.len() == 1 { format!("({},)", ts[0]) } else { format!("({})", ts.join(", ")) }
            }
            Type::Optional(a) => match self.types.get(*a) {
                Type::Func { .. } => format!("({})?", self.type_name(*a)),
                _ => format!("{}?", self.type_name(*a)),
            },
            Type::Func { params, ret } => {
                let ps: Vec<String> = params.iter().map(|t| self.type_name(*t)).collect();
                match self.types.get(*ret) {
                    Type::Unit => format!("fn({})", ps.join(", ")),
                    _ => format!("fn({}) -> {}", ps.join(", "), self.type_name(*ret)),
                }
            }
            Type::Class(c) => self.classes[c.0 as usize].name.clone(),
            Type::Struct(c) => self.structs[c.0 as usize].name.clone(),
            Type::Enum(c) => self.enums[c.0 as usize].name.clone(),
            Type::Weak(c) => format!("weak {}", self.classes[c.0 as usize].name),
            Type::Ptr => "ptr".into(),
            Type::JsVal => "jsval".into(),
        }
    }

    /// The whole program as text.
    pub fn dump(&self) -> String {
        let mut out = String::new();
        for c in &self.classes {
            let base = c.base.map_or(String::new(), |b| format!("({})", self.classes[b.0 as usize].name));
            let _ = writeln!(out, "class {}{base}: {}", c.name, self.fields(&c.fields));
            for (i, f) in c.vtable.iter().enumerate() {
                if let Some(f) = f {
                    let _ = writeln!(out, "  slot {i} {} = {}", self.slots[i].name, self.funcs[f.0 as usize].symbol);
                }
            }
            if let Some(d) = c.del {
                let _ = writeln!(out, "  del = {}", self.funcs[d.0 as usize].symbol);
            }
        }
        for s in &self.structs {
            let _ = writeln!(out, "struct {}: {}", s.name, self.fields(&s.fields));
        }
        for e in &self.enums {
            let vs: Vec<String> = e
                .variants
                .iter()
                .map(|v| if v.fields.is_empty() { v.name.clone() } else { format!("{}({})", v.name, self.fields(&v.fields)) })
                .collect();
            let _ = writeln!(out, "enum {}: {}", e.name, vs.join(" | "));
        }
        for g in &self.globals {
            let check = if g.needs_check { " checked" } else { "" };
            let _ = writeln!(out, "global {}: {}{check}", g.symbol, self.type_name(g.ty));
        }
        for i in 0..self.funcs.len() {
            out.push_str(&self.dump_func(FuncId(i as u32)));
        }
        out
    }

    fn fields(&self, fs: &[Field]) -> String {
        fs.iter().map(|f| format!("{}: {}", f.name, self.type_name(f.ty))).collect::<Vec<_>>().join(", ")
    }

    pub fn dump_func(&self, id: FuncId) -> String {
        let f = &self.funcs[id.0 as usize];
        let mut d = Dump { p: self, f, out: String::new(), depth: 1 };
        let ps: Vec<String> = f.params.iter().map(|l| format!("{}: {}", d.local(*l), self.type_name(f.locals[l.0 as usize].ty))).collect();
        let mut flags = String::new();
        if f.raises {
            flags.push_str(" raises");
        }
        if f.self_inout {
            flags.push_str(" inout");
        }
        if let Some(e) = &f.export {
            let _ = write!(flags, " export \"{e}\"");
        }
        if !f.captures.is_empty() {
            let cs: Vec<String> = f.captures.iter().map(|l| d.local(*l)).collect();
            let _ = write!(flags, " captures [{}]", cs.join(", "));
        }
        let main = if id == self.main { "main " } else { "" };
        let _ = writeln!(d.out, "{main}fn {}({}) -> {}{flags}", f.symbol, ps.join(", "), self.type_name(f.ret));
        d.block(&f.body);
        d.out
    }
}

struct Dump<'p> {
    p: &'p Program,
    f: &'p Func,
    out: String,
    depth: usize,
}

impl Dump<'_> {
    fn local(&self, l: LocalId) -> String {
        let name = &self.f.locals[l.0 as usize].name;
        // The number is only shown when the name alone would be ambiguous.
        if self.f.locals.iter().filter(|o| o.name == *name).count() > 1 { format!("{name}.{}", l.0) } else { name.clone() }
    }

    fn line(&mut self, text: &str) {
        for _ in 0..self.depth {
            self.out.push_str("  ");
        }
        self.out.push_str(text);
        self.out.push('\n');
    }

    fn nested(&mut self, b: &Block) {
        self.depth += 1;
        self.block(b);
        self.depth -= 1;
    }

    fn block(&mut self, b: &Block) {
        for s in b {
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Let(l, v) => {
                let local = &self.f.locals[l.0 as usize];
                let boxed = if local.boxed { "box " } else { "" };
                let head = format!("let {boxed}{}: {}", self.local(*l), self.p.type_name(local.ty));
                match v {
                    Some(v) => {
                        let v = self.expr(v);
                        self.line(&format!("{head} = {v}"))
                    }
                    None => self.line(&head),
                }
            }
            StmtKind::Assign(p, v) => {
                let t = format!("{} = {}", self.expr(p), self.expr(v));
                self.line(&t)
            }
            StmtKind::OpAssign(p, op, v) => {
                let t = format!("{} {}= {}", self.expr(p), op_text(*op), self.expr(v));
                self.line(&t)
            }
            StmtKind::StrAppend(p, v) => {
                let t = format!("{} ++= {}", self.expr(p), self.expr(v));
                self.line(&t)
            }
            StmtKind::Expr(e) => {
                let t = self.expr(e);
                self.line(&t)
            }
            StmtKind::If(c, a, b) => {
                let t = format!("if {}", self.expr(c));
                self.line(&t);
                self.nested(a);
                if !b.is_empty() {
                    self.line("else");
                    self.nested(b);
                }
            }
            StmtKind::Loop { cond, body, step } => {
                let t = format!("loop {}", self.expr(cond));
                self.line(&t);
                self.nested(body);
                if !step.is_empty() {
                    self.line("step");
                    self.nested(step);
                }
            }
            StmtKind::ForRange { var, start, end, step, body } => {
                let t = format!("for {} in {}..{} by {step}", self.local(*var), self.expr(start), self.expr(end));
                self.line(&t);
                self.nested(body);
            }
            StmtKind::Break => self.line("break"),
            StmtKind::Continue => self.line("continue"),
            StmtKind::Return(None) => self.line("return"),
            StmtKind::Return(Some(e)) => {
                let t = format!("return {}", self.expr(e));
                self.line(&t)
            }
            StmtKind::Raise(e) => {
                let t = format!("raise {}", self.expr(e));
                self.line(&t)
            }
            StmtKind::Try { body, catches, finally } => {
                self.line("try");
                self.nested(body);
                for c in catches {
                    let var = c.var.map_or(String::new(), |v| format!(" as {}", self.local(v)));
                    let t = format!("catch {}{var}", self.p.classes[c.class.0 as usize].name);
                    self.line(&t);
                    self.nested(&c.body);
                }
                if let Some(f) = finally {
                    self.line("finally");
                    self.nested(f);
                }
            }
            StmtKind::Print { parts, stderr } => {
                let t = format!("{}({})", if *stderr { "eprint" } else { "print" }, self.exprs(parts));
                self.line(&t)
            }
            StmtKind::Block(b) => {
                self.line("block");
                self.nested(b);
            }
        }
    }

    fn exprs(&self, es: &[Expr]) -> String {
        es.iter().map(|e| self.expr(e)).collect::<Vec<_>>().join(", ")
    }

    fn expr(&self, e: &Expr) -> String {
        match &e.kind {
            ExprKind::Int(v) => match self.p.types.get(e.ty) {
                Type::Int(IntKind::I64) => v.to_string(),
                _ => format!("{v}{}", self.p.type_name(e.ty)),
            },
            ExprKind::Float(v) => format!("{v:?}"),
            ExprKind::Bool(b) => b.to_string(),
            ExprKind::Str(s) => format!("{s:?}"),
            ExprKind::None => "none".into(),
            ExprKind::Some(a) => format!("some({})", self.expr(a)),
            ExprKind::Local(l) => self.local(*l),
            ExprKind::Global(g) => format!("@{}", self.p.globals[g.0 as usize].symbol),
            ExprKind::FuncRef(f) => format!("&{}", self.p.funcs[f.0 as usize].symbol),
            ExprKind::CurrentClosure => "&self_closure".into(),
            ExprKind::Closure { func, captures } => {
                let cs: Vec<String> = captures.iter().map(|l| self.local(*l)).collect();
                format!("closure {}[{}]", self.p.funcs[func.0 as usize].symbol, cs.join(", "))
            }
            ExprKind::Unary(op, a) => {
                let op = match op {
                    UnOp::Neg => "-",
                    UnOp::BitNot => "~",
                    UnOp::Not => "not ",
                };
                format!("{op}{}", self.expr(a))
            }
            ExprKind::Binary(op, a, b) => format!("({} {} {})", self.expr(a), op_text(*op), self.expr(b)),
            ExprKind::And(a, b) => format!("({} and {})", self.expr(a), self.expr(b)),
            ExprKind::Or(a, b) => format!("({} or {})", self.expr(a), self.expr(b)),
            ExprKind::Cond(c, a, b) => format!("({} ? {} : {})", self.expr(c), self.expr(a), self.expr(b)),
            ExprKind::Block(ss, v) => {
                let mut d = Dump { p: self.p, f: self.f, out: String::new(), depth: 0 };
                d.block(ss);
                let body: Vec<&str> = d.out.lines().map(|l| l.trim()).collect();
                format!("{{{}; {}}}", body.join("; "), self.expr(v))
            }
            ExprKind::Cast(a) => format!("{}({})", self.p.type_name(e.ty), self.expr(a)),
            ExprKind::Upcast(a) => format!("up({})", self.expr(a)),
            ExprKind::Downcast(a) => format!("down[{}]({})", self.p.type_name(e.ty), self.expr(a)),
            ExprKind::IsInstance(a, c) => format!("({} is {})", self.expr(a), self.p.classes[c.0 as usize].name),
            ExprKind::IsNone(a) => format!("isnone({})", self.expr(a)),
            ExprKind::Unwrap { expr, checked } => format!("{}{}", self.expr(expr), if *checked { "!" } else { "!!" }),
            ExprKind::Call(f, xs) => format!("{}({})", self.p.funcs[f.0 as usize].symbol, self.exprs(xs)),
            ExprKind::CallVirtual(s, xs) => format!("virtual {}({})", self.p.slots[s.0 as usize].name, self.exprs(xs)),
            ExprKind::CallClosure(c, xs) => format!("call {}({})", self.expr(c), self.exprs(xs)),
            ExprKind::CallExtern(x, xs) => format!("extern {}({})", self.p.externs[x.0 as usize].name, self.exprs(xs)),
            ExprKind::Builtin(b, xs) => format!("{}({})", builtin_info(*b).1, self.exprs(xs)),
            ExprKind::New(c) => format!("new {}", self.p.classes[c.0 as usize].name),
            ExprKind::StructLit(s, xs) => format!("{}({})", self.p.structs[s.0 as usize].name, self.exprs(xs)),
            ExprKind::EnumLit(en, v, xs) => {
                let v = &self.p.enums[en.0 as usize].variants[*v as usize].name;
                if xs.is_empty() { format!(".{v}") } else { format!(".{v}({})", self.exprs(xs)) }
            }
            ExprKind::TupleLit(xs) => format!("({},)", self.exprs(xs)),
            ExprKind::ListLit(xs) => format!("[{}]", self.exprs(xs)),
            ExprKind::SetLit(xs) => format!("set[{}]", self.exprs(xs)),
            ExprKind::DictLit(kvs) => {
                let kvs: Vec<String> = kvs.iter().map(|(k, v)| format!("{}: {}", self.expr(k), self.expr(v))).collect();
                format!("{{{}}}", kvs.join(", "))
            }
            ExprKind::Field(a, i) => {
                let name = match self.p.types.get(a.ty) {
                    Type::Class(c) => self.p.classes[c.0 as usize].fields.get(*i as usize).map(|f| f.name.clone()),
                    Type::Struct(c) => self.p.structs[c.0 as usize].fields.get(*i as usize).map(|f| f.name.clone()),
                    _ => None,
                };
                format!("{}.{}", self.expr(a), name.unwrap_or_else(|| format!("?{i}")))
            }
            ExprKind::TupleField(a, i) => format!("{}.{i}", self.expr(a)),
            ExprKind::EnumTag(a) => format!("tag({})", self.expr(a)),
            ExprKind::EnumField(a, v, i) => format!("{}.{v}.{i}", self.expr(a)),
            ExprKind::Index { list, index, unchecked } => {
                format!("{}[{}{}]", self.expr(list), if *unchecked { "^" } else { "" }, self.expr(index))
            }
            ExprKind::DictIndex(a, b) => format!("{}[{}]", self.expr(a), self.expr(b)),
        }
    }
}

fn op_text(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::FloorDiv => "div",
        BinOp::Mod => "%",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_are_in_order() {
        for (i, b) in BUILTINS.iter().enumerate() {
            assert_eq!(b.0 as usize, i, "{:?}", b.0);
        }
        assert_eq!(builtin_info(Builtin::Panic).1, "panic");
        assert_eq!(BUILTINS.len(), Builtin::SiteAt as usize + 1);
    }
}
