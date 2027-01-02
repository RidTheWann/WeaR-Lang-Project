//! Command line options. Every command names the options it understands.

use crate::ui::{self, tr};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Fast compilation, for `wear run`.
    #[default]
    Quick,
    Release,
    Debug,
}

#[derive(Clone, Debug, Default)]
pub struct Opts {
    /// Source files and other positional arguments.
    pub files: Vec<String>,
    /// Arguments of the program that is run.
    pub args: Vec<String>,
    pub target: Option<String>,
    pub mode: Option<Mode>,
    pub out: Option<String>,
    pub lib: bool,
    pub cc: Option<String>,
    pub cflags: Vec<String>,
    pub libs: Vec<String>,
    pub native_cpu: bool,
    pub minimal: bool,
    pub wasm: bool,
    /// Extra dialect (`--lang es`).
    pub dialect: Option<String>,
    pub json: bool,
    pub check: bool,
    pub to: Option<String>,
    pub port: Option<u16>,
    pub count: Option<usize>,
    pub timeout: Option<u64>,
    pub shard: Option<String>,
    pub emit: Option<String>,
    /// `wear run --no-run`: compile and print the path of the program.
    pub no_run: bool,
    pub quiet: bool,
    pub verbose: bool,
    /// Shows how long every step took.
    pub time: bool,
    pub help: bool,
}

/// Options that are accepted everywhere.
const GLOBAL: &[&str] = &["--msg", "--lang", "--strict", "--quiet", "--verbose", "--time"];

const ALL: &[&str] = &[
    "--msg", "--lang", "--strict", "--quiet", "--verbose", "--target", "--release", "--debug", "--out", "--lib", "--cc", "--cflags",
    "--link", "--native-cpu", "--minimal", "--wasm", "--json", "--check", "--to", "--port", "--count", "--timeout", "--shard",
    "--no-run", "--stdio", "--hir", "--ast", "--c", "--js", "--mir", "--mir-c", "--time",
];

/// How many positional arguments a command takes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// Any number of files.
    Files,
    /// One file; everything after it belongs to the program, as in `python3 file.py -v` (`wear run`).
    Program,
    /// One file with options on both sides; the program gets what follows `--` or another word (`wear bench`).
    Measured,
}

/// The full name of an option, and the value that is part of the word.
fn split(word: &str) -> (&str, Option<String>) {
    let (name, inline) = match word.split_once('=') {
        Some((name, value)) if word.starts_with("--") => (name, Some(value.to_string())),
        _ => (word, None),
    };
    match name {
        "-h" => ("--help", inline),
        "-o" | "--output" => ("--out", inline),
        "-n" => ("--count", inline),
        "-p" => ("--port", inline),
        "-q" => ("--quiet", inline),
        "-v" => ("--verbose", inline),
        "-O" => ("--release", inline),
        "-g" => ("--debug", inline),
        "-t" => ("--target", inline),
        "-l" => ("--link", inline),
        _ if name.starts_with("-l") && !name.starts_with("--") => ("--link", Some(name[2..].to_string())),
        _ => (name, inline),
    }
}

/// Whether `word` is an option of one of the commands.
pub fn is_known(word: &str) -> bool {
    word.starts_with('-') && ALL.contains(&split(word).0)
}

