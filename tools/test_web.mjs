// Drives the web examples in Chromium: plays both games, uses the to-do page, runs the playground.
//
//   node tools/test_web.mjs [--shots DIR] [--wasm]      (needs `playwright` and a built compiler)
import { execFileSync } from "node:child_process";
import { createServer } from "node:http";
import { existsSync, mkdirSync, mkdtempSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { extname, join, dirname, normalize } from "node:path";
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
const browser = await chromium.launch();
async function test(name, body) {
  const page = await browser.newPage({ viewport: { width: 1000, height: 700 } });
  const problems = [];
  page.on("pageerror", (e) => problems.push(`page error: ${e.message}`));
  page.on("console", (m) => m.type() === "error" && problems.push(`console: ${m.text()}`));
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
  execFileSync(wear, ["build", join(root, source), "--target", "web", ...wasm, "-o", file], { stdio: ["ignore", "ignore", "inherit"] });
  return file.slice(out.length);
};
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
pages.close();

if (existsSync(join(root, "docs/playground/wear_playground.wasm"))) {
  const docs = await serve(join(root, "docs"));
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
} else {
  console.log("skip  playground (run tools/build_playground.sh first)");
}
await browser.close();
process.exit(failed ? 1 : 0);
