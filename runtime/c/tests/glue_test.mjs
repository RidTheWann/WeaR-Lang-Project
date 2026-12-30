// Tests runtime/js/wasm_loader.js: node --expose-gc glue_test.mjs glue_test.wasm
import { instantiate } from "../../js/wasm_loader.js";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";

const [file, mode, ...rest] = process.argv.slice(2);
const events = new EventTarget();
const seen = [];
const kind = { fn: ["i64", "str"], ret: "bool", call: "wr_call_closure_1" };
const glue = {
  imports: (rt) => ({
    types: {
      call: (...args) => (seen.push(args), 1e15), ret: "i64",
      params: ["i64", "u64", "i8", "u32", "f64", "f32", "bool", "str"],
    },
    text: { call: (n) => ["", "x".repeat(50000), "\ud800 é"][n], params: ["i64"], ret: "str" },
    object: { call: () => rt.object, params: [], ret: "jsval" },
    get: { call: (o, k) => `${o === rt.object} ${o[k]}`, params: ["jsval", "str"], ret: "str" },
    listen: {
      call: (name, f) => events.addEventListener(name, f.handler = (e) => { e.result = f(e.n, `<${e.n}>`); }),
      params: ["str", kind], ret: "void",
    },
    unlisten: { call: (name, f) => events.removeEventListener(name, f.handler), params: ["str", kind], ret: "void" },
    call_now: { call: (f, n) => f(n, "now"), params: [kind, "i64"], ret: "bool" },
    fails: { call: () => { throw new TypeError("foreign"); }, params: [], ret: "void" },
  }),
  exports: {
    add: { params: ["i64", "i64"], ret: "i64" },
    greet: { params: ["str", "bool"], ret: "str" },
    same: { params: ["jsval"], ret: "jsval" },
    alive: { params: [], ret: "i64" },
    huge: { params: ["u64", "f32", "u32"], ret: "f64" },
  },
};
const rt = { object: { click: "yes" } };
const url = pathToFileURL(file);
const fire = (n) => {
  const e = new Event("click");
  e.n = n;
  events.dispatchEvent(e);
  return e.result;
};

if (mode === "child") { // a program that ends the process
  const app = await instantiate(url, { glue, rt, args: [rest[0]] });
  app.run();
  if (rest[0].startsWith("e")) fire(Number(rest[1]));
  console.log("still running");
  process.exit(9);
}

const child = (...args) => {
  const r = spawnSync(process.execPath, [fileURLToPath(import.meta.url), file, "child", ...args], { encoding: "utf8" });
  return [r.status, r.stderr, r.stdout.split("\n").at(-2) ?? ""];
};

const start = async (args = [], more = {}) => {
  const out = [];
  const app = await instantiate(readFileSync(file), { glue, rt, args, library: true, write: (fd, t) => out.push([fd, t]), ...more });
  return { app, text: (fd = 1) => out.splice(0).filter((x) => x[0] === fd).map((x) => x[1]).join("") };
};

{ // values in both directions
  const { app, text } = await start();
  assert.equal(app.run(), 0);
  assert.throws(() => app.run(), /already started/);
  assert.deepEqual(seen, [[-(2 ** 63), 2 ** 64, -5, 4294967295, 0.1, 1.5, true, "héllo 😀"]]);
  assert.equal(text(), `1000000000000000\n\n${"x".repeat(50000)}\n\ufffd é\ntrue yes\nclick 7 now\n1\n`);
  assert.equal(app.exports.add(2, 3), 5);
  assert.equal(app.exports.add(2.9, -3.9), -1);
  assert.equal(app.exports.add(5n, NaN), 5);
  assert.equal(app.exports.add(true, Infinity), 1);
  assert.equal(app.exports.greet("wörld", false), "hello wörld");
  assert.equal(app.exports.greet("a".repeat(100), 1), `HELLO ${"A".repeat(100)}`);
  assert.equal(app.exports.greet(12), "hello 12");
  assert.equal(app.exports.huge(2 ** 40, "1.5", 4294967295), 2 ** 40 + 1.5 + 4294967295);
  const object = {};
  for (let i = 0; i < 1000; i++) assert.equal(app.exports.same(object), object);
  assert.equal(app.exports.same(null), null);

  // events after the end of the main program; output appears without help
  assert.equal(fire(1), false);
  assert.equal(text(), "click 1 <1>\n");
  assert.equal(fire(2), true);
  assert.equal(text(), "click 2 <2>\n");
  // an error of foreign code reaches the caller and the program goes on
  let caught;
  const old = console.error;
  process.once("uncaughtException", (e) => { caught = e; });
  fire(-2);
  await new Promise((done) => setTimeout(done, 20));
  assert.match(String(caught), /WearPanic: JavaScript error: TypeError: foreign/);
  text();
  fire(3);
  assert.equal(text(), "click 3 <3>\n");

  // functions that JavaScript forgot are released
  if (globalThis.gc) {
    for (let i = 0; i < 20 && app.exports.alive() > 1; i++) {
      gc();
      await new Promise((done) => setTimeout(done, 5));
    }
    assert.equal(app.exports.alive(), 1);
  }

  // a panic ends the program
  process.once("uncaughtException", (e) => { caught = e; });
  fire(-1);
  await new Promise((done) => setTimeout(done, 20));
  assert.equal(caught.name, "WearPanic");
  assert.equal(caught.message, "panic: in a callback\n  at glue.wr:5");
  assert.equal(caught.code, 101);
  assert.throws(() => app.exports.add(1, 2), /in a callback/);
}

for (const [arg, message] of [["r", /^stack overflow/], ["b", /^stack overflow/], ["j", /^JavaScript error: TypeError: foreign/], ["t", /^WebAssembly trap: /]]) {
  const { app } = await start([arg]);
  assert.throws(() => app.run(), (e) => e.name === "WearPanic" && message.test(e.message) && e.code === 101, arg);
}

{ // all kinds of sources
  const bytes = readFileSync(file);
  const data = `data:application/wasm;base64,${bytes.toString("base64")}`;
  const response = (type) => new Response(bytes, { headers: { "content-type": type } });
  for (const source of [bytes, new Uint8Array(bytes).buffer, new WebAssembly.Module(bytes), Promise.resolve(bytes), data, file, url,
    response("application/wasm"), response("text/plain")]) {
    const out = [];
    const app = await instantiate(source, { glue, rt, library: true, write: (fd, t) => out.push(t) });
    app.run();
    assert.equal(app.exports.add(1, 1), 2);
  }
}

// programs that own the process
assert.deepEqual(child("r"), [101, "panic: stack overflow (infinite recursion?)\n", ""]);
assert.deepEqual(child("b"), [101, "panic: stack overflow (infinite recursion?)\n", ""]);
assert.deepEqual(child("t").slice(0, 1), [101]);
assert.deepEqual(child("j"), [101, "panic: JavaScript error: TypeError: foreign\n", ""]);
assert.deepEqual(child("e", "-1"), [101, "panic: in a callback\n  at glue.wr:5\n", "click -1 <-1>"]);
assert.deepEqual(child("e", "-2"), [101, "panic: JavaScript error: TypeError: foreign\n", "click -2 <-2>"]);
assert.deepEqual(child("e", "-3"), [0, "", "click -3 <-3>"]);
assert.deepEqual(child("e", "4"), [9, "", "still running"]);
console.log("glue: all passed");
