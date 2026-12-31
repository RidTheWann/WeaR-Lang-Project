// Runs the VS Code extension against `wear lsp`, with a small stand-in for the `vscode` module.
//
//   node tools/test_vscode.mjs      (needs a built compiler)
import { execFileSync } from "node:child_process";
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import Module, { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const wear = process.env.WEAR ?? join(root, "target/release/wear");
const dir = realpathSync(mkdtempSync(join(tmpdir(), "wear-vscode-")));

const providers = {}, events = {}, commands = {}, sent = [], problems = new Map();
const listen = (name) => (f) => { events[name] = f; return { dispose() {} }; };
const record = (name) => (language, provider, ...triggers) => { providers[name] = { provider, triggers }; return { dispose() {} }; };
const terminal = { name: "WeaR", show() {}, sendText: (line) => sent.push(line) };
const vscode = {
  Range: class { constructor(line, character) { Object.assign(this, { line, character }); } },
  Location: class { constructor(uri, range) { Object.assign(this, { uri, range }); } },
  Diagnostic: class { constructor(range, message) { Object.assign(this, { range, message }); } },
  CompletionItem: class { constructor(label) { this.label = label; } },
  MarkdownString: class { constructor(value) { this.value = value; } },
  Hover: class { constructor(contents) { this.contents = contents; } },
  DocumentSymbol: class { constructor(name) { this.name = name; } },
  TextEdit: { replace: (range, text) => ({ range, text }) },
  Uri: { parse: (s) => s },
  env: { shell: "/bin/bash" },
  commands: { registerCommand: (name, f) => { commands[name] = f; return { dispose() {} }; } },
  window: { terminals: [terminal], showWarningMessage: (m) => { throw new Error(m); } },
  workspace: {
    textDocuments: [],
    getConfiguration: () => ({ get: (key) => (key === "path" ? wear : "en") }),
    onDidOpenTextDocument: listen("open"),
    onDidChangeTextDocument: listen("change"),
    onDidSaveTextDocument: listen("save"),
    onDidCloseTextDocument: listen("close"),
  },
  languages: {
    createDiagnosticCollection: () => ({
      set: (uri, list) => problems.set(basename(uri), list.map((d) => d.message)),
      clear: () => problems.clear(), delete() {}, dispose() {},
    }),
    registerCompletionItemProvider: record("completion"),
    registerDefinitionProvider: record("definition"),
    registerDocumentFormattingEditProvider: record("formatting"),
    registerDocumentSymbolProvider: record("symbols"),
    registerHoverProvider: record("hover"),
  },
};
const resolve = Module._load;
Module._load = (name, ...rest) => (name === "vscode" ? vscode : resolve(name, ...rest));
const extension = createRequire(import.meta.url)("../editors/vscode/extension.js");

const check = (ok, what) => { if (!ok) throw new Error(what); };
const file = (name, text) => {
  const fileName = join(dir, name);
  writeFileSync(fileName, text);
  const uri = pathToFileURL(fileName).href;
  return { languageId: "wear", version: 1, fileName, uri, getText: () => text, save: async () => true };
};
const until = async (test, what) => {
  for (const start = Date.now(); !test(); await new Promise((done) => setTimeout(done, 20))) {
    check(Date.now() - start < 30000, `${what}: ${JSON.stringify([...problems])}`);
  }
};

const context = { subscriptions: [] };
try {
  const util = file("util.wr", "def f() -> int:\n    return 'x'\n");
  const main = file("main.wr", "import util\nprint(util.f())\n");
  vscode.workspace.textDocuments.push(main, util);
  await extension.activate(context);
  await until(() => problems.get("main.wr")?.length === 1, "the mistake in util.wr is shown in main.wr");

  // Saving an imported file clears the mistakes in the files that import it.
  const fixed = file("util.wr", "def f() -> int:\n    return 1\n");
  events.change({ document: fixed });
  events.save(fixed);
  await until(() => problems.get("main.wr")?.length === 0, "main.wr after util.wr was repaired and saved");

  const { completion, definition } = providers;
  check(completion.triggers.includes("."), "a dot starts the completion");
  const items = await completion.provider.provideCompletionItems(main, { line: 1, character: 11 });
  check(items.map((i) => i.label).join() === "f", `completion: ${items.map((i) => i.label)}`);
  const place = await definition.provider.provideDefinition(main, { line: 1, character: 11 });
  check(basename(place.uri) === "util.wr" && place.range.line === 0 && place.range.character === 4, "definition of util.f");
  check((await definition.provider.provideDefinition(main, { line: 1, character: 2 })) === null, "`print` has no definition");

  // The terminal gets the names of files as they are.
  vscode.window.activeTextEditor = { document: file("a $HOME `id` it's.wr", "") };
  commands["wear.run"]();
  await until(() => sent.length === 1, "the command to run a file");
  check(sent[0].endsWith("a $HOME `id` it'\\''s.wr'"), sent[0]);
} finally {
  context.subscriptions.forEach((s) => s.dispose());
  rmSync(dir, { recursive: true, force: true });
}

const { commandLine } = extension;
const name = "a $HOME `id` \"it's\" \\ !.wr";
if (process.platform !== "win32") {
  const got = execFileSync("sh", ["-c", commandLine(["printf", "%s", name], "/bin/sh")], { encoding: "utf8" });
  check(got === name, `through a shell: ${got}`);
}
const power = (words) => commandLine(words, "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe");
check(power(["wear", "run", "C:\\x y\\it's.wr"]) === "wear run 'C:\\x y\\it''s.wr'", "PowerShell");
check(power(["C:\\Program Files\\wear.exe", "run"]) === "& 'C:\\Program Files\\wear.exe' run", "PowerShell with a path");
check(commandLine(["wear", "run", "C:\\x y\\a.wr"], "C:\\Windows\\cmd.exe") === 'wear run "C:\\x y\\a.wr"', "cmd");
console.log("ok");
