// The network for `fetch` of std/asyncio.wr. A page asks the servers itself. Elsewhere the program waits inside of
// `asyncio.run`: in Node a thread of its own asks them, and a worker of a browser asks one after the other.
const wear_net = (() => {
  // Texts of these two functions are the program of the thread, so they cannot use anything from outside.
  async function ask(url, method, headers, body) {
    try {
      const r = await fetch(url, { method, headers: JSON.parse(headers), body: body === "" ? undefined : body });
      return [r.status, JSON.stringify(Object.fromEntries(r.headers)), await r.text()];
    } catch (e) {
      return [0, "{}", String(e?.cause?.message || e?.message || e)];
    }
  }
  function thread(ask) {
    const { channel, bell } = require("node:worker_threads").workerData;
    channel.on("message", async ([id, ...request]) => {
      channel.postMessage([id, ...(await ask(...request))]);
      Atomics.add(bell, 0, 1);
      Atomics.notify(bell, 0);
    });
  }
  function askNow(url, method, headers, body) {
    try {
      const x = new XMLHttpRequest();
      x.open(method, url, false);
      for (const [name, value] of Object.entries(JSON.parse(headers))) x.setRequestHeader(name, value);
      x.send(body === "" ? undefined : body);
      const lines = x.getAllResponseHeaders().split("\r\n").filter((l) => l.includes(": "));
      const pairs = lines.map((l) => [l.slice(0, l.indexOf(": ")).toLowerCase(), l.slice(l.indexOf(": ") + 2)]);
      return [x.status, JSON.stringify(Object.fromEntries(pairs)), x.responseText];
    } catch (e) {
      return [0, "{}", String(e?.message ?? e)];
    }
  }

  const threads = globalThis.process?.getBuiltinModule?.("node:worker_threads");
  let channel, bell, seen = 0; // `bell` counts the answers of the thread
  function start() {
    const pair = new threads.MessageChannel();
    channel = pair.port1;
    bell = new Int32Array(new SharedArrayBuffer(4));
    const options = { eval: true, workerData: { channel: pair.port2, bell }, transferList: [pair.port2] };
    new threads.Worker(`(${thread})(${ask})`, options).unref();
  }

  return {
    // `answer(id, status, headers, text)`; status 0 means that there was no answer, and `text` tells why.
    start(id, url, method, headers, body, answer) {
      if (threads) {
        if (!channel) start();
        channel.postMessage([Number(id), url, method, headers, body]);
      } else if (typeof document === "object") {
        ask(url, method, headers, body).then((a) => answer(Number(id), ...a));
      } else {
        answer(Number(id), ...askNow(url, method, headers, body));
      }
    },
    take(answer) {
      if (!channel) return;
      seen = Atomics.load(bell, 0);
      for (let got; (got = threads.receiveMessageOnPort(channel)); ) answer(...got.message);
    },
    // Until an answer comes, but not longer than this.
    wait(seconds) {
      if (bell) Atomics.wait(bell, 0, seen, seconds * 1000);
    },
  };
})();
