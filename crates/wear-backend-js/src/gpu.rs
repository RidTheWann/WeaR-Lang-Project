//! Pixel and vertex functions for the graphics processor.
//!
//! `gpu.shader(f)` and `gpu.mesh_shader(v, f)` of `std/gpu.wr` take ordinary functions. For the web targets this module
//! translates them, with everything that they call, to GLSL ES 3.00. The generated program finds the text by the name
//! of the function, in a table in front of the JavaScript part of the module.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;

use wear_ir::walk::{each_expr, each_stmt, Node};
use wear_ir::*;
use wear_syntax::diag::Diag;
use wear_syntax::source::Span;

type Problem = Box<Diag>;
type Res<T> = Result<T, Problem>;

fn no<T>(span: Span, en: impl Into<String>, id: impl Into<String>) -> Res<T> {
    Err(Box::new(Diag::error(span, en, id)))
}

/// The type of a pixel function of a whole picture, `fn(float, float) -> Pixel`; of a vertex function, `fn(int) -> Vertex`;
/// and of a pixel function of a mesh, `fn(Vertex) -> Pixel`.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Picture,
    Vertex,
    Mesh,
}

fn role(p: &Program, f: &Func) -> Option<Role> {
    let named = |ty: TypeId, name: &str| matches!(p.types.get(ty), Type::Struct(s) if p.structs[s.0 as usize].name == name);
    let params: Vec<TypeId> = f.params.iter().map(|l| f.locals[l.0 as usize].ty).collect();
    match params[..] {
        [a, b] if a == TypeTable::FLOAT && b == TypeTable::FLOAT && named(f.ret, "Pixel") => Some(Role::Picture),
        [a] if a == TypeTable::INT && named(f.ret, "Vertex") => Some(Role::Vertex),
        [a] if named(a, "Vertex") && named(f.ret, "Pixel") => Some(Role::Mesh),
        _ => None,
    }
}

/// GLSL of every function that is used as a value and has the type of a shader, by its name for `Builtin::FnName`.
fn shaders(p: &Program) -> (BTreeMap<String, String>, Vec<Diag>) {
    let (mut texts, mut problems) = (BTreeMap::new(), vec![]);
    if !p.std_modules.iter().any(|m| m == "gpu") {
        return (texts, problems);
    }
    let mut used = BTreeSet::new();
    for f in &p.funcs {
        each_expr(Node::Block(&f.body), &mut |e| {
            if let ExprKind::FuncRef(id) = e.kind {
                used.insert(id);
            }
        });
    }
    let constants = constants(p);
    for id in used {
        let f = &p.funcs[id.0 as usize];
        let (Some(role), Some(name)) = (role(p, f), &f.called) else { continue };
        let mut g = Glsl { p, role, constants: &constants, funcs: HashMap::new(), structs: vec![], globals: BTreeSet::new(), code: String::new(), heads: String::new() };
        match g.shader(id) {
            Ok(text) => drop(texts.insert(name.clone(), text)),
            Err(problem) => problems.push(*problem),
        }
    }
    (texts, problems)
}

/// Comes after the front end and before [`table`] and the backends. Gives each shader a name of its own, because two
/// modules may have a function of the same name, and returns what cannot run on the graphics processor.
pub fn check(p: &mut Program) -> Vec<Diag> {
    if !p.std_modules.iter().any(|m| m == "gpu") {
        return vec![];
    }
    let found: Vec<usize> = (0..p.funcs.len()).filter(|i| p.funcs[*i].called.is_some() && role(p, &p.funcs[*i]).is_some()).collect();
    for i in found {
        p.funcs[i].called = Some(format!("{} {i}", p.funcs[i].name));
    }
    shaders(p).1
}

/// The table for `runtime/js/gpu.js`.
pub fn table(p: &Program) -> String {
    let mut out = String::new();
    for (name, text) in shaders(p).0 {
        let _ = writeln!(out, "wear_gpu.code.set({name:?}, `{text}`);");
    }
    out
}

