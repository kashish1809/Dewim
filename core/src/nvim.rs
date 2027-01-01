//! Embedded Neovim: runs `nvim --embed`, speaks MessagePack-RPC over its stdin
//! and stdout, and forwards screen updates to the frontend. It is the real
//! Neovim, so the user's own config and plugins load.

#[path = "msgpack.rs"]
mod msgpack;

#[cfg(not(test))]
use crate::emit;
#[cfg(windows)]
use crate::desktop_app;
use crate::{os, Json, Res};
use msgpack::Value;
use std::{
    collections::HashMap,
    io::{BufReader, Write},
    path::Path,
    process::{Child, ChildStdout, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicI64, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};
#[cfg(test)]
use tests::emit;

const TIMEOUT: Duration = Duration::from_secs(10);
/// How long to wait for a command that may be asking the user something.
const PROMPT_TIMEOUT: Duration = Duration::from_secs(3);

struct Nvim {
    /// Tells the frontend which start an exit event belongs to.
    id: i64,
    stopping: AtomicBool,
    /// Messages for the writer thread, so nobody ever blocks on a full pipe. Without it, Neovim's
    /// input is closed.
    out: Mutex<Option<Sender<Vec<u8>>>>,
    pending: Mutex<HashMap<i64, Sender<Result<Value, String>>>>,
    next_id: AtomicI64,
    child: Mutex<Child>,
}

static NVIM: Mutex<Option<Arc<Nvim>>> = Mutex::new(None);
static STARTS: AtomicI64 = AtomicI64::new(1);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn handle(cmd: &str, a: &Json) -> Res {
    if cmd == "start" {
        return start(size(a, "cols")?, size(a, "rows")?, a.get("cwd").as_str());
    }
    let nvim = lock(&NVIM).clone();
    if cmd == "stop" {
        if let Some(n) = nvim {
            n.stop(Duration::from_secs(2));
        }
        return Ok(Json::Null);
    }
    let nvim = nvim.ok_or("Neovim isn't running.")?;
    match cmd {
        "input" => nvim.input(a.str_arg("keys")?),
        "mouse" => {
            let modifier = a.get("modifier").as_str().unwrap_or("");
            let args = vec![
                a.str_arg("button")?.into(),
                a.str_arg("action")?.into(),
                modifier.into(),
                0.into(),
                a.int_arg("row")?.into(),
                a.int_arg("col")?.into(),
            ];
            nvim.notify("nvim_input_mouse", args)?;
            Ok(Json::Null)
        }
        "resize" => {
            let args = vec![size(a, "cols")?.into(), size(a, "rows")?.into()];
            nvim.call("nvim_ui_try_resize", args, TIMEOUT)?;
            Ok(Json::Null)
        }
        "command" => {
            let done = nvim.call("nvim_command", vec![a.str_arg("command")?.into()], PROMPT_TIMEOUT)?;
            Ok(finished(done.is_some()))
        }
        // The file it shows now, which can be another than the last one Dewim opened.
        "path" => {
            let name = nvim.call("nvim_buf_get_name", vec![0.into()], TIMEOUT)?;
            Ok(name.map(|n| slashes(&n.text())).filter(|n| Path::new(n).is_absolute()).into())
        }
        // Files with changes that aren't saved yet.
        "unsaved" => {
            let names = "map(getbufinfo({'bufmodified': 1}), 'v:val.name')";
            let list = nvim.call("nvim_eval", vec![names.into()], PROMPT_TIMEOUT)?;
            let list = list.map_or(Json::Null, |l| l.to_json());
            Ok(list.as_arr().map_or(Json::Null, |l| l.iter().map(|n| slashes(n.as_str().unwrap_or(""))).collect::<Vec<_>>().into()))
        }
        // What it shows now, saved or not.
        "text" => {
            let lines = nvim.call("nvim_buf_get_lines", vec![0.into(), 0.into(), (-1).into(), false.into()], TIMEOUT)?;
            let lines = lines.map(|l| l.to_json()).ok_or("Neovim is busy. Answer its question first.")?;
            let lines: Vec<&str> = lines.as_arr().unwrap_or(&[]).iter().map(|l| l.as_str().unwrap_or("")).collect();
            Ok((lines.join("\n") + "\n").into())
        }
        "open" => nvim.open(a.str_arg("path")?, a.get("line").as_i64(), a.get("col").as_i64()),
        "paste" => {
            let args = vec![a.str_arg("text")?.into(), true.into(), (-1).into()];
            let done = nvim.call("nvim_paste", args, TIMEOUT)?;
            Ok(finished(done.is_some()))
        }
        _ => Err(format!("unknown command nvim.{cmd}")),
    }
}

pub fn shutdown() {
    let nvim = lock(&NVIM).clone();
    if let Some(n) = nvim {
        n.stop(Duration::from_millis(500));
    }
}

/// `pending` means Neovim hasn't answered yet, usually because it's showing a
/// prompt (such as the swap file question) that the user has to answer.
fn finished(done: bool) -> Json {
    obj! { "pending" => !done }
}

/// A file's name from Neovim, which writes it as the system does.
fn slashes(name: &str) -> String {
    os::path_text(Path::new(name))
}

fn size(a: &Json, key: &str) -> Result<i64, String> {
    Ok(a.int_arg(key)?.clamp(1, 10_000))
}

fn start(cols: i64, rows: i64, cwd: Option<&str>) -> Res {
    let nvim = {
        // Closing and reopening quickly: let the old one finish first.
        let end = Instant::now() + Duration::from_secs(3);
        let mut slot = lock(&NVIM);
        while slot.as_ref().is_some_and(|n| n.stopping.load(Ordering::Relaxed)) && Instant::now() < end {
            drop(slot);
            thread::sleep(Duration::from_millis(10));
            slot = lock(&NVIM);
        }
        if let Some(running) = slot.as_ref() {
            return Ok(running.id.into());
        }
        // DEWIM_NVIM picks another binary, e.g. a nightly build.
        let program = std::env::var_os("DEWIM_NVIM");
        #[cfg(windows)]
        let program = program.or_else(|| desktop_app::find(&["nvim"]).map(Into::into));
        let program = program.unwrap_or_else(|| "nvim".into());
        let mut cmd = os::command(program);
        cmd.arg("--embed").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        if let Some(dir) = cwd {
            if !Path::new(dir).is_dir() {
                return Err(format!("Folder not found: {dir}"));
            }
            cmd.current_dir(dir);
        }
        let mut child = cmd.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                format!("Neovim isn't installed. Install it with: {}", os::install("neovim", "Neovim.Neovim"))
            }
            _ => format!("Couldn't start Neovim: {e}"),
        })?;
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err("Couldn't connect to Neovim.".into());
        };
        let (out, messages) = mpsc::channel::<Vec<u8>>();
        thread::spawn(move || {
            for m in messages {
                if stdin.write_all(&m).is_err() {
                    break;
                }
            }
        });
        let nvim = Arc::new(Nvim {
            id: STARTS.fetch_add(1, Ordering::Relaxed),
            stopping: AtomicBool::new(false),
            out: Mutex::new(Some(out)),
            pending: Mutex::default(),
            next_id: AtomicI64::new(1),
            child: Mutex::new(child),
        });
        *slot = Some(nvim.clone());
        let reader = nvim.clone();
        thread::spawn(move || reader.read_loop(stdout));
        nvim
    };
    // Neovim waits for this before it loads the user's config.
    let opts = Value::Map(vec![("rgb".into(), true.into()), ("ext_linegrid".into(), true.into())]);
    nvim.call("nvim_ui_attach", vec![cols.into(), rows.into(), opts], TIMEOUT)
        .and_then(|r| r.ok_or_else(|| "Neovim didn't respond.".into()))
        .inspect_err(|_| {
            nvim.stop(Duration::from_secs(1));
        })?;
    Ok(nvim.id.into())
}

