//! Office documents: editing with ONLYOFFICE Document Server in Docker, and a
//! read-only PDF made by LibreOffice when that isn't set up.
//!
//! The document server fetches files from, and posts saves to, a small HTTP
//! server here. It listens only on 127.0.0.1 and Docker's bridge address, every
//! address holds a random token, and only documents opened by the user exist in it.

use crate::{emit, files, Json, Res};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering},
        Condvar, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};

mod crypto;
mod http;

const CONTAINER: &str = "dewim-onlyoffice";
const IMAGE: &str = "onlyoffice/documentserver";
const PROGRESS: &str = "office-progress";

/// Where the document server listens on this computer (changed only by tests).
static DS_PORT: AtomicU16 = AtomicU16::new(8088);
static STARTED: AtomicBool = AtomicBool::new(false);
static PULL: Mutex<Option<Child>> = Mutex::new(None);
static STATE: Mutex<Option<State>> = Mutex::new(None);
static SAVED: Condvar = Condvar::new();
static CONVERT: Mutex<()> = Mutex::new(());

struct State {
    port: u16,
    token: String,
    secret: String,
    docs: HashMap<String, Doc>,
}

struct Doc {
    path: PathBuf,
    /// Names one editing session. New after each final save, as ONLYOFFICE requires.
    key: String,
    /// The file as we last read or wrote it, to notice changes by other programs.
    mtime: Option<i64>,
    /// Where saves go when they must not replace the original.
    copy: Option<PathBuf>,
    /// Sessions whose unsaved changes the user chose to throw away.
    discarded: Vec<String>,
    /// The session whose latest forced save is on disk.
    written: Option<String>,
    /// The mark of the last finished office.save.
    saved: Option<String>,
    error: Option<String>,
}

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "status" => Ok(status()),
        "pull" => pull(),
        "cancel_pull" => {
            stop_pull();
            Ok(Json::Null)
        }
        "start" => start(),
        "stop" => {
            STARTED.store(false, Ordering::SeqCst);
            docker(&["stop", CONTAINER], 60).map(|_| Json::Null)
        }
        "open" => open(a.str_arg("path")?),
        "save" => save(a.str_arg("path")?),
        "discard" => discard(a.str_arg("path")?),
        "preview" => preview(a.str_arg("path")?),
        _ => Err(format!("unknown command office.{cmd}")),
    }
}

pub fn shutdown() {
    stop_pull();
    if STARTED.swap(false, Ordering::SeqCst) {
        // Not waited for: stopping takes a while and needs nothing from us.
        let _ = Command::new("docker")
            .args(["stop", CONTAINER])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- Programs ----

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

/// Run a program and return its output. After `secs` the program and
/// everything it started is killed.
fn run(cmd: &mut Command, secs: u64) -> Result<String, String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { format!("{name} is not installed") } else { e.to_string() })?;
    fn drain(r: Option<impl Read + Send + 'static>) -> thread::JoinHandle<String> {
        thread::spawn(move || {
            let mut b = vec![];
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut b);
            }
            String::from_utf8_lossy(&b).trim().to_string()
        })
    }
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let end = Instant::now() + Duration::from_secs(secs);
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s,
            None if Instant::now() > end => {
                // SAFETY: plain system call on the process group made above.
                unsafe { kill(-(child.id() as i32), 9) };
                let _ = child.wait();
                return Err(format!("{name} took too long and was stopped"));
            }
            None => thread::sleep(Duration::from_millis(30)),
        }
    };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    if status.success() { Ok(out) } else { Err(if err.is_empty() { out } else { err }) }
}

fn docker(args: &[&str], secs: u64) -> Result<String, String> {
    run(Command::new("docker").args(args), secs).map_err(|e| docker_problem(&e).map_or(e, |(_, hint)| hint.to_string()))
}

