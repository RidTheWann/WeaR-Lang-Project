// WeaR for VS Code: talks to `wear lsp` over stdio. The small client below avoids any npm dependency.
const vscode = require("vscode");
const { spawn } = require("child_process");
const path = require("path");

class Client {
  constructor(command, args, env, onNotification, onExit) {
    this.next = 1;
    this.pending = new Map();
    this.buffer = Buffer.alloc(0);
    this.alive = true;
    this.child = spawn(command, args, { env, stdio: ["pipe", "pipe", "ignore"] });
    const stop = (error) => {
      if (!this.alive) return;
      this.alive = false;
      for (const p of this.pending.values()) p.reject(error);
      this.pending.clear();
      onExit(error);
    };
    this.child.on("error", stop);
    this.child.on("exit", (code) => stop(new Error(`wear lsp stopped (${code})`)));
    this.child.stdin.on("error", () => {});
    this.child.stdout.on("data", (chunk) => {
      this.buffer = Buffer.concat([this.buffer, chunk]);
      for (;;) {
        const head = this.buffer.indexOf("\r\n\r\n");
        if (head < 0) return;
        const size = /content-length: *(\d+)/i.exec(this.buffer.toString("ascii", 0, head));
        const start = head + 4;
        if (!size) { this.buffer = this.buffer.subarray(start); continue; }
        const end = start + Number(size[1]);
        if (this.buffer.length < end) return;
        const message = JSON.parse(this.buffer.toString("utf8", start, end));
        this.buffer = this.buffer.subarray(end);
        if (message.id !== undefined && this.pending.has(message.id)) {
          const p = this.pending.get(message.id);
          this.pending.delete(message.id);
          if (message.error) p.reject(new Error(message.error.message));
          else p.resolve(message.result);
        } else if (message.method) {
          onNotification(message.method, message.params);
        }
      }
    });
  }
  send(message) {
    if (!this.alive) return;
    const body = Buffer.from(JSON.stringify({ jsonrpc: "2.0", ...message }));
    this.child.stdin.write(`Content-Length: ${body.length}\r\n\r\n`);
    this.child.stdin.write(body);
  }
  request(method, params) {
    if (!this.alive) return Promise.reject(new Error("wear lsp is not running"));
    const id = this.next++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.send({ id, method, params });
    });
  }
  notify(method, params) { this.send({ method, params }); }
}

// One line for the shell of the terminal. File names may hold spaces, quotes, `$` and backticks; none of them may do
// anything there.
function commandLine(words, shell) {
  const name = (shell ?? "").split(/[\\/]/).pop().toLowerCase().replace(/\.exe$/, "");
  if (name === "cmd") {
    return words.map((w) => (/^[\w./\\:-]+$/.test(w) ? w : `"${w}"`)).join(" ");
  }
  if (name === "powershell" || name === "pwsh") {
    // PowerShell takes curly quotes for straight ones. A quoted program needs `&`.
    const line = words.map((w) => (/^[\w./\\:-]+$/.test(w) ? w : `'${w.replace(/['\u2018-\u201b]/g, "$&$&")}'`)).join(" ");
    return line.startsWith("'") ? `& ${line}` : line;
  }
  return words.map((w) => (/^[\w./:-]+$/.test(w) ? w : `'${w.replace(/'/g, "'\\''")}'`)).join(" ");
}

const toRange = (r) => new vscode.Range(r.start.line, r.start.character, r.end.line, r.end.character);

