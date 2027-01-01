//! Runs language servers and carries JSON-RPC between them and the frontend.

use crate::{files, os::{self, Start}, tool::Group, Json, Res};
use std::collections::BTreeMap;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, UNIX_EPOCH};
use std::{fs, thread};

/// Name, programs to try in order (with arguments), and how to install one of them.
/// The frontend can only pick a name from this table, never a command.
type Server = (&'static str, &'static [&'static [&'static str]], &'static str);
const fn install(arch: &'static str, windows: &'static str) -> &'static str {
    if cfg!(windows) { windows } else { arch }
}
const SERVERS: &[Server] = &[
    ("rust-analyzer", &[&["rust-analyzer"]], install("sudo pacman -S rust-analyzer", "rustup component add rust-analyzer")),
    (
        "basedpyright",
        &[&["basedpyright-langserver", "--stdio"], &["pyright-langserver", "--stdio"], &["pylsp"]],
        install("sudo pacman -S pyright", "npm install -g basedpyright"),
    ),
    ("clangd", &[&["clangd"]], install("sudo pacman -S clang", "winget install LLVM.clangd")),
    ("gopls", &[&["gopls"]], install("sudo pacman -S gopls", "go install golang.org/x/tools/gopls@latest")),
    (
        "typescript-language-server",
        &[&["typescript-language-server", "--stdio"]],
        install("sudo pacman -S typescript-language-server", "npm install -g typescript-language-server typescript"),
    ),
    ("texlab", &[&["texlab"]], install("sudo pacman -S texlab", "scoop install texlab")),
    ("bash-language-server", &[&["bash-language-server", "start"]], install("sudo pacman -S bash-language-server", "npm install -g bash-language-server")),
    ("lua-language-server", &[&["lua-language-server"]], install("sudo pacman -S lua-language-server", "winget install LuaLS.lua-language-server")),
    ("marksman", &[&["marksman", "server"]], install("sudo pacman -S marksman", "winget install Artempyanykh.Marksman")),
    ("zls", &[&["zls"]], install("sudo pacman -S zls", "winget install zigtools.zls")),
];

const MAX_MESSAGE: usize = 256 * 1024 * 1024;

struct Session {
    id: i64,
    root: String,
    server: String,
    /// Feeds the writer thread, so a stuck server can't block a caller.
    out: Mutex<Option<Sender<Vec<u8>>>>,
    process: Mutex<Process>,
}

struct Process {
    child: Child,
    group: Group,
    /// Its process group was killed. Done once, as the id may be reused later.
    group_ended: bool,
}

static SESSIONS: Mutex<Vec<Arc<Session>>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicI64 = AtomicI64::new(1);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "start" => start(a.str_arg("root")?, a.str_arg("server")?),
        "send" => {
            let msg = a.get("message");
            if !matches!(msg, Json::Obj(_)) {
                return Err("message must be an object".into());
            }
            let s = find(a.int_arg("id")?).ok_or("The language server isn't running.")?;
            s.send(msg)
        }
        "stop" => {
            if let Some(s) = find(a.int_arg("id")?) {
                s.stop(Duration::from_secs(2));
            }
            Ok(Json::Null)
        }
        "changed" => {
            let paths: Option<Vec<&str>> = a.get("paths").as_arr().map(|p| p.iter().filter_map(Json::as_str).collect());
            changed(&SEEN, a.str_arg("root")?, paths, MAX_FILES)
        }
        // All servers, or only the one asked for: looking for every one can take a moment.
        "available" => Ok(Json::Arr(
            SERVERS
                .iter()
                .filter(|s| a.get("server").as_str().is_none_or(|only| only == s.0))
                .map(|(name, tries, install)| {
                    obj! { "server" => *name, "installed" => program(tries).is_some(), "install" => *install }
                })
                .collect(),
        )),
        _ => Err(format!("unknown command lsp.{cmd}")),
    }
}

pub fn shutdown() {
    let all: Vec<_> = lock(&SESSIONS).clone();
    let stops: Vec<_> = all.into_iter().map(|s| thread::spawn(move || s.stop(Duration::from_millis(800)))).collect();
    for t in stops {
        let _ = t.join();
    }
}

fn find(id: i64) -> Option<Arc<Session>> {
    lock(&SESSIONS).iter().find(|s| s.id == id).cloned()
}

// ---------- Finding programs ----------

