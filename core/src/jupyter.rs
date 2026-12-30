//! Runs notebook cells in Python. Needs only python3, not Jupyter: the kernel
//! is jupyter_kernel.py, which speaks JSON lines on its stdin and stdout.

use crate::{Json, Res};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicI64, Ordering},
        mpsc, Arc, Mutex, MutexGuard,
    },
    thread,
    time::Duration,
};

const KERNEL: &str = include_str!("jupyter_kernel.py");
/// Gives the kernel's code a name, so its frames can be left out of tracebacks.
const BOOT: &str = "import sys; exec(compile(sys.argv[1], '<dewim>', 'exec'))";
const START_TIMEOUT: Duration = Duration::from_secs(20);

struct Kernel {
    path: String,
    python: PathBuf,
    pid: i32,
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    /// Set when we end it on purpose for a restart, so no exit event is sent.
    quiet: AtomicBool,
}

static KERNELS: Mutex<BTreeMap<i64, Arc<Kernel>>> = Mutex::new(BTreeMap::new());
/// Notebooks whose Python is starting again. "stop" takes them out, so that Python is ended.
static RESTARTING: Mutex<BTreeSet<i64>> = Mutex::new(BTreeSet::new());
static NEXT_ID: AtomicI64 = AtomicI64::new(1);

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}
const SIGINT: i32 = 2;
const SIGKILL: i32 = 9;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "start" => {
            let path = a.str_arg("path")?;
            let python = match a.get("python").as_str().filter(|p| !p.is_empty()) {
                Some(p) => PathBuf::from(p),
                None => find_python(Path::new(path)),
            };
            start(NEXT_ID.fetch_add(1, Ordering::Relaxed), path, python)
        }
        "run" => {
            let k = kernel(a)?;
            let line = format!("{}\n", obj! { "cell" => a.str_arg("cell")?, "code" => a.str_arg("code")? });
            let res = lock(&k.stdin).write_all(line.as_bytes());
            res.map(|_| Json::Null).map_err(|_| "Python has stopped. Restart it to run cells.".into())
        }
        "interrupt" => {
            let k = kernel(a)?;
            signal(&k, SIGINT);
            Ok(Json::Null)
        }
        "restart" => {
            let id = a.int_arg("id")?;
            // Taken out first, so a second restart can't start another Python.
            let k = lock(&KERNELS).remove(&id).ok_or("Python isn't running for this notebook.")?;
            lock(&RESTARTING).insert(id);
            k.quiet.store(true, Ordering::SeqCst);
            end(&k);
            let res = start(id, &k.path, k.python.clone());
            if !lock(&RESTARTING).remove(&id) {
                let new = lock(&KERNELS).remove(&id);
                if let Some(k) = new {
                    end(&k);
                }
                return Err("The notebook was closed.".into());
            }
            res
        }
        "stop" => {
            let id = a.int_arg("id")?;
            lock(&RESTARTING).remove(&id);
            let k = lock(&KERNELS).remove(&id);
            if let Some(k) = k {
                end(&k);
            }
            Ok(Json::Null)
        }
        _ => Err(format!("unknown command jupyter.{cmd}")),
    }
}

pub fn shutdown() {
    for k in std::mem::take(&mut *lock(&KERNELS)).values() {
        end(k);
    }
}

fn kernel(a: &Json) -> Result<Arc<Kernel>, String> {
    let id = a.int_arg("id")?;
    lock(&KERNELS).get(&id).cloned().ok_or_else(|| "Python isn't running for this notebook.".into())
}

/// Signal the kernel and every program it started.
fn signal(k: &Kernel, sig: i32) {
    let mut child = lock(&k.child);
    // Not reaped yet, so the pid can't belong to another program.
    if matches!(child.try_wait(), Ok(None)) {
        unsafe { kill(-k.pid, sig) };
    }
}

fn end(k: &Kernel) {
    signal(k, SIGKILL);
    let _ = lock(&k.child).wait();
}

/// The nearest virtual environment at or above the notebook, else python3.
pub(crate) fn find_python(notebook: &Path) -> PathBuf {
    for dir in notebook.ancestors().skip(1) {
        for env in [".venv", "venv"] {
            let p = dir.join(env).join("bin/python");
            if p.is_file() {
                return p;
            }
        }
    }
    "python3".into()
}