async function activate(context) {
  const config = () => vscode.workspace.getConfiguration("wear");
  const executable = () => config().get("path") || "wear";
  const diagnostics = vscode.languages.createDiagnosticCollection("wear");
  context.subscriptions.push(diagnostics);

  const inTerminal = (args) => {
    const editor = vscode.window.activeTextEditor;
    if (!editor) return;
    editor.document.save().then(() => {
      const terminal = vscode.window.terminals.find((t) => t.name === "WeaR") ?? vscode.window.createTerminal("WeaR");
      terminal.show(true);
      const file = editor.document.fileName;
      terminal.sendText(commandLine([executable(), ...args(file)], vscode.env.shell));
    });
  };
  context.subscriptions.push(
    vscode.commands.registerCommand("wear.run", () => inTerminal((f) => ["run", f])),
    vscode.commands.registerCommand("wear.buildWeb", () =>
      inTerminal((f) => ["build", f, "--target", "web", "-o", path.join(path.dirname(f), path.basename(f, ".wr") + ".html")])),
  );

  const env = { ...process.env };
  if (config().get("messageLanguage") !== "auto") env.WEAR_LANG = config().get("messageLanguage");
  const client = new Client(executable(), ["lsp"], env, (method, params) => {
    if (method !== "textDocument/publishDiagnostics") return;
    diagnostics.set(vscode.Uri.parse(params.uri), params.diagnostics.map((d) => {
      const out = new vscode.Diagnostic(toRange(d.range), d.message, (d.severity ?? 1) - 1);
      out.source = "wear";
      return out;
    }));
  }, (error) => {
    diagnostics.clear();
    vscode.window.showWarningMessage(
      error.code === "ENOENT"
        ? `WeaR: cannot find "${executable()}". Install WeaR or set "wear.path".`
        : `WeaR: ${error.message}`);
  });
  context.subscriptions.push({
    dispose: () => {
      client.notify("exit");
      client.alive = false; // this end is no failure
      client.child.kill();
    },
  });

  let capabilities;
  try {
    ({ capabilities } = await client.request("initialize", { processId: process.pid, rootUri: null, capabilities: {} }));
  } catch {
    return; // onExit has already told the user
  }
  client.notify("initialized", {});

  const id = (doc) => ({ textDocument: { uri: doc.uri.toString() } });
  const open = (doc) => doc.languageId === "wear" && client.notify("textDocument/didOpen", {
    textDocument: { uri: doc.uri.toString(), languageId: "wear", version: doc.version, text: doc.getText() },
  });
  vscode.workspace.textDocuments.forEach(open);
  const at = (doc, pos) => ({ ...id(doc), position: { line: pos.line, character: pos.character } });
  const quietly = (p) => p.catch(() => null);
  const semantic = capabilities?.semanticTokensProvider;
  if (semantic?.full) {
    const legend = new vscode.SemanticTokensLegend(semantic.legend.tokenTypes, semantic.legend.tokenModifiers);
    context.subscriptions.push(vscode.languages.registerDocumentSemanticTokensProvider("wear", {
      provideDocumentSemanticTokens: async (doc) => {
        const result = await quietly(client.request("textDocument/semanticTokens/full", id(doc)));
        return result ? new vscode.SemanticTokens(Uint32Array.from(result.data)) : null;
      },
    }, legend));
  }
  context.subscriptions.push(
    vscode.workspace.onDidOpenTextDocument(open),
    vscode.workspace.onDidChangeTextDocument((e) => e.document.languageId === "wear" && client.notify("textDocument/didChange", {
      textDocument: { uri: e.document.uri.toString(), version: e.document.version },
      contentChanges: [{ text: e.document.getText() }],
    })),
    // The server then checks the other open files again: they may import this one.
    vscode.workspace.onDidSaveTextDocument((doc) => doc.languageId === "wear" && client.notify("textDocument/didSave", id(doc))),
    vscode.workspace.onDidCloseTextDocument((doc) => {
      if (doc.languageId !== "wear") return;
      client.notify("textDocument/didClose", id(doc));
      diagnostics.delete(doc.uri);
    }),
    vscode.languages.registerDocumentFormattingEditProvider("wear", {
      provideDocumentFormattingEdits: async (doc, options) => {
        const edits = await quietly(client.request("textDocument/formatting", { ...id(doc), options }));
        return (edits ?? []).map((e) => vscode.TextEdit.replace(toRange(e.range), e.newText));
      },
    }),
    vscode.languages.registerCompletionItemProvider("wear", {
      provideCompletionItems: async (doc, pos) => {
        const result = await quietly(client.request("textDocument/completion", at(doc, pos)));
        const items = Array.isArray(result) ? result : result?.items ?? [];
        return items.map((i) => {
          const kind = i.kind === 24 ? vscode.CompletionItemKind.Operator
            : i.kind === 14 ? vscode.CompletionItemKind.Keyword : (i.kind ?? 1) - 1;
          const item = new vscode.CompletionItem(i.label, kind);
          item.detail = i.detail;
          item.documentation = i.documentation?.kind === "markdown"
            ? new vscode.MarkdownString(i.documentation.value) : i.documentation?.value ?? i.documentation;
          if (i.textEdit) {
            item.range = toRange(i.textEdit.range);
            item.insertText = i.textEdit.newText;
          }
          return item;
        });
      },
    }, ...(capabilities?.completionProvider?.triggerCharacters ?? ["."])),
    vscode.languages.registerDefinitionProvider("wear", {
      provideDefinition: async (doc, pos) => {
        const place = await quietly(client.request("textDocument/definition", at(doc, pos)));
        return place ? new vscode.Location(vscode.Uri.parse(place.uri), toRange(place.range)) : null;
      },
    }),
    vscode.languages.registerHoverProvider("wear", {
      provideHover: async (doc, pos) => {
        const hover = await quietly(client.request("textDocument/hover", at(doc, pos)));
        const text = hover?.contents?.value ?? hover?.contents;
        return text ? new vscode.Hover(new vscode.MarkdownString(String(text)), hover.range && toRange(hover.range)) : null;
      },
    }),
    vscode.languages.registerDocumentSymbolProvider("wear", {
      provideDocumentSymbols: async (doc) => {
        const symbols = await quietly(client.request("textDocument/documentSymbol", id(doc)));
        const convert = (s) => {
          const range = toRange(s.range ?? s.location.range);
          const out = new vscode.DocumentSymbol(s.name, s.detail ?? "", s.kind - 1, range, s.selectionRange ? toRange(s.selectionRange) : range);
          out.children = (s.children ?? []).map(convert);
          return out;
        };
        return (symbols ?? []).map(convert);
      },
    }),
  );
}

module.exports = { activate, deactivate() {}, commandLine };