impl Nvim {
    fn send(&self, message: Vec<Value>) -> Result<(), String> {
        let mut b = vec![];
        Value::Arr(message).write(&mut b);
        let sent = lock(&self.out).as_ref().is_some_and(|out| out.send(b).is_ok());
        if sent { Ok(()) } else { Err("Neovim has quit.".into()) }
    }

    fn notify(&self, method: &str, args: Vec<Value>) -> Result<(), String> {
        self.send(vec![2.into(), method.into(), args.into()])
    }

    /// Call an API function. `None` when there's no answer within `timeout`.
    fn call(&self, method: &str, args: Vec<Value>, timeout: Duration) -> Result<Option<Value>, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        lock(&self.pending).insert(id, tx);
        let sent = self.send(vec![0.into(), id.into(), method.into(), args.into()]);
        let reply = match sent {
            Ok(()) => rx.recv_timeout(timeout),
            Err(e) => {
                lock(&self.pending).remove(&id);
                return Err(e);
            }
        };
        match reply {
            Ok(r) => r.map(Some),
            Err(RecvTimeoutError::Disconnected) => Err("Neovim has quit.".into()),
            Err(RecvTimeoutError::Timeout) => {
                lock(&self.pending).remove(&id);
                Ok(None)
            }
        }
    }

    fn input(&self, keys: &str) -> Res {
        let mut rest = keys.as_bytes();
        while !rest.is_empty() {
            // The reply says how much fitted in Neovim's input buffer. Without a
            // reply Neovim is busy, and the keys are waiting in the pipe.
            let Some(n) = self.call("nvim_input", vec![Value::Str(rest.to_vec())], TIMEOUT)? else { break };
            let n = n.as_i64().unwrap_or(0).max(0) as usize;
            rest = rest.get(n..).unwrap_or(&[]);
            if !rest.is_empty() {
                thread::sleep(Duration::from_millis(10));
            }
        }
        Ok(Json::Null)
    }

    fn open(&self, path: &str, line: Option<i64>, col: Option<i64>) -> Res {
        // A relative name could look like an option (+cmd, ++enc).
        let path = if Path::new(path).is_absolute() { path.to_string() } else { format!("./{path}") };
        // nvim_cmd takes the name as it is; `magic` off stops %, # and * from expanding.
        let cmd = Value::Map(vec![
            ("cmd".into(), "edit".into()),
            ("args".into(), vec![path.as_str().into()].into()),
            ("magic".into(), Value::Map(vec![("file".into(), false.into()), ("bar".into(), false.into())])),
        ]);
        if self.call("nvim_cmd", vec![cmd, Value::Map(vec![])], PROMPT_TIMEOUT)?.is_none() {
            return Ok(finished(false));
        }
        if let Some(line) = line {
            // Unlike nvim_win_set_cursor, this accepts a position past the end.
            let pos = vec![line.max(1).into(), col.unwrap_or(1).max(1).into()];
            let args = vec!["setcursorcharpos".into(), pos.into()];
            self.call("nvim_call_function", args, PROMPT_TIMEOUT)?;
            self.call("nvim_command", vec!["normal! zvzz".into()], PROMPT_TIMEOUT)?;
        }
        Ok(finished(true))
    }

    fn read_loop(self: Arc<Self>, stdout: ChildStdout) {
        let mut r = BufReader::with_capacity(64 * 1024, stdout);
        while let Ok(Value::Arr(m)) = msgpack::read(&mut r) {
            match &m[..] {
                [Value::Int(1), Value::Int(id), error, result] => {
                    if let Some(tx) = lock(&self.pending).remove(id) {
                        let _ = tx.send(match error {
                            Value::Nil => Ok(result.clone()),
                            e => Err(error_text(e)),
                        });
                    }
                }
                [Value::Int(2), Value::Str(name), batches] if name == b"redraw" => {
                    emit("nvim-redraw", &batches.to_json());
                }
                // A plugin called rpcrequest(). Answer, or Neovim would wait forever.
                [Value::Int(0), id, method, _] => {
                    let error = format!("Dewim doesn't support {}", method.text());
                    let _ = self.send(vec![1.into(), id.clone(), error.as_str().into(), Value::Nil]);
                }
                _ => {}
            }
        }
        // After :qa the pipe closes just before the process ends.
        let end = Instant::now() + Duration::from_secs(1);
        while matches!(lock(&self.child).try_wait(), Ok(None)) && Instant::now() < end {
            thread::sleep(Duration::from_millis(10));
        }
        let code = self.stop(Duration::from_secs(2));
        // Dropping the senders ends every call that is still waiting.
        lock(&self.pending).clear();
        emit("nvim-exit", &obj! { "id" => self.id, "code" => code });
    }

    /// Make sure the process is gone and reaped. Returns its exit code.
    fn stop(self: &Arc<Self>, grace: Duration) -> Option<i32> {
        self.stopping.store(true, Ordering::Relaxed);
        let mut child = lock(&self.child);
        let end = Instant::now() + grace;
        if let Ok(None) = child.try_wait() {
            self.ask_to_end(&mut child);
        }
        let status = loop {
            match child.try_wait() {
                Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(10)),
                Ok(None) => {
                    let _ = child.kill();
                    break child.wait().ok();
                }
                Ok(s) => break s,
                Err(_) => break None,
            }
        };
        let mut slot = lock(&NVIM);
        if slot.as_ref().is_some_and(|n| Arc::ptr_eq(n, self)) {
            *slot = None;
        }
        status.and_then(|s| s.code())
    }

    /// SIGTERM lets Neovim keep its swap files, so unsaved text can be recovered.
    #[cfg(unix)]
    fn ask_to_end(&self, child: &mut Child) {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: a plain system call, and the process hasn't been waited for.
        unsafe { kill(child.id() as i32, 15) };
    }

    /// Windows has no such signal. But Neovim does the same when its input closes: it ends, keeps
    /// the swap files of unsaved text and removes the others.
    #[cfg(not(unix))]
    fn ask_to_end(&self, _: &mut Child) {
        *lock(&self.out) = None;
    }
}

