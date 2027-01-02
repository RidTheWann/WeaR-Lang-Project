//! The compiler front end and the JavaScript backend for the web playground.
//!
//! Plain wasm exports, no binding generator. Text goes in as UTF-8 at an address from [`alloc`].
//! Every result is the address of a little-endian u32 length followed by that many bytes of JSON; the
//! caller frees it with `dealloc(address, 4 + length)`.

use std::cell::RefCell;
use std::fmt::Write;
use wear_backend_js::JsOptions;
use wear_sema::{Loader, Options, Target};
use wear_syntax::diag::{Diag, Lang, Severity};
use wear_syntax::dialect::{self, Dialect};
use wear_syntax::source::SourceMap;

/// `flags` of [`compile`] and [`format`]: messages in Indonesian.
pub const FLAG_INDONESIAN: u32 = 1;

const FILE: &str = "main.wr";

/// JavaScript that standard modules need in front of the program, like in `wear-cli`'s support table.
const SUPPORT: &[(&str, &str)] = &[
    ("game", include_str!("../../../runtime/js/game.js")),
    ("gpu", include_str!("../../../runtime/js/gpu.js")),
    // Only reports that a page cannot be a server.
    ("http", include_str!("../../../runtime/js/http.js")),
    ("asyncio", include_str!("../../../runtime/js/asyncio.js")),
    ("_host", include_str!("../../../runtime/js/_host.js")),
];

/// There are no files in the browser, only the embedded standard library.
struct NoFiles;

impl Loader for NoFiles {
    fn load(&self, _path: &str) -> Option<String> {
        None
    }
}

// ------------------------------------------------------------------ exports

#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; len].into_boxed_slice()) as *mut u8
}

/// # Safety
/// `ptr` and `len` must come from [`alloc`] or from a result, and must not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    if !ptr.is_null() {
        // SAFETY: the caller passes back what `alloc` or `give` created with the same length.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
    }
}

/// `{"ok": bool, "js": string, "modules": [string], "diagnostics": [...]}`
///
/// # Safety
/// `ptr` must point to `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn compile(ptr: *const u8, len: usize, flags: u32) -> *mut u8 {
    // SAFETY: guaranteed by the caller.
    let text = unsafe { take(ptr, len) };
    give(compile_json(&text, language(flags)))
}

/// Rewrites the keywords for the dialect with index `to` in the result of [`dialects`]:
/// `{"ok": bool, "text": string, "diagnostics": [...]}`
///
/// # Safety
/// `ptr` must point to `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn translate(ptr: *const u8, len: usize, to: u32) -> *mut u8 {
    // SAFETY: guaranteed by the caller.
    let text = unsafe { take(ptr, len) };
    let result = match dialect::all().get(to as usize) {
        Some(dialect) => wear_syntax::translate::translate(&text, None, &dialect.code),
        None => Err(vec![]),
    };
    give(text_json(&text, result, dialect::detect(&text)))
}

/// Same result as [`translate`].
///
/// # Safety
/// `ptr` must point to `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn format(ptr: *const u8, len: usize, flags: u32) -> *mut u8 {
    // SAFETY: guaranteed by the caller.
    let text = unsafe { take(ptr, len) };
    give(text_json(&text, wear_syntax::fmt::format(&text, &Default::default()), language(flags)))
}

/// `[{"code", "name", "native", "keywords": [string], "testWords": [string], "library": [string]}]`
#[no_mangle]
pub extern "C" fn dialects() -> *mut u8 {
    give(array(dialect::all().iter().map(dialect_json)))
}

/// The version as a JSON string.
#[no_mangle]
pub extern "C" fn version() -> *mut u8 {
    std::panic::set_hook(Box::new(|info| LAST_PANIC.with(|p| *p.borrow_mut() = info.to_string())));
    give(quote(env!("CARGO_PKG_VERSION")))
}

thread_local! {
    static LAST_PANIC: RefCell<String> = const { RefCell::new(String::new()) };
}

/// A panic ends the call with a trap. The host can then ask for the message as a JSON string; the
/// instance must not be used for anything else afterwards.
#[no_mangle]
pub extern "C" fn last_panic() -> *mut u8 {
    give(LAST_PANIC.with(|p| quote(&p.borrow())))
}

/// # Safety
/// `ptr` must point to `len` readable bytes.
unsafe fn take(ptr: *const u8, len: usize) -> String {
    if len == 0 {
        return String::new();
    }
    // SAFETY: guaranteed by the caller.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf8_lossy(bytes).into_owned()
}

fn give(json: String) -> *mut u8 {
    let mut data = Vec::with_capacity(4 + json.len());
    data.extend_from_slice(&(json.len() as u32).to_le_bytes());
    data.extend_from_slice(json.as_bytes());
    Box::into_raw(data.into_boxed_slice()) as *mut u8
}

fn language(flags: u32) -> Lang {
    if flags & FLAG_INDONESIAN != 0 { Lang::Id } else { Lang::En }
}

// -------------------------------------------------------------------- work

