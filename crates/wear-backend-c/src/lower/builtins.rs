//! Runtime operations, printing and string building.

use super::*;

/// One piece of text that is written or appended without building a string first.
enum Piece {
    Text(String),
    /// Index into the evaluated operands.
    Value(usize),
}

/// Takes `StrConcat` and number formatting apart.
fn flatten<'a>(e: &'a Expr, out: &mut Vec<&'a Expr>) {
    match &e.kind {
        ExprKind::Builtin(Builtin::StrConcat, args) => args.iter().for_each(|a| flatten(a, out)),
        ExprKind::Builtin(Builtin::IntToStr | Builtin::FloatToStr | Builtin::BoolToStr, args) => out.push(&args[0]),
        _ => out.push(e),
    }
}

/// Text of a constant, exactly as it would be printed. Floats are left to the runtime.
/// The number of the only character, if it is one of ASCII.
fn ascii(s: &str) -> Option<u8> {
    match s.as_bytes() {
        [c] if *c < 128 => Some(*c),
        _ => None,
    }
}

fn constant_text(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Str(s) => Some(s.to_string()),
        ExprKind::Int(n) => Some(n.to_string()),
        ExprKind::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

impl<'a> Lower<'a> {
    /// Evaluates the pieces of a text. Afterwards nothing is left that could panic or have an effect,
    /// so they can be consumed one by one.
    fn pieces(&mut self, exprs: &[&'a Expr], mode: Mode, after: After) -> (Vec<Piece>, Vec<Val>) {
        let mut pieces: Vec<Piece> = vec![];
        let mut items = vec![];
        for e in exprs {
            match constant_text(e) {
                Some(s) => match pieces.last_mut() {
                    Some(Piece::Text(t)) => t.push_str(&s),
                    _ => pieces.push(Piece::Text(s)),
                },
                None => {
                    pieces.push(Piece::Value(items.len()));
                    items.push((*e, mode));
                }
            }
        }
        pieces.retain(|p| !matches!(p, Piece::Text(t) if t.is_empty()));
        let vals = self.seq(&items, after);
        let several = pieces.len() > 1;
        let vals = vals.into_iter().map(|v| if several && v.flags & (P | W) != 0 { self.spill(v) } else { v }).collect();
        (pieces, vals)
    }

    pub(super) fn print(&mut self, parts: &'a [Expr], fd: i32) {
        let mut exprs = vec![];
        parts.iter().for_each(|p| flatten(p, &mut exprs));
        let (pieces, vals) = self.pieces(&exprs, Mode::Read, After::default());
        for piece in &pieces {
            let code = match piece {
                Piece::Text(s) => format!("wr_write({fd}, {}, {});", c_string(s), s.len()),
                Piece::Value(i) => {
                    let v = &vals[*i];
                    match self.t().get(v.ty) {
                        Type::Str => format!("wr_write_str({fd}, {});", v.code),
                        Type::Bool => {
                            let v = self.atomize(v.clone());
                            format!("wr_write({fd}, {0} ? \"true\" : \"false\", {0} ? 4 : 5);", v.op())
                        }
                        Type::Int(IntKind::U64) => format!("wr_write_u64({fd}, {});", v.code),
                        Type::Int(_) => format!("wr_write_i64({fd}, {});", v.code),
                        Type::Float(FloatKind::F32) => format!("wr_write_f32({fd}, {});", v.code),
                        Type::Float(_) => format!("wr_write_f64({fd}, {});", v.code),
                        other => unreachable!("print of {other:?}"),
                    }
                }
            };
            self.line(code);
        }
        for v in &vals {
            self.release_holds(&v.holds);
        }
    }

    /// Formats a number into a buffer and returns `(bytes, length)`.
    fn format_number(&mut self, v: &Val) -> (String, String) {
        let n = self.number();
        let (size, func) = match self.t().get(v.ty) {
            Type::Bool => {
                let v = self.atomize(v.clone());
                return (format!("{} ? \"true\" : \"false\"", v.op()), format!("({} ? 4 : 5)", v.op()));
            }
            Type::Int(IntKind::U64) => ("WR_INT_BUF", "wr_fmt_u64"),
            Type::Int(_) => ("WR_INT_BUF", "wr_fmt_i64"),
            Type::Float(FloatKind::F32) => ("WR_FLOAT_BUF", "wr_fmt_f32"),
            _ => ("WR_FLOAT_BUF", "wr_fmt_f64"),
        };
        self.line(format!("char b{n}[{size}]; int n{n} = {func}(b{n}, {});", v.code));
        (format!("b{n}"), format!("n{n}"))
    }

    fn concat(&mut self, e: &'a Expr) -> Val {
        let mut exprs = vec![];
        flatten(e, &mut exprs);
        let (pieces, vals) = self.pieces(&exprs, Mode::Atom, After::default());
        let code = match &pieces[..] {
            [] => {
                let empty: Rc<str> = "".into();
                let code = self.u.lits.borrow_mut().string(&empty);
                return Val { own: Own::Borrowed, fixed: true, ..Val::new(e.ty, code, 0).atom() };
            }
            [Piece::Text(s)] => {
                let code = self.u.lits.borrow_mut().string(&Rc::from(s.as_str()));
                return Val { own: Own::Borrowed, fixed: true, ..Val::new(e.ty, code, 0).atom() };
            }
            [Piece::Value(0), Piece::Value(1)] if vals.iter().all(|v| v.ty == TypeTable::STR) => {
                format!("wr_str_concat2({}, {})", vals[0].code, vals[1].code)
            }
            _ => {
                let mut parts = vec![];
                for p in &pieces {
                    parts.push(match p {
                        Piece::Text(s) => format!("{{{}, {}, {}}}", c_string(s), s.len(), s.chars().count()),
                        Piece::Value(i) if vals[*i].ty == TypeTable::STR => format!("WR_PART_STR({})", vals[*i].code),
                        Piece::Value(i) => {
                            let (bytes, len) = self.format_number(&vals[*i]);
                            format!("{{{bytes}, {len}, {len}}}")
                        }
                    });
                }
                let n = self.number();
                self.line(format!("wr_part a{n}[] = {{{}}};", parts.join(", ")));
                let code = format!("wr_concat_parts({}, a{n})", parts.len());
                // The strings must stay as they are until the pieces were copied.
                let v = Val { own: Own::Owned, ..self.combine(e.ty, code, 0, &vals) };
                return self.spill(v);
            }
        };
        let v = Val { own: Own::Owned, ..self.combine(e.ty, code, 0, &vals) };
        if v.holds.is_empty() { v } else { self.spill(v) }
    }

    pub(super) fn str_append(&mut self, place: &'a Expr, value: &'a Expr) {
        let mut parts = vec![];
        flatten(value, &mut parts);
        self.append(place, &parts);
    }

    pub(super) fn append(&mut self, place: &'a Expr, parts: &[&'a Expr]) {
        let private = effects::is_private(self.t(), self.f, place);
        let fl = parts.iter().fold(0, |f, p| f | self.flags(p));
        if fl & if private { WL } else { W } != 0 {
            self.append_after_effects(place, parts, fl);
        } else {
            self.append_parts(place, parts);
        }
    }

    /// `place += parts`, where computing the parts does not modify the place.
    fn append_parts(&mut self, place: &'a Expr, parts: &[&'a Expr]) {
        let mut items = vec![];
        let shape = self.shape(place, &mut items);
        let subs = self.seq(&items, After { flags: parts.iter().fold(0, |f, p| f | self.flags(p)), ..After::default() });
        let pins = self.pins.len();
        for v in &subs {
            self.pins.extend(&v.uses);
        }
        // A single piece may be the place itself, the runtime handles that. With more pieces the first
        // append would change the later ones, unless they hold a reference of their own.
        let mut kills = Sum::default();
        kills.kills.insert(TypeTable::STR.0 as usize);
        let local = effects::root_local(place);
        self.pins.extend(local);
        let after = if parts.len() > 1 { After { sum: Some(&kills), flags: 0, local } } else { After::default() };
        // `s += chr(n)`: the character does not have to become a string first.
        let char = match parts {
            [Expr { kind: ExprKind::Builtin(Builtin::StrChr, args), span, .. }] => Some((&args[0], *span)),
            _ => None,
        };
        let (pieces, vals) = match char {
            Some((code, _)) => (vec![], self.seq(&[(code, Mode::Read)], after)),
            None => self.pieces(parts, Mode::Read, after),
        };
        self.pins.truncate(pins);
        let vals: Vec<Val> = vals.into_iter().map(|v| if v.flags & (P | W) != 0 { self.spill(v) } else { v }).collect();
        let mut target = self.lvalue(&shape, &subs);
        let direct = matches!(place.kind, ExprKind::Local(_));
        if !direct {
            let p = format!("t{}", self.number());
            self.line(format!("wr_str **{p} = {};", address(&target)));
            target = format!("*{p}");
        }
        match char {
            Some((_, at)) => {
                let at = self.loc(at);
                self.line(format!("{target} = wr_str_plus_chr({target}, {}, {at});", vals[0].code));
            }
            None => self.append_pieces(&target, &pieces, &vals),
        }
        for v in vals.iter().chain(&subs) {
            self.release_holds(&v.holds);
        }
    }

    fn append_pieces(&mut self, target: &str, pieces: &[Piece], vals: &[Val]) {
        for piece in pieces {
            let code = match piece {
                Piece::Text(s) => {
                    format!("wr_str_plus_part({target}, {}, {}, {})", c_string(s), s.len(), s.chars().count())
                }
                Piece::Value(i) if vals[*i].ty == TypeTable::STR => {
                    let v = &vals[*i].code;
                    match self.char_byte(v) {
                        Some(b) => format!("wr_str_plus_char({target}, {b}, {v})"),
                        None => format!("wr_str_plus({target}, {v})"),
                    }
                }
                Piece::Value(i) => {
                    let (bytes, len) = self.format_number(&vals[*i]);
                    format!("wr_str_plus_part({target}, {bytes}, {len}, {len})")
                }
            };
            self.line(format!("{target} = {code};"));
        }
    }

    /// The parts may change the place, but the text in front is the one from before.
    fn append_after_effects(&mut self, place: &'a Expr, parts: &[&'a Expr], flags: u8) {
        let mut items = vec![];
        let shape = self.shape(place, &mut items);
        let mut sum = Sum::default();
        for p in parts {
            sum.union(&self.u.fx.expr_sum(self.f, p));
        }
        let subs = self.seq(&items, After { sum: Some(&sum), flags, local: None });
        let pins = self.pins.len();
        for v in &subs {
            self.pins.extend(&v.uses);
        }
        let target = self.lvalue(&shape, &subs);
        let old = self.temp(TypeTable::STR, &format!("wr_str_retain({target})"));
        let uid = self.push_live(&old, TypeTable::STR);
        // The place lets go of its text before the parts are appended, so they need references of their own.
        let mut kills = Sum::default();
        kills.kills.insert(TypeTable::STR.0 as usize);
        let local = effects::root_local(place);
        self.pins.extend(local);
        let (pieces, vals) = self.pieces(parts, Mode::Read, After { sum: Some(&kills), flags: 0, local });
        let vals: Vec<Val> = vals.into_iter().map(|v| if v.flags & (P | W) != 0 { self.spill(v) } else { v }).collect();
        self.pins.truncate(pins);
        let target = self.lvalue(&shape, &subs);
        self.forget(uid);
        let p = format!("t{}", self.number());
        self.line(format!("wr_str **{p} = {};", address(&target)));
        self.line(format!("wr_str_restore({p}, {old});"));
        self.append_pieces(&format!("*{p}"), &pieces, &vals);
        for v in vals.iter().chain(&subs) {
            self.release_holds(&v.holds);
        }
    }

    /// A call to a runtime function with plain operands.
    fn simple(&mut self, e: &'a Expr, name: &str, args: &'a [Expr], extra: &[String]) -> Val {
        let vals = self.reads(args);
        let mut codes: Vec<String> = vals.iter().map(|v| v.code.clone()).collect();
        codes.extend(extra.iter().cloned());
        let flags = self.u.fx.own_flags(self.f, e);
        self.result(e.ty, format!("{name}({})", codes.join(", ")), flags, false, &vals)
    }

    pub(super) fn builtin(&mut self, e: &'a Expr, b: Builtin, args: &'a [Expr]) -> Val {
        use Builtin::*;
        let t = self.t();
        let loc = self.loc(e.span);
        let flags = self.u.fx.own_flags(self.f, e);
        let first = args.first().map(|a| a.ty);
        // Name of the container functions.
        let c = first.map_or(String::new(), |f| t.c(f).trim_end_matches([' ', '*']).to_string());
        let key = match first.map(|f| t.get(f)) {
            Some(Type::Dict(k, _) | Type::Set(k)) => Some(*k),
            _ => None,
        };
        let name: &str = match b {
            StrLen => {
                let v = self.expr(&args[0]);
                let v = self.read(v);
                return self.combine(e.ty, format!("(int64_t){}->cps", v.op()), 0, &[v]);
            }
            StrConcat => return self.concat(e),
            StrEq => return self.str_eq(e, &args[0], &args[1]),
            StrCmp => {
                if let Some(v) = self.char_cmp(e, &args[0], &args[1]) {
                    return v;
                }
                "wr_str_cmp"
            }
            StrOrd => {
                let vals = self.reads(args);
                let v = &vals[0].code;
                let code = match self.char_byte(v) {
                    Some(b) => format!("WR_CHAR_ORD({b}, {v}, {loc})"),
                    None => format!("wr_str_ord({v}, {loc})"),
                };
                return self.result(e.ty, code, flags, false, &vals);
            }
            StrOffNext => {
                let vals = self.reads(args);
                let (s, i) = (vals[0].op(), vals[1].op());
                let same = |c: &&super::Char| c.at.as_ref().is_some_and(|a| a.0 == s && a.1 == i);
                let code = match self.chars.iter().rfind(same) {
                    Some(c) => format!("WR_CHAR_STEP({}, {s}, {i})", c.byte),
                    None => format!("wr_str_off_next({s}, {i})"),
                };
                return self.result(e.ty, code, flags, false, &vals);
            }
            StrIndex | StrChr => {
                let name = match b {
                    StrIndex => "wr_str_index",
                    _ => "wr_str_chr",
                };
                return self.simple(e, name, args, &[loc]);
            }
            StrSlice => "wr_str_slice",
            StrFind => "wr_str_find",
            StrRFind => "wr_str_rfind",
            StrReplace => "wr_str_replace",
            StrSplit => return self.simple(e, &format!("L{}_split", e.ty.0), args, &[loc]),
            StrSplitWs => return self.simple(e, &format!("L{}_split_ws", e.ty.0), args, &[]),
            StrJoin => return self.simple(e, &format!("L{}_join", args[1].ty.0), args, &[]),
            StrUpper => "wr_str_upper",
            StrLower => "wr_str_lower",
            StrStrip => "wr_str_strip",
            StrStartsWith => "wr_str_starts_with",
            StrEndsWith => "wr_str_ends_with",
            StrRepeat => "wr_str_repeat",
            StrOffEnd => "wr_str_off_end",
            StrOffChar => "wr_str_off_char",
            StrParseInt | StrParseFloat => {
                let v = self.expr(&args[0]);
                let v = self.read(v);
                let name = self.temp(e.ty, &t.zero(e.ty));
                let func = if b == StrParseInt { "wr_parse_int" } else { "wr_parse_float" };
                self.line(format!("{name}.has = {func}({}, &{name}.val);", v.code));
                self.release_holds(&v.holds);
                return Val::new(e.ty, name, 0).atom();
            }
            IntToStr => match t.get(args[0].ty) {
                Type::Int(IntKind::U64) => "wr_u64_to_str",
                _ => "wr_i64_to_str",
            },
            FloatToStr => match t.get(args[0].ty) {
                Type::Float(FloatKind::F32) => "wr_f32_to_str",
                _ => "wr_f64_to_str",
            },
            FloatToFixed => "wr_f64_to_fixed",
            BoolToStr => "wr_bool_to_str",

            ListLen | DictLen | SetLen => {
                let v = self.expr(&args[0]);
                let v = self.read(v);
                return self.combine(e.ty, format!("(int64_t){}->len", v.op()), R, &[v]);
            }
            ListPush | ListInsert => {
                let mut items: Vec<_> = args.iter().map(|a| (a, Mode::Read)).collect();
                items.last_mut().unwrap().1 = Mode::Own;
                let vals = self.seq(&items, After::default());
                let codes: Vec<String> = vals.iter().map(|v| self.take(v)).collect();
                let op = if b == ListPush { "push" } else { "insert" };
                return self.result(e.ty, format!("{c}_{op}({})", codes.join(", ")), flags, false, &vals);
            }
            ListPop => return self.simple(e, &format!("{c}_pop"), args, &[loc]),
            ListRemoveAt => return self.simple(e, &format!("{c}_remove_at"), args, &[loc]),
            ListClear => return self.simple(e, &format!("{c}_clear"), args, &[]),
            ListSlice => return self.simple(e, &format!("{c}_slice"), args, &[]),
            ListConcat => return self.simple(e, &format!("{c}_concat"), args, &[]),
            ListExtend => return self.simple(e, &format!("{c}_extend"), args, &[]),
            ListRepeat => return self.simple(e, &format!("{c}_repeat"), args, &[]),
            ListCopy => return self.simple(e, &format!("{c}_copy"), args, &[]),
            ListReverse => return self.simple(e, &format!("{c}_reverse"), args, &[]),
            ListSwap => return self.simple(e, &format!("{c}_swap"), args, &[]),
            ListReserve => return self.simple(e, &format!("{c}_reserve"), args, &[]),

            DictGet | DictHas | DictRemove | SetAdd | SetHas | SetRemove => {
                let key = key.unwrap();
                let sum = self.u.fx.key_effects(key);
                let vals = self.seq(
                    &[(&args[0], Mode::Read), (&args[1], Mode::Read)],
                    After { sum: Some(&sum), ..After::default() },
                );
                let op = match b {
                    DictGet => "get",
                    DictHas | SetHas => "has",
                    SetAdd => "add",
                    _ => "remove",
                };
                let code = format!("{c}_{op}({}, {})", vals[0].code, vals[1].code);
                let raises = self.u.fx.key_raises(key);
                if b != DictGet || !t.is_rc(e.ty) {
                    return self.result(e.ty, code, flags, raises, &vals);
                }
                // A borrowed reference to the value in the dict.
                let mut v = self.combine(e.ty, code, flags, &vals);
                v.own = Own::Borrowed;
                if let Type::Dict(_, value) = t.get(args[0].ty) {
                    v.slots = vec![*value];
                }
                if raises {
                    v = self.spill(v);
                    self.check_raise();
                }
                return v;
            }
            DictClear | SetClear => return self.simple(e, &format!("{c}_clear"), args, &[]),
            DictCopy | SetCopy => return self.simple(e, &format!("{c}_copy"), args, &[]),
            DictNext | SetNext => return self.simple(e, &format!("{c}_next"), args, &[]),
            DictKeyAt | DictValueAt | SetAt => {
                let vals = self.reads(args);
                let member = if b == DictValueAt { "val" } else { "key" };
                let code = format!("{c}_entry({}, {}, {loc})->{member}", vals[0].code, vals[1].code);
                let v = self.combine(e.ty, code, flags, &vals);
                return self.slot_value(v);
            }

            RefEq => {
                let vals = self.reads(args);
                return self.combine(e.ty, format!("{} == {}", vals[0].op(), vals[1].op()), 0, &vals);
            }
            SameFn => {
                let vals = self.reads(args);
                return self.combine(e.ty, format!("wr_fn_same({}, {})", vals[0].code, vals[1].code), 0, &vals);
            }
            FnName => {
                let v = self.expr(&args[0]);
                let v = self.read(v);
                let code = format!("wr_fn_name({})", v.code);
                let v = self.combine(e.ty, code, 0, &[v]);
                return Val { own: Own::Borrowed, fixed: true, ..v };
            }
            FnIsClass => {
                let vals = self.reads(args);
                return self.combine(e.ty, format!("wr_fn_is_class({})", vals[0].code), 0, &vals);
            }
            FnId => "wr_fn_id",
            FnOf => "wr_fn_of",
            RefShared => {
                let v = self.expr(&args[0]);
                let v = self.read(v);
                let v = self.atomize(v);
                // Every object starts with its number of references.
                let mut code = format!("*(const uint32_t *){} != 1", v.op());
                if matches!(t.get(args[0].ty), Type::Class(c) if t.weak[c.0 as usize]) {
                    code += &format!(" || ((const wr_wobj *){})->weak", v.op());
                }
                return self.combine(e.ty, code, flags, &[v]);
            }
            WeakNew => "wr_weak_new",
            WeakGet => "wr_weak_get",
            ClassName => {
                let v = self.expr(&args[0]);
                let v = self.read(v);
                let code = format!("wr_class_names[{}->cid]", v.op());
                let v = self.combine(e.ty, code, 0, &[v]);
                return Val { own: Own::Borrowed, fixed: true, ..v };
            }

            HashInt => "wr_hash_i64",
            HashFloat => "wr_hash_f64",
            HashStr => "(int64_t)wr_str_hash",
            HashRef => {
                let vals = self.reads(args);
                return self.combine(e.ty, format!("wr_hash_i64((int64_t)(uintptr_t){})", vals[0].op()), 0, &vals);
            }
            HashFn => {
                let vals = self.reads(args);
                return self.combine(e.ty, format!("wr_fn_hash({})", vals[0].code), 0, &vals);
            }
            RefId => {
                let vals = self.reads(args);
                return self.combine(e.ty, format!("(int64_t)(uintptr_t){}", vals[0].op()), 0, &vals);
            }
            HashCombine => "wr_hash_combine",

            Abs if matches!(t.get(args[0].ty), Type::Int(_)) => {
                let v = self.expr(&args[0]);
                let v = self.atomize(v);
                return self.combine(e.ty, format!("{0} < 0 ? -{0} : {0}", v.op()), 0, &[v]);
            }
            Sqrt | Sin | Cos | Tan | Asin | Acos | Atan | Atan2 | Sinh | Cosh | Tanh | Exp | Log | Log2 | Log10 | Pow
            | Floor | Ceil | Trunc | RoundEven | Abs => {
                let name = match b {
                    Sqrt => "wr_sqrt",
                    Sin => "wr_sin",
                    Cos => "wr_cos",
                    Tan => "wr_tan",
                    Asin => "wr_asin",
                    Acos => "wr_acos",
                    Atan => "wr_atan",
                    Atan2 => "wr_atan2",
                    Sinh => "wr_sinh",
                    Cosh => "wr_cosh",
                    Tanh => "wr_tanh",
                    Exp => "wr_exp",
                    Log => "wr_log",
                    Log2 => "wr_log2",
                    Log10 => "wr_log10",
                    Pow => "wr_pow",
                    Floor => "wr_floor",
                    Ceil => "wr_ceil",
                    Trunc => "wr_trunc",
                    RoundEven => "wr_round_even",
                    _ => "wr_fabs",
                };
                let name = if e.ty == TypeTable::FLOAT { name.to_string() } else { format!("({}){name}", t.c(e.ty)) };
                return self.simple(e, &name, args, &[]);
            }

            TimeNow => "wr_time_now",
            TimeMono => "wr_time_mono",
            Sleep => "wr_sleep",
            ReadLine => "wr_read_line",
            ReadFile => "wr_read_file",
            WriteFile => "wr_write_file",
            ReadBytes => return self.simple(e, &format!("L{}_read_bytes", t.payload(e.ty).0), args, &[]),
            WriteBytes => return self.simple(e, &format!("L{}_write_bytes", args[1].ty.0), args, &[]),
            FileExists => "wr_file_exists",
            RemoveFile => "wr_remove_file",
            MakeDir => "wr_make_dir",
            ListDir => return self.simple(e, &format!("L{}_list_dir", t.payload(e.ty).0), args, &[]),
            FileError => "wr_file_error",
            Args => return self.simple(e, &format!("L{}_args", e.ty.0), args, &[]),
            Env => "wr_env",
            Entropy => "wr_entropy",
            SiteSet | SiteRaise => {
                let name = if b == SiteSet { "wr_site_set" } else { "wr_site_raise" };
                let vals = self.seq(&args.iter().map(|a| (a, Mode::Read)).collect::<Vec<_>>(), After::default());
                let list: Vec<&str> = vals.iter().map(|v| v.code.as_str()).collect();
                self.line(format!("{name}({});", list.join(", ")));
                vals.iter().for_each(|v| self.release_holds(&v.holds));
                return Val::new(e.ty, t.zero(e.ty), 0).atom();
            }
            SiteOf => "wr_site_of",
            SiteAt => "wr_site_at",
            Exit | Panic => {
                let v = self.expr(&args[0]);
                let v = self.read(v);
                self.line(if b == Exit { format!("wr_exit({});", v.code) } else { format!("wr_panic({}->data, {loc});", v.op()) });
                self.release_holds(&v.holds);
                let mut r = Val::new(e.ty, t.zero(e.ty), 0).atom();
                if t.is_rc(e.ty) {
                    r.own = Own::Borrowed;
                    r.fixed = true;
                }
                return r;
            }
        };
        self.simple(e, name, args, &[])
    }

    fn str_eq(&mut self, e: &'a Expr, a: &'a Expr, b: &'a Expr) -> Val {
        let (text, other) = match (&a.kind, &b.kind) {
            (_, ExprKind::Str(s)) => (s, a),
            (ExprKind::Str(s), _) => (s, b),
            _ => return self.simple2(e, a, b),
        };
        let v = self.expr(other);
        let v = self.read(v);
        let code = match (self.char_byte(&v.code), ascii(text)) {
            (Some(b), Some(c)) => format!("{b} == {c}"),
            _ => format!("wr_str_is({}, {}, {})", v.code, c_string(text), text.len()),
        };
        self.result(e.ty, code, 0, false, &[v])
    }

    /// `"a" <= ch`: the first byte decides, because the bytes of all other characters are above those of ASCII.
    fn char_cmp(&mut self, e: &'a Expr, a: &'a Expr, b: &'a Expr) -> Option<Val> {
        let (x, c, turned) = match (&a.kind, &b.kind) {
            (ExprKind::Local(_), ExprKind::Str(s)) => (a, ascii(s)?, false),
            (ExprKind::Str(s), ExprKind::Local(_)) => (b, ascii(s)?, true),
            _ => return None,
        };
        let ExprKind::Local(l) = &x.kind else { return None };
        let byte = self.char_byte(&self.info(*l).c)?.to_string();
        let code = if turned { format!("(int64_t){c} - {byte}") } else { format!("(int64_t){byte} - {c}") };
        Some(self.result(e.ty, code, 0, false, &[]))
    }

    fn simple2(&mut self, e: &'a Expr, a: &'a Expr, b: &'a Expr) -> Val {
        let vals = self.seq(&[(a, Mode::Read), (b, Mode::Read)], After::default());
        self.result(e.ty, format!("wr_str_eq({}, {})", vals[0].code, vals[1].code), 0, false, &vals)
    }
}