/// Constants that are no plain numbers: the only assignment to a global that no function changes.
fn constants(p: &Program) -> HashMap<GlobalId, &Expr> {
    let mut found: HashMap<GlobalId, Vec<&Expr>> = HashMap::new();
    for f in &p.funcs {
        each_stmt(Node::Block(&f.body), &mut |s| {
            if let StmtKind::Assign(Expr { kind: ExprKind::Global(g), .. }, value) = &s.kind {
                found.entry(*g).or_default().push(value);
            }
        });
    }
    found.into_iter().filter(|(g, v)| v.len() == 1 && !p.globals[g.0 as usize].varies).map(|(g, v)| (g, v[0])).collect()
}

/// What the library of `std/gpu.wr` means inside a shader.
fn native(name: &str) -> Option<&'static str> {
    Some(match name {
        "value" => "wr_value",
        "sample" => "wr_sample",
        "fetch" => "wr_fetch",
        "width" => "wr_width",
        "height" => "wr_height",
        "slope_x" => "wr_slope_x",
        "slope_y" => "wr_slope_y",
        _ => return None,
    })
}

const HEAD: &str = "#version 300 es
precision highp float;
precision highp int;
precision highp sampler2D;
uniform vec4 wr_values[64];
uniform vec2 wr_size;
uniform sampler2D wr_slots[8];
float wr_value(int i) { return wr_values[i >> 2][i & 3]; }
float wr_width() { return wr_size.x; }
float wr_height() { return wr_size.y; }
vec4 wr_sample4(int slot, vec2 at) {
  switch (slot) {
    case 0: return textureLod(wr_slots[0], at, 0.0);
    case 1: return textureLod(wr_slots[1], at, 0.0);
    case 2: return textureLod(wr_slots[2], at, 0.0);
    case 3: return textureLod(wr_slots[3], at, 0.0);
    case 4: return textureLod(wr_slots[4], at, 0.0);
    case 5: return textureLod(wr_slots[5], at, 0.0);
    case 6: return textureLod(wr_slots[6], at, 0.0);
    default: return textureLod(wr_slots[7], at, 0.0);
  }
}
vec4 wr_fetch4(int slot, ivec2 at) {
  switch (slot) {
    case 0: return texelFetch(wr_slots[0], at, 0);
    case 1: return texelFetch(wr_slots[1], at, 0);
    case 2: return texelFetch(wr_slots[2], at, 0);
    case 3: return texelFetch(wr_slots[3], at, 0);
    case 4: return texelFetch(wr_slots[4], at, 0);
    case 5: return texelFetch(wr_slots[5], at, 0);
    case 6: return texelFetch(wr_slots[6], at, 0);
    default: return texelFetch(wr_slots[7], at, 0);
  }
}
int wr_div(int a, int b) { int q = a / b; return q * b != a && (a < 0) != (b < 0) ? q - 1 : q; }
int wr_mod(int a, int b) { return a - b * wr_div(a, b); }
float wr_pow(float a, float b) {
  if (a > 0.0) return pow(a, b);
  if (a == 0.0) return b == 0.0 ? 1.0 : 0.0;
  return mod(b, 2.0) == 0.0 ? pow(-a, b) : -pow(-a, b);
}
";

struct Glsl<'a> {
    p: &'a Program,
    role: Role,
    constants: &'a HashMap<GlobalId, &'a Expr>,
    /// Functions that are written or being written (false).
    funcs: HashMap<FuncId, bool>,
    structs: Vec<TypeId>,
    globals: BTreeSet<GlobalId>,
    /// Functions, callees first.
    code: String,
    /// Structs and constants.
    heads: String,
}

/// The function that is being written.
struct Body<'a> {
    f: &'a Func,
    /// Point errors inside a standard library wrapper at the call in the user's shader.
    call_site: Span,
    out: String,
    depth: usize,
    /// Steps of the loops around, which `continue` has to run.
    steps: Vec<Option<&'a Block>>,
    temps: usize,
}

