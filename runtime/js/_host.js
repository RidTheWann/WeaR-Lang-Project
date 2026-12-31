// Node side of std/_host.wr. Failed calls give false, "" or 0 and note why in `error`, with the numbers of Linux.
const wear_host = (() => {
  const load = (name) => globalThis.process?.getBuiltinModule?.(name);
  const fs = load("node:fs"), os = load("node:os"), process = globalThis.process;
  const errnos = {
    EPERM: 1, ENOENT: 2, ESRCH: 3, EIO: 5, E2BIG: 7, ENOEXEC: 8, EBADF: 9, EAGAIN: 11, ENOMEM: 12, EACCES: 13, EBUSY: 16,
    EEXIST: 17, EXDEV: 18, ENOTDIR: 20, EISDIR: 21, EINVAL: 22, EMFILE: 24, EFBIG: 27, ENOSPC: 28, EROFS: 30, EPIPE: 32,
    ENAMETOOLONG: 36, ENOTEMPTY: 39, ELOOP: 40, ENOTSUP: 95, EOPNOTSUPP: 95, ETIMEDOUT: 110,
  };
  let error = 0;
  // Without files, as in a browser, `action` meets an undefined `fs`: "operation not supported".
  const attempt = (action, failure) => {
    try {
      return action();
    } catch (e) {
      error = e?.code === undefined ? 95 : errnos[e.code] ?? 22;
      return failure;
    }
  };
  const done = (action) => attempt(() => (action(), true), false);
  const windows = process?.platform === "win32";
  // Paths have `/` on every system.
  const slashes = (path) => (windows ? path.replaceAll("\\", "/") : path);
  const info = (path, follow) => (follow ? fs.statSync : fs.lstatSync)(path, { bigint: true });
  const seconds = (ns) => (ns < 0n ? "-" + seconds(-ns) : `${ns / 1000000000n}.${String(ns % 1000000000n).padStart(9, "0")}`);
  // Node takes a negative number for "now".
  const moment = (t) => (t < 0 ? new Date(t * 1000) : t);
  let texts = ["", ""];

  return {
    failure: () => error,
    uname(part) {
      const system = { linux: "Linux", darwin: "Darwin", win32: "Windows" };
      if (!os) return ["Browser", "", "", "", "wasm32"][part];
      switch (part) {
        case 0: return system[process.platform] ?? process.platform;
        case 1: return os.hostname();
        case 2: return os.release();
        case 3: return os.version();
        default: return windows ? process.env.PROCESSOR_ARCHITECTURE ?? "" : os.machine();
      }
    },
    // 0 = nothing there, 1 = file, 2 = folder, 3 = link, 4 = something else
    kind: (path, follow) => attempt(() => {
      const s = info(path, follow);
      return s.isFile() ? 1 : s.isDirectory() ? 2 : s.isSymbolicLink() ? 3 : 4;
    }, 0),
    stat: (path, follow) => attempt(() => {
      const s = info(path, follow);
      // Python calls every folder of Windows executable, Node none.
      const mode = windows && s.isDirectory() ? s.mode | 0o111n : s.mode;
      return [mode, s.ino, s.dev, s.nlink, s.uid, s.gid, s.size, seconds(s.atimeNs), seconds(s.mtimeNs), seconds(s.ctimeNs)].join(" ");
    }, ""),
    cwd: () => attempt(() => slashes(process.cwd()), ""),
    chdir: (path) => done(() => process.chdir(path)),
    mkdir: (path, mode) => done(() => fs.mkdirSync(path, { mode: Number(mode) })),
    rmdir: (path) => done(() => fs.rmdirSync(path)),
    rename: (from, to, replace) => done(() => {
      if (windows && !replace && fs.existsSync(to)) throw { code: "EEXIST" };
      fs.renameSync(from, to);
    }),
    copy: (from, to) => done(() => {
      if (fs.statSync(from).isDirectory()) throw { code: "EISDIR" };
      fs.writeFileSync(to, fs.readFileSync(from));
    }),
    chmod: (path, mode) => done(() => fs.chmodSync(path, Number(mode))),
    utime: (path, access, change) => done(() => fs.utimesSync(path, moment(access), moment(change))),
    symlink: (target, link, folder) => done(() => fs.symlinkSync(target, link, folder ? "dir" : "file")),
    readlink: (path) => attempt(() => slashes(fs.readlinkSync(path)), ""),
    // Without `native`, Node drops `..` before it follows links.
    realpath: (path) => attempt(() => slashes((fs.realpathSync.native ?? fs.realpathSync)(path)), ""),
    access: (path, mode) => done(() => fs.accessSync(path, Number(mode))),
    create: (path) => done(() => fs.writeFileSync(path, "", { flag: "wx", mode: 0o600 })),
    environ: () => (process?.env ? Object.entries(process.env).map(([k, v]) => `${k}=${v}`).join("\0") : ""),
    setenv: (name, value) => done(() => { process.env[name] = value; }),
    unsetenv: (name) => done(() => { delete process.env[name]; }),
    terminal: () => attempt(() => {
      const out = process?.stdout;
      return out?.columns > 0 ? out.columns * 65536 + out.rows : 0;
    }, 0),
    isTerminal: (fd) => load("node:tty")?.isatty(Number(fd)) ?? false,
    pid: () => process?.pid ?? 0,
    cpus: () => os?.availableParallelism?.() ?? os?.cpus().length ?? globalThis.navigator?.hardwareConcurrency ?? 1,
    program: () => process?.argv?.[1] ?? "",

    // What the numbers mean is written in std/_host.wr.
    run(command, cwd, env, input, flags, timeout) {
      flags = Number(flags);
      const spawn = load("node:child_process")?.spawnSync;
      texts = ["", ""];
      if (!spawn) return 2 ** 40 + 95;
      const has = (bit) => (flags & bit) !== 0;
      const [file, ...args] = command.split("\0");
      const options = {
        cwd: cwd === "" ? undefined : cwd,
        env: has(1) ? Object.fromEntries(env.split("\0").filter((s) => s !== "").map((s) => {
          const at = s.indexOf("=", 1);
          return [s.slice(0, at), s.slice(at + 1)];
        })) : process.env,
        input: has(2) ? input : undefined,
        timeout: timeout > 0 ? Math.max(1, timeout * 1000) : undefined,
        killSignal: "SIGKILL",
        maxBuffer: Infinity,
        windowsHide: true,
        encoding: "utf8",
        stdio: [
          has(2) ? "pipe" : has(4) ? "ignore" : "inherit",
          has(8) ? "pipe" : has(16) ? "ignore" : "inherit",
          has(32) ? "pipe" : has(64) ? "ignore" : has(128) ? (has(8) ? "pipe" : has(16) ? "ignore" : 1) : "inherit",
        ],
      };
      let folder = null;
      if (has(128) && has(8)) { // both into one file, so that the parts keep their order
        folder = fs.mkdtempSync(`${os.tmpdir()}/wear-`);
        options.stdio[1] = options.stdio[2] = fs.openSync(`${folder}/out`, "a+");
      }
      let r, both;
      try {
        r = spawn(file, args, options);
      } catch (e) {
        r = { error: e };
      } finally {
        if (folder !== null) {
          fs.closeSync(options.stdio[1]);
          both = fs.readFileSync(`${folder}/out`, "utf8");
          fs.rmSync(folder, { recursive: true });
        }
      }
      texts = [both ?? r.stdout ?? "", r.stderr ?? ""].map((s) => String(s).toWellFormed?.() ?? String(s));
      if (r.error?.code === "ETIMEDOUT") return 2 ** 41;
      if (r.error && r.status == null) {
        // Node reports a missing folder as a missing program.
        const at = options.cwd === undefined ? null : fs.statSync(options.cwd, { throwIfNoEntry: false });
        if (at !== null && !at?.isDirectory()) return 2 ** 42 + (at ? 20 : 2);
        return 2 ** 40 + (file === "" ? 2 : errnos[r.error.code] ?? 22);
      }
      return r.signal ? -(os.constants.signals[r.signal] ?? 1) : r.status;
    },
    runText(part) {
      const text = texts[part];
      texts[part] = "";
      return text;
    },
  };
})();
