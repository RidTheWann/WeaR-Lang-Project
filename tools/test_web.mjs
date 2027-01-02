// Drives web programs in Chromium: plays both example games, uses the to-do page, checks what only a page can show
// (the end of a program, dialogs, keys, sounds, pictures, storage), runs the playground.
//
//   node tools/test_web.mjs [--shots DIR] [--wasm]      (needs `playwright` and a built compiler)
import { execFileSync } from "node:child_process";
import { createServer } from "node:http";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { extname, join, dirname, normalize, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const wear = process.env.WEAR ?? join(root, "target/release/wear");
const { chromium } = createRequire(import.meta.url)("playwright");
const args = process.argv.slice(2);
const shots = args.includes("--shots") ? args[args.indexOf("--shots") + 1] : null;
if (shots) mkdirSync(shots, { recursive: true });
const wasm = args.includes("--wasm") ? ["--wasm"] : [];
const out = mkdtempSync(join(tmpdir(), "wear-web-"));

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" };
const serve = (dir) => new Promise((done) => {
  const s = createServer((req, res) => {
    const file = join(dir, normalize(decodeURIComponent(req.url.split("?")[0])).replace(/\/$/, "/index.html"));
    if (!existsSync(file)) { res.writeHead(404); res.end(); return; }
    res.writeHead(200, { "content-type": TYPES[extname(file)] ?? "application/octet-stream" });
    res.end(readFileSync(file));
  }).listen(0, "127.0.0.1", () => done({ url: `http://127.0.0.1:${s.address().port}`, close: () => s.close() }));
});

let failed = 0;
const browser = await chromium.launch({ executablePath: process.env.CHROMIUM, args: ["--js-flags=--expose-gc", "--enable-unsafe-swiftshader"] });
// `expected`: messages of the console that are no problem.
async function test(name, body, expected = []) {
  const page = await browser.newPage({ viewport: { width: 1000, height: 700 } });
  const problems = [];
  page.on("pageerror", (e) => problems.push(`page error: ${e.message}`));
  page.on("console", (m) => m.type() === "error" && !expected.some((e) => e.test(m.text())) && problems.push(`console: ${m.text()}`));
  try {
    await body(page);
    if (problems.length) throw new Error(problems.join("\n"));
    console.log(`ok    ${name}`);
  } catch (e) {
    failed++;
    console.log(`FAIL  ${name}\n      ${[e.message, ...problems].join("\n      ")}`);
  }
  if (shots) await page.screenshot({ path: join(shots, `${name.replace(/\W+/g, "_")}.png`) }).catch(() => {});
  await page.close();
}
const equal = (got, want, what) => { if (got !== want) throw new Error(`${what}: expected ${JSON.stringify(want)}, got ${JSON.stringify(got)}`); };
const build = (source) => {
  const file = join(out, `${source.replace(/\W+/g, "_")}.html`);
  execFileSync(wear, ["build", resolve(root, source), "--target", "web", ...wasm, "-o", file], { stdio: ["ignore", "ignore", "inherit"] });
  return file.slice(out.length);
};
// Opens the page of a program that is written here.
let programs = 0;
const open = async (page, text) => {
  const source = join(out, `p${++programs}.wr`);
  writeFileSync(source, text);
  await page.goto(pages.url + build(source));
};
const printed = (page) => page.evaluate(() => new Promise((done) => {
  setTimeout(() => done(document.querySelector("#wear-output").textContent), 300);
}));
const status = (page) => page.locator("#wear-status").textContent();
// A checksum of the canvas, to see whether the picture changes.
const picture = (page) => page.evaluate(() => {
  const c = document.querySelector("canvas"), d = c.getContext("2d").getImageData(0, 0, c.width, c.height).data;
  let h = 0; const colors = new Set();
  for (let i = 0; i < d.length; i += 4) { const v = d[i] << 16 | d[i + 1] << 8 | d[i + 2]; h = (h * 31 + v) | 0; if (colors.size < 50) colors.add(v); }
  return { hash: h, colors: colors.size };
});

const pages = await serve(out);
for (const [game, keys] of [["examples/v2/games/ular.wr", ["ArrowDown", "ArrowLeft"]], ["examples/v2/games/breakout.wr", ["Space", "ArrowRight"]]]) {
  await test(game, async (page) => {
    await page.goto(pages.url + build(game));
    await page.waitForSelector("canvas");
    await page.waitForTimeout(300);
    const first = await picture(page);
    if (first.colors < 3) throw new Error(`the canvas is almost empty (${first.colors} colors)`);
    for (const k of keys) { await page.keyboard.down(k); await page.waitForTimeout(250); await page.keyboard.up(k); }
    await page.waitForTimeout(500);
    if ((await picture(page)).hash === first.hash) throw new Error("nothing moves");
  });
}

await test("examples/v2/web/todo.wr", async (page) => {
  const url = pages.url + build("examples/v2/web/todo.wr");
  await page.goto(url);
  const status = page.locator("main > p");
  equal(await status.textContent(), "Nothing to do", "empty list");
  for (const t of ["Beli kopi", 'Tulis "kode" <b>', "Tidur"]) {
    await page.getByLabel("New task").fill(t);
    await page.keyboard.press("Enter");
  }
  equal(await status.textContent(), "3 left", "after adding");
  await page.locator("li input").nth(0).check();
  equal(await status.textContent(), "2 left", "after checking");
  await page.getByLabel("Delete Tidur").click();
  equal(await page.locator("li").count(), 2, "after deleting");
  await page.reload();
  equal(await page.locator("li").count(), 2, "after reload");
  equal((await page.locator("li").nth(1).locator("span").textContent()).trim(), 'Tulis "kode" <b>', "saved text");
  equal(await page.locator("li input").nth(0).isChecked(), true, "saved state");
});

await test("an error in a frame ends the game", async (page) => {
  await page.addInitScript(() => {
    const next = globalThis.requestAnimationFrame;
    globalThis.requestAnimationFrame = (f) => { globalThis.frames_asked = (globalThis.frames_asked ?? 0) + 1; return next(f); };
  });
  await open(page, `import game, web
game.window("Err", 200, 100)
n = 0
def frame(dt):
    global n
    n += 1
    if n == 5: raise ValueError("bad frame")
    if n > 5: print("still running", n)
web.after(200, lambda: print("a timer goes on"))
game.run(frame)
`);
  equal((await printed(page)).replace(/ at .*[\\/]/, " at "), "error: ValueError: bad frame\n  at p1.wr:7\n", "output");
  equal(await status(page), "stopped with status 1", "status");
  const asked = await page.evaluate(() => frames_asked);
  await page.waitForTimeout(200);
  equal(await page.evaluate(() => frames_asked), asked, "frames after the end");
});

await test("sys.exit in a click handler", async (page) => {
  await open(page, `import web, sys
n = 0
def click():
    global n
    n += 1
    print("click", n)
    if n == 2: sys.exit(3)
web.body().add(web.create("button", "go").on("click", click))
`);
  for (let i = 0; i < 4; i++) await page.locator("button", { hasText: "go" }).click();
  equal(await printed(page), "click 1\nclick 2\n", "output");
  equal(await status(page), "stopped with status 3", "status");
});

await test("input shows the question and what came before", async (page) => {
  const dialogs = [], answers = ["3", "7"];
  page.on("dialog", (d) => { dialogs.push(d.message()); d.accept(answers.shift()); });
  await open(page, `print("Guess a number")
while true:
    n = int(input("Your guess: "))
    if n == 7: break
    print("too low")
print("right")
`);
  equal(await printed(page), "Guess a number\nYour guess: 3\ntoo low\nYour guess: 7\nright\n", "output");
  equal(JSON.stringify(dialogs), JSON.stringify(["Guess a number\nYour guess: ", "too low\nYour guess: "]), "dialogs");
});

await test("game.run in a frame, and quit before run", async (page) => {
  // One step of the clock is one frame, whatever the program does.
  await page.addInitScript(() => {
    let waiting = [], now = 1000;
    globalThis.requestAnimationFrame = (f) => waiting.push(f);
    globalThis.step = () => { const all = waiting; waiting = []; now += 10; all.forEach((f) => f(now)); return all.length; };
  });
  const scenes = `import game
game.window("Scenes", 200, 100)
n = 0
def second(dt):
    global n
    n += 1
    print("second", n, round(dt, 3))
    if n == 5: game.quit()
def first(dt):
    global n
    n += 1
    print("first", n)
    if n == 2: game.run(second)
game.run(first)
`;
  await open(page, scenes);
  await page.evaluate(() => { for (let i = 0; i < 10; i++) step(); });
  equal(await printed(page), "first 1\nfirst 2\nsecond 3 0.01\nsecond 4 0.01\nsecond 5 0.01\n", "output");
  await open(page, scenes.replace("game.run(first)", 'game.quit()\ngame.run(first)\nprint("end")'));
  await page.evaluate(() => { for (let i = 0; i < 10; i++) step(); });
  equal(await printed(page), "end\n", "output after quit");
});

await test("keys have one name", async (page) => {
  await open(page, `import game
game.window("Keys", 200, 100)
last = ""
def frame(dt):
    global last
    s = "".join(f"[{k}]" for k in ["+", "=", "W", "w", " ", "space", "Left", "1", "!"] if game.key_down(k))
    if s != last: print(s or "-")
    last = s
    if game.key_pressed("q"): game.key_down("return")
game.run(frame)
`);
  const wait = () => page.waitForTimeout(80);
  await page.keyboard.down("Shift");
  await page.keyboard.down("Equal");
  await wait();
  await page.keyboard.up("Shift");
  await wait();
  await page.keyboard.up("Equal");
  await wait();
  for (const key of ["w", "Space", "ArrowLeft", "Digit1"]) { await page.keyboard.press(key, { delay: 80 }); await wait(); }
  equal(await printed(page), "[+][=]\n-\n[W][w]\n-\n[ ][space]\n-\n[Left]\n-\n[1][!]\n-\n", "keys");
  await page.keyboard.press("q", { delay: 80 });
  const end = await printed(page);
  if (!end.includes("ValueError: game: there is no key named 'return'")) throw new Error(`unknown key: ${end}`);
});

await test("sounds from before the first click are lost", async (page) => {
  await page.addInitScript(() => {
    globalThis.started = [];
    const start = AudioScheduledSourceNode.prototype.start;
    AudioScheduledSourceNode.prototype.start = function (t) { started.push(this.frequency.value); return start.call(this, t); };
  });
  await open(page, `import game
game.window("Beeps", 100, 50)
def frame(dt):
    game.beep(100, 0.01)
    if game.key_pressed("space"): game.beep(200, 0.01)
game.run(frame)
`);
  await page.waitForTimeout(700);
  equal(await page.evaluate(() => started.length), 0, "sounds before the first key");
  await page.keyboard.press("Space", { delay: 50 });
  await page.waitForTimeout(300);
  const heard = await page.evaluate(() => started);
  if (!heard.includes(200)) throw new Error("the sound of the first key is missing");
  const early = heard.indexOf(200);
  if (early > 8) throw new Error(`${early} old sounds are played`);
});

await test("pictures are released, and nothing is drawn without a size", async (page) => {
  await page.addInitScript(() => {
    const create = Document.prototype.createElement, alive = [];
    Document.prototype.createElement = function (tag) {
      const e = create.call(this, tag);
      if (tag === "canvas") alive.push(new WeakRef(e));
      return e;
    };
    globalThis.canvases = () => { gc(); return [alive.length, alive.filter((r) => r.deref()).length]; };
  });
  await open(page, `import game
game.window("Draw", 100, 60)
kept = game.sprite(["r"], {"r": game.RED})
def frame(dt):
    game.clear(game.fade(game.WHITE, 0.5))
    game.line(10, 10, 90, 10, game.BLUE, 8)
    game.line(10, 30, 90, 30, game.BLUE, 0)
    kept.draw(60, 50, -10)
    kept.draw(10, 40, 10)
    for i in range(20): game.Image(64, 64).draw(i, 0)
game.run(frame)
`);
  await page.waitForTimeout(500);
  const [made, left] = await page.evaluate(() => canvases());
  if (made < 100 || left > 25) throw new Error(`${left} of ${made} canvases are left`);
  const pixels = await page.evaluate(() => {
    const c = document.querySelector("canvas"), x = c.getContext("2d"), k = c.width / 100;
    return [[50, 10], [50, 30], [55, 45], [15, 45], [0, 0]].map(([a, b]) => [...x.getImageData(a * k, b * k, 1, 1).data].join());
  });
  equal(pixels.join(" "), "52,152,219,255 255,255,255,255 255,255,255,255 231,76,60,255 255,255,255,255", "pixels");
});

await test("asyncio goes on while the page works", async (page) => {
  await open(page, `import asyncio, web

async def step(name, delay):
    await asyncio.sleep(delay)
    print(name)
    return name

async def save():
    r = await asyncio.fetch(web.url())
    print("saved", r.status, r.ok, "p" in r.text)

async def left():
    try:
        await asyncio.sleep(100)
    finally:
        print("left behind")

async def main():
    print(await asyncio.gather(step("b", 0.02), step("a", 0.01)))
    for _ in range(1000):
        await asyncio.sleep(0)
    try:
        await asyncio.fetch("http://127.0.0.1:9/")
    except ConnectionError:
        print("no answer")
    asyncio.create_task(left())
    await asyncio.sleep(0)
    print("end")

web.body().add(web.create("button", "go").on("click", lambda: asyncio.create_task(save())))
asyncio.run(main())
print("the page goes on")
`);
  // A busy browser can take more than 300 ms for the 1,000 yields and the fetch.
  const output = page.locator("#wear-output");
  await output.filter({ hasText: "left behind" }).waitFor({ state: "attached", timeout: 10000 });
  equal(await output.textContent(), "the page goes on\na\nb\n['b', 'a']\nno answer\nend\nleft behind\n", "output");
  await page.locator("button", { hasText: "go" }).click();
  await output.filter({ hasText: "saved " }).waitFor({ state: "attached", timeout: 10000 });
  equal((await output.textContent()).split("\n").at(-2), "saved 200 true true", "after the click");
}, [/ERR_|Failed to load/]);

await test("errors of asyncio on a page", async (page) => {
  await open(page, `import asyncio
async def lost(): raise ValueError("nobody looks")
async def first():
    asyncio.create_task(lost())
    await asyncio.sleep(0.01)
async def second():
    await asyncio.sleep(0.1)
    raise KeyError("k")
asyncio.run(first())
asyncio.run(second())
`);
  equal((await printed(page)).replace(/ at .*[\\/]/, " at "),
    "Task exception was never retrieved: Task-3: ValueError: nobody looks\nerror: KeyError: 'k'\n  at p" + programs + ".wr:8\n", "output");
  equal(await status(page), "stopped with status 1", "status");
});

await test("a page cannot wait for a coroutine", async (page) => {
  await open(page, `import asyncio
async def five(): return 5
try:
    print(asyncio.run(five()))
except RuntimeError as e:
    print(e)
`);
  equal(await printed(page), "a web page cannot wait for a coroutine; start it with the statement `asyncio.run(...)`\n".replaceAll("`", "\u0060"), "output");
});

await test("storage that the browser refuses", async (page) => {
  await open(page, `import web
visits = int(web.load("visits") or "0") + 1
web.save("visits", str(visits))
web.forget("other")
web.body().add(web.create("p", f"visit {visits}"))
`);
  equal(await page.locator("p").textContent(), "visit 1", "with storage");
  writeFileSync(join(out, "frame.html"), `<link rel="icon" href="data:,"><iframe sandbox="allow-scripts" src="${page.url()}"></iframe>`);
  await page.goto(pages.url + "/frame.html");
  equal(await page.frameLocator("iframe").locator("p").textContent(), "visit 1", "in a sandbox");
});
// Exercise the full path from WeaR functions through WebGL, including a single draw before async linking finishes.
for (const hdr of [true, false]) {
  await test(hdr ? "GPU floating-point targets" : "GPU 8-bit fallback", async (page) => {
    if (!hdr) await page.addInitScript(() => {
      const get = WebGL2RenderingContext.prototype.getExtension;
      WebGL2RenderingContext.prototype.getExtension = function (name) {
        return name.startsWith("EXT_color_buffer_") ? null : get.call(this, name);
      };
    });
    await open(page, `import gpu, game

def picture(x: float, y: float) -> gpu.Pixel:
    t = gpu.fetch(0, int(x), int(y))
    return gpu.Pixel(t.r + 0.125, t.g * 2.0, x / gpu.width(), 1.0)

print(gpu.open(16, 16), gpu.open(16, 16, require_hdr=false), gpu.hdr())
game.window("GPU", 16, 16)
a = gpu.Texture(2, 1)
b = gpu.Texture(2, 1)
data: list[f32] = [-1.0, 0.125, 0.00006103515625, 1.0, 0.5, 0.25, 1.0, 1.0]
a.fill(data)
gpu.bind(0, a)
gpu.draw(gpu.shader(picture), b)
p = b.pixel(0, 0)
q = b.pixel(1, 0)
print(round(a.pixel(0, 0).b * 16384), round(p.r * 8), round(p.g * 8), round(q.r * 8), round(q.b * 8))

var count = 0
def frame(dt: float):
    global count
    if game.key_down("space") and count < 2:
        count += 1
        print(count, game.key_pressed("space"))
gpu.run(frame)
`);
    await page.waitForSelector("#wear-canvas");
    await page.keyboard.down("Space");
    await page.waitForFunction(() => document.querySelector("#wear-output").textContent.includes("2 false"), null, { timeout: 5000 });
    await page.keyboard.up("Space");
    const expected = hdr ? "true true true\n1 -7 2 5 6\n" : "false true false\n0 1 2 5 6\n";
    equal(await printed(page), expected + "1 true\n2 false\n", "texture, shader and keyboard");
  });
}

pages.close();

if (existsSync(join(root, "docs/playground/wear_playground.wasm"))) {
  const docs = await serve(join(root, "docs"));
  await test("playground lessons", async (page) => {
    const url = docs.url + "/playground/";
    const editor = page.locator("#source");
    await page.goto(url);
    await editor.fill("print(123)");
    await page.locator("#examples").selectOption("en-hello");
    await page.waitForURL(url + "?lesson=en-hello");
    equal(await page.locator("html").getAttribute("lang"), "en", "English tutorial");
    await page.goto(url + "?lesson=id-halo");
    await page.locator("#run:enabled").waitFor();
    equal(await page.locator("html").getAttribute("lang"), "id", "Indonesian tutorial");
    const original = await editor.inputValue();
    equal(original.startsWith('nama = "Budi"'), true, "linked program");
    equal(await page.locator("#output").textContent(), "Tekan Jalankan atau Ctrl+Enter.\n", "no automatic execution");
    await page.setViewportSize({ width: 360, height: 720 });
    await page.locator("#run").click();
    await page.waitForFunction(() => document.querySelector("#status").textContent.startsWith("Selesai"));
    equal(await page.locator("#output").textContent(), await page.locator("#expected-text").textContent(), "lesson output");
    equal(await page.locator("#matches").isVisible(), true, "output matches the lesson");
    equal(await page.evaluate(() => document.body.scrollWidth), 360, "mobile width");
    await page.locator('button[data-pane="code"]').click();
    const edited = original.replace("Budi", "José");
    await editor.fill(edited);
    const download = page.waitForEvent("download");
    await page.locator("#download").click();
    const file = await download;
    equal(file.suggestedFilename(), "main.wr", "project file");
    equal(readFileSync(await file.path(), "utf8"), edited, "download keeps edits");
    await page.locator("#next-lesson").click();
    await page.waitForURL(url + "?lesson=id-tipe");
    await page.locator("#lessons").selectOption("id-halo");
    await page.waitForURL(url + "?lesson=id-halo");
    equal(await editor.inputValue(), edited, "lesson draft");
    await page.locator("#reset-lesson").click();
    equal(await editor.inputValue(), original, "reset lesson");
    await page.locator("#my-program").click();
    await page.waitForURL(url);
    equal(await editor.inputValue(), "print(123)", "main draft unaffected");
    await page.goto(url + "?lesson=unknown");
    equal(await editor.inputValue(), "print(123)", "unknown lesson");
    equal(await page.locator("#lesson-bar").isVisible(), false, "unknown lesson uses normal editor");
  });
  await test("playground pipes and tests", async (page) => {
    for (const [id, word, explanation] of [
      ["en-pipes", "|>", "calls"], ["en-tests", "test", "test blocks"],
      ["id-pipa", "|>", "memanggil"], ["id-uji", "uji", "blok uji"],
    ]) {
      await page.goto(docs.url + "/playground/?lesson=" + id);
      await page.locator("#run:enabled").waitFor();
      equal(await page.locator("#lessons").inputValue(), id, "lesson link");
      equal((await page.locator("#highlight .k").allTextContents()).includes(word), true, id + " highlight");
      equal(await page.locator("#syntax-word").innerText(), word, id + " syntax help");
      const hint = await page.locator("#explanation").innerText();
      equal(hint.includes(word === "|>" ? "f(x, 2)" : "wear test"), true, id + " explanation");
      equal(hint.includes(explanation), true, id + " explanation language");
      await page.locator("#run").click();
      await page.locator("#matches").waitFor();
      equal(await page.locator("#output").textContent(), await page.locator("#expected-text").textContent(), id);
    }
  });
  await test("playground completions", async (page) => {
    await page.goto(docs.url + "/playground/");
    await page.locator("#run:enabled").waitFor();
    const editor = page.locator("#source"), suggestion = page.locator("#complete");
    equal(await page.locator("#syntax-help").isVisible(), false, "no help for unrelated code");
    await editor.fill('test = 1\nuji = test | 2\nobj.test("abc")\n# test "abc" |>\nprint("uji |>")');
    equal(await page.locator("#highlight .k").count(), 0, "ordinary names, bitwise OR, comments and strings");
    for (const text of ['# te', '"unfinished |', '"""\nuj', 'x.te', 'x ||', '#lang en\nuj']) {
      await editor.fill(text);
      equal(await suggestion.isVisible(), false, "no suggestion in " + text);
    }
    await editor.fill("9 |");
    await editor.press("Tab");
    equal(await editor.inputValue(), "9 |> ", "complete pipe");
    await editor.press("ArrowLeft");
    await page.locator("#syntax-word").waitFor();
    equal(await page.locator("#syntax-word").textContent(), "|>", "pipe at the caret");
    await editor.fill("tes");
    await editor.press("Tab");
    equal(await editor.inputValue(), 'test "name":', "complete test");
    await page.keyboard.type("example");
    equal(await editor.inputValue(), 'test "example":', "replace selected test name");
    // The English keyword and all aliases for the selected dialect remain ordinary names outside declarations.
    for (const [dialect, word] of [
      ["id", "uji"], ["jv", "uji"], ["ms", "uji"], ["en", "test"], ["de", "prüfung"], ["de", "pruefung"],
      ["nl", "proef"], ["es", "prueba"], ["fr", "essai"], ["pt", "teste"], ["ja", "テスト"],
    ]) {
      await editor.fill(`#lang ${dialect}\n${word} = 1\n${word.slice(0, -1)}`);
      equal(await suggestion.locator("code").textContent(), word, dialect + " suggestion");
      await editor.press("Tab");
      equal((await page.locator("#highlight .k").allTextContents()).join(), word, dialect + " soft keyword");
    }
    await page.locator("#language").click();
    await page.setViewportSize({ width: 360, height: 720 });
    await editor.fill("uj");
    equal(await suggestion.getAttribute("aria-label"), "Sisipkan uji dengan Tab", "translated suggestion");
    await suggestion.click();
    equal(await editor.inputValue(), 'uji "nama":', "tap to complete uji");
    await editor.press("Control+z");
    equal(await editor.inputValue(), "uj", "undo completion");
    equal(await page.evaluate(() => document.body.scrollWidth), 360, "mobile suggestion width");
    await editor.press("Escape");
    equal(await suggestion.isVisible(), false, "dismiss suggestion");
  });
  await test("playground GPU", async (page) => {
    // A GPU program needs the page's canvas even without importing web or game.
    await page.goto(docs.url + "/playground/");
    await page.locator("#examples").selectOption({ label: "GPU: sunset at sea" });
    await page.locator("#run").click();
    const canvas = page.frameLocator("#page-view iframe").locator("#wear-gpu");
    await canvas.waitFor({ state: "visible", timeout: 10000 });
    equal(await canvas.evaluate((el) => {
      const gl = el.getContext("webgl2");
      return !!gl.getParameter(gl.CURRENT_PROGRAM) && gl.getError() === gl.NO_ERROR;
    }), true, "sunset shader linked and active");
    await page.locator("#run").click();
    equal(await page.locator("#page-view iframe").count(), 0, "stop removes the graphics page");
  });
  await test("playground", async (page) => {
    await page.goto(docs.url + "/playground/");
    const run = page.locator("#run");
    await page.waitForFunction(() => !document.querySelector("#run").disabled, null, { timeout: 20000 });
    await page.locator("#source").fill('nama = "Budi"\ncetak f"Halo {nama}", 7 div 2\n');
    await run.click();
    await page.waitForFunction(() => document.querySelector("#output").textContent.includes("Halo Budi 3"), null, { timeout: 10000 });
    // Output of a long calculation appears while it runs.
    await page.locator("#source").fill('n = 0\nwhile true:\n    n += 1\n    if n % 5000000 == 0: print("step", n div 5000000)\n');
    await run.click();
    await page.waitForFunction(() => /step 3\n/.test(document.querySelector("#output").textContent), null, { timeout: 20000 });
    await run.click(); // stops it
    await page.locator("#source").fill('x: int = "teks"\n');
    await page.waitForSelector("#problems li", { timeout: 10000 });
  });
  docs.close();
  const offline = resolve(process.env.CARGO_TARGET_DIR ?? join(root, "target"), "WeaR-Playground.html");
  if (existsSync(offline)) await test("offline playground", async (page) => {
    // Supply just the HTML document. No access to the web compiler, lesson or example files.
    await page.context().setOffline(true);
    const url = "http://127.0.0.1/WeaR-Playground.html";
    await page.route(url + "*", (route) => route.fulfill({ path: offline }));
    await page.goto(url + "?lesson=en-hello");
    await page.locator("#run").click();
    await page.locator("#matches").waitFor();
    await page.locator("#my-program").click();
    await page.waitForURL(url);
    await page.locator("#run:enabled").waitFor();
  });
} else {
  console.log("skip  playground (run tools/build_playground.sh first)");
}
await browser.close();
process.exit(failed ? 1 : 0);
