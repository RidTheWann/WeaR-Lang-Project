// Runs WeaR programs that were compiled to WebAssembly: Node, Deno, Bun, browsers and workers.
//
//   const app = await instantiate(source, options);
//   app.run();               // runs the program, returns its exit status
//   app.exports.add(1, 2);   // functions that the program exports (after run)
//
// `source` is a URL (also file: and data:), a Response, a WebAssembly.Module or the bytes, or a promise of
// one of these. Options, all optional:
//   glue      object described in docs/spec/WASM_GLUE.md, produced by the compiler
//   rt        value handed to glue.imports
//   args      list of program arguments (default: the command line)
//   env       object with the environment variables (default: those of the process)
//   write     (fd, text) => void, receives all output; fd is 1 or 2
//   readLine  () => string | null, supplies the standard input
//   library   true: exit and panics never end the process, they are thrown as WearPanic
// Pages can define globalThis.__wear_write, __wear_read and __wear_exit(code) instead, exactly as for programs
// compiled to JavaScript.
//
// A tool that embeds this text into another module may drop the last line (the export).

// Where a file system and a process exist. Deno and Bun offer the same modules as Node.
const wear_is_server =
  (typeof process === "object" && typeof process?.versions?.node === "string") || typeof Deno === "object";

// Bundlers for browsers must not try to resolve these modules.
const wear_builtin = async (name) =>
  globalThis.process?.getBuiltinModule?.(name) ?? (await import(/* @vite-ignore */ /* webpackIgnore: true */ name));

// Ends a program that called exit(), and reports panics to users of a library.
class WearPanic extends Error {
  constructor(message, code) {
    super(message);
    this.code = code;
  }
}
WearPanic.prototype.name = "WearPanic";

function wear_pause(milliseconds) {
  try {
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, milliseconds);
  } catch {
    // The main thread of a page may not block.
  }
}

async function wear_compile(source, fs) {
  source = await source;
  if (source instanceof WebAssembly.Module) return source;
  if (source instanceof ArrayBuffer || ArrayBuffer.isView(source)) return WebAssembly.compile(source);
  if (typeof Response === "function" && source instanceof Response) return wear_from_response(source);
  const url = String(source);
  const inline = /^data:[^,]*;base64,/.exec(url);
  if (inline) { // decoded here, because a content security policy may forbid to fetch it
    const text = url.slice(inline[0].length);
    if (typeof Buffer === "function") return WebAssembly.compile(Buffer.from(text, "base64"));
    const raw = atob(text), bytes = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
    return WebAssembly.compile(bytes);
  }
  if (fs && !/^(https?|blob|data):/.test(url)) {
    return WebAssembly.compile(fs.readFileSync(url.startsWith("file:") ? new URL(url) : url));
  }
  return wear_from_response(await fetch(source));
}

async function wear_from_response(response) {
  if (!response.ok) throw new Error(`cannot load ${response.url}: ${response.status} ${response.statusText}`);
  // Servers that do not know the type of .wasm files are common.
  if (WebAssembly.compileStreaming && /^application\/wasm\b/.test(response.headers.get("content-type") ?? "")) {
    return WebAssembly.compileStreaming(response);
  }
  return WebAssembly.compile(await response.arrayBuffer());
}

