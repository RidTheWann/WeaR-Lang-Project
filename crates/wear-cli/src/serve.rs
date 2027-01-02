//! `wear serve`: a tiny HTTP server for developing web pages. It only listens on 127.0.0.1.

use crate::args::{Mode, Opts};
use crate::front;
use crate::run;
use crate::ui::{self, tr};
use crate::{build, cache, json, web};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wear_sema::Tests;

struct Server {
    file: PathBuf,
    opts: Opts,
    port: u16,
    /// Files the last page was built from; the page reloads itself when one of them changes.
    inputs: Mutex<Vec<PathBuf>>,
}

const STAMP: &str = "/__wear/stamp";

pub fn serve(opts: &Opts) -> Result<i32, i32> {
    let file = crate::project::main_file(opts, "serve")?;
    front::read_source(&file).map_err(|message| {
        ui::error(&message);
        front::EXIT_COMPILE_ERROR
    })?;
    let listener = listen(opts.port).map_err(|e| {
        let port = opts.port.unwrap_or(FIRST_PORT);
        ui::error(&tr!("cannot use port {port}: {e}", "tidak bisa memakai port {port}: {e}"));
        front::EXIT_COMPILE_ERROR
    })?;
    let port = listener.local_addr().map(|a| a.port()).unwrap_or_default();
    let shown = file.display();
    ui::outln(&tr!(
        "Serving {shown} at http://127.0.0.1:{port}/ (Ctrl+C to stop)",
        "Menyajikan {shown} di http://127.0.0.1:{port}/ (Ctrl+C untuk berhenti)"
    ));
    let inputs = Mutex::new(vec![file.clone()]);
    let server = Arc::new(Server { file, opts: opts.clone(), port, inputs });
    for stream in listener.incoming().flatten() {
        let server = server.clone();
        // The compiler recurses over the program, see `main`.
        let _ = std::thread::Builder::new().stack_size(crate::STACK).spawn(move || {
            let _ = handle(&server, stream);
        });
    }
    Ok(0)
}

const FIRST_PORT: u16 = 8000;

/// The requested port, or the first free one from 8000 on.
fn listen(port: Option<u16>) -> std::io::Result<TcpListener> {
    if let Some(port) = port {
        return TcpListener::bind(("127.0.0.1", port));
    }
    (FIRST_PORT..FIRST_PORT + 20)
        .find_map(|p| TcpListener::bind(("127.0.0.1", p)).ok())
        .map_or_else(|| TcpListener::bind(("127.0.0.1", 0)), Ok)
}

fn handle(server: &Server, stream: TcpStream) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    // A request head is small; more than this is not a browser.
    let mut reader = BufReader::new(stream.try_clone()?.take(64 << 10));
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut host = String::new();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.eq_ignore_ascii_case("host") {
                host = value.trim().to_string();
            }
        }
    }
    let mut words = line.split_whitespace();
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or("/"));
    let reply = if !is_local(&host, server.port) {
        // Another site whose name was pointed at 127.0.0.1 must not read local files.
        Reply::text(403, "forbidden host")
    } else if method != "GET" && method != "HEAD" {
        Reply::text(405, "only GET is supported")
    } else {
        answer(server, target.split(['?', '#']).next().unwrap_or("/"))
    };
    let mut stream = stream;
    let reason = match reply.status {
        200 => "OK",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Method Not Allowed",
    };
    write!(
        stream,
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        reply.status,
        reply.mime,
        reply.body.len()
    )?;
    if method != "HEAD" {
        stream.write_all(&reply.body)?;
    }
    stream.flush()
}

fn is_local(host: &str, port: u16) -> bool {
    ["127.0.0.1", "localhost"].iter().any(|name| host == *name || host == format!("{name}:{port}"))
}

struct Reply {
    status: u16,
    mime: &'static str,
    body: Vec<u8>,
}

impl Reply {
    fn text(status: u16, text: &str) -> Reply {
        Reply { status, mime: "text/plain; charset=utf-8", body: text.as_bytes().to_vec() }
    }
    fn html(text: String) -> Reply {
        Reply { status: 200, mime: "text/html; charset=utf-8", body: text.into_bytes() }
    }
}

fn answer(server: &Server, path: &str) -> Reply {
    if path == "/" || path == "/index.html" {
        return Reply::html(page(server));
    }
    if path == STAMP {
        let inputs = server.inputs.lock().map(|i| i.clone()).unwrap_or_default();
        return Reply::text(200, &stamp(&inputs));
    }
    // Images, sounds and other files next to the program.
    let root = server.file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    match static_file(root, path) {
        Some((file, body)) => Reply { status: 200, mime: mime_type(&file), body },
        None => Reply::text(404, "not found"),
    }
}

