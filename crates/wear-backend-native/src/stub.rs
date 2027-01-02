//! The compiled runtime and the "linker".
//!
//! The build script compiles the runtime (`runtime/c/kilat.c`) into small executables that are complete but for the
//! program. Linking is appending the data and the code of the program, filling in the addresses, and two headers that
//! tell the system to load both: the data at [`DATA_BASE`], the code behind it.
//!
//! There are two such executables for each system. The one without any library starts several times faster than one
//! that has to load libc. [`Stub::link`] takes it unless the program uses something that only the other one has: most
//! functions of `math`, `**` of floats, local time, `http` and `game`.
//!
//! [`elf`] and [`pe`] know the two kinds of executables.

mod cc;
mod elf;
#[allow(dead_code)] // only the build script makes images for Windows
mod pe;
mod symbols;
#[cfg(test)]
mod tests;

use crate::mir::Sym;
use crate::rt::NAMES;
use crate::{Code, Module, RelocKind, System};
pub use cc::DATA_BASE;
use cc::{Cc, Variant};
use elf::{Image, Part};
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

/// The runtime for programs of a system.
pub struct Stub {
    system: System,
    /// Names of the functions of the native support code that `extern` declarations of the library use, sorted.
    /// Addresses in the images: those of `NAMES`, then those of these.
    externals: &'static [&'static str],
    /// The one that has the most.
    full: Image,
    core: Option<Image>,
}

/// The program uses something that this variant of the runtime does not have.
struct Missing;

/// Where the functions of a program go.
struct Layout {
    funs: Vec<u32>,
    /// Address of the first one.
    base: u32,
    size: usize,
}

impl Layout {
    fn new(m: &Module, code: &[Code]) -> Layout {
        let base = (DATA_BASE as usize + m.data.len()).next_multiple_of(PAGE) as u32;
        let mut size = 0usize;
        let place = |c: &Code| {
            let at = size.next_multiple_of(16);
            size = at + c.bytes.len();
            base + at as u32
        };
        Layout { funs: code.iter().map(place).collect(), base, size }
    }
}