async function wear_instantiate(source, options = {}) {
  const fs = wear_is_server ? await wear_builtin("node:fs") : null;
  const tty = wear_is_server ? await wear_builtin("node:tty") : null;
  const proc = globalThis.process ?? null;
  // Ends the process, if there is one that belongs to the program.
  const quit = (code) => {
    if (!fs || options.library) return;
    if (proc) proc.exit(code);
    globalThis.Deno?.exit(code);
  };
  const glue = options.glue ?? { imports: () => ({}), exports: {} };
  const module = await wear_compile(source, fs);

  let wasm, memory, stack; // exports of the module
  let stackTop = 0;
  let depth = 0;           // of calls into the module
  let dead = null;         // set when the program ended

  // ------------------------------------------------------------ memory, text

  const encoder = new TextEncoder();
  const decoder = new TextDecoder("utf-8", { ignoreBOM: true });
  let bytes = new Uint8Array(0), view = new DataView(new ArrayBuffer(0));
  const refresh = () => { // the views become useless when the memory grows
    if (bytes.buffer !== memory.buffer) {
      bytes = new Uint8Array(memory.buffer);
      view = new DataView(memory.buffer);
    }
  };
  const getText = (p, n) => {
    refresh();
    p >>>= 0;
    if (n < 24) { // much faster than the decoder, which only pays off for longer text
      let s = "", i = 0;
      for (; i < n; i++) {
        const c = bytes[p + i];
        if (c > 127) break;
        s += String.fromCharCode(c);
      }
      if (i === n) return s;
    }
    return decoder.decode(bytes.subarray(p, p + n));
  };
  const getStr = (s) => {
    refresh();
    return getText(s + 20, view.getInt32((s >>> 0) + 8, true));
  };
  const makeStr = (value) => {
    const data = encoder.encode(String(value)), p = wasm.wr_buf_alloc(data.length);
    refresh();
    bytes.set(data, p >>> 0);
    return wasm.wr_str_make(p, data.length);
  };

  // ------------------------------------------------------------------ output

  const partial = ["", "", ""]; // consoles of browsers only know whole lines
  let lastError = "";           // for the message of a WearPanic
  const writeText = (fd, text) => {
    const hook = options.write ?? globalThis.__wear_write;
    if (typeof hook === "function") {
      hook(fd, text);
      return;
    }
    const lines = (partial[fd] + text).split("\n");
    partial[fd] = lines.pop();
    if (lines.length) (fd === 2 ? console.error : console.log)(lines.join("\n"));
  };
  const endLines = () => {
    if (options.write ?? globalThis.__wear_write ?? fs) return;
    for (const fd of [1, 2]) if (partial[fd] !== "") writeText(fd, "\n");
  };
  const writeBytes = (fd, data) => {
    for (let done = 0; done < data.length;) {
      try {
        done += fs.writeSync(fd, data, done);
      } catch (e) {
        if (e.code === "EAGAIN") wear_pause(1); // the other end of a non-blocking pipe is slow
        else {
          if (e.code === "EPIPE") quit(141); // nobody reads any more: stop like other tools
          throw e;
        }
      }
    }
  };
  const write = (fd, p, n) => {
    if (fd === 2) lastError = (lastError + getText(p, n)).slice(-4000);
    if (fs && !(options.write ?? globalThis.__wear_write)) {
      refresh();
      writeBytes(fd, bytes.subarray(p >>> 0, (p >>> 0) + n));
    } else {
      writeText(fd, getText(p, n));
    }
  };
  const flush = () => wasm.wr_rt_flush?.();

  // ------------------------------------------------------------------- input

  let input = new Uint8Array(65536), inLow = 0, inHigh = 0, inEnd = false;
  const fill = () => { // moves the unread bytes to the front and reads more after them
    const rest = input.subarray(inLow, inHigh);
    if (rest.length * 2 > input.length) input = new Uint8Array(input.length * 2);
    input.set(rest);
    inLow = 0;
    inHigh = rest.length;
    for (;;) {
      try {
        const n = fs.readSync(0, input, inHigh, input.length - inHigh, null);
        inHigh += n;
        inEnd = n === 0;
        return;
      } catch (e) {
        if (e.code !== "EAGAIN") { // Windows reports the end as an error; a closed input is empty as well
          inEnd = true;
          return;
        }
        wear_pause(10);
      }
    }
  };
  const readLine = (keep) => { // Uint8Array, string or null; keep: with the line break
    const whole = (line) => line == null ? null : keep ? `${line}\n` : line;
    const hook = options.readLine ?? globalThis.__wear_read;
    if (typeof hook === "function") return whole(hook());
    if (!fs) {
      if (typeof prompt !== "function") return null;
      const line = prompt(partial[1]);
      writeText(1, `${line ?? ""}\n`);
      return whole(line);
    }
    for (let from = inLow; ;) {
      const end = input.subarray(0, inHigh).indexOf(10, from);
      if (end >= 0 || inEnd) {
        if (end < 0 && inLow === inHigh) return null;
        const start = inLow;
        let stop = end < 0 ? inHigh : end;
        inLow = end < 0 ? inHigh : end + 1;
        if (end >= 0 && stop > start && input[stop - 1] === 13) stop--;
        if (keep && end >= 0) input[stop++] = 10; // over the line break
        return input.slice(start, stop);
      }
      from = inHigh - inLow;
      fill();
    }
  };

  // -------------------------------------------------- the host of wear_rt.c

  // Text for the program waits here until it was given room: see wr_host_take.
  let pending = new Uint8Array(0);
  const give = (data) => {
    if (data === null || data === undefined) return -1;
    pending = typeof data === "string" ? encoder.encode(data) : data;
    return pending.length;
  };
  const attempt = (action, failure) => { // file operations report every problem in the same way
    try {
      return action();
    } catch (e) {
      fileError = e?.code === undefined && !fs ? 95 : belowFile(e) ? 20 : errnos[e?.code] ?? 22;
      return failure;
    }
  };
  // Windows finds nothing at `a.txt/b`; other systems say that `a.txt` is not a folder.
  const belowFile = (e) => {
    if (e?.code !== "ENOENT" || !e.path || proc?.platform !== "win32") return false;
    for (let at = e.path; (at = at.replace(/[\\/][^\\/]*$/, "")) !== "";) {
      const found = fs.statSync(at, { throwIfNoEntry: false });
      if (found || !/[\\/]/.test(at)) return found?.isFile() ?? false;
    }
    return false;
  };
  // The numbers of Linux. Browsers have no files.
  let fileError = 0;
  const errnos = {
    EPERM: 1, ENOENT: 2, EIO: 5, EBADF: 9, EAGAIN: 11, ENOMEM: 12, EACCES: 13, EBUSY: 16, EEXIST: 17, EXDEV: 18, ENOTDIR: 20,
    EISDIR: 21, EINVAL: 22, EMFILE: 24, EFBIG: 27, ENOSPC: 28, EROFS: 30, EPIPE: 32, ENAMETOOLONG: 36, ENOTEMPTY: 39,
    ELOOP: 40, ENOTSUP: 95,
  };
  const args = () => options.args ?? (wear_is_server ? globalThis.Deno?.args ?? proc.argv.slice(2) : []);
  const env = () => options.env ?? attempt(() => proc?.env, null) ?? {};
  const listDir = (path) => {
    const names = fs.readdirSync(path).map((name) => encoder.encode(name));
    names.sort((a, b) => {
      let i = 0;
      while (i < a.length && a[i] === b[i]) i++;
      return i === a.length || i === b.length ? a.length - b.length : a[i] - b[i];
    });
    const all = new Uint8Array(names.reduce((sum, name) => sum + name.length + 1, 0));
    let at = 0;
    for (const name of names) {
      all.set(name, at);
      at += name.length + 1;
    }
    return names.length ? all.subarray(0, at - 1) : all;
  };

  const exit = (code) => {
    quit(code);
    dead = new WearPanic(lastError.slice(Math.max(lastError.lastIndexOf("panic: "), lastError.lastIndexOf("error: "), 0)).trim()
      || `exit(${code})`, code);
    throw dead;
  };

  const host = {
    wr_host_write: write,
    wr_host_exit: exit,
    // Decides whether every line is shown at once or output is collected.
    wr_host_is_terminal: (fd) => +(tty !== null && !(options.write ?? globalThis.__wear_write) && tty.isatty(fd)),
    wr_host_take(p) {
      refresh();
      bytes.set(pending, p >>> 0);
      pending = new Uint8Array(0);
    },
    wr_host_read_line: (keep) => give(readLine(keep)),
    wr_host_file_error: () => fileError,
    wr_host_read_file: (p, n) => attempt(() => give(fs.readFileSync(getText(p, n))), -1),
    wr_host_write_file: (p, n, q, m, how) => attempt(() => {
      fs.writeFileSync(getText(p, n), bytes.slice(q >>> 0, (q >>> 0) + m), { flag: ["w", "a", "wx"][how] });
      return 1;
    }, 0),
    wr_host_file_exists: (p, n) => attempt(() => +fs.existsSync(getText(p, n)), 0),
    wr_host_remove_file: (p, n) => attempt(() => (fs.unlinkSync(getText(p, n)), 1), 0),
    wr_host_make_dir: (p, n) => attempt(() => (fs.mkdirSync(getText(p, n), { recursive: true }), 1), 0),
    wr_host_list_dir: (p, n) => attempt(() => give(listDir(getText(p, n))), -1),
    wr_host_arg_count: () => args().length,
    wr_host_arg: (i) => give(String(args()[i] ?? "")),
    wr_host_env: (p, n) => attempt(() => {
      const name = getText(p, n), all = env();
      return Object.hasOwn(all, name) ? give(String(all[name])) : -1;
    }, -1),
    wr_host_time_now: () => (performance.timeOrigin + performance.now()) / 1000,
    wr_host_time_mono: () => performance.now() / 1000,
    wr_host_sleep(seconds) {
      if (fs) wear_pause(seconds * 1000);
    },
    wr_host_entropy: () => crypto.getRandomValues(new Int32Array(1))[0],
    // C and JavaScript disagree about 1 ** nan and (-1) ** inf.
    wr_host_pow: (x, y) => x === 1 || (x === -1 && (y === Infinity || y === -Infinity)) ? 1 : x ** y,
  };
  for (const name of ["sin", "cos", "tan", "asin", "acos", "atan", "sinh", "cosh", "tanh", "exp", "log", "log2", "log10", "atan2"]) {
    host[`wr_host_${name}`] = Math[name];
  }

  // ----------------------------------------------- entering, leaving, failing

  // Errors that may have stopped the program in the middle of an operation. All others come from foreign
  // functions; they leave the program intact, and its other callbacks may go on.
  const isTrap = (e) => e instanceof WebAssembly.RuntimeError || /call stack|too much recursion/i.test(String(e?.message));

  const describe = (e) => {
    const text = String(e?.message ?? e);
    if (e instanceof WebAssembly.RuntimeError) {
      // With the linker option --stack-first an overflow of the C stack ends below address 0.
      const overflow = stack !== undefined && (stack.value > stackTop || stack.value < 1024);
      if (!overflow && !/call stack|too much recursion/i.test(text)) return `WebAssembly trap: ${text}`;
    }
    return isTrap(e) ? "stack overflow (infinite recursion?)" : `JavaScript error: ${e}`;
  };

  // Every call from JavaScript into the program goes through here.
  let thrown = null, reason = ""; // the error on its way out and what it means
  const enter = (call) => {
    if (dead) {
      if (options.library) throw dead;
      return undefined; // an event that comes after the end of the program
    }
    const sp = stack?.value;
    depth++;
    try {
      return call();
    } catch (e) {
      if (e !== thrown) {
        thrown = e;
        reason = describe(e);
      }
      if (stack) stack.value = sp; // a trap leaves it behind
      // The outermost call reports, after all frames of the program are gone.
      if (depth > 1) throw e;
      return crash(e);
    } finally {
      if (--depth === 0 && !dead) flush();
    }
  };

  const crash = (e) => {
    if (e !== dead) {
      attempt(flush);
      if (!options.library) {
        const line = `panic: ${reason}\n`;
        if (fs && !(options.write ?? globalThis.__wear_write)) writeBytes(2, encoder.encode(line));
        else writeText(2, line);
      }
      const problem = new WearPanic(reason, 101);
      if (e?.stack) problem.stack = e.stack;
      if (isTrap(e)) dead = problem;
      if (options.library) throw problem;
      quit(101);
      endLines();
      globalThis.__wear_exit?.(101);
      return 101;
    }
    if (options.library) throw dead;
    endLines();
    globalThis.__wear_exit?.(dead.code);
    return dead.code;
  };

  // ------------------------------------------- values that cross the border

  // JavaScript values that the program holds: it only sees their index.
  const handles = [undefined], freeHandles = [];
  const newHandle = (value) => {
    const h = freeHandles.pop() ?? handles.length;
    handles[h] = value;
    return h;
  };
  const dropHandle = (h) => {
    handles[h] = undefined;
    freeHandles.push(h);
  };

  // WeaR functions that JavaScript holds. The same function always becomes the same JavaScript
  // function, which removeEventListener needs.
  const closures = new Map();
  const finalizer = new FinalizationRegistry(({ p, ref }) => {
    if (closures.get(p) === ref) closures.delete(p);
    if (!dead) enter(() => wasm.wr_closure_drop(p));
  });
  const makeClosure = (p, kind) => {
    const known = closures.get(p)?.deref();
    if (known) {
      wasm.wr_closure_drop(p); // the first wrapper already has a reference
      return known;
    }
    const f = wrapCall((...raw) => wasm[kind.call](p, ...raw), kind.fn, kind.ret);
    const ref = new WeakRef(f);
    closures.set(p, ref);
    finalizer.register(f, { p, ref });
    return f;
  };

  const same = (x) => x;
  const toI64 = (x) => {
    if (typeof x === "bigint") return x;
    x = Math.trunc(Number(x));
    return x - x === 0 ? BigInt(x) : 0n;
  };
  // Conversion of a value that comes from the program (parameters of imports)...
  const reader = (kind) => {
    if (typeof kind === "object") return (p) => makeClosure(p, kind);
    switch (kind) {
      case "i64": return Number;
      case "u64": return (x) => Number(BigInt.asUintN(64, x));
      case "u8": case "u16": case "u32": return (x) => x >>> 0;
      case "bool": return (x) => x !== 0;
      case "str": return getStr;
      case "jsval": return (h) => handles[h];
      case "void": return () => undefined;
      default: return same;
    }
  };
  // ... and of one that goes to it.
  const writer = (kind) => {
    switch (kind) {
      case "i64": case "u64": return toI64;
      case "f64": case "f32": return Number;
      case "bool": return (x) => (x ? 1 : 0);
      case "str": return makeStr;
      case "jsval": return newHandle;
      case "void": return () => undefined;
      default: return (x) => Number(x); // small integers: the engine applies ToInt32
    }
  };
  // Results of exports and callbacks are owned by JavaScript.
  const owner = (kind) => {
    if (kind === "str") {
      return (s) => {
        const text = getStr(s);
        wasm.wr_str_drop(s);
        return text;
      };
    }
    if (kind === "jsval") {
      return (h) => {
        const value = handles[h];
        dropHandle(h);
        return value;
      };
    }
    return reader(kind);
  };

  // JavaScript function that calls the wasm function `call`.
  const wrapCall = (call, params, ret) => {
    const convert = params.map(writer), result = owner(ret);
    const strings = params.flatMap((kind, i) => (kind === "str" ? [i] : []));
    return (...values) => enter(() => {
      const raw = convert.map((f, i) => f(values[i]));
      const drop = () => strings.forEach((i) => wasm.wr_str_drop(raw[i]));
      let value;
      try {
        value = result(call(...raw));
      } catch (e) {
        if (e !== dead && !isTrap(e)) drop();
        throw e;
      }
      drop();
      return value;
    });
  };

  // Wasm import that calls the JavaScript function of an `extern js` declaration. Printed text
  // must be visible before the function does something else that the user can see.
  const wrapImport = ({ call, params, ret }) => {
    const convert = params.map(reader), result = writer(ret);
    const [a, b, c, d] = convert;
    switch (params.length) { // short lists without temporary arrays, for programs that draw a lot
      case 0: return () => (flush(), result(call()));
      case 1: return (x) => (flush(), result(call(a(x))));
      case 2: return (x, y) => (flush(), result(call(a(x), b(y))));
      case 3: return (x, y, z) => (flush(), result(call(a(x), b(y), c(z))));
      case 4: return (x, y, z, w) => (flush(), result(call(a(x), b(y), c(z), d(w))));
      default: return (...raw) => (flush(), result(call(...raw.map((v, i) => convert[i](v)))));
    }
  };

  // ------------------------------------------------------------------- start

  const imports = { ...host, wr_js_drop: dropHandle };
  for (const [name, entry] of Object.entries(glue.imports?.(options.rt) ?? {})) imports[name] = wrapImport(entry);
  wasm = (await WebAssembly.instantiate(module, { env: imports })).exports;
  memory = wasm.memory;
  stack = wasm.__stack_pointer;
  stackTop = stack?.value ?? 0;

  const exports = {};
  for (const [name, { params, ret }] of Object.entries(glue.exports ?? {})) {
    exports[name] = wrapCall((...raw) => wasm[name](...raw), params, ret);
  }

  let started = false;
  const run = () => {
    if (started) throw new Error("the program was already started");
    started = true;
    const status = enter(() => (wasm.wr_main(), 0));
    if (!dead) endLines();
    return status;
  };
  return { run, exports, memory };
}

export { wear_instantiate as instantiate };