/// API errors come as [type, message].
fn error_text(e: &Value) -> String {
    match e {
        Value::Arr(a) if a.len() == 2 => a[1].text(),
        e => e.text(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static EVENTS: Mutex<Vec<(String, Json)>> = Mutex::new(vec![]);
    pub fn emit(name: &str, v: &Json) {
        lock(&EVENTS).push((name.into(), v.clone()));
    }

    /// Speaks just enough of Neovim's side to check ours. Every call it gets is
    /// written to a log, one per line.
    const FAKE: &str = r##"#!/usr/bin/env python3
import os, struct, sys
inp, out = sys.stdin.buffer, sys.stdout.buffer
log = open(os.environ["FAKE_NVIM_LOG"], "a", encoding="utf-8")

def num(n): return int.from_bytes(inp.read(n), "big")
def dec():
    b = inp.read(1)
    if not b: sys.exit(0)
    t = b[0]
    if t < 0x80: return t
    if t < 0x90: return {dec(): dec() for _ in range(t & 15)}
    if t < 0xa0: return [dec() for _ in range(t & 15)]
    if t < 0xc0: return inp.read(t & 31).decode("utf-8", "replace")
    if t >= 0xe0: return t - 256
    if t == 0xc0: return None
    if t in (0xc2, 0xc3): return t == 0xc3
    if t == 0xd3: return struct.unpack(">q", inp.read(8))[0]
    if t == 0xdb: return inp.read(num(4)).decode("utf-8", "replace")
    if t == 0xdd: return [dec() for _ in range(num(4))]
    raise ValueError(hex(t))
def enc(v):
    if v is None: return b"\xc0"
    if v is True: return b"\xc3"
    if v is False: return b"\xc2"
    if isinstance(v, int): return bytes([v]) if 0 <= v < 128 else b"\xce" + struct.pack(">I", v)
    if isinstance(v, str): v = v.encode()
    if isinstance(v, bytes): return b"\xda" + struct.pack(">H", len(v)) + v
    if isinstance(v, list): return b"\xdc" + struct.pack(">H", len(v)) + b"".join(map(enc, v))
    if isinstance(v, dict): return b"\xde" + struct.pack(">H", len(v)) + b"".join(enc(k) + enc(x) for k, x in v.items())
def send(v):
    for i in range(0, len(b := enc(v)), 7):  # small pieces, to test partial reads
        out.write(b[i:i + 7]); out.flush()

while True:
    m = dec()
    if m[0] == 1:
        print("reply", m[1], m[2], file=log, flush=True)
        continue
    method, args = m[-2], m[-1]
    print(method, args, file=log, flush=True)
    if m[0] == 2: continue
    error, result = None, None
    if method == "nvim_ui_attach":
        send([0, 77, "clipboard", []])
        send([2, "redraw", [["grid_line", [1, 0, 0, [["h\u00e9", 5, 2], [b"\xff", 0]], False]], ["flush", []]]])
    if method == "nvim_input": result = min(len(args[0].encode()), 4)
    if method == "nvim_command" and args[0] == "bad": error = [0, "E492: Not an editor command: bad"]
    if method == "nvim_command" and args[0] == "ask": continue
    if method == "nvim_command" and args[0] == "cq": sys.exit(3)
    send([1, m[1], error, result])
"##;

    #[test]
    fn talks_to_neovim() {
        let dir = std::env::temp_dir().join(format!("dewim-nvim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (exe, log) = (dir.join(if cfg!(windows) { "nvim.cmd" } else { "nvim" }), dir.join("log"));
        #[cfg(unix)]
        {
            std::fs::write(&exe, FAKE).unwrap();
            std::fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        {
            std::fs::write(dir.join("fake.py"), FAKE).unwrap();
            let python = crate::run::installed_python().unwrap();
            std::fs::write(&exe, format!("@\"{}\" \"%~dp0fake.py\" %*\r\n@exit /b %errorlevel%\r\n", python.display())).unwrap();
        }
        std::env::set_var("DEWIM_NVIM", &exe);
        std::env::set_var("FAKE_NVIM_LOG", &log);
        let wait_event = |name: &str| {
            for _ in 0..500 {
                if let Some(e) = lock(&EVENTS).iter().find(|e| e.0 == name) {
                    return e.1.clone();
                }
                thread::sleep(Duration::from_millis(10));
            }
            panic!("no {name} event");
        };

        assert!(handle("input", &obj! { "keys" => "x" }).is_err());
        let cwd = dir.to_str().unwrap();
        let id = handle("start", &obj! { "cols" => 80, "rows" => 24, "cwd" => cwd }).unwrap();
        assert_eq!(handle("start", &obj! { "cols" => 80, "rows" => 24 }).unwrap(), id);
        assert_eq!(
            wait_event("nvim-redraw").to_string(),
            "[[\"grid_line\",[1,0,0,[[\"hé\",5,2],[\"\u{fffd}\",0]],false]],[\"flush\",[]]]"
        );
        handle("input", &obj! { "keys" => "abcdefghij" }).unwrap();
        handle("mouse", &obj! { "button" => "left", "action" => "press", "row" => 3, "col" => 200 }).unwrap();
        handle("resize", &obj! { "cols" => 100, "rows" => 30 }).unwrap();
        let drive = if cfg!(windows) { "C:" } else { "" };
        handle("open", &obj! { "path" => format!("{drive}/tmp/a %#*'\" b\\.txt"), "line" => 7, "col" => 2 }).unwrap();
        handle("open", &obj! { "path" => "+q" }).unwrap();
        handle("paste", &obj! { "text" => "é".repeat(200_000) }).unwrap();
        assert_eq!(
            handle("command", &obj! { "command" => "bad" }).unwrap_err(),
            "E492: Not an editor command: bad"
        );
        let asked = handle("command", &obj! { "command" => "ask" }).unwrap();
        assert_eq!(asked.get("pending").as_bool(), Some(true));
        assert_eq!(handle("command", &obj! { "command" => "cq" }).unwrap_err(), "Neovim has quit.");
        assert_eq!(wait_event("nvim-exit").get("code").as_i64(), Some(3));
        assert!(handle("input", &obj! { "keys" => "x" }).is_err());

        let text = std::fs::read_to_string(&log).unwrap();
        let has = |line: &str| assert!(text.lines().any(|l| l == line), "{line} not in\n{text}");
        has("nvim_ui_attach [80, 24, {'rgb': True, 'ext_linegrid': True}]");
        has("reply 77 Dewim doesn't support clipboard");
        has("nvim_input ['abcdefghij']");
        has("nvim_input ['efghij']");
        has("nvim_input ['ij']");
        has("nvim_input_mouse ['left', 'press', '', 0, 3, 200]");
        has("nvim_ui_try_resize [100, 30]");
        has("nvim_call_function ['setcursorcharpos', [7, 2]]");
        assert!(text.contains(&format!("'args': ['{drive}{}", r#"/tmp/a %#*\'" b\\.txt'], 'magic': {'file': False, 'bar': False}"#)), "{text}");
        assert!(text.contains("'args': ['./+q']"));

        // Stopping ends the process, and it can start again.
        handle("start", &obj! { "cols" => 80, "rows" => 24 }).unwrap();
        let old = lock(&NVIM).clone().unwrap();
        let stop = thread::spawn(|| handle("stop", &Json::Null));
        while !old.stopping.load(Ordering::Relaxed) {
            thread::yield_now();
        }
        let id = handle("start", &obj! { "cols" => 80, "rows" => 24 }).unwrap();
        assert_ne!(id.as_i64(), Some(old.id));
        stop.join().unwrap().unwrap();
        handle("stop", &Json::Null).unwrap();
        assert!(matches!(lock(&old.child).try_wait(), Ok(Some(_))));
        let _ = std::fs::remove_dir_all(dir);
    }
}
