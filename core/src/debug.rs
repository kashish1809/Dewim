//! Debugging: runs a debug adapter and carries Debug Adapter Protocol messages
//! between it and the frontend (src/debug.ts). Python files use
//! debug_adapter.py, which needs only python3. C, C++ and Rust files are built
//! with debug information and run under GDB's own adapter (GDB 14 or newer). On
//! Windows that is the GDB that comes with MinGW.

use crate::{desktop_app, files, jupyter, lsp, os::{self, Start}, results, run, testing, tool::Group, Json, Res};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use std::thread;

const PYTHON_ADAPTER: &str = include_str!("debug_adapter.py");
const GDB_POINTS: &str = include_str!("debug_gdb.py");
/// Runs the adapter in a namespace of its own, so that the program can have __main__. The empty
/// path is the program's folder, where a file such as queue.py isn't the one the adapter needs.
/// The adapter comes first on the input, as many bytes as the argument says: on Windows a command
/// line has little room.
const BOOT: &str = "import sys
sys.path[:] = filter(None, sys.path)
import os
code = b''
while len(code) < int(sys.argv[1]): code += os.read(0, int(sys.argv[1]) - len(code)) or sys.exit(1)
exec(compile(code, '<dewim-debug>', 'exec'), {'__name__': '__dewim_debug__'})";

struct Session {
    id: i64,
    /// Feeds the writer thread, so a stuck adapter can't block a caller.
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
        "start" => start(&os::canonicalize(a.str_arg("path")?).map_err(|e| e.to_string())?, a.get("test")),
        "send" => {
            let msg = a.get("message");
            if !matches!(msg, Json::Obj(_)) {
                return Err("message must be an object".into());
            }
            let s = find(a.int_arg("id")?).ok_or("The debugger has stopped.")?;
            let sent = lock(&s.out).as_ref().is_some_and(|tx| tx.send(lsp::frame(msg)).is_ok());
            if sent { Ok(Json::Null) } else { Err("The debugger has stopped.".into()) }
        }
        "stop" => {
            if let Some(s) = find(a.int_arg("id")?) {
                s.stop(Duration::from_millis(500));
            }
            Ok(Json::Null)
        }
        _ => Err(format!("unknown command debug.{cmd}")),
    }
}

pub fn shutdown() {
    let all: Vec<_> = lock(&SESSIONS).drain(..).collect();
    for s in all {
        s.stop(Duration::from_millis(200));
    }
}

fn find(id: i64) -> Option<Arc<Session>> {
    lock(&SESSIONS).iter().find(|s| s.id == id).cloned()
}

