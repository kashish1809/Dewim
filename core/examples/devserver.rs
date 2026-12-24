//! Runs Dewim's real backend behind a small local web server, so the frontend
//! can be developed and tested in an ordinary browser without building Tauri.
//!
//!   cargo run --example devserver -- <static-dir> [port]

use dewim_core::Json;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Component, Path, PathBuf},
    sync::{mpsc, Mutex},
    thread,
};

static CLIENTS: Mutex<Vec<mpsc::Sender<String>>> = Mutex::new(Vec::new());

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().unwrap_or_else(|| "dist".into()));
    let port: u16 = args.next().and_then(|p| p.parse().ok()).unwrap_or(1421);
    dewim_core::set_emitter(|name, payload| {
        let msg = format!("data: [{},{payload}]\n\n", Json::from(name));
        CLIENTS.lock().unwrap().retain(|c| c.send(msg.clone()).is_ok());
    });
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("port is in use");
    println!("Dewim dev server: http://127.0.0.1:{port}");
    for stream in listener.incoming().flatten() {
        let root = root.clone();
        thread::spawn(move || {
            let _ = serve(stream, &root, port);
        });
    }
}

fn serve(mut s: TcpStream, root: &Path, port: u16) -> std::io::Result<()> {
    let mut r = BufReader::new(s.try_clone()?);
    let mut first = String::new();
    r.read_line(&mut first)?;
    let (mut len, mut marked, mut host_ok) = (0usize, false, false);
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        let (k, v) = line.trim().split_once(':').unwrap_or(("", ""));
        match k.to_ascii_lowercase().as_str() {
            "content-length" => len = v.trim().parse().unwrap_or(0),
            "x-dewim" => marked = true,
            "host" => host_ok = [format!("127.0.0.1:{port}"), format!("localhost:{port}")].contains(&v.trim().to_string()),
            _ => {}
        }
    }
    let path = first.split(' ').nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
    // Only our own page may call the backend: other sites can't set this
    // header without a CORS preflight, which this server never allows.
    if !host_ok || (path == "/call" && !marked) {
        return reply(&mut s, 403, "text/plain", b"forbidden");
    }
    match path.as_str() {
        "/call" => {
            let mut body = vec![0; len];
            r.read_exact(&mut body)?;
            let out = Json::parse(&String::from_utf8_lossy(&body))
                .and_then(|j| dewim_core::dispatch(j.str_arg("cmd")?, j.get("args")));
            let text = match out {
                Ok(v) => format!("{{\"ok\":{v}}}"),
                Err(e) => format!("{{\"error\":{}}}", Json::from(e)),
            };
            reply(&mut s, 200, "application/json", text.as_bytes())
        }
        "/events" => {
            let (tx, rx) = mpsc::channel();
            CLIENTS.lock().unwrap().push(tx);
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\n\r\n: hi\n\n")?;
            for msg in rx {
                s.write_all(msg.as_bytes())?;
            }
            Ok(())
        }
        _ => {
            let rel = PathBuf::from(if path == "/" { "index.html" } else { path.trim_start_matches('/') });
            if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
                return reply(&mut s, 403, "text/plain", b"forbidden");
            }
            match fs::read(root.join(&rel)) {
                Ok(data) => reply(&mut s, 200, mime(&rel), &data),
                Err(_) => reply(&mut s, 404, "text/plain", b"not found"),
            }
        }
    }
}

fn reply(s: &mut TcpStream, code: u16, mime: &str, body: &[u8]) -> std::io::Result<()> {
    write!(s, "HTTP/1.1 {code} X\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", body.len())?;
    s.write_all(body)
}

fn mime(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}
