//! The compiled runtime and the "linker".
//!
//! The build script compiles the runtime (`runtime/c/kilat.c`) into small executables that are complete but for the
//! program. Linking is appending the code and the data of the program, filling in the addresses, and two program
//! headers that tell the system to load both at [`CODE_BASE`] and [`DATA_BASE`].
//!
//! There are two such executables. The one without any library starts several times faster than one that has
//! to load libc. [`Stub::link`] takes it unless the program uses something that only the other one has: most
//! functions of `math`, `**` of floats, local time, `http` and `game`.

mod cc;
mod elf;
mod symbols;

use crate::mir::Sym;
use crate::rt::NAMES;
use crate::{Code, Module, RelocKind, System};
use cc::{Cc, Variant};
pub use cc::{CODE_BASE, DATA_BASE};
use elf::{Image, Segment, HEADER, PT_LOAD};
use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::OnceLock;
use std::{env, fs};
use symbols::{Place, Symbols};

include!(concat!(env!("OUT_DIR"), "/stub.rs"));

const PAGE: usize = 4096;
/// Fills the gaps between functions: `int3`.
const TRAP: u8 = 0xCC;

/// The runtime for programs of this compiler.
pub struct Stub {
    /// Names of the functions of the native support code that `extern` declarations of the library use, sorted.
    /// Addresses in the images: those of `NAMES`, then those of these.
    externals: &'static [&'static str],
    full: Image,
    core: Option<Image>,
}

/// The program uses something that this variant of the runtime does not have.
struct Missing;

/// Where the functions of a program go.
struct Layout {
    funs: Vec<u32>,
    size: usize,
}

impl Layout {
    fn new(code: &[Code]) -> Layout {
        let mut size = 0;
        let place = |c: &Code| {
            let at = align(size, 16);
            size = at + c.bytes.len();
            CODE_BASE + at as u32
        };
        Layout { funs: code.iter().map(place).collect(), size }
    }
}

fn align(n: usize, to: usize) -> usize {
    (n + to - 1) & !(to - 1)
}

impl Stub {
    /// The runtime for programs of a system. `None` when this compiler was built without it, or when it is for this
    /// system, which lacks what programs with libc need.
    pub fn pick(system: System) -> Option<&'static Stub> {
        static RUNS: OnceLock<bool> = OnceLock::new();
        if system != System::Linux {
            return None;
        }
        let stub = STUB.as_ref()?;
        RUNS.get_or_init(|| stub.full.runs_here()).then_some(stub)
    }

    /// Address of a name in `rt::NAMES`.
    pub fn rt(&self, n: u16) -> u32 {
        self.full.addresses[n as usize]
    }

    /// Address of a function of the runtime or of the native support code that an `extern` declaration names.
    pub fn external(&self, name: &str) -> Option<u32> {
        let n = self.externals.binary_search(&name).ok()?;
        Some(self.full.addresses[NAMES.len() + n])
    }

    /// The finished executable.
    pub fn link(&self, m: &Module, code: &[Code]) -> Vec<u8> {
        self.link_with(m, code, false)
    }

    /// Like [`Stub::link`]; with `symbols` also a table of function names, which debuggers and profilers show.
    pub fn link_with(&self, m: &Module, code: &[Code], symbols: bool) -> Vec<u8> {
        let layout = Layout::new(code);
        let core = self.core.as_ref().and_then(|core| Some((core, self.fill(core, m, code, &layout).ok()?)));
        let (image, mut file) = core.unwrap_or_else(|| match self.fill(&self.full, m, code, &layout) {
            Ok(file) => (&self.full, file),
            Err(Missing) => unreachable!("the full variant has everything"),
        });
        if symbols {
            image.add_symbols(&mut file, m, code, &layout);
        }
        file
    }

    /// Address of a symbol in a program made of this code, for debugging.
    pub fn address_of(&self, sym: Sym, code: &[Code]) -> u32 {
        match sym {
            Sym::Fun(n) => Layout::new(code).funs[n as usize],
            Sym::Rt(n) => self.rt(n),
            Sym::Data(offset) => DATA_BASE + offset,
            Sym::Abs(address) => address,
        }
    }

    fn fill(&self, image: &Image, m: &Module, code: &[Code], layout: &Layout) -> Result<Vec<u8>, Missing> {
        let known = |n: usize| match image.addresses[n] {
            0 => Err(Missing),
            address => Ok(address),
        };
        let address = |sym| match sym {
            Sym::Fun(n) => Ok(layout.funs[n as usize]),
            Sym::Rt(n) => known(n as usize),
            Sym::Data(offset) => Ok(DATA_BASE + offset),
            // What `external` has returned is an address in the full variant.
            Sym::Abs(a) => match self.full.addresses[NAMES.len()..].iter().position(|x| *x == a) {
                Some(n) => known(NAMES.len() + n),
                None => Ok(a),
            },
        };

        let code_at = align(image.file.len(), PAGE);
        let data_at = align(code_at + layout.size, PAGE);
        let mut file = Vec::with_capacity(data_at + m.data.len());
        file.extend_from_slice(&image.file);
        file.resize(code_at, 0);
        for (c, place) in code.iter().zip(&layout.funs) {
            let at = code_at + (place - CODE_BASE) as usize;
            file.resize(at, TRAP);
            file.extend_from_slice(&c.bytes);
            for r in &c.relocs {
                let target = address(r.sym)?.wrapping_add_signed(r.add);
                let value = match r.kind {
                    RelocKind::Absolute => target,
                    RelocKind::Relative => target.wrapping_sub(place + r.at),
                };
                file[at + r.at as usize..][..4].copy_from_slice(&value.to_le_bytes());
            }
        }
        file.resize(data_at, 0);
        file.extend_from_slice(&m.data);
        for &(at, sym) in &m.pointers {
            file[data_at + at as usize..][..8].copy_from_slice(&(address(sym)? as u64).to_le_bytes());
        }

        const READ: u32 = 4;
        const WRITE: u32 = 2;
        const EXECUTE: u32 = 1;
        let parts =
            [(READ | EXECUTE, code_at, CODE_BASE, layout.size), (READ | WRITE, data_at, DATA_BASE, m.data.len())];
        for (i, (flags, at, address, size)) in parts.into_iter().enumerate() {
            let segment = Segment {
                kind: PT_LOAD,
                flags,
                offset: at as u64,
                address: address as u64,
                file_size: size as u64,
                size: size as u64,
                align: PAGE as u64,
            };
            file[image.headers + i * HEADER..][..HEADER].copy_from_slice(&segment.bytes());
        }
        Ok(file)
    }
}