impl Body<'_> {
    fn line(&mut self, text: &str) {
        let _ = writeln!(self.out, "{:1$}{text}", "", self.depth * 2);
    }
}

impl<'a> Glsl<'a> {
    fn shader(&mut self, id: FuncId) -> Res<String> {
        let role = self.role;
        self.func(id, self.p.funcs[id.0 as usize].span)?;
        let f = &self.p.funcs[id.0 as usize];
        // The library type in the parameters of `sample` and `fetch`.
        let texel = self.texel(f.span)?;
        let reads = match texel {
            Some(t) => format!(
                "{t} wr_sample(int slot, float x, float y) {{ vec4 v = wr_sample4(slot, vec2(x, y)); return {t}(v.x, v.y, v.z, v.w); }}\n\
                 {t} wr_fetch(int slot, int x, int y) {{ vec4 v = wr_fetch4(slot, ivec2(x, y)); return {t}(v.x, v.y, v.z, v.w); }}\n"
            ),
            None => String::new(),
        };
        let slopes = if role == Role::Vertex {
            ""
        } else {
            "float wr_slope_x(float v) { return dFdx(v); }\nfloat wr_slope_y(float v) { return dFdy(v); }\n"
        };
        let main = match role {
            Role::Picture => {
                let ret = self.ty(f.ret, f.span)?;
                format!("out vec4 wr_out;\nvoid main() {{ {ret} c = f{}(gl_FragCoord.x, gl_FragCoord.y); wr_out = vec4(c.m0, c.m1, c.m2, c.m3); }}\n", id.0)
            }
            Role::Vertex => {
                let ret = self.ty(f.ret, f.span)?;
                format!(
                    "out vec4 wr_a;\nout vec4 wr_b;\nvoid main() {{ {ret} v = f{}(gl_VertexID); gl_Position = vec4(v.m0, v.m1, v.m2, v.m3); \
                     wr_a = vec4(v.m4, v.m5, v.m6, v.m7); wr_b = vec4(v.m8, v.m9, v.m10, v.m11); }}\n",
                    id.0
                )
            }
            Role::Mesh => {
                let (given, ret) = (self.ty(f.locals[f.params[0].0 as usize].ty, f.span)?, self.ty(f.ret, f.span)?);
                format!(
                    "in vec4 wr_a;\nin vec4 wr_b;\nout vec4 wr_out;\nvoid main() {{ {ret} c = f{}({given}(gl_FragCoord.x, gl_FragCoord.y, \
                     gl_FragCoord.z, gl_FragCoord.w, wr_a.x, wr_a.y, wr_a.z, wr_a.w, wr_b.x, wr_b.y, wr_b.z, wr_b.w)); \
                     if (c.m3 < 0.0) discard; wr_out = vec4(c.m0, c.m1, c.m2, c.m3); }}\n",
                    id.0
                )
            }
        };
        Ok(format!("{HEAD}{}{reads}{slopes}{}{main}", self.heads, self.code))
    }

    /// The struct `Texel` of the library, when this shader reads pictures.
    fn texel(&mut self, span: Span) -> Res<Option<String>> {
        let id = self.structs.iter().copied().find(|t| matches!(self.p.types.get(*t), Type::Struct(s) if self.p.structs[s.0 as usize].name == "Texel"));
        id.map(|t| self.ty(t, span)).transpose()
    }

    fn ty(&mut self, ty: TypeId, span: Span) -> Res<String> {
        let fields: Vec<TypeId> = match self.p.types.get(ty) {
            Type::Unit => return Ok("void".into()),
            Type::Bool => return Ok("bool".into()),
            Type::Int(_) => return Ok("int".into()),
            Type::Float(_) => return Ok("float".into()),
            Type::Struct(s) => self.p.structs[s.0 as usize].fields.iter().map(|f| f.ty).collect(),
            Type::Tuple(parts) => parts.clone(),
            _ => {
                return no(
                    span,
                    "the graphics processor only knows numbers, bool, tuples and structs of them",
                    "pengolah grafis hanya mengenal angka, bool, serta tupel dan struktur yang berisi itu",
                )
            }
        };
        if !self.structs.contains(&ty) {
            let mut text = format!("struct T{} {{", ty.0);
            for (i, f) in fields.iter().enumerate() {
                let _ = write!(text, " {} m{i};", self.ty(*f, span)?);
            }
            let _ = writeln!(self.heads, "{text} }};");
            self.structs.push(ty);
        }
        Ok(format!("T{}", ty.0))
    }

