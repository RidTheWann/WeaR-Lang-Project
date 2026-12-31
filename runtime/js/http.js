// Node side of std/http.wr. `serve` must wait like the one of native programs, but the server of Node only works while the
// program does nothing. So the server runs in a thread of its own; the program sleeps until that has a request for it.
const wear_http = (() => {
  // The text of this function is the program of the thread, so it cannot use anything from outside.
  function thread() {
    const { workerData, receiveMessageOnPort } = require("node:worker_threads");
    const { host, port, channel, bell } = workerData;
    const http = require("node:http"), fs = require("node:fs");
    const LIMIT = 16 * 1024 * 1024;
    const tell = (message) => {
      channel.postMessage(message);
      Atomics.add(bell, 0, 1);
      Atomics.notify(bell, 0);
    };
    // Waits as well: a client may close its sending side after the request, and Node then drops an answer that comes later.
    const ask = (request) => {
      const rung = Atomics.load(bell, 1);
      tell({ request });
      Atomics.wait(bell, 1, rung);
      return receiveMessageOnPort(channel).message;
    };
    // Node reads and writes one byte per character here; the rest of WeaR uses UTF-8.
    const utf8 = (s) => Buffer.from(s, "latin1").toString("utf8");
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
        const raw = [];
        for (let i = 0; i < req.rawHeaders.length; i += 2) raw.push(`${req.rawHeaders[i]}: ${req.rawHeaders[i + 1]}`);
        reply(res, ask([req.method, utf8(req.url), utf8(raw.join("\n")), Buffer.concat(chunks).toString("utf8")]));
      });
    });
    function reply(res, out) {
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
          if (!fs.statSync(file).isFile()) throw new Error("not a file"); // reading a pipe would never end
          body = fs.readFileSync(file);
        } catch {
          res.writeHead(404, { "content-type": "text/plain" });
          res.end("Not found");
          return;
        }
      }
      headers.push("content-length", String(body.length));
      res.writeHead(status, headers);
      res.end(res.req.method === "HEAD" ? undefined : body);
    }
    server.on("error", () => tell({ failed: true }));
    process.on("uncaughtException", (e) => tell({ broken: String(e?.stack ?? e) })); // nobody else would report it
    server.listen(Number(port), host);
  }

  return {
    // Only comes back, with false, when the server cannot listen.
    serve(host, port, answer) {
      const threads = globalThis.process?.getBuiltinModule?.("node:worker_threads");
      if (!threads) throw new Error("http.serve needs Node 22 or a native build");
      const { port1: channel, port2 } = new threads.MessageChannel();
      const bell = new Int32Array(new SharedArrayBuffer(8)); // counts messages: of the thread, of the program
      const workerData = { host, port: Number(port), channel: port2, bell };
      const worker = new threads.Worker(`(${thread})()`, { eval: true, workerData, transferList: [port2] });
      try {
        for (;;) {
          const rung = Atomics.load(bell, 0);
          for (let got; (got = threads.receiveMessageOnPort(channel)); ) {
            const { request, failed, broken } = got.message;
            if (failed) return false;
            if (broken) throw new Error(broken);
            channel.postMessage(answer(...request));
            Atomics.add(bell, 1, 1);
            Atomics.notify(bell, 1);
          }
          Atomics.wait(bell, 0, rung);
        }
      } finally {
        worker.terminate(); // the handler ended the program, or there is no server
      }
    },
  };
})();
