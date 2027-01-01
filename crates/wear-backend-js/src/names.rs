//! JavaScript identifiers for WeaR names.

use std::collections::HashSet;

/// Words that cannot name a variable.
const WORDS: &str = "arguments async await break case catch class const continue debugger default delete do else \
    enum eval export extends false finally for function if implements import in instanceof interface let new null \
    package private protected public return static super switch this throw true try typeof undefined var void while \
    with yield NaN Infinity";

/// Globals that generated code or the runtime uses.
const GLOBALS: &str = "\
    Array Atomics BigInt Error Float64Array Int32Array Map Math Number Object Promise Set SharedArrayBuffer String \
    TextDecoder TextEncoder Uint32Array Uint8Array WeakMap console globalThis process prompt queueMicrotask wear_game";

/// Hands out names. A name is only used once within everything that is visible at the same time, so
/// generated code never shadows anything.
pub struct Names {
    reserved: HashSet<String>,
    /// Names of module level things, and names that only they have to avoid.
    module: HashSet<String>,
    foreign: HashSet<String>,
    /// Names declared in the scopes that are open, innermost last.
    scopes: Vec<Vec<String>>,
    open: HashSet<String>,
}

impl Names {
    pub fn new() -> Self {
        Names {
            reserved: WORDS.split_whitespace().chain(GLOBALS.split_whitespace()).map(String::from).collect(),
            module: HashSet::new(),
            foreign: HashSet::new(),
            scopes: vec![],
            open: HashSet::new(),
        }
    }

    /// Keeps a name for foreign code inside functions that refers to a global.
    pub fn reserve(&mut self, name: &str) {
        self.reserved.insert(name.to_string());
    }

    /// Keeps a name for foreign code at module level: only module level names could hide the global.
    pub fn reserve_in_module(&mut self, name: &str) {
        self.foreign.insert(name.to_string());
    }

    fn taken(&self, name: &str) -> bool {
        self.reserved.contains(name) || self.module.contains(name) || self.open.contains(name)
    }

    fn pick(&self, wanted: &str, in_module: bool) -> String {
        let base = identifier(wanted);
        if !self.taken(&base) && !(in_module && self.foreign.contains(&base)) {
            return base;
        }
        // `$` cannot occur in WeaR names, so the suffix cannot meet another one.
        (1..).map(|n| format!("{base}${n}")).find(|n| !self.taken(n)).unwrap_or(base)
    }

    pub fn module(&mut self, wanted: &str) -> String {
        let name = self.pick(wanted, true);
        self.module.insert(name.clone());
        name
    }

    pub fn open_scope(&mut self) {
        self.scopes.push(vec![]);
    }

    pub fn close_scope(&mut self) {
        for name in self.scopes.pop().unwrap_or_default() {
            self.open.remove(&name);
        }
    }

    pub fn local(&mut self, wanted: &str) -> String {
        let name = self.pick(wanted, false);
        self.open.insert(name.clone());
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(name.clone());
        }
        name
    }

    /// `$1`, `$2`, ... for values the compiler has to keep for a moment.
    pub fn temp(&mut self) -> String {
        let name = (1..).map(|n| format!("${n}")).find(|n| !self.open.contains(n)).unwrap_or_default();
        self.open.insert(name.clone());
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(name.clone());
        }
        name
    }
}

/// Letters that `char::is_alphabetic` accepts but JavaScript does not: circled and squared ones.
fn is_symbol_letter(c: char) -> bool {
    matches!(c as u32, 0x24B6..=0x24E9 | 0x1F130..=0x1F149 | 0x1F150..=0x1F169 | 0x1F170..=0x1F189)
}

/// The closest valid JavaScript identifier; the name itself in nearly every case.
pub fn identifier(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        let ok = c == '_' || c == '$' || c.is_ascii_alphanumeric() || (c.is_alphabetic() && !c.is_ascii() && !is_symbol_letter(c));
        if ok {
            out.push(c);
        } else {
            out.push_str(&format!("_{:x}_", c as u32));
        }
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

/// Whether JavaScript or TypeScript does not accept the name for a function or a parameter.
pub fn is_word(name: &str) -> bool {
    WORDS.split_whitespace().any(|w| w == name)
}

/// Property name for a field. Properties have their own namespace, only a few names are special.
pub fn property(name: &str) -> String {
    match name {
        "__proto__" | "constructor" | "prototype" => format!("{name}$"),
        _ => identifier(name),
    }
}