impl Stub {
    /// The runtime for programs of a system. `None` when this compiler was built without it, or when it is for this
    /// system, which lacks what programs with libc need.
    pub fn pick(system: System) -> Option<&'static Stub> {
        static RUNS: OnceLock<bool> = OnceLock::new();
        let stub = match system {
            System::Linux => LINUX.as_ref()?,
            System::Windows => return WINDOWS.as_ref(),
        };
        RUNS.get_or_init(|| stub.full.runs_here()).then_some(stub)
    }

    /// Address of a name in `rt::NAMES`.
    pub fn rt(&self, n: u16) -> u32 {
        self.full.addresses[n as usize]
    }

    /// Address of a function of the runtime or of the native support code that an `extern` declaration names.
    pub fn external(&self, name: &str) -> Option<u32> {
        let n = self.externals.binary_search(&name).ok()?;
        Some(self.full.addresses[NAMES.len() + n]).filter(|a| *a != 0)
    }

    /// The finished executable. `None` if the program uses something that this runtime does not have.
    pub fn link(&self, m: &Module, code: &[Code]) -> Option<Vec<u8>> {
        self.link_with(m, code, false)
    }

    /// Like [`Stub::link`]; with `symbols` also a table of function names, which debuggers and profilers on Linux show.
    pub fn link_with(&self, m: &Module, code: &[Code], symbols: bool) -> Option<Vec<u8>> {
        let layout = Layout::new(m, code);
        let images = self.core.iter().chain([&self.full]);
        let (image, mut file) =
            images.into_iter().find_map(|image| Some((image, self.fill(image, m, code, &layout).ok()?)))?;
        if symbols && self.system == System::Linux {
            image.add_symbols(&mut file, m, code, &layout);
        }
        Some(file)
    }

    /// Address of a symbol in this program, for debugging.
    pub fn address_of(&self, sym: Sym, m: &Module, code: &[Code]) -> u32 {
        match sym {
            Sym::Fun(n) => Layout::new(m, code).funs[n as usize],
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

        // Linux maps whole pages of the file.
        let block = if self.system == System::Linux { PAGE } else { pe::BLOCK };
        let data_at = image.file.len().next_multiple_of(block);
        let code_at = (data_at + m.data.len()).next_multiple_of(block);
        let mut file = Vec::with_capacity(code_at + layout.size + block);
        file.extend_from_slice(&image.file);
        file.resize(data_at, 0);
        file.extend_from_slice(&m.data);
        for &(at, sym) in &m.pointers {
            file[data_at + at as usize..][..8].copy_from_slice(&(address(sym)? as u64).to_le_bytes());
        }
        file.resize(code_at, 0);
        for (c, place) in code.iter().zip(&layout.funs) {
            let at = code_at + (place - layout.base) as usize;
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

        let data = Part { offset: data_at, address: DATA_BASE, size: m.data.len() };
        let code = Part { offset: code_at, address: layout.base, size: layout.size };
        match self.system {
            System::Linux => elf::finish(&mut file, image.headers, &data, &code),
            System::Windows => {
                file.resize(file.len().next_multiple_of(block), 0);
                pe::finish(&mut file, image.headers, &data, &code);
            }
        }
        Ok(file)
    }
}

impl Image {
    /// Whether this system has what programs with this runtime load at their start.
    fn runs_here(&self) -> bool {
        let old = glibc().is_some_and(|version| version < self.glibc);
        !old && (self.loader.is_empty() || Path::new(&*self.loader).exists())
    }

    fn add_symbols(&self, file: &mut Vec<u8>, m: &Module, code: &[Code], layout: &Layout) {
        let mut symbols = Symbols::new(&self.symbols, &self.names);
        for ((fun, c), &place) in m.funs.iter().zip(code).zip(&layout.funs) {
            symbols.add(&fun.name, 2, place, c.bytes.len());
        }
        let runtime = elf::first_loaded(&self.file);
        let data_at = self.file.len().next_multiple_of(PAGE);
        let program = Place { offset: data_at + (layout.base - DATA_BASE) as usize, size: layout.size };
        let parts = [
            symbols::Code {
                name: ".text",
                address: runtime.address as u32,
                place: Place { offset: runtime.offset as usize, size: runtime.file_size as usize },
            },
            symbols::Code { name: ".wear", address: layout.base, place: program },
        ];
        symbols.write(file, &parts);
    }
}

/// The version of glibc here. `None` if this compiler does not use it.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn glibc() -> Option<(u32, u32)> {
    extern "C" {
        fn gnu_get_libc_version() -> *const std::ffi::c_char;
    }
    // SAFETY: returns a constant text.
    let version = unsafe { std::ffi::CStr::from_ptr(gnu_get_libc_version()) }.to_string_lossy();
    let (major, rest) = version.split_once('.')?;
    Some((major.parse().ok()?, rest.split('.').next()?.parse().ok()?))
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn glibc() -> Option<(u32, u32)> {
    None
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
        let externals = LINUX.as_ref().ok_or("this compiler was built without the built-in code generator")?.externals;
        // Another process may do the same at the same time.
        let work = dir.join(format!("kilat-{}", std::process::id()));
        fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
        let result = (|| {
            let words = |text: &str| text.split_whitespace().map(String::from).collect();
            let commands = [&env::var("CC").unwrap_or_default(), "cc", "clang", "gcc"].map(words);
            let cc = Cc::find(&commands, false, &work).ok_or("there is no C compiler")?;
            let write = |name: &str, text: &str| fs::write(work.join(name), text).map_err(|e| format!("{name}: {e}"));
            let names = NAMES.iter().chain(externals).map(|name| Some(*name));
            let table = cc::source(Variant::Checked, Path::new(""), names);
            let mut hash = DefaultHasher::new();
            (sources, &table, cc.options(Variant::Checked, &work)).hash(&mut hash);
            let finished = dir.join(format!("kilat-checked-{:016x}", hash.finish()));
            if !finished.exists() {
                for (name, text) in sources {
                    write(name, text)?;
                }
                write("checked.c", &table)?;
                let program = work.join("checked");
                cc.compile(Variant::Checked, &work, &work.join("checked.c"), &program)?;
                fs::rename(program, &finished).map_err(|e| e.to_string())?;
            }
            let file = fs::read(&finished).map_err(|e| format!("{}: {e}", finished.display()))?;
            Ok(Stub { system: System::Linux, externals, full: elf::cut(file, DATA_BASE)?, core: None })
        })();
        let _ = fs::remove_dir_all(&work);
        result
    }

    /// The function that contains an address, as `name+0x12`. For the messages of the checked variant.
    pub fn function_at(&self, address: u32, m: &Module, code: &[Code]) -> Option<String> {
        let layout = Layout::new(m, code);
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