/// Turn Docker's errors into a state and the commands that fix it.
fn docker_problem(e: &str) -> Option<(&'static str, &'static str)> {
    let l = e.to_lowercase();
    if l.contains("is not installed") {
        Some(("missing", "Docker is not installed. Run: sudo pacman -S docker && sudo systemctl enable --now docker.service && sudo usermod -aG docker $USER, then log out and in again."))
    } else if l.contains("permission denied") {
        Some(("denied", "You may not use Docker yet. Run: sudo usermod -aG docker $USER, then log out and in again. (Members of the docker group have the same power as root.)"))
    } else if l.contains("cannot connect") || l.contains("failed to connect") || l.contains("daemon running") {
        Some(("stopped", "Docker is not running. Run: sudo systemctl enable --now docker.service"))
    } else {
        None
    }
}

fn status() -> Json {
    let (state, hint) = match run(Command::new("docker").args(["version", "-f", "{{.Server.Version}}"]), 10) {
        Ok(_) => ("ok", String::new()),
        Err(e) => docker_problem(&e).map_or(("error", e.clone()), |(s, h)| (s, h.to_string())),
    };
    let up = state == "ok";
    let has = |args: &[&str]| up && docker(args, 10).is_ok();
    obj! {
        "docker" => state,
        "hint" => hint,
        "image" => has(&["image", "inspect", IMAGE]),
        "container" => if up { container() } else { "missing" },
        "ready" => ready(),
        "libreoffice" => on_path("soffice"),
    }
}

fn container() -> &'static str {
    match docker(&["container", "inspect", "-f", "{{.State.Running}}", CONTAINER], 10).as_deref() {
        Ok("true") => "running",
        Ok(_) => "stopped",
        Err(_) => "missing",
    }
}

fn on_path(prog: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(prog).is_file()))
}

fn ready() -> bool {
    http::request(DS_PORT.load(Ordering::SeqCst), "/healthcheck", None, Duration::from_secs(3))
        .is_ok_and(|b| b.trim_ascii() == b"true")
}

fn progress(line: &str) {
    emit(PROGRESS, &obj! { "line" => line });
}

/// Download the image. Runs until done, or until office.cancel_pull.
fn pull() -> Res {
    docker(&["version"], 10)?;
    let (out, err) = {
        let mut slot = lock(&PULL);
        if slot.is_some() {
            return Err("The download is already running.".into());
        }
        let mut child = Command::new("docker")
            .args(["pull", IMAGE])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let pipes = (child.stdout.take(), child.stderr.take());
        *slot = Some(child);
        pipes
    };
    let errors = thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut e) = err {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    if let Some(out) = out {
        BufReader::new(out).lines().map_while(Result::ok).for_each(|l| progress(&l));
    }
    let errors = errors.join().unwrap_or_default();
    let child = lock(&PULL).take();
    match child.map(|mut c| c.wait()) {
        Some(Ok(s)) if s.success() => Ok(Json::Null),
        Some(_) => Err(format!("The download failed. {}", errors.trim())),
        None => Err("The download was cancelled.".into()),
    }
}

