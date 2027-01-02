//! A very small runtime for Windows, compiled with every C compiler that there is. The real one goes through the first
//! of them only.
//!
//! Without a C compiler these tests do nothing. They run the programs on Windows, and elsewhere if `WINEPREFIX` says
//! where Wine has its files.

use super::*;
use crate::mir::Fun;
use crate::Reloc;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const RUNTIME: &str = r#"
#include <stddef.h>
#define WRK_DATA_BASE 0x800000
#define WINDOWS __attribute__((ms_abi))

const char wrk_import_names[] =
    "kernel32.dll\0" "GetStdHandle\0" "WriteFile\0" "ExitProcess\0" "\0"
    "advapi32.dll\0" "GetUserNameA\0" "\0";
void *wrk_import_table[6] = {(void *)1};

typedef struct { int (*run)(int); const char *text; } program;
static const program *const loaded = (const program *)WRK_DATA_BASE;
static char zero[100000];

__attribute__((noinline)) int add(int a, int b) { return a + b + zero[a]; }

WINDOWS void _start(void) {
    WINDOWS void *(*handle)(int) = wrk_import_table[0];
    WINDOWS int (*write)(void *, const void *, int, int *, void *) = wrk_import_table[1];
    WINDOWS void (*leave)(int) = wrk_import_table[2];
    int n = 0;
    while (loaded->text[n]) n++;
    write(handle(-11), loaded->text, n, &n, NULL);
    leave(wrk_import_table[3] || !wrk_import_table[4] || wrk_import_table[5] ? 99 : loaded->run(40));
}
"#;

/// Programs that can compile the runtime. What does not exist here is left out.
fn compilers(dir: &Path) -> Vec<Cc> {
    let all = ["gcc", "clang", "clang -fuse-ld=lld", "clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld"];
    let words = |text: &str| vec![text.split(' ').map(String::from).collect()];
    all.iter().filter_map(|text| Cc::find(&words(text), true, dir)).collect()
}

/// An empty folder for a test.
fn folder(name: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!("wear-kilat-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("there is a folder for temporary files");
    dir
}

/// The runtime as the build script makes it.
fn small_stub(cc: &Cc, dir: &Path) -> Stub {
    fs::write(dir.join("kilat.c"), RUNTIME).expect("the folder is writable");
    let (source, program) = (dir.join("source.c"), dir.join("program"));
    let names = [Some("add"), None].into_iter();
    fs::write(&source, cc::source(Variant::Windows, dir, names)).expect("the folder is writable");
    cc.compile(Variant::Windows, dir, &source, &program).unwrap_or_else(|e| panic!("{e}"));
    let file = fs::read(&program).expect("the C compiler has written it");
    let full = pe::cut(&file, DATA_BASE).unwrap_or_else(|e| panic!("{cc:?}: {e}"));
    Stub { system: System::Windows, externals: &[], full, core: None }
}

/// Prints a text that has `size` bytes more than needed behind it, and ends with the code 42.
fn program(size: usize) -> (Module, Vec<Code>) {
    let mut data = vec![0; 16];
    data.extend_from_slice(b"Halo dari Kilat\n\0");
    data.resize(data.len() + size, 0);
    let (run, text) = (Sym::Fun(0), Sym::Data(16));
    let module =
        Module { funs: vec![Fun::default()], data, pointers: vec![(0, run), (8, text)], quiet: false };
    // mov esi, 2; jmp add
    let bytes = vec![0xBE, 2, 0, 0, 0, 0xE9, 0, 0, 0, 0];
    let jump = Reloc { at: 6, sym: Sym::Rt(0), add: -4, kind: RelocKind::Relative };
    (module, vec![Code { bytes, relocs: vec![jump] }])
}

fn word(file: &[u8], at: usize) -> usize {
    u32::from_le_bytes([file[at], file[at + 1], file[at + 2], file[at + 3]]) as usize
}

fn half(file: &[u8], at: usize) -> usize {
    word(file, at) & 0xFFFF
}

/// Name, address, size in memory, place and size in the file.
type Section = (String, usize, usize, usize, usize);

/// The sections, when all rules are kept that the loader of Windows insists on.
fn sections(file: &[u8]) -> Vec<Section> {
    let signature = word(file, 60);
    assert_eq!((&file[..2], &file[signature..signature + 4]), (&b"MZ"[..], &b"PE\0\0"[..]));
    let (count, optional) = (half(file, signature + 6), signature + 24);
    let table = optional + half(file, signature + 20);
    let headers = word(file, optional + 60);
    assert!(table + 40 * count <= headers && headers % 512 == 0, "{headers}");
    let section = |h: &[u8]| {
        let name = String::from_utf8_lossy(&h[..8]).trim_end_matches('\0').to_string();
        (name, word(h, 12), word(h, 8), word(h, 20), word(h, 16))
    };
    let all: Vec<Section> = file[table..].chunks(40).take(count).map(section).collect();
    let (mut address, mut place) = (4096, headers);
    for (name, at, size, offset, in_file) in &all {
        assert_eq!((*at, *offset), (address, place), "{name} in {all:x?}");
        assert!(*size > 0 && in_file % 512 == 0, "{name} in {all:x?}");
        address = (at + size).next_multiple_of(4096);
        place = offset + in_file;
    }
    assert_eq!((word(file, optional + 56), file.len()), (address, place), "{all:x?}");
    all
}

/// The bytes at a distance from the start of the image.
fn at<'a>(file: &'a [u8], sections: &[Section], address: usize) -> &'a [u8] {
    let inside = |s: &&Section| (s.1..s.1 + s.4).contains(&address);
    let (_, start, _, offset, _) = sections.iter().find(inside).expect("the file has it");
    &file[offset + address - start..]
}