/// Reads a file below `root`. Hidden files and everything outside are not served.
fn static_file(root: &Path, url: &str) -> Option<(PathBuf, Vec<u8>)> {
    let relative = PathBuf::from(percent_decode(url)?.trim_start_matches('/'));
    let plain = |c: Component| matches!(c, Component::Normal(n) if !n.to_string_lossy().starts_with('.'));
    if !relative.components().all(plain) {
        return None;
    }
    // Links must not lead outside either.
    let root = root.canonicalize().ok()?;
    let file = root.join(relative).canonicalize().ok()?;
    if !file.starts_with(&root) || !file.is_file() {
        return None;
    }
    let body = std::fs::read(&file).ok()?;
    Some((file, body))
}

fn percent_decode(text: &str) -> Option<String> {
    let mut out = vec![];
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let (hi, lo) = (bytes.next()?, bytes.next()?);
            let digit = |b: u8| (b as char).to_digit(16);
            out.push((digit(hi)? * 16 + digit(lo)?) as u8);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok().filter(|t| !t.contains('\0'))
}

fn mime_type(path: &Path) -> &'static str {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "wasm" => "application/wasm",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "woff2" => "font/woff2",
        "txt" | "md" | "csv" | "wr" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Changes whenever one of the files changes.
fn stamp(files: &[PathBuf]) -> String {
    cache::key(&[format!("{:?}", run::stamps(files)).as_bytes()])[..16].to_string()
}

/// The program as a page, or its errors as a page.
fn page(server: &Server) -> String {
    let opts = &server.opts;
    let before = stamp(std::slice::from_ref(&server.file));
    let built = front::read_source(&server.file).map_err(|message| (message, vec![])).and_then(|text| {
        let kind = build::Kind::Web;
        let dialect = opts.dialect.as_deref();
        let unit = front::analyse(&server.file, text, kind.sema_target(opts), dialect, Default::default(), Tests::LeaveOut);
        ui::err(&front::render_all(&unit.map, &unit.diags, ui::stderr_color()));
        if unit.program.is_none() {
            return Err((front::render_all(&unit.map, &unit.diags, false), unit.inputs));
        }
        match web::page(&unit, opts.mode.unwrap_or(Mode::Quick), opts) {
            Ok(html) => Ok((html, unit.inputs)),
            Err(_) => Err((tr!("see the terminal", "lihat terminal"), unit.inputs)),
        }
    });
    let shown = server.file.display();
    let (html, inputs) = match built {
        Ok((html, inputs)) => {
            ui::note(&tr!("built {shown}", "{shown} dibangun"));
            (html, inputs)
        }
        Err((report, inputs)) => (error_page(&report), inputs),
    };
    let inputs = if inputs.is_empty() { vec![server.file.clone()] } else { inputs };
    // A change during the build must reload the page as well.
    let changed = stamp(std::slice::from_ref(&server.file)) != before;
    let current = if changed { String::new() } else { stamp(&inputs) };
    if let Ok(mut slot) = server.inputs.lock() {
        *slot = inputs;
    }
    let script = format!(
        "<script>(() => {{ const seen = {}; setInterval(async () => {{ try {{ \
         const now = await (await fetch(\"{STAMP}\")).text(); if (now !== seen) location.reload(); \
         }} catch {{}} }}, 700); }})();</script>",
        json::quote(&current)
    );
    match html.rfind("</body>") {
        Some(at) => format!("{}{script}{}", &html[..at], &html[at..]),
        None => html + &script,
    }
}

pub fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn error_page(report: &str) -> String {
    let title = tr!("Compile error", "Galat kompilasi");
    let report = escape_html(report);
    format!(
        "<!doctype html>\n<html><head><meta charset=\"utf-8\"><title>{title}</title>\
         <meta name=\"viewport\" content=\"width=device-width\"><style>\
         :root{{color-scheme:light dark}}body{{font:15px/1.5 system-ui,sans-serif;margin:2rem}}\
         h1{{font-size:1.2rem;color:#d1242f}}pre{{font:13px/1.5 ui-monospace,monospace;padding:1rem;\
         border:1px solid #8884;border-radius:6px;overflow:auto}}</style></head>\
         <body><h1>{title}</h1><pre>{report}</pre></body></html>\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_below_the_root_are_served() {
        let root = std::env::temp_dir().join(format!("wear-serve-{}", std::process::id()));
        std::fs::create_dir_all(root.join("img")).unwrap();
        std::fs::write(root.join("img/a b.png"), b"x").unwrap();
        std::fs::write(root.join(".secret"), b"x").unwrap();
        assert!(static_file(&root, "/img/a%20b.png").is_some());
        for bad in ["/../etc/passwd", "/img/../../x", "/%2e%2e/etc/passwd", "/.secret", "/img", "/none", "/%zz", "//etc/passwd"] {
            assert!(static_file(&root, bad).is_none(), "{bad}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn host_header_must_be_local() {
        assert!(is_local("127.0.0.1:8000", 8000) && is_local("localhost:8000", 8000));
        assert!(!is_local("evil.example:8000", 8000) && !is_local("", 8000));
    }
}
