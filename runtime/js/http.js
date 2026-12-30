// Node side of std/http.wr.
const wear_http = {
  serve(host, port, answer) {
    const load = (name) => globalThis.process?.getBuiltinModule?.(name);
    const http = load("node:http"), fs = load("node:fs");
    if (!http) throw new Error("http.serve needs Node 22 or a native build");
    const LIMIT = 16 * 1024 * 1024;
    const server = http.createServer({ maxHeaderSize: 64 * 1024 }, (req, res) => {
      const chunks = [];
      let size = 0;
      req.on("data", (c) => {
        size += c.length;
        if (size <= LIMIT) chunks.push(c);
        else if (!res.headersSent) { res.writeHead(413, { connection: "close" }); res.end(); }
      });
      req.on("end", () => {
        if (res.headersSent) return;
        // Node reads and writes one byte per character here; the rest of WeaR uses UTF-8.
        const utf8 = (s) => Buffer.from(s, "latin1").toString("utf8");
        const raw = [];
        for (let i = 0; i < req.rawHeaders.length; i += 2) raw.push(`${req.rawHeaders[i]}: ${req.rawHeaders[i + 1]}`);
        const out = answer(req.method, utf8(req.url), utf8(raw.join("\n")), Buffer.concat(chunks).toString("utf8"));
        const a = out.indexOf("\n"), b = out.indexOf("\n", a + 1), c = out.indexOf("\r\n\r\n", b);
        const status = Number(out.slice(0, a)), file = out.slice(a + 1, b);
        const headers = [];
        for (const line of out.slice(b + 1, c).split("\r\n")) {
          const colon = line.indexOf(": ");
          if (colon > 0) headers.push(line.slice(0, colon), Buffer.from(line.slice(colon + 2), "utf8").toString("latin1"));
        }
        let body = Buffer.from(out.slice(c + 4), "utf8");
        if (file) {
          try {
            body = fs.readFileSync(file);
          } catch {
            res.writeHead(404, { "content-type": "text/plain" });
            res.end("Not found");
            return;
          }
        }
        headers.push("content-length", String(body.length));
        res.writeHead(status, headers);
        res.end(req.method === "HEAD" ? undefined : body);
      });
    });
    server.on("error", (e) => {
      console.error(`error: IOError: http: cannot listen on ${host}:${port} (${e.code ?? e.message})`);
      process.exitCode = 1;
    });
    server.listen(Number(port), host);
  },
};