fn text(bytes: &[u8]) -> String {
    bytes.iter().take_while(|b| **b != 0).map(|b| *b as char).collect()
}

/// What the system shall look up: library and function, in the order of the table of addresses.
fn imports(file: &[u8], sections: &[Section]) -> Vec<(String, String)> {
    let directory = word(file, word(file, 60) + 24 + 120);
    let mut all = vec![];
    for description in at(file, sections, directory).chunks(20).take_while(|d| word(d, 12) != 0) {
        let library = text(at(file, sections, word(description, 12)));
        let list = at(file, sections, word(description, 0));
        let table = at(file, sections, word(description, 16));
        for (name, place) in list.chunks(8).zip(table.chunks(8)).take_while(|(name, _)| word(name, 0) != 0) {
            assert_eq!(name, place);
            all.push((library.clone(), text(&at(file, sections, word(name, 0))[2..])));
        }
    }
    all
}

/// Exit code and output of a program for Windows. `None` if we do not know how to run it.
fn run(file: &[u8], path: &Path) -> Option<(Option<i32>, String)> {
    let mut command = Command::new(if cfg!(windows) { path.as_os_str() } else { "wine".as_ref() });
    if !cfg!(windows) {
        env::var_os("WINEPREFIX")?;
        command.arg(path).env("WINEDEBUG", "-all");
    }
    let output = path.with_extension("out");
    fs::write(path, file).expect("the folder is writable");
    // Not a pipe: the services that Wine starts with its first program would keep it open.
    let to = fs::File::create(&output).expect("the folder is writable");
    let status = command.stdout(to).stderr(Stdio::null()).status().expect("there is a Wine if it has a folder");
    Some((status.code(), fs::read_to_string(output).expect("it is a text")))
}

#[test]
fn programs_for_windows() {
    let dir = folder("windows");
    for (i, cc) in compilers(&dir).into_iter().enumerate() {
        let stub = small_stub(&cc, &dir);
        let mut last = vec![];
        for size in [0, 479, 10_000, 480] {
            let (module, code) = program(size);
            let file = stub.link(&module, &code).expect("the runtime has everything");
            let all = sections(&file);
            let program = &all[all.len() - 3..];
            assert_eq!([&program[0].0, &program[1].0, &program[2].0], [".idata", ".weard", ".wear"]);
            assert_eq!(program[1].1 + 0x40_0000, DATA_BASE as usize);
            let expected = [
                ("kernel32.dll", "GetStdHandle"),
                ("kernel32.dll", "WriteFile"),
                ("kernel32.dll", "ExitProcess"),
                ("advapi32.dll", "GetUserNameA"),
            ];
            assert_eq!(imports(&file, &all), expected.map(|(a, b)| (a.to_string(), b.to_string())));
            last = file;
        }
        if let Some(result) = run(&last, &dir.join(format!("program{i}.exe"))) {
            assert_eq!(result, (Some(42), "Halo dari Kilat\n".to_string()), "{cc:?}");
        }
    }
    // A scanner for viruses may still look at a program.
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn says_what_is_missing() {
    let dir = folder("missing");
    for cc in compilers(&dir) {
        let stub = small_stub(&cc, &dir);
        let (module, mut code) = program(0);
        code[0].relocs[0].sym = Sym::Rt(1);
        assert_eq!(stub.link(&module, &code), None);
    }
    fs::remove_dir_all(dir).expect("it is our folder");
}