    fn optional(&self, ty: TypeId) -> bool {
        matches!(self.p.types.get(ty), Type::Optional(_))
    }

    fn func(&mut self, id: FuncId, span: Span) -> Res<()> {
        match self.funcs.get(&id) {
            Some(true) => return Ok(()),
            Some(false) => return no(span, "a function for the graphics processor cannot call itself", "fungsi untuk pengolah grafis tidak bisa memanggil dirinya sendiri"),
            None => {}
        }
        self.funcs.insert(id, false);
        let f = &self.p.funcs[id.0 as usize];
        let mut params = vec![];
        for (i, l) in f.params.iter().enumerate() {
            let local = &f.locals[l.0 as usize];
            // Left out arguments such as `key` of `min`.
            if !self.optional(local.ty) {
                let way = if i == 0 && f.self_inout { "inout " } else { "" };
                params.push(format!("{way}{} v{}", self.ty(local.ty, f.span)?, l.0));
            }
        }
        let ret = self.ty(f.ret, f.span)?;
        let mut b = Body { f, call_site: span, out: String::new(), depth: 1, steps: vec![], temps: 0 };
        self.block(&f.body, &mut b)?;
        if f.ret != TypeTable::UNIT && !matches!(f.body.last(), Some(Stmt { kind: StmtKind::Return(_), .. })) {
            // Every path returned before; GLSL wants to see it.
            b.line(&format!("{ret} none; return none;"));
        }
        let _ = writeln!(self.code, "{ret} f{}({}) {{ // {}\n{}}}", id.0, params.join(", "), f.name.replace(['\\', '`', '$'], ""), b.out);
        self.funcs.insert(id, true);
        Ok(())
    }

    fn block(&mut self, block: &'a Block, b: &mut Body<'a>) -> Res<()> {
        block.iter().try_for_each(|s| self.stmt(s, b))
    }

    fn nested(&mut self, block: &'a Block, b: &mut Body<'a>) -> Res<()> {
        b.depth += 1;
        let done = self.block(block, b);
        b.depth -= 1;
        done
    }