pub fn parse(words: &[String], allowed: &[&str], shape: Shape) -> Result<Opts, String> {
    let mut opts = Opts::default();
    let mut i = 0;
    while i < words.len() {
        let word = &words[i];
        i += 1;
        let is_option = word.starts_with('-') && word != "-";
        let program_started = shape != Shape::Files && !opts.files.is_empty();
        if program_started && (shape == Shape::Program || word == "--" || !is_option) {
            // A `--` that separates the file from the arguments is not one of them.
            opts.args = words[i - (word != "--") as usize..].to_vec();
            return Ok(opts);
        }
        if word == "--" {
            let rest = &words[i..];
            let files = if shape == Shape::Files { rest.len() } else { rest.len().min(1) };
            opts.files.extend_from_slice(&rest[..files]);
            opts.args = rest[files..].to_vec();
            return Ok(opts);
        }
        if !is_option {
            opts.files.push(word.clone());
            continue;
        }
        let (name, inline) = split(word);
        if name == "--help" {
            opts.help = true;
            return Ok(opts);
        }
        if !GLOBAL.contains(&name) && !allowed.contains(&name) {
            // Behind the file name an unknown option is meant for the program.
            if program_started {
                opts.args = words[i - 1..].to_vec();
                return Ok(opts);
            }
            return Err(unknown(word, name, allowed));
        }
        let has_inline = inline.is_some();
        let mut value = || match &inline {
            Some(v) => Ok(v.clone()),
            None => {
                let next = words.get(i).cloned();
                i += 1;
                next.ok_or_else(|| tr!("option {name} needs a value", "opsi {name} membutuhkan nilai"))
            }
        };
        fn number<T: std::str::FromStr>(name: &str, text: String) -> Result<T, String> {
            text.parse().map_err(|_| tr!("{name}: '{text}' is not a valid number", "{name}: '{text}' bukan bilangan yang sah"))
        }
        let mut flag = true;
        match name {
            "--release" => opts.mode = Some(Mode::Release),
            "--debug" => opts.mode = Some(Mode::Debug),
            "--lib" => opts.lib = true,
            "--native-cpu" => opts.native_cpu = true,
            "--minimal" => opts.minimal = true,
            "--wasm" => opts.wasm = true,
            "--json" => opts.json = true,
            "--check" => opts.check = true,
            "--no-run" => opts.no_run = true,
            // Editors pass it to every language server; there is no other transport.
            "--stdio" => {}
            "--strict" => crate::front::set_strict(),
            "--quiet" => opts.quiet = true,
            "--verbose" => opts.verbose = true,
            "--time" => opts.time = true,
            "--hir" | "--ast" | "--c" | "--js" | "--mir" | "--mir-c" => opts.emit = Some(name[2..].to_string()),
            _ => flag = false,
        }
        if flag {
            if has_inline {
                return Err(tr!("option {name} takes no value", "opsi {name} tidak menerima nilai"));
            }
            continue;
        }
        match name {
            "--target" => opts.target = Some(value()?),
            "--out" => opts.out = Some(value()?),
            "--cc" => opts.cc = Some(value()?),
            "--cflags" => opts.cflags.extend(split_words(&value()?)),
            "--link" => opts.libs.push(value()?),
            "--lang" => opts.dialect = Some(value()?),
            "--to" => opts.to = Some(value()?),
            "--port" => opts.port = Some(number(name, value()?)?),
            "--count" => opts.count = Some(number(name, value()?)?),
            "--shard" => opts.shard = Some(value()?),
            "--timeout" => opts.timeout = Some(number(name, value()?)?),
            "--msg" => {
                let text = value()?;
                let lang = ui::parse_lang(&text)
                    .ok_or_else(|| tr!("--msg: use en or id, not '{text}'", "--msg: gunakan en atau id, bukan '{text}'"))?;
                ui::set_lang(lang);
            }
            _ => unreachable!("option {name} is in ALL but not handled"),
        }
    }
    Ok(opts)
}

fn unknown(word: &str, name: &str, allowed: &[&str]) -> String {
    if ALL.contains(&name) {
        return tr!("option {name} does not apply to this command", "opsi {name} tidak berlaku untuk perintah ini");
    }
    let mut text = tr!("unknown option {word}", "opsi {word} tidak dikenal");
    if let Some(near) = nearest(name, allowed.iter().chain(GLOBAL).copied()) {
        text += &tr!(" (did you mean {near}?)", " (maksudnya {near}?)");
    }
    text
}