fn stop_pull() {
    if let Some(mut c) = lock(&PULL).take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

fn start() -> Res {
    let (secret, new) = secret()?;
    let mut state = container();
    if new && state != "missing" {
        // It was made with a secret we no longer have, so it can't be used.
        docker(&["rm", "-f", CONTAINER], 60)?;
        state = "missing";
    }
    match state {
        "running" => {}
        "stopped" => {
            docker(&["start", CONTAINER], 60)?;
        }
        _ => {
            docker(&["version"], 10)?;
            docker(&["image", "inspect", IMAGE], 10).map_err(|_| "The document server is not downloaded yet.")?;
            // `-e JWT_SECRET` without a value takes it from the environment, so
            // it doesn't show in the process list.
            let args = [
                "run", "-d", "--name", CONTAINER, "-p", "127.0.0.1:8088:80",
                "--add-host=host.docker.internal:host-gateway",
                "-e", "JWT_ENABLED=true", "-e", "JWT_SECRET", "-e", "ALLOW_PRIVATE_IP_ADDRESS=true", IMAGE,
            ];
            run(Command::new("docker").args(args).env("JWT_SECRET", &secret), 60)?;
        }
    }
    STARTED.store(true, Ordering::SeqCst);
    progress("Starting the document server. The first start takes a minute or two.");
    let end = Instant::now() + Duration::from_secs(240);
    while !ready() {
        if Instant::now() > end || container() != "running" {
            return Err(format!("The document server did not start. See: docker logs {CONTAINER}"));
        }
        thread::sleep(Duration::from_secs(1));
    }
    Ok(Json::Null)
}

fn home(var: &str, fallback: &str) -> Result<PathBuf, String> {
    let base = std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute());
    let base = base.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(fallback)));
    Ok(base.ok_or("HOME is not set")?.join("dewim"))
}

/// The secret shared with the container, and whether it was made just now.
fn secret() -> Result<(String, bool), String> {
    let dir = home("XDG_CONFIG_HOME", ".config")?;
    let file = dir.join("onlyoffice-secret");
    if let Ok(s) = fs::read_to_string(&file) {
        if s.trim().len() >= 32 {
            return Ok((s.trim().to_string(), false));
        }
        let _ = fs::remove_file(&file);
    }
    let s = crypto::random_hex(32)?;
    fs::create_dir_all(&dir)
        .and_then(|_| fs::File::options().write(true).create_new(true).mode(0o600).open(&file))
        .and_then(|mut f| f.write_all(s.as_bytes()))
        .map_err(|e| format!("could not store the document server's secret: {e}"))?;
    Ok((s, true))
}

// ---- Editing ----

fn ext(p: &Path) -> String {
    p.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn doc_type(ext: &str) -> Option<&'static str> {
    match ext {
        "docx" | "doc" | "odt" | "rtf" => Some("word"),
        "xlsx" | "xls" | "ods" | "csv" => Some("cell"),
        "pptx" | "ppt" | "odp" => Some("slide"),
        _ => None,
    }
}

/// Start our HTTP server if needed. Returns its port and token.
fn serve() -> Result<(u16, String), String> {
    let mut st = lock(&STATE);
    if let Some(s) = &*st {
        return Ok((s.port, s.token.clone()));
    }
    let bridge = docker(&["network", "inspect", "-f", "{{(index .IPAM.Config 0).Gateway}}", "bridge"], 10).ok();
    let bridge = bridge.and_then(|b| b.parse::<std::net::Ipv4Addr>().ok()).filter(|b| b.is_private());
    let mut found = None;
    for _ in 0..20 {
        let local = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = local.local_addr().map_err(|e| e.to_string())?.port();
        let mut all = vec![local];
        if let Some(b) = bridge {
            // The same port must be free on both addresses.
            let Ok(l) = TcpListener::bind((b, port)) else { continue };
            all.push(l);
        }
        found = Some((port, all));
        break;
    }
    let (port, listeners) = found.ok_or("could not listen on Docker's network address")?;
    let token = crypto::random_hex(24)?;
    *st = Some(State { port, token: token.clone(), secret: secret()?.0, docs: HashMap::new() });
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    for l in listeners {
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                if ACTIVE.fetch_add(1, Ordering::SeqCst) < 32 {
                    thread::spawn(move || {
                        answer(&s);
                        ACTIVE.fetch_sub(1, Ordering::SeqCst);
                    });
                } else {
                    ACTIVE.fetch_sub(1, Ordering::SeqCst);
                }
            }
        });
    }
    Ok((port, token))
}

