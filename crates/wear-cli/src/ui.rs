//! Language of messages and small output helpers.

use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicU8, Ordering};
use wear_syntax::diag::Lang;

/// 0 = not decided by the user or the environment, 1 = English, 2 = Indonesian.
static LANG: AtomicU8 = AtomicU8::new(0);
/// Language of the program text, used for diagnostics when nothing else decides.
static SOURCE_LANG: AtomicU8 = AtomicU8::new(0);

pub fn set_lang(lang: Lang) {
    LANG.store(code(lang), Ordering::Relaxed);
}

/// Records that the main file is written mostly in `lang`.
pub fn set_source_lang(lang: Lang) {
    SOURCE_LANG.store(code(lang), Ordering::Relaxed);
}

fn code(lang: Lang) -> u8 {
    match lang {
        Lang::En => 1,
        Lang::Id => 2,
    }
}

/// Order: `--msg`, `WEAR_LANG`, an Indonesian locale, the language of the main file, English.
pub fn lang() -> Lang {
    let decided = match LANG.load(Ordering::Relaxed) {
        0 => SOURCE_LANG.load(Ordering::Relaxed),
        n => n,
    };
    if decided == 2 { Lang::Id } else { Lang::En }
}

pub fn parse_lang(name: &str) -> Option<Lang> {
    match name.to_ascii_lowercase().as_str() {
        "en" | "english" | "inggris" => Some(Lang::En),
        "id" | "in" | "indonesia" | "indonesian" => Some(Lang::Id),
        _ => None,
    }
}

/// Reads `WEAR_LANG` and the locale variables.
pub fn init_from_env() {
    if let Some(lang) = std::env::var("WEAR_LANG").ok().and_then(|v| parse_lang(&v)) {
        return set_lang(lang);
    }
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
        .unwrap_or_default();
    if locale == "id" || locale.starts_with("id_") || locale.starts_with("id.") {
        set_lang(Lang::Id);
    }
}

/// `tr!("english {x}", "indonesia {x}")` formats the text for the current language.
macro_rules! tr {
    ($en:literal, $id:literal $(, $arg:expr)* $(,)?) => {
        match $crate::ui::lang() {
            wear_syntax::diag::Lang::En => format!($en $(, $arg)*),
            wear_syntax::diag::Lang::Id => format!($id $(, $arg)*),
        }
    };
}
pub(crate) use tr;

pub fn color(stream_is_terminal: bool) -> bool {
    stream_is_terminal
        && std::env::var_os("NO_COLOR").is_none()
        && std::env::var_os("TERM").is_none_or(|t| t != "dumb")
}

pub fn stderr_color() -> bool {
    color(std::io::stderr().is_terminal())
}

/// Writes to stdout. A closed pipe (`wear help | head`) ends the program quietly.
pub fn out(text: &str) {
    let mut stdout = std::io::stdout().lock();
    if stdout.write_all(text.as_bytes()).and_then(|_| stdout.flush()).is_err() {
        std::process::exit(0);
    }
}

pub fn outln(text: &str) {
    out(&format!("{text}\n"));
}

/// Writes to stderr, ignoring failures: there is nowhere left to report them.
pub fn err(text: &str) {
    let _ = std::io::stderr().lock().write_all(text.as_bytes());
}

fn tagged(label: &str, tint: &str, text: &str) {
    if stderr_color() {
        err(&format!("\x1b[1m{tint}{label}\x1b[0m\x1b[1m: {text}\x1b[0m\n"));
    } else {
        err(&format!("{label}: {text}\n"));
    }
}

pub fn error(text: &str) {
    tagged(&tr!("error", "galat"), "\x1b[31m", text);
}

pub fn note(text: &str) {
    tagged(&tr!("note", "catatan"), "\x1b[34m", text);
}

pub fn help(text: &str) {
    tagged(&tr!("help", "saran"), "\x1b[34m", text);
}