/// {id, adapter, launch, compiled_ms, log}. The frontend sends `launch` as the
/// arguments of the launch request. `id` is null when the program doesn't
/// compile; `log` says why. `test` picks tests of a Python file to debug instead.
fn start(path: &Path, test: &Json) -> Res {
    let file = os::path_text(path);
    let dir = os::path_text(path.parent().unwrap_or(Path::new("/")));
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let mut configure_first = false;
    let (mut cmd, adapter, launch, compiled_ms, log) = if ext == "py" {
        let mut cmd = os::command(jupyter::find_python(path));
        cmd.args(["-c", BOOT, &PYTHON_ADAPTER.len().to_string()]).env("PYTHONIOENCODING", "utf-8").envs(results::python_path());
        let launch = if test.is_null() { obj! { "program" => file, "cwd" => dir.clone() } } else { testing::python_launch(test)? };
        (cmd, "python", launch, Json::Null, String::new())
    } else {
        // rust-gdb is GDB with Rust's pretty printers, for Vec, String and the like. On Windows
        // rustup has one that never works.
        let names: &[&str] = if ext == "rs" && !cfg!(windows) { &["rust-gdb", "gdb"] } else { &["gdb"] };
        if cfg!(windows) {
            can_debug(path, &ext)?; // before a build that would be of no use
        }
        let plan = run::prepare_debug(path)?;
        let log = plan.get("log").as_str().unwrap_or("").to_owned();
        let program = plan.get("cmd").as_arr().and_then(|c| c.first()).and_then(Json::as_str).map(str::to_owned);
        let Some(program) = program else {
            return Ok(obj! { "id" => Json::Null, "compiled_ms" => plan.get("compiled_ms").clone(), "log" => log });
        };
        let gdb = run::program(names)?;
        configure_first = gdb_version(&gdb).is_some_and(|major| major < 16);
        let mut cmd = os::command(gdb);
        // No downloads of debug information for the system's libraries: they make every start slow.
        cmd.args(["-q", "-iex", "set debuginfod enabled off", "-iex"]);
        cmd.arg(format!("python import base64; exec(base64.b64decode('{}').decode())", files::base64(GDB_POINTS.as_bytes())));
        // The program is loaded from the start: only then does GDB say what is wrong with a condition.
        cmd.args(["-i", "dap", &program]);
        let cwd = plan.get("cwd").as_str().unwrap_or(&dir).to_owned();
        (cmd, "gdb", obj! { "cwd" => cwd }, plan.get("compiled_ms").clone(), log)
    };

    // Own process group, so that the program goes with the adapter.
    cmd.current_dir(&dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).own_group();
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound if adapter == "python" => jupyter::no_python(),
        _ => format!("Couldn't start the debugger: {e}"),
    })?;
    let group = Group::of(&child);
    let (Some(mut stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Couldn't connect to the debugger.".into());
    };
    let (tx, rx) = channel::<Vec<u8>>();
    if adapter == "python" {
        let _ = tx.send(PYTHON_ADAPTER.into());
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let s = Arc::new(Session { id, out: Mutex::new(Some(tx)), process: Mutex::new(Process { child, group, group_ended: false }) });
    lock(&SESSIONS).push(s.clone());

    thread::spawn(move || {
        for m in rx {
            if stdin.write_all(&m).and_then(|_| stdin.flush()).is_err() {
                break;
            }
        }
        // Dropping stdin here tells the adapter to end.
    });
    // GDB says on stderr what went wrong, for example that it is too old for DAP.
    thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            crate::emit("debug-log", &obj! { "id" => id, "text" => line });
        }
    });
    thread::spawn(move || {
        let mut r = BufReader::new(stdout);
        while let Ok(Some(body)) = lsp::read_message(&mut r) {
            if let Ok(mut message) = Json::parse(&String::from_utf8_lossy(&body)) {
                if cfg!(windows) {
                    with_slashes(&mut message);
                }
                crate::emit("debug-message", &obj! { "id" => id, "message" => message });
            }
        }
        // End of output or broken framing: either way the session is over.
        *lock(&s.out) = None;
        let code = s.finish(Duration::from_secs(2));
        lock(&SESSIONS).retain(|x| x.id != id);
        crate::emit("debug-exit", &obj! { "id" => id, "code" => code });
    });
    Ok(obj! {
        "id" => id, "adapter" => adapter, "launch" => launch, "compiled_ms" => compiled_ms, "log" => log,
        "configure_first" => configure_first,
    })
}

/// Whether GDB can debug a file on Windows: it reads what GCC writes into a program about its
/// code, but not the format of Microsoft's tools, which Clang and most of Rust use there.
fn can_debug(path: &Path, ext: &str) -> Result<(), String> {
    if ext == "rs" {
        run::program(&["gdb"])?;
        let rustc = os::command(run::program(&["rustc"])?).arg("-vV").current_dir(path.parent().unwrap_or(path)).stdin(Stdio::null()).output();
        let about = rustc.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        if about.lines().any(|l| l.starts_with("host: ") && l.ends_with("-msvc")) {
            return Err("The debugger is GDB, which can't read programs that Rust builds with Microsoft's tools. Rust has a toolchain for GNU's. \
                Run this in the project's folder: rustup override set stable-x86_64-pc-windows-gnu".into());
        }
    } else if matches!(ext, "c" | "cc" | "cpp" | "cxx") {
        run::program(&["gdb"])?;
        let gcc = if ext == "c" { "gcc" } else { "g++" };
        if desktop_app::find(&[gcc]).is_none() && desktop_app::find(&["clang"]).is_some() {
            return Err(format!("The debugger is GDB, which can't read programs that Clang builds on Windows. Install GCC with: {}", os::install("gcc", "BrechtSanders.WinLibs.POSIX.UCRT")));
        }
    }
    Ok(())
}

/// The files that an adapter names, as the page knows them. GDB writes them as Windows does.
fn with_slashes(message: &mut Json) {
    match message {
        Json::Arr(all) => all.iter_mut().for_each(with_slashes),
        Json::Obj(all) => for (name, value) in all {
            match value {
                Json::Obj(source) if name == "source" => if let Some(Json::Str(path)) = source.get_mut("path") {
                    *path = path.replace('\\', "/");
                },
                value => with_slashes(value),
            }
        },
        _ => {}
    }
}