fn open(path: &str) -> Res {
    let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
    doc_type(&ext(&path)).ok_or("This is not an office document.")?;
    if !path.is_file() {
        return Err("This is not a file.".into());
    }
    if !ready() {
        return Err("The document server is not running.".into());
    }
    let (port, token) = serve()?;
    let (new_id, new_key) = (crypto::random_hex(16)?, crypto::random_hex(16)?);
    let mut st = lock(&STATE);
    let docs = &mut st.as_mut().ok_or("not running")?.docs;
    let mtime = files::mtime(&path);
    let id = match docs.iter_mut().find(|(_, d)| d.path == path) {
        Some((id, d)) => {
            if d.mtime != mtime {
                // Changed by another program: start a new session from the new content.
                (d.key, d.mtime, d.copy) = (new_key, mtime, None);
            }
            id.clone()
        }
        None => {
            docs.insert(new_id.clone(), Doc { path, key: new_key, mtime, copy: None, discarded: vec![], written: None, saved: None, error: None });
            new_id
        }
    };
    let real = docs.get(&id).map(|d| d.path.to_string_lossy().into_owned());
    Ok(obj! { "url" => format!("http://127.0.0.1:{port}/editor/{token}/{id}"), "path" => real })
}

fn answer(s: &TcpStream) {
    let req = match http::read_request(s) {
        Ok(r) => r,
        Err(e) => return http::reply(s, 400, "text/plain", e.as_bytes()),
    };
    let mut first = req.first.split_whitespace();
    let (method, target) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let parts: Vec<&str> = target.split('?').next().unwrap_or("").split('/').collect();
    let [_, what, token, id] = parts[..] else { return http::reply(s, 404, "text/plain", b"not found") };
    {
        let st = lock(&STATE);
        let known = st.as_ref().is_some_and(|x| crypto::same(token.as_bytes(), x.token.as_bytes()) && x.docs.contains_key(id));
        if !known {
            drop(st);
            return http::reply(s, 404, "text/plain", b"not found");
        }
    }
    match (method, what) {
        ("GET", "editor") => match editor_page(id) {
            Some(html) => http::reply(s, 200, "text/html; charset=utf-8", html.as_bytes()),
            None => http::reply(s, 404, "text/plain", b"not found"),
        },
        ("GET", "file") => {
            let path = lock(&STATE).as_ref().and_then(|x| Some(x.docs.get(id)?.path.clone()));
            match path.and_then(|p| fs::read(p).ok()) {
                Some(data) => http::reply(s, 200, "application/octet-stream", &data),
                None => http::reply(s, 404, "text/plain", b"not found"),
            }
        }
        ("POST", "callback") => match callback(id, &req) {
            Ok(()) => http::reply(s, 200, "application/json", b"{\"error\":0}"),
            Err(e) => {
                note_error(id, &e);
                http::reply(s, 200, "application/json", obj! { "error" => 1, "message" => e }.to_string().as_bytes())
            }
        },
        _ => http::reply(s, 405, "text/plain", b"not allowed"),
    }
}