/// PATH, plus the usual per-user folders a desktop launcher often leaves out.
fn search_dirs() -> Vec<PathBuf> {
    let mut dirs = os::search_path();
    // Neovim's data folder has another name on Windows.
    let nvim = if cfg!(windows) { "nvim-data/mason/bin" } else { "nvim/mason/bin" };
    dirs.extend(os::folder("XDG_DATA_HOME", ".local/share").map(|d| d.join(nvim)));
    dirs
}

fn program(tries: &[&'static [&'static str]]) -> Option<(PathBuf, &'static [&'static str])> {
    let dirs = search_dirs();
    tries.iter().find_map(|t| {
        let (name, args) = t.split_first()?;
        let p = dirs.iter().find_map(|d| os::find_in(name, std::slice::from_ref(d)).filter(|p| works(p, name)))?;
        Some((p, args))
    })
}

/// rustup installs a rust-analyzer that only fails when the component is missing.
fn works(path: &Path, name: &str) -> bool {
    if name != "rust-analyzer" {
        return true;
    }
    let cmd = os::command(path)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut c) = cmd else { return false };
    let ok = wait(&mut c, Duration::from_secs(3)).is_some_and(|code| code == 0);
    if !ok {
        let _ = c.kill();
        let _ = c.wait();
    }
    ok
}

fn wait(c: &mut Child, limit: Duration) -> Option<i64> {
    let end = Instant::now() + limit;
    loop {
        match c.try_wait() {
            Ok(Some(st)) => return Some(st.code().unwrap_or(-1) as i64),
            Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(15)),
            _ => return None,
        }
    }
}

// ---------- Sessions ----------

fn start(root: &str, server: &str) -> Res {
    let (_, tries, install) = SERVERS.iter().find(|s| s.0 == server).ok_or("unknown language server")?;
    if !Path::new(root).is_dir() {
        return Err(format!("{root} is not a folder."));
    }
    let running = |all: &[Arc<Session>]| all.iter().find(|s| s.root == root && s.server == server).map(|s| s.id);
    let reply = |id: i64, reused: bool| obj! { "id" => id, "reused" => reused, "pid" => std::process::id() };
    if let Some(id) = running(&lock(&SESSIONS)) {
        return Ok(reply(id, true));
    }
    let (path, args) =
        program(tries).ok_or_else(|| format!("{server} is not installed. Install it with: {install}"))?;
    let mut cmd = os::command(path);
    cmd.args(args);
    // Looking for the program can take a while, so check again under the lock.
    let mut all = lock(&SESSIONS);
    if let Some(id) = running(&all) {
        return Ok(reply(id, true));
    }
    let s = spawn(cmd, root, server, |ev, p| crate::emit(ev, &p))?;
    all.push(s.clone());
    Ok(reply(s.id, false))
}