fn start(id: i64, path: &str, python: PathBuf) -> Res {
    let dir = Path::new(path).parent().filter(|d| d.is_dir()).ok_or("The notebook's folder doesn't exist.")?;
    let mut child = Command::new(&python)
        .args(["-c", BOOT, KERNEL])
        .current_dir(dir)
        .env("PYTHONIOENCODING", "utf-8")
        .env("DEWIM_NOTEBOOK", path)
        .envs(crate::results::python_path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "Python 3 was not found. Install it with: sudo pacman -S python".to_string(),
            _ => format!("Could not start {}: {e}", python.display()),
        })?;
    let (Some(stdin), Some(stdout), Some(mut stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err("Could not connect to Python.".into());
    };
    let pid = child.id() as i32;
    let k = Arc::new(Kernel {
        path: path.into(),
        python: python.clone(),
        pid,
        child: Mutex::new(child),
        stdin: Mutex::new(stdin),
        quiet: AtomicBool::new(false),
    });

    let (tx, ready) = mpsc::channel();
    let me = k.clone();
    thread::spawn(move || {
        let mut started = false;
        for line in BufReader::new(stdout).lines() {
            let Ok(msg) = line.map_err(|e| e.to_string()).and_then(|l| Json::parse(&l)) else { continue };
            let cell = msg.get("cell").clone();
            match msg.get("event").as_str() {
                Some("ready") => {
                    started = true;
                    let _ = tx.send(msg.get("version").clone());
                }
                Some("output") => crate::emit("jupyter-output", &obj! { "id" => id, "cell" => cell, "output" => msg.get("output").clone() }),
                Some("done") => crate::emit(
                    "jupyter-done",
                    &obj! { "id" => id, "cell" => cell, "count" => msg.get("count").clone(), "ok" => msg.get("ok").clone(), "ms" => msg.get("ms").clone() },
                ),
                _ => {}
            }
        }
        // End of output: Python has exited (or closed the pipe, so end it).
        if started && !me.quiet.load(Ordering::SeqCst) {
            end(&me);
            lock(&KERNELS).remove(&id);
            crate::emit("jupyter-exit", &obj! { "id" => id });
        }
    });

    match ready.recv_timeout(START_TIMEOUT) {
        Ok(version) => {
            lock(&KERNELS).insert(id, k);
            Ok(obj! { "id" => id, "python" => python.to_string_lossy().into_owned(), "version" => version })
        }
        Err(_) => {
            let _ = lock(&k.child).kill();
            let _ = lock(&k.child).wait();
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            Err(format!("Python did not start. {}", text.lines().last().unwrap_or("")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::OnceLock;
    use std::time::Instant;

    type Events = Mutex<Vec<(String, Json)>>;
    static EVENTS: OnceLock<Arc<Events>> = OnceLock::new();

    fn events() -> Arc<Events> {
        EVENTS
            .get_or_init(|| {
                let ev: Arc<Events> = Arc::default();
                let sink = ev.clone();
                let events = crate::test_events();
                thread::spawn(move || events.into_iter().for_each(|e| lock(&sink).push(e)));
                ev
            })
            .clone()
    }

    fn wait(event: &str, id: i64, cell: &str) -> Json {
        let ev = events();
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(30) {
            let hit = lock(&ev).iter().find(|(n, p)| n == event && p.get("id").as_i64() == Some(id)
                && (cell.is_empty() || p.get("cell").as_str() == Some(cell))).map(|(_, p)| p.clone());
            if let Some(p) = hit { return p; }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("no {event} for {cell}");
    }

    fn outputs(id: i64, cell: &str) -> Vec<Json> {
        lock(&events()).iter().filter(|(n, p)| n == "jupyter-output" && p.get("id").as_i64() == Some(id)
            && p.get("cell").as_str() == Some(cell)).map(|(_, p)| p.get("output").clone()).collect()
    }

    fn begin() -> i64 {
        events();
        let nb = std::env::temp_dir().join("t.ipynb").to_string_lossy().into_owned();
        handle("start", &obj! { "path" => nb, "python" => "python3" }).unwrap().get("id").as_i64().unwrap()
    }

    fn send(id: i64, cell: &str, code: &str) {
        handle("run", &obj! { "id" => id, "cell" => cell, "code" => code }).unwrap();
    }

    /// Run a cell; returns (ok, all outputs as text).
    fn run(id: i64, cell: &str, code: &str) -> (bool, String) {
        send(id, cell, code);
        let ok = wait("jupyter-done", id, cell).get("ok").as_bool().unwrap();
        (ok, outputs(id, cell).iter().map(|o| o.to_string()).collect::<Vec<_>>().join("\n"))
    }

    #[test]
    fn runs_cells() {
        let id = begin();
        assert_eq!(run(id, "a", "x = 20\nprint('hi')\nx + 1").0, true);
        let o = outputs(id, "a");
        assert_eq!(o[0].get("text").as_str(), Some("hi\n"));
        assert_eq!(o[1].get("output_type").as_str(), Some("execute_result"));
        assert_eq!(o[1].get("data").get("text/plain").as_str(), Some("21"));
        assert_eq!(run(id, "b", "x;"), (true, String::new()));
        let (ok, t) = run(id, "c", "def f():\n    return 1/0\nf()");
        assert!(!ok && t.contains("ZeroDivisionError") && t.contains("return 1/0") && !t.contains("evaluate"), "{t}");
        assert!(run(id, "d", "import asyncio\nawait asyncio.sleep(0.01, 'awaited')").1.contains("awaited"));
        assert!(run(id, "e", "input('?')").1.contains("keyboard input"));
        assert!(run(id, "f", "!echo from-shell\nprint('after')").1.contains("from-shell\\nafter"));
        assert!(run(id, "g", "%cd /\n").1.contains("/\\n"));
        assert!(run(id, "h", "%timeit 1").1.contains("isn't supported"));
        assert!(run(id, "i", "class A:\n  def _repr_html_(self): return '<b>x</b>'\n  def _repr_png_(self): return b'foo'\ndisplay(A())").1.contains("Zm9v"));
        assert!(run(id, "j", "import os; os.write(1, b'{\"event\":\"done\"}\\n'); None").1.contains("event"));
        assert!(run(id, "k", "print('x' * 5_000_000)").1.len() < 2_100_000);
        handle("stop", &obj! { "id" => id }).unwrap();
        wait("jupyter-exit", id, "");
    }

    #[test]
    fn interrupts_restarts_and_reports_exit() {
        let id = begin();
        send(id, "a", "y = 1\nprint('go', flush=True)\nwhile True: pass");
        wait("jupyter-output", id, "a");
        handle("interrupt", &obj! { "id" => id }).unwrap();
        assert_eq!(wait("jupyter-done", id, "a").get("ok").as_bool(), Some(false));
        assert!(run(id, "b", "y").0);
        handle("restart", &obj! { "id" => id }).unwrap();
        assert!(run(id, "c", "y").1.contains("NameError"));
        send(id, "d", "import os; os._exit(3)");
        wait("jupyter-exit", id, "");
        assert!(handle("run", &obj! { "id" => id, "cell" => "e", "code" => "1" }).is_err());
    }

    #[test]
    fn a_racing_restart_or_stop_leaves_no_python_behind() {
        let id = begin();
        let restart = move || thread::spawn(move || handle("restart", &obj! { "id" => id }).is_ok());
        let (a, b) = (restart(), restart());
        assert_eq!([a.join().unwrap(), b.join().unwrap()].iter().filter(|ok| **ok).count(), 1);
        let again = restart();
        thread::sleep(Duration::from_millis(15));
        handle("stop", &obj! { "id" => id }).unwrap();
        again.join().unwrap();
        assert!(kernel(&obj! { "id" => id }).is_err());
    }

    #[test]
    fn interrupt_reaches_child_programs() {
        let id = begin();
        send(id, "a", "print('go', flush=True)\n!sleep 30");
        wait("jupyter-output", id, "a");
        thread::sleep(Duration::from_millis(200));
        let t = Instant::now();
        handle("interrupt", &obj! { "id" => id }).unwrap();
        wait("jupyter-done", id, "a");
        assert!(t.elapsed() < Duration::from_secs(5));
        let last = outputs(id, "a").pop().unwrap().to_string();
        assert!(last.contains("KeyboardInterrupt") && !last.contains("dewim"), "{last}");
        handle("stop", &obj! { "id" => id }).unwrap();
    }

    #[test]
    fn prefers_the_nearest_virtual_environment() {
        let dir = std::env::temp_dir().join(format!("dewim-venv-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".venv/bin")).unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join(".venv/bin/python"), "").unwrap();
        assert_eq!(find_python(&dir.join("sub/n.ipynb")), dir.join(".venv/bin/python"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(find_python(&dir.join("sub/n.ipynb")), PathBuf::from("python3"));
    }

    #[test]
    fn missing_python_is_explained() {
        let e = handle("start", &obj! { "path" => "/tmp/x.ipynb", "python" => "/no/python" }).unwrap_err();
        assert!(e.contains("pacman"), "{e}");
    }
}
