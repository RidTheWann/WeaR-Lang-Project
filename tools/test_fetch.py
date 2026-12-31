#!/usr/bin/env python3
"""End-to-end test of `asyncio.fetch` on native and Node with a server of its own.

    python3 tools/test_fetch.py [--targets native,debug,js,wasm]
"""
import argparse, http.server, json, os, pathlib, subprocess, sys, tempfile, threading, time

ROOT = pathlib.Path(__file__).resolve().parent.parent
WEAR = os.environ.get("WEAR", str(ROOT / "target/release/wear"))
APP = r'''
import asyncio, os, time
base = os.environ["BASE"]

async def one(path):
    r = await asyncio.fetch(base + path)
    return f"{r.status} {r.ok} {r.text}"

async def main():
    r = await asyncio.fetch(base + "/json")
    print(r.status, r.ok, r.headers["x-test"], r.json()["name"], r.json()["n"][1])
    r = await asyncio.fetch(base + "/move")
    print(r.status, r.json()["name"], r)
    print(await one("/other"))
    r = await asyncio.fetch(base + "/x", method="POST", body="héllo", headers={"X-Token": "t1"})
    print(r.status, r.text)
    print((await asyncio.fetch(base + "/x", "PUT", "{}")).text)
    r = await asyncio.fetch(base + "/json", method="HEAD")
    print(r.status, r.text == "")
    start = time.perf_counter()
    print(await asyncio.gather(one("/slow/0.6"), one("/slow/0.4"), one("/slow/0.2")))
    print("side by side" if time.perf_counter() - start < 1.1 else "one after the other")
    ticks = 0
    async def tick():
        nonlocal ticks
        while True:
            await asyncio.sleep(0.02)
            ticks += 1
    t = asyncio.create_task(tick())
    try:
        await asyncio.wait_for(asyncio.fetch(base + "/slow/2"), 0.3)
        print("it came")
    except TimeoutError:
        print("too slow")
    t.cancel()
    print("others went on" if ticks > 3 else "others waited")
    print(await one("/other"))
    try:
        await asyncio.fetch("file:///etc/hostname")
    except ConnectionError:
        print("only the web")

asyncio.run(main())
'''
WANT = '''200 true yes Budi é 2
200 Budi é <Response 200>
404 false nothing here
201 POST héllo t1
PUT {} None
200 true
['200 true slow 0.6', '200 true slow 0.4', '200 true slow 0.2']
%s
404 false nothing here
only the web
'''

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args): pass

    def reply(self, status, body, headers={}):
        data = body.encode()
        try:
            self.send_response(status)
            self.send_header("Content-Length", str(len(data)))
            for name, value in headers.items(): self.send_header(name, value)
            self.end_headers()
            if self.command != "HEAD": self.wfile.write(data)
        except OSError: pass  # the client did not wait

    def do_GET(self):
        if self.path.startswith("/slow/"):
            time.sleep(float(self.path[6:]))
            self.reply(200, "slow " + self.path[6:])
        elif self.path == "/json": self.reply(200, json.dumps({"name": "Budi é", "n": [1, 2]}), {"X-Test": "yes"})
        elif self.path == "/move": self.reply(302, "", {"Location": "/json"})
        else: self.reply(404, "nothing here")
    do_HEAD = do_GET

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0))).decode()
        self.reply(201, f"{self.command} {body} {self.headers.get('X-Token')}")
    do_PUT = do_POST

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--targets", default="native,js,wasm")
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    env = {**os.environ, "BASE": f"http://127.0.0.1:{server.server_address[1]}"}
    failed = False
    with tempfile.TemporaryDirectory() as d:
        file = pathlib.Path(d) / "app.wr"
        file.write_text(APP, encoding="utf-8")
        for target in ap.parse_args().targets.split(","):
            native = target in ("native", "debug")
            flags = [] if target == "native" else ["--debug"] if target == "debug" else ["--target", target]
            p = subprocess.run([WEAR, "run", *flags, str(file)], env=env, capture_output=True, text=True, encoding="utf-8", timeout=300)
            want = WANT % ("one after the other\nit came\nothers waited" if native else "side by side\ntoo slow\nothers went on")
            ok = (p.returncode, p.stdout, p.stderr) == (0, want, "")
            failed |= not ok
            print(f"ok    fetch on {target}" if ok else f"FAIL  {target}: status {p.returncode}\n{p.stdout}{p.stderr}")
    sys.exit(failed)

main()