/// GDB's major version. GDB 14 and 15 run the program as soon as the launch
/// request comes, so breakpoints have to be set and configurationDone sent first.
/// Later versions wait for configurationDone, which they refuse before a launch.
fn gdb_version(gdb: &str) -> Option<u32> {
    let out = os::command(gdb).arg("--version").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    major(String::from_utf8_lossy(&out.stdout).lines().next()?)
}

/// "GNU gdb (Ubuntu 15.1-1ubuntu1~24.04.1) 15.1" gives 15.
fn major(line: &str) -> Option<u32> {
    let last = line.split_whitespace().last()?;
    last.split('.').next()?.parse().ok()
}

impl Session {
    /// Close the adapter's input, which ends it, then make sure of it.
    fn stop(&self, limit: Duration) {
        lock(&SESSIONS).retain(|x| x.id != self.id);
        *lock(&self.out) = None;
        self.finish(limit);
    }

    /// Wait for the adapter, killing it when it takes too long. The program
    /// and anything else in its process group go too.
    fn finish(&self, limit: Duration) -> Option<i64> {
        let mut p = lock(&self.process);
        let end = Instant::now() + limit;
        let code = loop {
            match p.child.try_wait() {
                Ok(Some(st)) => break Some(st.code().unwrap_or(-1) as i64),
                Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(15)),
                _ => break None,
            }
        };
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc::Receiver;

    /// Sends DAP requests to a session and reads what comes back, without the frontend.
    struct Client {
        id: i64,
        seq: i64,
        events: Receiver<(String, Json)>,
    }

    impl Client {
        fn send(&mut self, command: &str, arguments: Json) -> i64 {
            self.seq += 1;
            let message = obj! { "seq" => self.seq, "type" => "request", "command" => command, "arguments" => arguments };
            handle("send", &obj! { "id" => self.id, "message" => message }).unwrap();
            self.seq
        }

        /// The next message for this session that `want` accepts.
        fn wait(&self, what: &str, mut want: impl FnMut(&Json) -> bool) -> Json {
            let end = Instant::now() + Duration::from_secs(60);
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                let Ok((name, p)) = self.events.recv_timeout(left) else { break };
                assert!(!(name == "debug-exit" && p.get("id").as_i64() == Some(self.id)), "the adapter ended before {what}");
                if name == "debug-message" && p.get("id").as_i64() == Some(self.id) && want(p.get("message")) {
                    return p.get("message").clone();
                }
            }
            panic!("timed out waiting for {what}");
        }