    fn stmt(&mut self, s: &'a Stmt, b: &mut Body<'a>) -> Res<()> {
        match &s.kind {
            StmtKind::Let(l, value) => {
                let local = &b.f.locals[l.0 as usize];
                if self.optional(local.ty) {
                    return no(s.span, "values that may be none do not exist on the graphics processor", "nilai yang mungkin kosong tidak ada di pengolah grafis");
                }
                let ty = self.ty(local.ty, s.span)?;
                match value {
                    Some(v) => {
                        let v = self.expr(v, b)?;
                        b.line(&format!("{ty} v{} = {v};", l.0));
                    }
                    None => b.line(&format!("{ty} v{};", l.0)),
                }
            }
            StmtKind::Assign(place, value) => {
                let (place, value) = (self.expr(place, b)?, self.expr(value, b)?);
                b.line(&format!("{place} = {value};"));
            }
            StmtKind::OpAssign(place, op, value) => {
                let text = self.binary(*op, place, value, b)?;
                let place = self.expr(place, b)?;
                b.line(&format!("{place} = {text};"));
            }
            StmtKind::Expr(e) => {
                let text = self.expr(e, b)?;
                if !text.is_empty() {
                    b.line(&format!("{text};"));
                }
            }
            StmtKind::If(cond, yes, other) => {
                let cond = self.expr(cond, b)?;
                b.line(&format!("if ({cond}) {{"));
                self.nested(yes, b)?;
                if !other.is_empty() {
                    b.line("} else {");
                    self.nested(other, b)?;
                }
                b.line("}");
            }
            StmtKind::Loop { cond, body, step } => {
                b.line("while (true) {");
                b.depth += 1;
                let cond = self.expr(cond, b)?;
                if cond != "true" {
                    b.line(&format!("if (!({cond})) break;"));
                }
                b.steps.push(Some(step));
                self.block(body, b)?;
                b.steps.pop();
                self.block(step, b)?;
                b.depth -= 1;
                b.line("}");
            }
            StmtKind::ForRange { var, start, end, step, body } => {
                let (start, end) = (self.expr(start, b)?, self.expr(end, b)?);
                b.temps += 1;
                let n = b.temps;
                let test = if *step > 0 { "<" } else { ">" };
                b.line(&format!("int e{n} = {end};"));
                b.line(&format!("for (int i{n} = {start}; i{n} {test} e{n}; i{n} += {step}) {{"));
                b.depth += 1;
                b.line(&format!("int v{} = i{n};", var.0));
                b.steps.push(None);
                self.block(body, b)?;
                b.steps.pop();
                b.depth -= 1;
                b.line("}");
            }
            StmtKind::Break => b.line("break;"),
            StmtKind::Continue => {
                if let Some(Some(step)) = b.steps.last().copied() {
                    self.block(step, b)?;
                }
                b.line("continue;");
            }
            StmtKind::Return(None) => b.line("return;"),
            StmtKind::Return(Some(e)) => {
                let text = self.expr(e, b)?;
                b.line(&format!("return {text};"));
            }
            StmtKind::Block(block) => {
                b.line("{");
                self.nested(block, b)?;
                b.line("}");
            }
            StmtKind::Raise(_) | StmtKind::Try { .. } => return no(s.span, "errors cannot be raised on the graphics processor", "galat tidak bisa dipicu di pengolah grafis"),
            StmtKind::Print { .. } => return no(s.span, "the graphics processor cannot print", "pengolah grafis tidak bisa mencetak"),
            StmtKind::StrAppend(..) => return no(s.span, "there is no text on the graphics processor", "tidak ada teks di pengolah grafis"),
        }
        Ok(())
    }