impl Image {
    /// Whether this system has what programs with this runtime load at their start.
    fn runs_here(&self) -> bool {
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        {
            extern "C" {
                fn gnu_get_libc_version() -> *const std::ffi::c_char;
            }
            // SAFETY: returns a constant text.
            let version = unsafe { std::ffi::CStr::from_ptr(gnu_get_libc_version()) }.to_string_lossy();
            let mut numbers = version.split('.').map(|n| n.parse().unwrap_or(0));
            if (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0)) < self.glibc {
                return false;
            }
        }
        self.loader.is_empty() || Path::new(&*self.loader).exists()
    }

    fn add_symbols(&self, file: &mut Vec<u8>, m: &Module, code: &[Code], layout: &Layout) {
        let mut symbols = Symbols::new(&self.symbols, &self.names);
        for ((fun, c), &place) in m.funs.iter().zip(code).zip(&layout.funs) {
            symbols.add(&fun.name, 2, place, c.bytes.len());
        }
        let runtime = elf::first_loaded(&self.file);
        let program = Place { offset: align(self.file.len(), PAGE), size: layout.size };
        let parts = [
            symbols::Code {
                name: ".text",
                address: runtime.address as u32,
                place: Place { offset: runtime.offset as usize, size: runtime.file_size as usize },
            },
            symbols::Code { name: ".wear", address: CODE_BASE, place: program },
        ];
        symbols.write(file, &parts);
    }
}

// ------------------------------------------------------------ for tests

macro_rules! sources {
    ($($name:literal)*) => { [$(($name, include_str!(concat!("../../../runtime/c/", $name)))),*] };
}

impl Stub {
    /// The runtime that finds mistakes in the counting of references, see `runtime/c/kilat_check.h`. It is compiled
    /// with the C compiler of this system unless the folder `dir` has it from an earlier call.
    pub fn checked(dir: &Path) -> Result<Stub, String> {
        let sources = sources!["kilat.c" "kilat.h" "kilat_check.h" "wear_rt.c" "wear_rt.h" "wear_obj.h" "_host_native.c"
            "_process_native.c" "time_native.c" "http_native.c" "game_native.c"];
        let externals = STUB.as_ref().ok_or("this compiler was built without the built-in code generator")?.externals;
        // Another process may do the same at the same time.
        let work = dir.join(format!("kilat-{}", std::process::id()));
        fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
        let result = (|| {
            let commands = [env::var("CC").unwrap_or_default(), "cc".into(), "clang".into(), "gcc".into()];
            let cc = Cc::find(&commands, &work).ok_or("there is no C compiler")?;
            let write = |name: &str, text: &str| fs::write(work.join(name), text).map_err(|e| format!("{name}: {e}"));
            let table = cc::source(Path::new(""), NAMES.iter().chain(externals).map(|name| Some(*name)));
            let mut hash = DefaultHasher::new();
            (sources, &table, cc.options(Variant::Checked)).hash(&mut hash);
            let finished = dir.join(format!("kilat-checked-{:016x}", hash.finish()));
            if !finished.exists() {
                for (name, text) in sources {
                    write(name, text)?;
                }
                write("checked.c", &table)?;
                let program = work.join("checked");
                cc.compile(Variant::Checked, &work.join("checked.c"), &program)?;
                fs::rename(program, &finished).map_err(|e| e.to_string())?;
            }
            let file = fs::read(&finished).map_err(|e| format!("{}: {e}", finished.display()))?;
            Ok(Stub { externals, full: elf::cut(file, CODE_BASE as u64)?, core: None })
        })();
        let _ = fs::remove_dir_all(&work);
        result
    }

    /// The function that contains an address, as `name+0x12`. For the messages of the checked variant.
    pub fn function_at(&self, address: u32, m: &Module, code: &[Code]) -> Option<String> {
        let layout = Layout::new(code);
        let of_program =
            m.funs.iter().zip(code).zip(&layout.funs).map(|((f, c), a)| (f.name.as_bytes(), *a, c.bytes.len()));
        let of_runtime = symbols::entries(&self.full.symbols, &self.full.names);
        let inside = |&(_, start, size): &(&[u8], u32, usize)| {
            (start as usize..start as usize + size).contains(&(address as usize))
        };
        let (name, start, _) = of_program.chain(of_runtime).find(inside)?;
        Some(format!("{}+{:#x}", String::from_utf8_lossy(name), address - start))
    }
}