fn compile_json(text: &str, lang: Lang) -> String {
    let mut map = SourceMap::new();
    let main = map.add(FILE, text);
    let options = Options { target: Target::Js, dialect: None, strict: false, tests: Default::default() };
    match wear_sema::compile(&mut map, main, &NoFiles, &options) {
        Ok(mut output) => {
            let problems = wear_backend_js::gpu::check(&mut output.program);
            if !problems.is_empty() {
                let diagnostics = diagnostics_json(&map, &problems, lang);
                return format!("{{\"ok\":false,\"js\":\"\",\"modules\":[],\"diagnostics\":{diagnostics}}}");
            }
            let used = SUPPORT.iter().filter(|(name, _)| output.program.std_modules.iter().any(|m| m == name));
            let mut js: String = used.map(|(_, code)| format!("{code}\n")).collect();
            js += &wear_backend_js::gpu::table(&output.program);
            js += &wear_backend_js::emit(&output.program, &map, &JsOptions { lib: false }).code;
            let modules = array(output.program.std_modules.iter().map(|m| quote(m)));
            let diagnostics = diagnostics_json(&map, &output.warnings, lang);
            format!("{{\"ok\":true,\"js\":{},\"modules\":{modules},\"diagnostics\":{diagnostics}}}", quote(&js))
        }
        Err(diags) => {
            format!("{{\"ok\":false,\"js\":\"\",\"modules\":[],\"diagnostics\":{}}}", diagnostics_json(&map, &diags, lang))
        }
    }
}

fn text_json(source: &str, result: Result<String, Vec<Diag>>, lang: Lang) -> String {
    match result {
        Ok(text) => format!("{{\"ok\":true,\"text\":{},\"diagnostics\":[]}}", quote(&text)),
        Err(diags) => {
            let mut map = SourceMap::new();
            map.add(FILE, source);
            format!("{{\"ok\":false,\"text\":\"\",\"diagnostics\":{}}}", diagnostics_json(&map, &diags, lang))
        }
    }
}

/// Lines and columns start at 1; columns count characters. `file` is only given for other files than
/// the program itself.
fn diagnostics_json(map: &SourceMap, diags: &[Diag], lang: Lang) -> String {
    array(diags.iter().map(|d| {
        let (line, col) = map.line_col(d.span.file, d.span.lo);
        let (end_line, end_col) = map.line_col(d.span.file, d.span.hi.max(d.span.lo));
        let severity = if d.severity == Severity::Error { "error" } else { "warning" };
        let path = &map.file(d.span.file).path;
        let file = if path == FILE { "null".to_string() } else { quote(path) };
        let notes = array(d.notes.iter().map(|(span, msg)| {
            let (line, col) = map.line_col(span.file, span.lo);
            format!("{{\"line\":{line},\"col\":{col},\"message\":{}}}", quote(msg.get(lang)))
        }));
        format!(
            "{{\"severity\":\"{severity}\",\"file\":{file},\"line\":{line},\"col\":{col},\"endLine\":{end_line},\
             \"endCol\":{end_col},\"message\":{},\"help\":{},\"notes\":{notes}}}",
            quote(d.msg.get(lang)),
            d.help.as_ref().map_or("null".to_string(), |h| quote(h.get(lang)))
        )
    }))
}

fn dialect_json(d: &Dialect) -> String {
    let keywords = array(d.keywords.iter().flat_map(|(_, words)| words).map(|w| quote(&w.text)));
    // The editor needs every spelling to distinguish a named test from an ordinary identifier.
    let test_words = array(d.spellings("test").iter().map(|w| quote(w)));
    let library = array(d.library.iter().flat_map(|(_, words)| words).map(|w| quote(w)));
    format!(
        "{{\"code\":{},\"name\":{},\"native\":{},\"keywords\":{keywords},\"testWords\":{test_words},\"library\":{library}}}",
        quote(&d.code),
        quote(&d.name),
        quote(&d.native)
    )
}

fn array(items: impl Iterator<Item = String>) -> String {
    format!("[{}]", items.collect::<Vec<_>>().join(","))
}

fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(ptr: *mut u8) -> String {
        // SAFETY: `ptr` is a result of `give`.
        unsafe {
            let len = u32::from_le_bytes(*(ptr as *const [u8; 4])) as usize;
            let text = String::from_utf8(std::slice::from_raw_parts(ptr.add(4), len).to_vec()).unwrap();
            dealloc(ptr, 4 + len);
            text
        }
    }

    #[test]
    fn results_are_length_prefixed() {
        assert_eq!(read(version()), format!("\"{}\"", env!("CARGO_PKG_VERSION")));
        assert_eq!(read(give(quote("a\"\\\n\u{1}é"))), "\"a\\\"\\\\\\n\\u0001é\"");
        assert!(read(dialects()).contains("\"fungsi\""));
    }

    #[test]
    fn test_words_include_localized_aliases() {
        let table = read(dialects());
        assert!(table.contains(r#""testWords":["test"]"#));
        assert!(table.contains(r#""testWords":["uji"]"#));
        assert!(table.contains(r#""testWords":["prüfung","pruefung"]"#));
    }

    #[test]
    fn compiles_and_reports_errors() {
        let good = compile_json("print(1 + 2)\n", Lang::En);
        assert!(good.starts_with("{\"ok\":true"), "{good}");
        let bad = compile_json("print(1 +)\n", Lang::Id);
        assert!(bad.starts_with("{\"ok\":false") && bad.contains("\"line\":1"), "{bad}");
        let missing = compile_json("import nothing_here\n", Lang::En);
        assert!(missing.starts_with("{\"ok\":false"), "{missing}");
    }

    #[test]
    fn deallocates_what_it_allocates() {
        let p = alloc(5);
        unsafe { dealloc(p, 5) };
        unsafe { dealloc(std::ptr::null_mut(), 0) };
        assert_eq!(unsafe { take(std::ptr::null(), 0) }, "");
    }
}
