# WeaR 2 test corpus

* `run/*.wr` — must compile and run; stdout must equal `*.out`. Optional: `*.in` (stdin), `*.args` (one argument per line),
  `*.code` (expected exit status, default 0), `*.err` (every line must appear in stderr), `*.skip` (names of targets to skip, with the reason:
  `js wasm: needs a real file system`; the name of a system limits the line to it, as in `windows: starts sh`), `*.windows.out` (also `macos`, `linux`: used
  instead of `*.out` on that system).
* `fail/*.wr` — must be rejected. A comment `# error: some text` on a line means that an error containing that text (English message) is reported for that line; `# warning: some text` stands for a warning. A file that begins with `# strict` is compiled with `--strict`.
* `v1/*` — WeaR 1.x programs that must keep working, same layout as `run`.

`cargo test -p wear-cli` or `wear selftest tests` runs everything on every target that the machine supports: `kilat` (the
built-in code generator, on Linux and Windows with x86-64), `kilat-windows` (on Linux: its programs for Windows, run with Wine), `native` (C compiler, optimised), `native-debug` (ASan/UBSan and the leak report when available),
`js`, `wasm`.

## Splitting the suite across runners

`wear selftest tests --shard 2/4` runs the second of four parts. Run all four parts on the same revision and with
the same target settings to cover the complete suite. After filtering, `selftest` sorts the cases by name and
assigns them in turn to parts 1 through 4. All targets for a case stay together. The helpers and expected files
remain in place. The part count must be between 1 and the number of matching cases, inclusive.
Omit `--shard` to run all matching cases as usual.
