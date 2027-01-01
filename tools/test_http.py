#!/usr/bin/env python3
"""End-to-end test of std/http.wr on native and Node, plus the examples/v2/server program.

    python3 tools/test_http.py [--targets native,debug,js,wasm]
"""
import argparse, errno, http.client, os, pathlib, socket, subprocess, sys, tempfile, time, urllib.parse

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
        case "/status": return http.text("body", int(req.query["n"]))
        case "/size": return http.text(str(len(req.query)) + " " + str(len(req.body)))
        case "/twice":
            r = http.text("ok").with_header("Content-Length", "999").with_header("bad name:", "a\x01b\x7f")
            r.headers["Connection"] = "close"
            return r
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

def raw(port, data, parts=1):
    """Sends bytes as they are and returns everything that comes back."""
    with socket.create_connection(("127.0.0.1", port), 10) as s:
        try:
            for i in range(parts): s.sendall(data[len(data) * i // parts:len(data) * (i + 1) // parts])
            s.shutdown(socket.SHUT_WR)
            out = b""
            while part := s.recv(65536): out += part
            return out
        except OSError as e:
            # ENOTCONN: the server had closed the connection before `shutdown`.
            if isinstance(e, ConnectionError) or e.errno == errno.ENOTCONN: return b""
            raise

def hostile(port, target, d):
    """Broken and malicious requests. Whatever happens, the server must go on."""
    get = lambda t, **k: request(port, "GET", t, **k)
    r, _ = get("/evil?v=%E6%97%A5%00%1B%7Fx")
    check("header in utf-8", (r.status, r.getheader("x-name").encode("latin1").decode()), (200, "日   x"))
    r, b = get("/twice")
    check("own headers", (r.status, r.getheader("content-length"), (r.getheader("bad-name-") or "").strip(), b), (200, "2", "a b", "ok"))
    check("request header in utf-8", get("/echo", headers={"X-Test": "日".encode()})[1], "GET|日|")
    for n in (-1, 0, 99, 100, 101, 1000, 123456): check(f"status {n}", get(f"/status?n={n}")[0].status, 500)
    check("odd status", get("/status?n=299")[0].status, 299)
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    for n in (204, 304, 200):
        c.request("GET", f"/status?n={n}")
        r = c.getresponse()
        check(f"body of {n} on a kept connection", (r.status, r.read()), (n, b"body" if n == 200 else b""))
    c.close()
    check("many names", get("/size?" + "&".join(f"a{i}" for i in range(5000)))[1], "1000 0")
    ok = b"GET /json HTTP/1.1\r\nhost: x\r\n\r\n"
    last = b"GET /json HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n"
    check("pipelined", raw(port, ok + ok + last).count(b'{"a": 1}'), 3)
    check("byte by byte", raw(port, last, len(last)).count(b'{"a": 1}'), 1)
    smuggled = b"GET /json HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n"
    for name, data in {
        "length and space": b"POST /echo HTTP/1.1\r\nhost: x\r\ncontent-length : %d\r\n\r\n" % len(smuggled) + smuggled,
        "two lengths": b"POST /echo HTTP/1.1\r\nhost: x\r\ncontent-length: 0\r\ncontent-length: %d\r\n\r\n" % len(smuggled) + smuggled,
        "negative length": b"POST /echo HTTP/1.1\r\nhost: x\r\ncontent-length: -5\r\n\r\n" + smuggled,
        "hexadecimal length": b"POST /echo HTTP/1.1\r\nhost: x\r\ncontent-length: 0x5\r\n\r\n" + smuggled,
        "empty name": b"GET / HTTP/1.1\r\n: x\r\n\r\n" + smuggled,
        "no version": b"GET /\r\n\r\n" + smuggled,
        "only spaces": b"    \r\n\r\n",
        "short version": b"GET / H\r\n\r\n",
        "zeros": b"\0" * 5000 + b"\r\n\r\n",
        "every byte": bytes(range(256)) * 20 + b"\r\n\r\n",
        "tls hello": b"\x16\x03\x01\x02\x00\x01\x00\x01\xfc\x03\x03" + b"\x55" * 200,
    }.items():
        got = raw(port, data)
        check(name, got == b"" or got.startswith(b"HTTP/1.1 400"), True)
        check(name + " is one request", b'{"a": 1}' in got, False)
    check("huge length", raw(port, b"POST /echo HTTP/1.1\r\nhost: x\r\ncontent-length: 999999999999\r\n\r\n")[9:12] in (b"413", b"", b"400"), True)
    check("huge head", raw(port, b"GET / HTTP/1.1\r\nx: " + b"a" * 200000 + b"\r\n\r\n")[9:12] in (b"431", b""), True)
    check("half a request", raw(port, b"POST /echo HTTP/1.1\r\nhost: x\r\ncontent-length: 50\r\n\r\nhalf")[9:12] in (b"", b"400"), True)
    big = b"x" * (3 << 20)
    check("large body", request(port, "POST", "/size", big)[1], f"0 {len(big)}")
    if hasattr(os, "mkfifo"):
        os.mkfifo(d / "site/pipe")
        check("named pipe", get("/public/pipe")[0].status, 404)
    # Clients that never finish must not keep the others waiting.
    slow = [socket.create_connection(("127.0.0.1", port), 10) for _ in range(100)]
    for i, s in enumerate(slow): s.sendall(b"GET /json HTTP/1.1\r\nx: y"[:i % 27])
    t = time.time()
    check("next to slow clients", get("/json")[0].status, 201)
    check("quickly", time.time() - t < 2, True)
    for s in slow: s.close()
    # Answers that are not read.
    deaf = [socket.create_connection(("127.0.0.1", port), 10) for _ in range(20)]
    for s in deaf: s.sendall(b"GET /public/sub/data.bin HTTP/1.1\r\nhost: x\r\n\r\n" * 30)
    check("next to deaf clients", get("/json")[0].status, 201)
    for s in deaf:
        s.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, b"\1\0\0\0\0\0\0\0")
        s.close()
    check("afterwards", get("/json")[0].status, 201)

def build(source, target, out):
    asan = "-fsanitize=address,undefined -fno-omit-frame-pointer -DWR_LIBC_MALLOC"
    flags = {"native": [], "debug": ["--debug", "--cflags", asan], "js": ["--target", "js"], "wasm": ["--target", "wasm"]}[target]
    node = target in ("js", "wasm")
    exe = out / ("app.mjs" if node else "app")
    subprocess.run([WEAR, "build", str(source), *flags, "-o", str(exe)], check=True)
    return ["node", str(exe)] if node else [str(exe)]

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
        cmd = build(d / "app.wr", target, d) + [str(port)]
        p = start(cmd, port, d)
        busy = subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20)
        check("busy port", (busy.returncode, busy.stderr.splitlines()[:1]), (1, [f"error: OSError: http: cannot listen on 127.0.0.1:{port}"]))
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
        hostile(port, target, d)
        check("still running", p.poll(), None)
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
    ap.add_argument("--targets", default="native,js,wasm")
    for t in ap.parse_args().targets.split(","): run(t)
    sys.exit(failed > 0)

main()