    /// The expression as GLSL. Statements that belong to it are written to the body before.
    fn expr(&mut self, e: &'a Expr, b: &mut Body<'a>) -> Res<String> {
        Ok(match &e.kind {
            ExprKind::Int(v) => {
                if i32::try_from(*v).is_err() {
                    return no(e.span, format!("{v} does not fit in the 32 bits of the graphics processor"), format!("{v} tidak muat dalam 32 bit pengolah grafis"));
                }
                if *v == i32::MIN as i128 { "(-2147483647 - 1)".into() } else if *v < 0 { format!("({v})") } else { v.to_string() }
            }
            ExprKind::Float(v) if !v.is_finite() => if *v > 0.0 { "3.4e38".into() } else { "(-3.4e38)".into() },
            ExprKind::Float(v) => {
                let v = if v.abs() > 3.4e38 { 3.4e38f64.copysign(*v) } else { *v };
                if v < 0.0 { format!("({v:?})") } else { format!("{v:?}") }
            }
            ExprKind::Bool(v) => v.to_string(),
            ExprKind::Local(l) => format!("v{}", l.0),
            ExprKind::Global(g) => self.global(*g, e.span)?,
            ExprKind::Unary(op, x) => {
                let x = self.expr(x, b)?;
                let op = match op {
                    UnOp::Neg => "-",
                    UnOp::BitNot => "~",
                    UnOp::Not => "!",
                };
                format!("({op}{x})")
            }
            ExprKind::Binary(op, x, y) => self.binary(*op, x, y, b)?,
            ExprKind::And(x, y) => self.shortcut("&&", "", x, y, b)?,
            ExprKind::Or(x, y) => self.shortcut("||", "!", x, y, b)?,
            ExprKind::Cond(c, x, y) => {
                let c = self.expr(c, b)?;
                let (tx, sx) = self.apart(x, b)?;
                let (ty, sy) = self.apart(y, b)?;
                // WebGL has no `?:` for structs.
                let plain = !matches!(self.p.types.get(e.ty), Type::Struct(_) | Type::Tuple(_));
                if plain && sx.is_empty() && sy.is_empty() {
                    return Ok(format!("({c} ? {tx} : {ty})"));
                }
                b.temps += 1;
                let (n, ty_name) = (b.temps, self.ty(e.ty, e.span)?);
                b.line(&format!("{ty_name} t{n};\nif ({c}) {{\n{sx}t{n} = {tx};\n}} else {{\n{sy}t{n} = {ty};\n}}"));
                format!("t{n}")
            }
            ExprKind::Block(stmts, value) => {
                self.block(stmts, b)?;
                self.expr(value, b)?
            }
            ExprKind::Cast(x) => {
                let text = self.expr(x, b)?;
                let to = self.ty(e.ty, e.span)?;
                if to == self.ty(x.ty, x.span)? { text } else { format!("{to}({text})") }
            }
            ExprKind::Call(f, args) => self.call(*f, args, e.span, b)?,
            ExprKind::Builtin(op, args) => self.builtin(*op, args, e.span, b)?,
            ExprKind::StructLit(_, parts) | ExprKind::TupleLit(parts) => {
                let ty = self.ty(e.ty, e.span)?;
                format!("{ty}({})", self.list(parts, b)?)
            }
            ExprKind::Field(x, i) | ExprKind::TupleField(x, i) => {
                self.ty(x.ty, x.span)?;
                format!("{}.m{i}", self.expr(x, b)?)
            }
            ExprKind::Index { .. } | ExprKind::ListLit(_) => {
                return no(e.span, "there are no lists on the graphics processor; read a texture with gpu.fetch", "tidak ada daftar di pengolah grafis; baca tekstur dengan gpu.fetch")
            }
            _ => return no(e.span, "this does not exist on the graphics processor", "ini tidak ada di pengolah grafis"),
        })
    }

    fn list(&mut self, parts: &'a [Expr], b: &mut Body<'a>) -> Res<String> {
        let parts: Vec<String> = parts.iter().map(|p| self.expr(p, b)).collect::<Res<_>>()?;
        Ok(parts.join(", "))
    }

    /// An expression that may not run at all, and the statements that belong to it.
    fn apart(&mut self, e: &'a Expr, b: &mut Body<'a>) -> Res<(String, String)> {
        let before = std::mem::take(&mut b.out);
        let text = self.expr(e, b);
        let own = std::mem::replace(&mut b.out, before);
        Ok((text?, own))
    }

    fn shortcut(&mut self, op: &str, not: &str, x: &'a Expr, y: &'a Expr, b: &mut Body<'a>) -> Res<String> {
        let x = self.expr(x, b)?;
        let (y, own) = self.apart(y, b)?;
        if own.is_empty() {
            return Ok(format!("({x} {op} {y})"));
        }
        b.temps += 1;
        let n = b.temps;
        b.line(&format!("bool t{n} = {x};\nif ({not}t{n}) {{\n{own}t{n} = {y};\n}}"));
        Ok(format!("t{n}"))
    }

    fn global(&mut self, g: GlobalId, span: Span) -> Res<String> {
        let global = &self.p.globals[g.0 as usize];
        let Some(value) = self.constants.get(&g).copied() else {
            let name = &global.name;
            return no(
                span,
                format!("`{name}` is a variable; a shader only sees constants and what gpu.value gives"),
                format!("`{name}` adalah variabel; shader hanya melihat konstanta dan isi gpu.value"),
            );
        };
        if self.globals.insert(g) {
            let ty = self.ty(global.ty, span)?;
            // No statements: the value of a constant is one expression.
            let main = &self.p.funcs[self.p.main.0 as usize];
            let mut b = Body { f: main, call_site: span, out: String::new(), depth: 0, steps: vec![], temps: 0 };
            let text = self.expr(value, &mut b)?;
            if !b.out.is_empty() {
                return no(value.span, "this constant is too complicated for the graphics processor", "konstanta ini terlalu rumit untuk pengolah grafis");
            }
            let _ = writeln!(self.heads, "const {ty} g{} = {text};", g.0);
        }
        Ok(format!("g{}", g.0))
    }

