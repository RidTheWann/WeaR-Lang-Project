#!/usr/bin/env python3
"""End-to-end test of std/http.wr on native and Node, plus the examples/v2/server program.

    python3 tools/test_http.py [--targets native,debug,js]
"""
import argparse, http.client, os, pathlib, socket, subprocess, sys, tempfile, time, urllib.parse

ROOT = pathlib.Path(__file__).resolve().parent.parent
WEAR = os.environ.get("WEAR", str(ROOT / "target/release/wear"))
APP = r'''
import http
import os

def handle(req: http.Request) -> http.Response:
    match req.path:
        case "/": return http.html("<h1>hi</h1>")
        case "/echo": return http.text(f"{req.method}|{req.headers.get('x-test', '-')}|{req.body}")
        case "/query":
            return http.text("&".join([f"{k}={v}" for k, v in req.query.items()]))
        case "/form": return http.text(req.form().get("isi", "?"))
        case "/evil": return http.text("x").with_header("x-name", req.query.get("v", ""))
        case "/fail": raise ValueError("on purpose")
        case "/go": return http.redirect("/")
        case "/json": return http.json('{"a": 1}', 201)
    if req.path.startswith("/public/"):
        return http.files("site", http.Request(req.method, req.path[7:], req.query, req.headers, req.body))
    return http.not_found()

http.serve(int(os.args()[0]), handle)
'''

failed = 0
def check(name, got, want):
    global failed
    if got != want:
        failed += 1
        print(f"FAIL  {name}\n      expected {want!r}\n      got      {got!r}")

def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]

def start(cmd, port, cwd):
    p = subprocess.Popen(cmd, cwd=cwd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, start_new_session=True)
    for _ in range(600):
        if p.poll() is not None: raise SystemExit("server ended early:\n" + p.stderr.read())
        try: socket.create_connection(("127.0.0.1", port), 1).close(); return p
        except OSError: time.sleep(0.05)
    raise SystemExit("server did not start")

def stop(p):
    p.terminate()
    return p.communicate(timeout=10)[1]

def request(port, method, target, body=None, headers={}):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    c.request(method, target, body, headers)
    r = c.getresponse()
    data = r.read()
    c.close()
    return r, data.decode("utf-8", "replace")

def build(source, target, out):
    flags = {"native": [], "debug": ["--debug"], "js": ["--target", "js"]}[target]
    exe = out / ("app.mjs" if target == "js" else "app")
    subprocess.run([WEAR, "build", str(source), *flags, "-o", str(exe)], check=True)
    return ["node", str(exe)] if target == "js" else [str(exe)]

def run(target):
    with tempfile.TemporaryDirectory() as d:
        d = pathlib.Path(d)
        (d / "app.wr").write_text(APP, encoding="utf-8")
        (d / "site/sub").mkdir(parents=True)
        (d / "site/index.html").write_text("<p>index</p>")
        (d / "site/sub/data.bin").write_bytes(bytes(range(256)) * 1000)
        (d / "secret.txt").write_text("secret")
        (d / "site/.env").write_text("secret")
        port = free_port()
        p = start(build(d / "app.wr", target, d) + [str(port)], port, d)
        get = lambda t, **k: request(port, "GET", t, **k)
        r, b = get("/")
        check("html", (r.status, r.getheader("content-type"), b), (200, "text/html; charset=utf-8", "<h1>hi</h1>"))
        check("echo", request(port, "POST", "/echo", "héllo\nworld".encode(), {"X-Test": "a: b"})[1], "POST|a: b|héllo\nworld")
        check("query", get("/query?a=1&b=two+words&c=%E6%97%A5%F0%9F%98%80&d&a=2&e=%zz%4")[1], "a=2&b=two words&c=日😀&d=&e=%zz%4")
        check("bad utf-8", get("/query?a=%FF%C0%AF%ED%A0%80x&b=%E6%97")[1].encode().count("\ufffd".encode()) >= 3, True)
        check("form", request(port, "POST", "/form", urllib.parse.urlencode({"isi": "a&b=c <é>"}))[1], "a&b=c <é>")
        r, _ = get("/evil?v=a%0D%0Ax-injected:%201")
        check("header injection", (r.getheader("x-injected"), r.getheader("x-name")), (None, "a  x-injected: 1"))
        r, b = get("/fail")
        check("handler error", (r.status, b), (500, "Internal server error"))
        r, _ = get("/go")
        check("redirect", (r.status, r.getheader("location")), (303, "/"))
        r, b = get("/json")
        check("json", (r.status, r.getheader("content-type"), b), (201, "application/json", '{"a": 1}'))
        check("404", get("/nope")[0].status, 404)
        r, b = get("/public/")
        check("index", (r.status, r.getheader("content-type"), b), (200, "text/html; charset=utf-8", "<p>index</p>"))
        r, _ = get("/public/sub/data.bin")
        check("binary", (r.status, r.getheader("content-length"), r.getheader("content-type")), (200, "256000", "application/octet-stream"))
        for path in ("/public/../secret.txt", "/public/%2e%2e/secret.txt", "/public/..%2fsecret.txt", "/public/.env", "/public/sub/%2e%2e/%2e%2e/secret.txt",
                     "/public//etc/passwd", "/public/sub", "/public/%00", "/public/..%5csecret.txt"):
            r, b = get(path)
            check(f"traversal {path}", (r.status, "secret" in b), (404, False))
        r, b = request(port, "HEAD", "/")
        check("head", (r.status, r.getheader("content-length"), b), (200, "11", ""))
        t = time.time()
        c = http.client.HTTPConnection("127.0.0.1", port)
        for i in range(500):
            c.request("GET", f"/query?i={i}")
            check("keep-alive", c.getresponse().read(), f"i={i}".encode())
        t = time.time() - t
        err = stop(p)
        check("error log", err.strip().splitlines()[:1], ["http: GET /fail: on purpose"])
        check("sanitizer", "Sanitizer" in err or "runtime error" in err, False)

        # The example application keeps its data in a file.
        source = (ROOT / "examples/v2/server/catatan.wr").read_text(encoding="utf-8").replace("8080", str(port := free_port()))
        (d / "catatan.wr").write_text(source, encoding="utf-8")
        cmd = build(d / "catatan.wr", target, d)
        p = start(cmd, port, d)
        for text in ("Beli <kopi>", "Tidur"): request(port, "POST", "/tambah", urllib.parse.urlencode({"isi": text}))
        check("list", get("/api/catatan")[1], '["Beli <kopi>","Tidur"]')
        check("escaped", "Beli &lt;kopi&gt;" in get("/")[1], True)
        request(port, "POST", "/hapus?i=0")
        check("bad number", request(port, "POST", "/hapus?i=x")[0].status, 400)
        stop(p)
        p = start(cmd, port, d)
        check("after restart", get("/api/catatan")[1], '["Tidur"]')
        stop(p)
        print(f"{'ok   ' if not failed else 'done '} http on {target}: 500 requests in {t:.2f} s")

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--targets", default="native,js")
    for t in ap.parse_args().targets.split(","): run(t)
    sys.exit(failed > 0)

main()