fn editor_page(id: &str) -> Option<String> {
    let st = lock(&STATE);
    let x = st.as_ref()?;
    let d = x.docs.get(id)?;
    let kind = ext(&d.path);
    // These two addresses are used from inside the container.
    let url = |what: &str| format!("http://host.docker.internal:{}/{what}/{}/{id}", x.port, x.token);
    let mut config = obj! {
        "document" => obj! {
            "fileType" => &kind,
            "key" => &d.key,
            "title" => d.path.file_name()?.to_string_lossy().into_owned(),
            "url" => url("file"),
            "permissions" => obj! { "edit" => true, "download" => true, "print" => true },
        },
        "documentType" => doc_type(&kind)?,
        "type" => "desktop",
        "width" => "100%",
        "height" => "100%",
        "editorConfig" => obj! {
            "callbackUrl" => url("callback"),
            "mode" => "edit",
            "lang" => "en",
            "user" => obj! { "id" => "local", "name" => "You" },
            "customization" => obj! {
                "forcesave" => true, "autosave" => true, "compactHeader" => true,
                "feedback" => false, "help" => false, "uiTheme" => "theme-dark",
                "features" => obj! { "featuresTips" => false },
            },
        },
    };
    let token = crypto::sign(&config, &x.secret);
    if let Json::Obj(m) = &mut config {
        m.insert("token".into(), token.into());
    }
    // "<" could end the script element early: a file may be named "</script>.docx".
    let config = config.to_string().replace('<', "\\u003c").replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
    let port = DS_PORT.load(Ordering::SeqCst);
    Some(format!(
        r#"<!doctype html><meta charset="utf-8"><title>Document</title>
<style>html,body{{margin:0;height:100%;overflow:hidden;background:#1a1b26;color:#c0caf5;font:13px system-ui}}</style>
<div id="editor"></div>
<script src="http://127.0.0.1:{port}/web-apps/apps/api/documents/api.js"></script>
<script>
const tell = (type, value) => parent.postMessage({{ source: "dewim-office", type, value }}, "*");
const config = {config};
config.events = {{
  onDocumentReady: () => tell("ready"),
  onDocumentStateChange: (e) => tell("dirty", e.data),
  onError: (e) => tell("error", String(e.data && e.data.errorDescription || "unknown error")),
}};
if (window.DocsAPI) new DocsAPI.DocEditor("editor", config);
else tell("error", "The editor could not be loaded from the document server.");
</script>"#
    ))
}

/// The document server reports on a session: 1 editing, 2 closed with changes,
/// 3 failed to save, 4 closed without changes, 6 forced save, 7 forced save failed.
fn callback(id: &str, req: &http::Message) -> Result<(), String> {
    let secret = lock(&STATE).as_ref().map(|x| x.secret.clone()).ok_or("not running")?;
    let body = Json::parse(&String::from_utf8_lossy(&req.body))?;
    // The token comes in the body, or in a header that wraps it in "payload".
    // Only what was signed is used from here on.
    let signed = match body.get("token").as_str() {
        Some(t) => crypto::verify(t, &secret),
        None => crypto::verify(req.auth.strip_prefix("Bearer ").unwrap_or(""), &secret),
    }
    .ok_or("bad signature")?;
    // Since 10.0 a token names its purpose. One made for a download is no report.
    if signed.get("operation").as_str().is_some_and(|o| o != "callback") {
        return Err("bad signature".into());
    }
    let msg = if signed.get("payload").is_null() { &signed } else { signed.get("payload") };
    match msg.get("status").as_i64() {
        Some(1 | 4) => Ok(()),
        Some(s @ (2 | 6)) => store(id, msg, s == 2),
        Some(3 | 7) => {
            note_error(id, "The document server could not save this document.");
            Ok(())
        }
        _ => Err("unknown status".into()),
    }
}

fn store(id: &str, msg: &Json, last: bool) -> Result<(), String> {
    let key = msg.str_arg("key")?;
    let new_key = crypto::random_hex(16)?;
    if let Some(d) = lock(&STATE).as_mut().and_then(|x| x.docs.get_mut(id)) {
        if d.discarded.iter().any(|k| k == key) {
            return Ok(());
        }
        if last && key == d.key && msg.get("notmodified").as_bool() == Some(true) && d.written.as_deref() == Some(key) {
            // Closed with nothing new since the last forced save. Writing the
            // same document again could only get in another program's way.
            (d.key, d.copy) = (new_key, None);
            return Ok(());
        }
    }
    // Always fetched from our own document server, whatever host the address names.
    let url = msg.str_arg("url")?;
    let rest = url.split_once("://").ok_or("bad address")?.1;
    let target = rest.find('/').map(|i| &rest[i..]).ok_or("bad address")?;
    let data = http::request(DS_PORT.load(Ordering::SeqCst), target, None, Duration::from_secs(60))?;
    if data.is_empty() {
        return Err("the saved document was empty".into());
    }

    let mut st = lock(&STATE);
    let d = st.as_mut().and_then(|x| x.docs.get_mut(id)).ok_or("not open")?;
    let current = key == d.key;
    let kind = msg.get("filetype").as_str().map(str::to_lowercase).filter(|k| doc_type(k).is_some()).unwrap_or(ext(&d.path));
    let changed = !current || files::mtime(&d.path) != d.mtime;
    let target = if changed || kind != ext(&d.path) {
        // Another program changed the file, or an old format came back as a new
        // one (.doc as .docx): keep the original and save next to it.
        match &d.copy {
            Some(c) if current && ext(c) == kind => c.clone(),
            _ => free_name(&d.path, &kind)?,
        }
    } else {
        d.path.clone()
    };
    files::write_atomic(&target, &data)?;
    if target == d.path {
        d.mtime = files::mtime(&target);
    } else if current {
        d.copy = Some(target.clone());
    }
    if last && current {
        (d.key, d.copy) = (new_key, None);
    }
    d.written = Some(key.to_string());
    d.error = None;
    // Only office.save knows which changes its save holds, so say what this was.
    let by = match msg.get("forcesavetype").as_i64() {
        _ if last => "close",
        Some(0) => "command",
        _ => "button",
    };
    if let Some(mark) = msg.get("userdata").as_str() {
        d.saved = Some(mark.to_string());
    }
    let copy = (target != d.path).then(|| target.to_string_lossy().into_owned());
    let event = obj! { "path" => d.path.to_string_lossy().into_owned(), "copy" => copy, "by" => by };
    drop(st);
    SAVED.notify_all();
    emit("office-saved", &event);
    Ok(())
}

/// The tab was closed without saving. The document server still sends the
/// changes when a session ends, so remember not to write them.
fn discard(path: &str) -> Res {
    let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let new_key = crypto::random_hex(16)?;
    if let Some(d) = lock(&STATE).as_mut().and_then(|x| x.docs.values_mut().find(|d| d.path == path)) {
        let old = std::mem::replace(&mut d.key, new_key);
        d.discarded.push(old);
        d.copy = None;
    }
    Ok(Json::Null)
}

fn free_name(path: &Path, kind: &str) -> Result<PathBuf, String> {
    let stem = path.file_stem().ok_or("bad file name")?.to_string_lossy().into_owned();
    (0..1000)
        .map(|n| match n {
            0 if kind != ext(path) => format!("{stem}.{kind}"),
            0 => format!("{stem} (saved copy).{kind}"),
            n => format!("{stem} (saved copy {n}).{kind}"),
        })
        .map(|n| path.with_file_name(n))
        .find(|p| !p.exists())
        .ok_or_else(|| "no free file name for a copy".into())
}

fn note_error(id: &str, e: &str) {
    let mut st = lock(&STATE);
    let Some(d) = st.as_mut().and_then(|x| x.docs.get_mut(id)) else { return };
    d.error = Some(e.to_string());
    d.written = None;
    let event = obj! { "path" => d.path.to_string_lossy().into_owned(), "message" => e };
    drop(st);
    SAVED.notify_all();
    emit("office-error", &event);
}

/// Save what the document server has received so far, and wait until the file
/// is written. Changes still in the editor are not included: see office.ts.
fn save(path: &str) -> Res {
    // One at a time: while a save is on its way, the server answers "nothing changed".
    static ONE: Mutex<()> = Mutex::new(());
    let _one = lock(&ONE);
    let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let mark = crypto::random_hex(8)?;
    let (id, key, secret) = {
        let mut st = lock(&STATE);
        let x = st.as_mut().ok_or("This document is not open in the editor.")?;
        let (id, d) = x.docs.iter_mut().find(|(_, d)| d.path == path).ok_or("This document is not open in the editor.")?;
        d.error = None;
        (id.clone(), d.key.clone(), x.secret.clone())
    };
    // "operation" is new in 10.0, where servers may insist on it. The report
    // brings "userdata" back, which tells this save from one made in the editor.
    let command = obj! { "c" => "forcesave", "key" => key, "userdata" => &mark, "operation" => "command" };
    let body = obj! { "token" => crypto::sign(&command, &secret) };
    let port = DS_PORT.load(Ordering::SeqCst);
    // The address since ONLYOFFICE 8.2; older images are not supported.
    let out = http::request(port, "/command", Some(&body.to_string()), Duration::from_secs(30))?;
    match Json::parse(&String::from_utf8_lossy(&out))?.get("error").as_i64() {
        Some(0) => {}
        Some(4) => return Ok(Json::Null), // nothing changed since the last save
        Some(1) => return Err("The document server no longer has this document open. Copy your changes, then close the tab and open the file again.".into()),
        code => return Err(format!("The document server refused to save (error {}).", code.unwrap_or(-1))),
    }
    let end = Instant::now() + Duration::from_secs(45);
    let mut st = lock(&STATE);
    loop {
        let d = st.as_ref().and_then(|x| x.docs.get(&id)).ok_or("not open")?;
        if d.saved.as_ref() == Some(&mark) {
            return Ok(Json::Null);
        }
        if let Some(e) = &d.error {
            return Err(e.clone());
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("The document server did not send the saved file in time.".into());
        }
        st = SAVED.wait_timeout(st, left).unwrap_or_else(|e| e.into_inner()).0;
    }
}

// ---- Read-only view ----

/// Convert to PDF with LibreOffice. Kept until the document changes.
fn preview(path: &str) -> Res {
    let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
    doc_type(&ext(&path)).ok_or("This is not an office document.")?;
    let dir = home("XDG_CACHE_HOME", ".cache")?.join("office");
    let name = crypto::hex(&crypto::sha256(path.as_os_str().as_encoded_bytes())[..12]);
    let pdf = dir.join(format!("{name}-{}.pdf", files::mtime(&path).unwrap_or(0)));
    let done = obj! { "pdf" => pdf.to_string_lossy().into_owned() };
    // LibreOffice can't run twice with one profile.
    let _one = lock(&CONVERT);
    if pdf.is_file() {
        return Ok(done);
    }
    let out = dir.join(format!("{name}.tmp"));
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let profile: String = dir.join("profile").as_os_str().as_encoded_bytes().iter().map(|b| match b {
        b'/' | b'.' | b'-' | b'_' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => (*b as char).to_string(),
        b => format!("%{b:02X}"),
    }).collect();
    let res = run(
        Command::new("soffice")
            .arg(format!("-env:UserInstallation=file://{profile}"))
            .args(["--headless", "--norestore", "--convert-to", "pdf", "--outdir"])
            .arg(&out)
            .arg(&path), // absolute, so never taken for an option
        120,
    );
    let made = fs::read_dir(&out).ok().and_then(|d| d.flatten().map(|e| e.path()).find(|p| ext(p) == "pdf"));
    let res = match (res, made) {
        (Err(e), _) if e.contains("is not installed") => {
            Err("LibreOffice is not installed. Run: sudo pacman -S libreoffice-fresh".to_string())
        }
        (Err(e), _) => Err(format!("LibreOffice could not convert this document. {e}")),
        // It also reports success when it couldn't read the file.
        (Ok(_), None) => Err("LibreOffice could not read this document.".into()),
        (Ok(_), Some(made)) => {
            for old in fs::read_dir(&dir).into_iter().flatten().flatten() {
                if old.file_name().to_string_lossy().starts_with(&format!("{name}-")) {
                    let _ = fs::remove_file(old.path());
                }
            }
            fs::rename(made, &pdf).map(|_| done).map_err(|e| e.to_string())
        }
    };
    let _ = fs::remove_dir_all(&out);
    res
}

#[cfg(test)]
mod tests;