    fn binary(&mut self, op: BinOp, x: &'a Expr, y: &'a Expr, b: &mut Body<'a>) -> Res<String> {
        let float = matches!(self.p.types.get(x.ty), Type::Float(_));
        let (x, y) = (self.expr(x, b)?, self.expr(y, b)?);
        let sign = match op {
            BinOp::FloorDiv => return Ok(if float { format!("floor({x} / {y})") } else { format!("wr_div({x}, {y})") }),
            BinOp::Mod => return Ok(if float { format!("mod({x}, {y})") } else { format!("wr_mod({x}, {y})") }),
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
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
        };
        Ok(format!("({x} {sign} {y})"))
    }

    fn call(&mut self, id: FuncId, args: &'a [Expr], span: Span, b: &mut Body<'a>) -> Res<String> {
        let f = &self.p.funcs[id.0 as usize];
        let mut given = vec![];
        for a in args {
            if !self.optional(a.ty) {
                given.push(self.expr(a, b)?);
            } else if !matches!(a.kind, ExprKind::None) {
                return no(a.span, "values that may be none do not exist on the graphics processor", "nilai yang mungkin kosong tidak ada di pengolah grafis");
            }
        }
        let given = given.join(", ");
        // The functions of `std/gpu.wr` have names of their own, which no program can take.
        if let Some(name) = f.name.strip_prefix("__gpu_").and_then(native) {
            if self.role == Role::Vertex && matches!(name, "wr_slope_x" | "wr_slope_y") {
                return no(
                    b.call_site,
                    "gpu.slope_x and gpu.slope_y require a pixel shader",
                    "gpu.slope_x dan gpu.slope_y hanya tersedia dalam shader piksel",
                );
            }
            self.ty(f.ret, span)?;
            return Ok(format!("{name}({given})"));
        }
        // Written so that nothing overflows, with a call of itself.
        if f.name == "__hypot" && args.len() == 2 {
            return Ok(format!("length(vec2({given}))"));
        }
        if let (Some(name), 3) = (f.symbol.split_once('_').map(|s| s.0).filter(|n| matches!(*n, "min" | "max")), args.len()) {
            if f.name.starts_with(name) && self.optional(args[2].ty) {
                return Ok(format!("{name}({given})"));
            }
        }
        self.func(id, span)?;
        Ok(format!("f{}({given})", id.0))
    }

    fn builtin(&mut self, op: Builtin, args: &'a [Expr], span: Span, b: &mut Body<'a>) -> Res<String> {
        let name = match op {
            Builtin::Sqrt => "sqrt",
            Builtin::Sin => "sin",
            Builtin::Cos => "cos",
            Builtin::Tan => "tan",
            Builtin::Asin => "asin",
            Builtin::Acos => "acos",
            Builtin::Atan | Builtin::Atan2 => "atan",
            Builtin::Sinh => "sinh",
            Builtin::Cosh => "cosh",
            Builtin::Tanh => "tanh",
            Builtin::Exp => "exp",
            Builtin::Log => "log",
            Builtin::Log2 => "log2",
            Builtin::Log10 => "0.4342944819032518 * log",
            Builtin::Pow => "wr_pow",
            Builtin::Floor => "floor",
            Builtin::Ceil => "ceil",
            Builtin::Trunc => "trunc",
            Builtin::RoundEven => "roundEven",
            Builtin::Abs => "abs",
            // Only positions for error messages.
            Builtin::SiteSet => return Ok(String::new()),
            _ => return no(span, "this does not exist on the graphics processor", "ini tidak ada di pengolah grafis"),
        };
        Ok(format!("({name}({}))", self.list(args, b)?))
    }
}