/// The candidate that is at most two edits away from `word`.
pub fn nearest<'a>(word: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    candidates.map(|c| (distance(word, c), c)).filter(|(d, c)| *d <= 2 && *d * 2 <= c.len()).min().map(|(_, c)| c)
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = diagonal + (ca != *cb) as usize;
            diagonal = row[j + 1];
            row[j + 1] = cost.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[b.len()]
}

/// Splits like a shell: on blanks, with quotes keeping words together.
pub fn split_words(text: &str) -> Vec<String> {
    let mut words = vec![];
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_with(String::new);
            }
            None if c.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_with(String::new).push(c),
        }
    }
    words.extend(word);
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &[&str] = &["--target", "--release", "--debug", "--cflags", "--link"];

    fn words(text: &str) -> Vec<String> {
        split_words(text)
    }

    #[test]
    fn options_before_and_after_the_file() {
        let o = parse(&words("--release a.wr --target js x --target y"), RUN, Shape::Measured).unwrap();
        assert_eq!(o.files, ["a.wr"]);
        assert_eq!((o.mode, o.target.as_deref()), (Some(Mode::Release), Some("js")));
        assert_eq!(o.args, ["x", "--target", "y"]);
        let o = parse(&words("-O --target=js a.wr -v -l file -O"), RUN, Shape::Program).unwrap();
        assert_eq!((o.mode, o.target.as_deref(), o.verbose), (Some(Mode::Release), Some("js"), false));
        assert_eq!(o.args, ["-v", "-l", "file", "-O"]);
        assert!(o.libs.is_empty());
        let o = parse(&words("a.wr --target js b.wr"), RUN, Shape::Files).unwrap();
        assert_eq!((o.files.len(), o.target.as_deref()), (2, Some("js")));
    }

    #[test]
    fn help_is_for_wear_until_the_program_starts() {
        assert!(parse(&words("--help"), RUN, Shape::Program).unwrap().help);
        assert!(parse(&words("a.wr -h"), RUN, Shape::Files).unwrap().help);
        let o = parse(&words("a.wr --help"), RUN, Shape::Program).unwrap();
        assert_eq!((o.help, o.args.len()), (false, 1));
        assert!(is_known("-lm") && is_known("--target=js") && !is_known("--help") && !is_known("--size") && !is_known("l"));
    }

    #[test]
    fn double_dash_and_unknown_options_start_program_arguments() {
        for shape in [Shape::Program, Shape::Measured] {
            let o = parse(&words("a.wr -- --release"), RUN, shape).unwrap();
            assert_eq!((o.mode, o.args.len()), (None, 1));
            let o = parse(&words("a.wr --size 3 --release"), RUN, shape).unwrap();
            assert_eq!(o.args, ["--size", "3", "--release"]);
            let o = parse(&words("-- -a.wr -- x"), RUN, shape).unwrap();
            assert_eq!((o.files, o.args), (words("-a.wr"), words("-- x")));
            assert!(parse(&words("--size a.wr"), RUN, shape).is_err());
        }
    }

    #[test]
    fn values() {
        let o = parse(&words("--cflags='-g -DX=\"a b\"' -lm -l z --target=wasm f"), RUN, Shape::Files).unwrap();
        assert_eq!(o.cflags, ["-g", "-DX=a b"]);
        assert_eq!(o.libs, ["m", "z"]);
        assert_eq!(o.target.as_deref(), Some("wasm"));
        for bad in ["--target", "--release=1 f", "--relase f"] {
            assert!(parse(&words(bad), RUN, Shape::Files).is_err(), "{bad}");
        }
    }

    #[test]
    fn suggestions() {
        assert_eq!(nearest("--relase", RUN.iter().copied()), Some("--release"));
        assert_eq!(nearest("buil", ["build", "bench"].into_iter()), Some("build"));
        assert_eq!(nearest("zzz", ["build", "bench"].into_iter()), None);
    }
}
