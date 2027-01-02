// Compiles every example of the playground with docs/playground/wear_playground.wasm and runs it.
// Usage: node tools/check_playground_examples.mjs [-v]
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { join } from "node:path";

const folder = new URL("../docs/playground/", import.meta.url);
new Function(readFileSync(new URL("examples.js", folder), "utf8"))();
new Function(readFileSync(new URL("lessons.js", folder), "utf8"))();
const wasm = await WebAssembly.compile(readFileSync(new URL("wear_playground.wasm", folder)));
const { exports } = await WebAssembly.instantiate(wasm, {});

function read(ptr) {
  const size = new DataView(exports.memory.buffer).getUint32(ptr, true);
  const text = new TextDecoder().decode(new Uint8Array(exports.memory.buffer, ptr + 4, size));
  exports.dealloc(ptr, size + 4);
  return JSON.parse(text);
}
function call(name, text, argument) {
  const bytes = new TextEncoder().encode(text);
  const ptr = exports.alloc(bytes.length);
  new Uint8Array(exports.memory.buffer, ptr, bytes.length).set(bytes);
  try {
    const result = exports[name](ptr, bytes.length, argument);
    exports.dealloc(ptr, bytes.length);
    return read(result);
  } catch (error) {
    console.error(read(exports.last_panic()));
    throw error;
  }
}

console.log("compiler", read(exports.version()));
const dialects = read(exports.dialects()).map((d) => d.code);
const dir = mkdtempSync(join(tmpdir(), "wear-playground-"));
let failures = 0;
const fail = (title, text) => { failures++; console.error(`FAIL ${title}\n${text}`); };
const run = (title, code) => {
  const result = call("compile", code, 0);
  if (!result.ok || result.diagnostics.length) {
    fail(title, result.diagnostics.map((d) => `  ${d.line}:${d.col}: ${d.message}`).join("\n"));
    if (!result.ok) return null;
  }
  if (result.modules.some((m) => m === "game" || m === "web" || m === "gpu")) return "needs a page\n";
  const file = join(dir, "main.mjs");
  writeFileSync(file, result.js);
  const got = spawnSync(process.execPath, [file], { input: "Budi\n30\n", encoding: "utf8", timeout: 20000 });
  if (got.status !== 0) fail(title, got.stderr || `status ${got.status}`);
  return got.stdout;
};
for (const [group, title, code] of globalThis.WEAR_EXAMPLES) {
  const output = run(`${group}: ${title}`, code);
  if (output === null) continue;
  if (process.argv.includes("-v")) console.log(`--- ${title}\n${output}`);
  const pretty = call("format", code, 0);
  if (!pretty.ok || pretty.text !== code) fail(title, "is not formatted like `wear fmt` does:\n" + (pretty.text || JSON.stringify(pretty)));
  // The same program in the other language must do the same.
  const other = call("translate", code, dialects.indexOf(group === "en" ? "id" : "en"));
  if (!other.ok) fail(title, "cannot be translated");
  else if (run(`${title} (translated)`, other.text) !== output) fail(title, "prints something else after translation:\n" + other.text);
}
for (const { id, code, output } of globalThis.WEAR_LESSONS) {
  const got = run(id, code);
  if (got !== null && got !== output) fail(id, `expected:\n${output}got:\n${got}`);
}
rmSync(dir, { recursive: true });
console.log(failures ? `${failures} failures` :
  `${globalThis.WEAR_EXAMPLES.length} examples and ${globalThis.WEAR_LESSONS.length} lessons work`);
process.exit(failures ? 1 : 0);