fn spawn(
    mut cmd: Command,
    root: &str,
    server: &str,
    emit: impl Fn(&str, Json) + Send + 'static,
) -> Result<Arc<Session>, String> {
    cmd.current_dir(root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // Own process group, so helpers a server starts can be stopped with it.
    cmd.own_group();
    let mut child = cmd.spawn().map_err(|e| format!("Couldn't start {server}: {e}"))?;
    let group = Group::of(&child);
    let (Some(mut stdin), Some(stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(format!("Couldn't connect to {server}."));
    };
    let (tx, rx) = channel::<Vec<u8>>();
    let s = Arc::new(Session {
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        root: root.into(),
        server: server.into(),
        out: Mutex::new(Some(tx)),
        process: Mutex::new(Process { child, group, group_ended: false }),
    });
    thread::spawn(move || {
        for m in rx {
            if stdin.write_all(&m).and_then(|_| stdin.flush()).is_err() {
                break;
            }
        }
    });
    // A full stderr pipe would block the server.
    thread::spawn(move || std::io::copy(&mut stderr, &mut std::io::sink()));
    // Many servers start through a wrapper. If that dies while the real server
    // lives on, no end of output would come, so watch the process as well.
    let watched = s.clone();
    thread::spawn(move || {
        while !watched.exited() {
            thread::sleep(Duration::from_millis(300));
        }
        watched.finish(Duration::ZERO);
    });
    let me = s.clone();
    thread::spawn(move || {
        let mut r = BufReader::new(stdout);
        while let Ok(Some(body)) = read_message(&mut r) {
            if let Ok(message) = Json::parse(&String::from_utf8_lossy(&body)) {
                emit("lsp-message", obj! { "id" => me.id, "message" => message });
            }
        }
        // End of output or broken framing: either way the session is over.
        *lock(&me.out) = None;
        let code = me.finish(Duration::from_secs(2));
        lock(&SESSIONS).retain(|x| x.id != me.id);
        emit("lsp-exit", obj! { "id" => me.id, "code" => code });
    });
    Ok(s)
}

impl Session {
    fn send(&self, msg: &Json) -> Res {
        let ok = lock(&self.out).as_ref().is_some_and(|tx| tx.send(frame(msg)).is_ok());
        if ok { Ok(Json::Null) } else { Err("The language server has stopped.".into()) }
    }

    /// Ask the server to end, then make sure of it.
    fn stop(&self, limit: Duration) {
        lock(&SESSIONS).retain(|x| x.id != self.id);
        let _ = self.send(&obj! { "jsonrpc" => "2.0", "id" => "dewim-shutdown", "method" => "shutdown" });
        let _ = self.send(&obj! { "jsonrpc" => "2.0", "method" => "exit" });
        *lock(&self.out) = None;
        self.finish(limit);
    }

    /// Wait for the process, killing it when it takes too long. Helpers it left
    /// behind go too: they would keep its output open.
    fn finish(&self, limit: Duration) -> Option<i64> {
        let mut p = lock(&self.process);
        let code = wait(&mut p.child, limit);
        if !p.group_ended {
            p.group_ended = true;
            p.group.kill();
        }
        if code.is_none() {
            let _ = p.child.kill();
            let _ = p.child.wait();
        }
        code
    }

    fn exited(&self) -> bool {
        !matches!(lock(&self.process).child.try_wait(), Ok(None))
    }
}

// ---------- Changed files ----------

/// Time of the last change and size.
type Files = BTreeMap<PathBuf, (u128, u64)>;

/// The files of the open folder at the last look, to tell servers what changed since.
static SEEN: Mutex<Option<(String, Files)>> = Mutex::new(None);
const MAX_FILES: usize = 200_000;

/// Files created (1), changed (2) or deleted (3) since the last call, looking
/// only at `paths` when given. The first call for a folder just takes stock.
fn changed(seen: &Mutex<Option<(String, Files)>>, root: &str, paths: Option<Vec<&str>>, max: usize) -> Res {
    let base = Path::new(root);
    let mut seen = lock(seen);
    let all = match &mut *seen {
        Some((r, all)) if r == root => all,
        _ => {
            let mut all = Files::new();
            look(base, base, &mut all, max)?;
            *seen = Some((root.into(), all));
            return Ok(Json::Arr(vec![]));
        }
    };
    let mut out = vec![];
    for place in paths.unwrap_or_else(|| vec![root]) {
        let place = Path::new(place);
        let Ok(inside) = place.strip_prefix(base) else { continue };
        if inside.iter().any(|part| hidden(&part.to_string_lossy()) || part == "..") {
            continue;
        }
        let mut now = Files::new();
        look(base, place, &mut now, max)?;
        // Paths sort by their parts, so everything under a folder is in one row.
        let before: Files =
            all.range(place.to_path_buf()..).take_while(|(p, _)| p.starts_with(place)).map(|(p, m)| (p.clone(), *m)).collect();
        let mut add = |p: &Path, kind: i64| out.push(obj! { "path" => os::path_text(p), "type" => kind });
        for p in before.keys().filter(|p| !now.contains_key(*p)) {
            add(p, 3);
            all.remove(p);
        }
        for (p, m) in now {
            match before.get(&p) {
                Some(old) if *old == m => continue,
                old => add(&p, if old.is_some() { 2 } else { 1 }),
            }
            all.insert(p, m);
        }
    }
    Ok(Json::Arr(out))
}

fn hidden(name: &str) -> bool {
    files::HIDDEN.contains(&name)
}

/// The file at `path`, or every file below it. Links to folders are not
/// followed, apart from the open folder itself.
fn look(root: &Path, path: &Path, out: &mut Files, max: usize) -> Result<(), String> {
    let mut todo = vec![path.to_path_buf()];
    while let Some(p) = todo.pop() {
        let Ok(m) = (if p == root { fs::metadata(&p) } else { fs::symlink_metadata(&p) }) else { continue };
        if m.is_dir() {
            let items = fs::read_dir(&p).into_iter().flatten().flatten();
            todo.extend(items.filter(|e| !hidden(&e.file_name().to_string_lossy())).map(|e| e.path()));
            continue;
        }
        if out.len() >= max {
            return Err("This folder has too many files to watch them for the language servers.".into());
        }
        let time = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        out.insert(p, (time, m.len()));
    }
    Ok(())
}

// ---------- Framing ----------

pub(crate) fn frame(msg: &Json) -> Vec<u8> {
    let body = msg.to_string();
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

/// The next message body, or None at the end of the stream.
pub(crate) fn read_message(r: &mut impl Read) -> Result<Option<Vec<u8>>, String> {
    let mut head = Vec::new();
    let mut b = [0u8];
    while !head.ends_with(b"\r\n\r\n") {
        match r.read_exact(&mut b) {
            Ok(()) => head.push(b[0]),
            Err(_) if head.is_empty() => return Ok(None),
            Err(e) => return Err(e.to_string()),
        }
        if head.len() > 8192 {
            return Err("message header too long".into());
        }
    }
    let head = String::from_utf8_lossy(&head);
    let len = head
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
        .filter(|n| *n <= MAX_MESSAGE)
        .ok_or("bad Content-Length")?;
    let mut body = Vec::new();
    r.take(len as u64).read_to_end(&mut body).map_err(|e| e.to_string())?;
    if body.len() < len { Err("message cut short".into()) } else { Ok(Some(body)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hands out at most `n` bytes per read, like a slow pipe.
    struct Slow<'a>(&'a [u8], usize);
    impl Read for Slow<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.1.min(buf.len()).min(self.0.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn framing_survives_split_and_joined_reads() {
        let msgs = [obj! { "a" => "é😀" }, obj! { "b" => 2 }, obj! { "c" => "\r\n\r\n" }];
        let mut bytes: Vec<u8> = msgs.iter().flat_map(frame).collect();
        bytes.extend(b"Content-Type: x\r\ncontent-length: 2\r\n\r\n{}");
        for chunk in [1, 3, 7, 10_000] {
            let mut r = BufReader::new(Slow(&bytes, chunk));
            for m in &msgs {
                let body = read_message(&mut r).unwrap().unwrap();
                assert_eq!(&Json::parse(std::str::from_utf8(&body).unwrap()).unwrap(), m);
            }
            assert_eq!(read_message(&mut r).unwrap().unwrap(), b"{}");
            assert_eq!(read_message(&mut r).unwrap(), None);
        }
        // "é😀" is 2 + 4 bytes, plus {"a":""}
        assert!(frame(&msgs[0]).starts_with(b"Content-Length: 14\r\n\r\n"));
    }

    #[test]
    fn bad_framing_is_an_error() {
        for t in ["Content-Length: x\r\n\r\n{}", "Foo: 1\r\n\r\n", "Content-Length: 9\r\n\r\n{}", "Content-Le"] {
            assert!(read_message(&mut t.as_bytes()).is_err(), "{t}");
        }
    }

    const FAKE: &str = r#"
import sys, json
r, w = sys.stdin.buffer, sys.stdout.buffer
sys.stderr.write("x" * 300000); sys.stderr.flush()
while True:
    n = 0
    while True:
        l = r.readline()
        if not l: sys.exit(3)
        if l == b"\r\n": break
        if l.lower().startswith(b"content-length:"): n = int(l.split(b":")[1])
    m = json.loads(r.read(n))
    if m["method"] == "exit": sys.exit(0)
    b = json.dumps({"id": m.get("id"), "result": m.get("params")}, ensure_ascii=False).encode()
    w.write(b"Content-Length: %d\r\n\r\n" % len(b) + b); w.flush()
"#;

    fn python() -> PathBuf {
        crate::jupyter::installed_python().unwrap()
    }

    #[test]
    fn talks_to_a_server_and_stops_it() {
        let mut cmd = os::command(python());
        cmd.args(["-c", FAKE]);
        talk(cmd);
    }

    /// npm writes such a script for each program it installs.
    #[cfg(windows)]
    #[test]
    fn talks_to_a_server_that_a_script_starts() {
        let dir = std::env::temp_dir().join(format!("dewim lsp & cmd-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("fake.py"), FAKE).unwrap();
        fs::write(dir.join("fake-server.cmd"), format!("@echo off\r\n\"{}\" \"%~dp0fake.py\" %*\r\n", python().display())).unwrap();
        let mut cmd = os::command(os::find_in("fake-server", &[dir.clone()]).unwrap());
        cmd.arg("--stdio");
        talk(cmd);
        fs::remove_dir_all(dir).unwrap();
    }

    fn talk(cmd: Command) {
        let (tx, rx) = channel();
        let s = spawn(cmd, "/", "fake", move |e, p| drop(tx.send((e.to_string(), p)))).unwrap();
        for i in 0..20 {
            s.send(&obj! { "id" => i, "method" => "echo", "params" => "ñ😀" }).unwrap();
        }
        let next = || rx.recv_timeout(Duration::from_secs(10)).unwrap();
        for i in 0..20 {
            let (e, p) = next();
            assert_eq!(e, "lsp-message");
            assert_eq!(p.get("message").get("id").as_i64(), Some(i));
            assert_eq!(p.get("message").get("result").as_str(), Some("ñ😀"));
        }
        s.stop(Duration::from_secs(5));
        assert_eq!(next().1.get("message").get("id").as_str(), Some("dewim-shutdown"));
        let (e, p) = next();
        assert_eq!((e.as_str(), p.get("code").as_i64()), ("lsp-exit", Some(0)));
        assert!(s.send(&obj! {}).is_err());
    }

    #[test]
    fn notices_a_dead_wrapper() {
        let (tx, rx) = channel();
        let mut cmd = os::command(python());
        // What it leaves behind holds its output open.
        cmd.args(["-c", "import subprocess, sys; subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)']); raise SystemExit(4)"]);
        spawn(cmd, "/", "fake", move |e, p| drop(tx.send((e.to_string(), p)))).unwrap();
        let (e, p) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!((e.as_str(), p.get("code").as_i64()), ("lsp-exit", Some(4)));
    }

    #[test]
    fn finds_changed_files() {
        let root = std::env::temp_dir().join(format!("dewim-lsp-changed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src/deep")).unwrap();
        fs::create_dir_all(root.join("target")).unwrap();
        let at = |name: &str| os::path_text(&root.join(name));
        let write = |name: &str, text: &str| fs::write(root.join(name), text).unwrap();
        write("a.rs", "1");
        write("src/b.rs", "1");
        write("src/deep/c.rs", "1");
        let seen = Mutex::new(None);
        let look = |paths: Option<Vec<&str>>| -> Vec<(String, i64)> {
            let r = changed(&seen, &at(""), paths, 100).unwrap();
            let r = r.as_arr().unwrap().iter();
            r.map(|c| (c.str_arg("path").unwrap().to_string(), c.int_arg("type").unwrap())).collect()
        };
        assert!(look(None).is_empty()); // takes stock
        assert!(look(None).is_empty());

        write("a.rs", "22");
        write("src/new.rs", "1");
        write("target/x.rs", "1");
        // Only the named place is looked at; the rest comes with the next full look.
        assert_eq!(look(Some(vec![&at("a.rs"), &at("target/x.rs"), "/etc/hostname"])), [(at("a.rs"), 2)]);
        fs::rename(root.join("src/deep"), root.join("src/moved")).unwrap();
        assert_eq!(look(None), [(at("src/deep/c.rs"), 3), (at("src/moved/c.rs"), 1), (at("src/new.rs"), 1)]);

        // A deleted folder names every file it had, but not its neighbours.
        write("src/moved.rs", "1");
        look(None);
        fs::remove_dir_all(root.join("src/moved")).unwrap();
        assert_eq!(look(Some(vec![&at("src/moved")])), [(at("src/moved/c.rs"), 3)]);
        assert!(look(None).is_empty());
        assert!(changed(&Mutex::new(None), &at(""), None, 2).is_err());

        // An open folder that is a link works too.
        #[cfg(unix)]
        {
            let link = at("link");
            std::os::unix::fs::symlink(root.join("src"), &link).unwrap();
            let seen = Mutex::new(None);
            changed(&seen, &link, None, 100).unwrap();
            write("src/later.rs", "1");
            assert_eq!(changed(&seen, &link, None, 100).unwrap().as_arr().unwrap().len(), 1);
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_known_servers_start() {
        assert!(handle("start", &obj! { "root" => "/", "server" => "sh" }).is_err());
        assert!(handle("send", &obj! { "id" => 999_999, "message" => obj! {} }).is_err());
        assert_eq!(handle("available", &Json::Null).unwrap().as_arr().unwrap().len(), SERVERS.len());
        assert_eq!(handle("available", &obj! { "server" => "gopls" }).unwrap().as_arr().unwrap().len(), 1);
    }
}