        fn request(&mut self, command: &str, arguments: Json) -> Json {
            let seq = self.send(command, arguments);
            let m = self.wait(command, |m| m.get("type").as_str() == Some("response") && m.get("request_seq").as_i64() == Some(seq));
            assert_eq!(m.get("success").as_bool(), Some(true), "{command}: {m:?}");
            m.get("body").clone()
        }
    }

    /// Starts `file`, stops at `line`, and returns the client and the frame's variables by name.
    fn stop_at(path: &Path, line: i64) -> (Client, Vec<(String, String)>) {
        let (c, vars, _) = stop_with(path, vec![obj! { "line" => line }], line);
        (c, vars)
    }

    /// Like `stop_at`, with any breakpoints. Also gives what setting them answered.
    fn stop_with(path: &Path, points: Vec<Json>, line: i64) -> (Client, Vec<(String, String)>, Json) {
        let rx = crate::test_events();
        let started = handle("start", &obj! { "path" => os::path_text(&path) }).unwrap();
        let launch = started.get("launch").clone();
        drive(rx, started, launch, path, points, line)
    }

    /// Launches a session, sets breakpoints and waits for the stop at `line`.
    fn drive(rx: Receiver<(String, Json)>, started: Json, launch_with: Json, path: &Path, points: Vec<Json>, line: i64) -> (Client, Vec<(String, String)>, Json) {
        let id = started.get("id").as_i64().unwrap_or_else(|| panic!("didn't build: {started:?}"));
        let mut c = Client { id, seq: 0, events: rx };
        c.request("initialize", obj! { "adapterID" => "dewim", "linesStartAt1" => true, "columnsStartAt1" => true, "pathFormat" => "path" });
        let source = obj! { "path" => os::path_text(&path) };
        let breakpoints = obj! { "source" => source, "breakpoints" => points };
        let mut set = Json::Null;
        if started.get("configure_first").as_bool() == Some(true) {
            c.wait("initialized", |m| m.get("type").as_str() == Some("event") && m.get("event").as_str() == Some("initialized"));
            set = c.request("setBreakpoints", breakpoints.clone());
            c.request("configurationDone", obj! {});
        }
        // Adapters answer the launch request before or after configurationDone,
        // and before or after the first stop: note it whenever it comes.
        let launch = c.send("launch", launch_with);
        let mut launched = false;
        let is_launch = |m: &Json| m.get("type").as_str() == Some("response") && m.get("request_seq").as_i64() == Some(launch);
        let is_event = |m: &Json, name: &str| m.get("type").as_str() == Some("event") && m.get("event").as_str() == Some(name);
        let mut done = -1;
        if started.get("configure_first").as_bool() != Some(true) {
            c.wait("initialized", |m| {
                launched |= is_launch(m);
                is_event(m, "initialized")
            });
            set = c.request("setBreakpoints", breakpoints);
            done = c.send("configurationDone", obj! {});
        }
        let mut stopped = Json::Null;
        c.wait("the launch and the first stop", |m| {
            launched |= is_launch(m);
            if is_event(m, "stopped") {
                stopped = m.clone();
            }
            assert!(m.get("request_seq").as_i64() != Some(done) || m.get("success").as_bool() == Some(true), "{m:?}");
            launched && !stopped.is_null()
        });
        let thread = stopped.get("body").get("threadId").as_i64().unwrap_or(1);
        let frames = c.request("stackTrace", obj! { "threadId" => thread });
        let top = frames.get("stackFrames").as_arr().unwrap()[0].clone();
        assert_eq!(top.get("line").as_i64(), Some(line), "{frames:?}");
        assert_eq!(top.get("source").get("path").as_str(), Some(&*os::path_text(path)), "{frames:?}");
        let scopes = c.request("scopes", obj! { "frameId" => top.get("id").clone() });
        let mut vars = vec![];
        for scope in scopes.get("scopes").as_arr().unwrap() {
            if scope.get("expensive").as_bool() == Some(true) {
                continue;
            }
            let list = c.request("variables", obj! { "variablesReference" => scope.get("variablesReference").clone() });
            for v in list.get("variables").as_arr().unwrap() {
                vars.push((v.get("name").as_str().unwrap().to_owned(), v.get("value").as_str().unwrap_or("").to_owned()));
            }
        }
        (c, vars, set)
    }

    /// Lets the program run to its end, and gives what it wrote. GDB reads the program's output on its own, so
    /// it can come before the answer to "continue" and after the exit: `last` says what to wait for.
    fn finish(mut c: Client, last: &str) -> String {
        c.send("continue", obj! { "threadId" => 1 });
        let (mut output, mut code) = (String::new(), None);
        c.wait("the exit and the last output", |m| {
            match m.get("event").as_str() {
                Some("output") => output.push_str(m.get("body").get("output").as_str().unwrap_or("")),
                Some("exited") => code = m.get("body").get("exitCode").as_i64(),
                _ => {}
            }
            code.is_some() && output.contains(last)
        });
        assert_eq!(code, Some(0));
        let _ = handle("stop", &obj! { "id" => c.id });
        output
    }

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("dewim-debug-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        os::canonicalize(dir).unwrap()
    }

    #[test]
    fn files_are_named_as_the_page_knows_them() {
        let source = |path: &str| obj! { "body" => obj! { "stackFrames" => vec![obj! { "name" => r"a\b", "source" => obj! { "path" => path } }] } };
        let mut message = source(r"C:\a b\x.c");
        with_slashes(&mut message);
        assert_eq!(message, source("C:/a b/x.c"));
    }

    #[test]
    fn gdb_versions() {
        assert_eq!(major("GNU gdb (Ubuntu 15.1-1ubuntu1~24.04.1) 15.1"), Some(15));
        assert_eq!(major("GNU gdb (GDB) 16.3"), Some(16));
        assert_eq!(major("GNU gdb (Fedora Linux) 14.2-1.fc40"), Some(14));
        assert_eq!(major("GNU gdb"), None);
    }

    #[test]
    fn python_stops_at_a_breakpoint() {
        let dir = folder("py");
        let path = dir.join("prog.py");
        fs::write(&path, "def add(a, b):\n    total = a + b\n    return total\n\nprint(add(2, 3))\n").unwrap();
        let (c, vars) = stop_at(&path, 2);
        assert!(vars.contains(&("a".into(), "2".into())) && vars.contains(&("b".into(), "3".into())), "{vars:?}");
        finish(c, "5\n");
        fs::remove_dir_all(dir).unwrap();
    }

    fn has(vars: &[(String, String)], name: &str, value: &str) -> bool {
        vars.contains(&(name.into(), value.into()))
    }

    /// Why each breakpoint was refused, or "" for one that was not.
    fn problems(set: &Json) -> Vec<&str> {
        set.get("breakpoints").as_arr().unwrap().iter().map(|b| b.get("message").as_str().unwrap_or("")).collect()
    }

    #[test]
    fn python_conditions_counts_and_messages() {
        let dir = folder("py-points");
        let path = dir.join("prog.py");
        fs::write(&path, "for i in range(20):\n    a = i\n    b = i\n    c = i\n    d = i\n    e = i\n").unwrap();
        let points = vec![
            obj! { "line" => 2, "condition" => "i % 2", "hitCondition" => "3" }, // the third odd one: 5
            obj! { "line" => 3, "condition" => "i > 17", "logMessage" => "é {i} {d2['x']}" },
            obj! { "line" => 4, "condition" => "i ==" },
            obj! { "line" => 5, "hitCondition" => "many" },
        ];
        let (mut c, vars, set) = stop_with(&path, points, 2);
        assert!(has(&vars, "i", "5"), "{vars:?}");
        let p = problems(&set);
        assert!(p[0].is_empty() && p[1].is_empty() && p[2].contains("isn't valid Python") && p[3].contains("whole number"), "{p:?}");

        // A condition that can't be worked out stops, once for each pass, and says why.
        let source = obj! { "path" => os::path_text(&path) };
        let again = vec![obj! { "line" => 3, "condition" => "i > 17", "logMessage" => "é {i} {d2['x']}" }, obj! { "line" => 6, "condition" => "nope" }];
        c.request("setBreakpoints", obj! { "source" => source.clone(), "breakpoints" => again });
        c.send("continue", obj! { "threadId" => 1 });
        c.wait("the reason", |m| m.get("body").get("output").as_str().is_some_and(|o| o.contains("\"nope\" failed: NameError")));
        c.wait("the stop", |m| m.get("event").as_str() == Some("stopped"));
        let log = vec![obj! { "line" => 3, "condition" => "i > 17", "logMessage" => "é {i} {d2['x']}" }];
        c.request("setBreakpoints", obj! { "source" => source, "breakpoints" => log });
        assert_eq!(finish(c, "é 19 <NameError: name 'd2' is not defined>\n"), "é 18 <NameError: name 'd2' is not defined>\né 19 <NameError: name 'd2' is not defined>\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn python_programs_can_have_files_named_like_modules() {
        let dir = folder("py-names");
        let path = dir.join("prog.py");
        fs::write(dir.join("queue.py"), "print('loaded')\nmine = 5\n").unwrap();
        fs::write(&path, "import queue\nn = queue.mine\nprint(n)\n").unwrap();
        let (c, vars) = stop_at(&path, 3);
        assert!(has(&vars, "n", "5"), "{vars:?}");
        finish(c, "5\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn python_debugs_a_test() {
        let dir = folder("py-test");
        let path = dir.join("test_a.py");
        fs::write(&path, "import unittest\n\nclass T(unittest.TestCase):\n    def test_a(self):\n        n = 1\n        print('a')\n\n    def test_b(self):\n        n = 2\n        print('b')\n").unwrap();
        let file = os::path_text(&path);
        let names = vec!["T", "test_b"].into_iter().map(Json::from).collect::<Vec<_>>();
        let test = obj! { "dir" => os::path_text(&dir), "file" => file.clone(), "names" => names };
        assert!(handle("start", &obj! { "path" => file.clone(), "test" => test.clone() }).unwrap_err().contains("trusted"));
        // What trust allows, with the launch it leads to.
        let ask = obj! { "do" => "run", "items" => vec![Json::Arr(vec![file.into(), test.get("names").clone()])] };
        let rx = crate::test_events();
        let started = start(&path, &Json::Null).unwrap();
        let launch = obj! { "code" => include_str!("testing/python.py"), "args" => vec![ask.to_string()], "cwd" => os::path_text(&dir) };
        let (c, vars, _) = drive(rx, started, launch, &path, vec![obj! { "line" => 5 }, obj! { "line" => 10 }], 10);
        assert!(has(&vars, "n", "2"), "{vars:?}");
        let output = finish(c, "b\n");
        assert!(!output.contains("a\n"), "{output}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn python_takes_a_breakpoint_while_it_runs() {
        let dir = folder("py-live");
        let path = dir.join("prog.py");
        fs::write(&path, "import time\ndef spin():\n    n = 0\n    while n < 3000:\n        n += 1\n        time.sleep(0.01)\nn = 0\nspin()\n").unwrap();
        let (mut c, _) = stop_at(&path, 7);
        let source = obj! { "path" => os::path_text(&path) };
        c.request("setBreakpoints", obj! { "source" => source.clone(), "breakpoints" => Vec::<Json>::new() });
        c.request("continue", obj! { "threadId" => 1 });
        thread::sleep(Duration::from_millis(300));
        // spin() was called while no breakpoint was set in this file.
        c.request("setBreakpoints", obj! { "source" => source, "breakpoints" => vec![obj! { "line" => 5, "condition" => "n > 40" }] });
        c.wait("the stop", |m| m.get("event").as_str() == Some("stopped"));
        let _ = handle("stop", &obj! { "id" => c.id });
        fs::remove_dir_all(dir).unwrap();
    }

    /// Conditions as src/debug.ts writes them, for a loop over `i` whose body is on `line`.
    fn gdb_points(path: &Path, line: i64, odd: &str) {
        let points = vec![
            obj! { "line" => line, "condition" => format!("({odd}) && $dewim_point(1, 3)") },
            // "é {i}" and "{zz}", seven bytes to a number.
            obj! { "line" => line + 1, "condition" => "(i > 17) && $dewim_point(2, 1, 0xc3a9207b697d7b, 0x7a7a7d)" },
            obj! { "line" => line, "condition" => "nope == 1" },
        ];
        let (c, vars, set) = stop_with(path, points, line);
        assert!(has(&vars, "i", "5"), "{vars:?}");
        let p = problems(&set);
        assert!(p[0].is_empty() && p[1].is_empty() && p[2].starts_with("No symbol") && p[2].contains("nope"), "{p:?}");
        let mut c = c;
        let source = obj! { "path" => os::path_text(&path) };
        let log = vec![obj! { "line" => line + 1, "condition" => "(i > 17) && $dewim_point(2, 1, 0xc3a9207b697d7b, 0x7a7a7d)" }];
        c.request("setBreakpoints", obj! { "source" => source, "breakpoints" => log });
        let output = finish(c, "é 19<No symbol");
        assert!(output.contains("é 18<No symbol") && !output.contains("é 17"), "{output}");
    }

    #[test]
    fn c_conditions_counts_and_messages() {
        if run::program(&["gdb"]).is_err() || run::program(&["gcc"]).is_err() {
            return eprintln!("skipped: gdb or gcc isn't installed");
        }
        let dir = folder("c-points");
        let path = dir.join("prog.c");
        fs::write(&path, "int main(void) {\n  int sum = 0;\n  for (int i = 0; i < 20; i++) {\n    sum += i;\n    sum -= 1;\n  }\n  return sum != 170;\n}\n").unwrap();
        gdb_points(&path, 4, "i % 2");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rust_conditions_counts_and_messages() {
        if run::program(&["rust-gdb", "gdb"]).is_err() || run::program(&["rustc"]).is_err() || cfg!(windows) && can_debug(&std::env::temp_dir().join("a.rs"), "rs").is_err() {
            return eprintln!("skipped: gdb or rustc isn't installed");
        }
        let dir = folder("rs-points");
        let path = dir.join("prog.rs");
        fs::write(&path, "fn main() {\n    let mut sum = 0;\n    for i in 0..20 {\n        sum += i;\n        sum -= 1;\n    }\n    assert!(sum == 170);\n}\n").unwrap();
        gdb_points(&path, 4, "i % 2 == 1");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn c_stops_at_a_breakpoint() {
        if run::program(&["gdb"]).is_err() || run::program(&["gcc"]).is_err() {
            return eprintln!("skipped: gdb or gcc isn't installed");
        }
        let dir = folder("c");
        let path = dir.join("prog.c");
        fs::write(&path, "#include <stdio.h>\nint add(int a, int b) {\n  int total = a + b;\n  return total;\n}\nint main(void) {\n  printf(\"%d\\n\", add(2, 3));\n  return 0;\n}\n").unwrap();
        let (c, vars) = stop_at(&path, 3);
        assert!(vars.contains(&("a".into(), "2".into())) && vars.contains(&("b".into(), "3".into())), "{vars:?}");
        finish(c, "5\n");
        fs::remove_dir_all(dir).unwrap();
    }
}
