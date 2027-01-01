//! Runs notebook cells in Python. Needs only python3, not Jupyter: the kernel
//! is jupyter_*.py, which speaks JSON lines on its stdin and stdout.

#[cfg(windows)]
use crate::run;
use crate::{os, tool::Group, Json, Res};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicI64, Ordering},
        mpsc, Arc, Mutex, MutexGuard,
    },
    thread,
    time::Duration,
};

const KERNEL: [&str; 4] =
    [include_str!("jupyter_kernel.py"), include_str!("jupyter_widgets.py"), include_str!("jupyter_vars.py"), "serve()"];
/// Runs the code that comes first on its input, as many bytes as the argument says: a command line
/// has no room for it on Windows. The code gets a name, so its frames can be left out of tracebacks.
const BOOT: &str = "import os, sys
code = b''
while len(code) < int(sys.argv[1]): code += os.read(0, int(sys.argv[1]) - len(code)) or sys.exit(1)
for part in code.split(b'\\0'): exec(compile(part, '<dewim>', 'exec'))";
const START_TIMEOUT: Duration = Duration::from_secs(20);

struct Kernel {
    path: String,
    python: PathBuf,
    child: Mutex<Child>,
    /// Python and every program it started.
    group: Group,
    stdin: Mutex<ChildStdin>,
    /// Set when we end it on purpose for a restart, so no exit event is sent.
    quiet: AtomicBool,
}

static KERNELS: Mutex<BTreeMap<i64, Arc<Kernel>>> = Mutex::new(BTreeMap::new());
/// Notebooks whose Python is starting again. "stop" takes them out, so that Python is ended.
static RESTARTING: Mutex<BTreeSet<i64>> = Mutex::new(BTreeSet::new());
static NEXT_ID: AtomicI64 = AtomicI64::new(1);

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
        "run" => write(a, &obj! { "cell" => a.str_arg("cell")?, "code" => a.str_arg("code")? }),
        // Something for the variable table or a widget; the answer comes as an event.
        "send" => write(a, a.get("message")),
        "interrupt" => {
            let k = kernel(a)?;
            interrupt(&k)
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

fn write(a: &Json, message: &Json) -> Res {
    let k = kernel(a)?;
    say(&k, message)
}

fn say(k: &Kernel, message: &Json) -> Res {
    let res = lock(&k.stdin).write_all(format!("{message}\n").as_bytes());
    res.map(|_| Json::Null).map_err(|_| "Python has stopped. Restart it to run cells.".into())
}

/// Ctrl+C for the kernel and every program it started.
#[cfg(unix)]
fn interrupt(k: &Kernel) -> Res {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGINT: i32 = 2;
    let mut child = lock(&k.child);
    // Not reaped yet, so the pid can't belong to another program.
    if matches!(child.try_wait(), Ok(None)) {
        // SAFETY: a plain system call, on the process group that the kernel made for itself.
        unsafe { kill(-(child.id() as i32), SIGINT) };
    }
    Ok(Json::Null)
}

/// Windows sends Ctrl+C only to programs of the same console, so the kernel does it itself.
#[cfg(windows)]
fn interrupt(k: &Kernel) -> Res {
    say(k, &obj! { "interrupt" => true })
}

fn end(k: &Kernel) {
    let mut child = lock(&k.child);
    if matches!(child.try_wait(), Ok(None)) {
        k.group.kill();
    }
    let _ = child.wait();
}

/// The nearest virtual environment at or above the notebook, else the Python that is installed.
pub(crate) fn find_python(notebook: &Path) -> PathBuf {
    let python = if cfg!(windows) { "Scripts/python.exe" } else { "bin/python" };
    for dir in notebook.ancestors().skip(1) {
        for env in [".venv", "venv"] {
            let p = dir.join(env).join(python);
            if p.is_file() {
                return p;
            }
        }
    }
    #[cfg(windows)]
    return run::installed_python().unwrap_or_else(|| "py".into()); // which isn't there either, and then fails as missing
    #[cfg(not(windows))]
    "python3".into()
}

/// The Python that is installed, for Dewim's own helpers.
pub(crate) fn installed_python() -> Option<PathBuf> {
    #[cfg(windows)]
    return run::installed_python();
    #[cfg(not(windows))]
    crate::desktop_app::find(&["python3"])
}

pub(crate) fn no_python() -> String {
    format!("Python 3 was not found. Install it with: {}", os::install("python", "Python.Python.3.13"))
}

fn start(id: i64, path: &str, python: PathBuf) -> Res {
    let dir = Path::new(path).parent().filter(|d| d.is_dir()).ok_or("The notebook's folder doesn't exist.")?;
    let code = KERNEL.join("\0");
    let mut cmd = os::command(&python);
    if cfg!(windows) {
        // Files that cells open are UTF-8 then, as on other systems, and so is what Python programs say that they start.
        cmd.env("PYTHONUTF8", "1");
    }
    let mut child = cmd
        .args(["-c", BOOT, &code.len().to_string()])
        .current_dir(dir)
        .env("PYTHONIOENCODING", "utf-8")
        .env("DEWIM_NOTEBOOK", path)
        .envs(crate::results::python_path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => no_python(),
            _ => format!("Could not start {}: {e}", os::path_text(&python)),
        })?;
    let group = Group::of(&child);
    let (Some(stdin), Some(stdout), Some(mut stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err("Could not connect to Python.".into());
    };
    let k = Arc::new(Kernel {
        path: path.into(),
        python: python.clone(),
        child: Mutex::new(child),
        group,
        stdin: Mutex::new(stdin),
        quiet: AtomicBool::new(false),
    });
    // Nothing else is sent before it says that it's ready. It may fail to start and never read this.
    let me = k.clone();
    thread::spawn(move || lock(&me.stdin).write_all(code.as_bytes()));

    let (tx, ready) = mpsc::channel();
    let me = k.clone();
    thread::spawn(move || {
        let mut started = false;
        for line in BufReader::new(stdout).lines() {
            let Ok(msg) = line.map_err(|e| e.to_string()).and_then(|l| Json::parse(&l)) else { continue };
            let event = msg.get("event").as_str().unwrap_or("").to_owned();
            match event.as_str() {
                "ready" => {
                    started = true;
                    let _ = tx.send(msg.get("version").clone());
                }
                "output" | "done" | "clear" | "comm" | "reply" => {
                    if let Json::Obj(mut msg) = msg {
                        msg.insert("id".into(), id.into());
                        crate::emit(&format!("jupyter-{event}"), &Json::Obj(msg));
                    }
                }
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
            Ok(obj! { "id" => id, "python" => os::path_text(&python), "version" => version })
        }
        Err(_) => {
            k.group.kill(); // where a virtual environment's python.exe only starts another one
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

    fn find(event: &str, id: i64, test: impl Fn(&Json) -> bool) -> Json {
        let ev = events();
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(30) {
            let hit = lock(&ev).iter().find(|(n, p)| n == event && p.get("id").as_i64() == Some(id) && test(p)).map(|(_, p)| p.clone());
            if let Some(p) = hit { return p; }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("no such {event}");
    }

    fn wait(event: &str, id: i64, cell: &str) -> Json {
        find(event, id, |p| cell.is_empty() || p.get("cell").as_str() == Some(cell))
    }

    fn outputs(id: i64, cell: &str) -> Vec<Json> {
        lock(&events()).iter().filter(|(n, p)| n == "jupyter-output" && p.get("id").as_i64() == Some(id)
            && p.get("cell").as_str() == Some(cell)).map(|(_, p)| p.get("output").clone()).collect()
    }

    fn begin() -> i64 {
        events();
        let nb = os::path_text(&std::env::temp_dir().join("t.ipynb"));
        handle("start", &obj! { "path" => nb }).unwrap().get("id").as_i64().unwrap()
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
        // The top of the drive on Windows, such as C:\.
        assert!(run(id, "g", "%cd /\n").1.contains(if cfg!(windows) { ":\\\\\\n" } else { "/\\n" }));
        assert!(run(id, "h", "%timeit 1").1.contains("isn't supported"));
        assert!(run(id, "i", "class A:\n  def _repr_html_(self): return '<b>x</b>'\n  def _repr_png_(self): return b'foo'\ndisplay(A())").1.contains("Zm9v"));
        assert!(run(id, "j", "import os; os.write(1, b'{\"event\":\"done\"}\\n'); None").1.contains("event"));
        assert!(run(id, "k", "print('x' * 5_000_000)").1.len() < 2_100_000);
        // Programs write lines as the system does, and text in UTF-8.
        let (ok, out) = run(id, "l", "!echo é 日本\nimport subprocess, sys\nsubprocess.run([sys.executable, '-c', 'print(\"ü\\\\n2\")'])");
        assert!(ok && out.contains("é 日本\\n") && out.contains("ü\\n2\\n") && !out.contains("\\r"), "{out}");
        handle("stop", &obj! { "id" => id }).unwrap();
        wait("jupyter-exit", id, "");
    }

    /// Ask for the variable table or a value.
    fn vars(id: i64, req: i64, ask: Json) -> Json {
        handle("send", &obj! { "id" => id, "message" => obj! { "req" => req, "vars" => ask } }).unwrap();
        find("jupyter-reply", id, |p| p.get("req").as_i64() == Some(req))
    }

    fn open(id: i64, req: i64, path: Vec<Json>) -> Json {
        vars(id, req, obj! { "do" => "open", "path" => path })
    }

    #[test]
    fn lists_variables_without_running_their_code() {
        let id = begin();
        let code = r#"
import math, datetime
class Bad:
    x = 1
    def __repr__(self): raise SystemExit
    __len__ = __iter__ = __str__ = __hash__ = __repr__
    slow = property(lambda self: 1 / 0)
class Slow(datetime.tzinfo):
    def utcoffset(self, d):
        while True: pass
def f(): pass
_private, count, text = 1, 41, 'é\n' * 100000
bad, big, nan = Bad(), 10 ** 30000, float('nan')
bad.mine = 'yes'
loop = [1, {'a': (2,)}]
loop.append(loop)
"#;
        assert!(run(id, "a", code).0);
        let list = vars(id, 1, obj! { "do" => "list" });
        let rows = list.get("result").get("rows").as_arr().unwrap();
        let row = |name: &str| rows.iter().find(|r| r.get("name").as_str() == Some(name)).unwrap();
        let names: Vec<_> = rows.iter().map(|r| r.get("name").as_str().unwrap()).collect();
        assert_eq!(names, ["count", "text", "bad", "big", "nan", "loop"]);
        assert_eq!(row("count").get("value").as_str(), Some("41"));
        assert_eq!(row("bad").get("value").as_str(), Some("Bad(mine='yes')"));
        assert_eq!(row("loop").get("value").as_str(), Some("[1, {'a': (2,)}, […]]"));
        assert!(row("big").get("value").as_str().unwrap().contains("99,658 bits"), "{}", row("big"));
        assert!(row("text").to_string().len() < 1000);
        // One more step into the loop each time, and never the whole text at once.
        let inner = open(id, 2, vec!["loop".into(), 2.into(), 1.into(), 0.into()]);
        assert_eq!(inner.get("result").get("value").as_str(), Some("(2,)"));
        assert_eq!(open(id, 3, vec!["text".into()]).get("result").get("text").as_str().unwrap().chars().count(), 100_000);
        assert!(open(id, 4, vec!["loop".into(), 9.into()]).get("error").as_str().unwrap().contains("no longer"));
        assert_eq!(vars(id, 5, obj! { "do" => "copy", "path" => vec!["loop"] }).get("result").get("text").as_str(), Some("[1, {'a': (2,)}, […]]"));
        assert!(vars(id, 6, obj! { "do" => "delete", "name" => "count" }).get("error").is_null());
        assert!(run(id, "b", "count").1.contains("NameError"));
        // Something that never ends is given up, and the notebook goes on.
        assert!(run(id, "c", "when = datetime.datetime(2024, 1, 1, tzinfo=Slow())").0);
        assert_eq!(vars(id, 7, obj! { "do" => "list" }).get("result").get("cut").as_bool(), Some(true));
        assert!(run(id, "d", "loop[0]").1.contains("\"1\""));
        // Half a character, which JSON has no way to write.
        run(id, "e", "del when; half = 'a\\ud800b'");
        let list = vars(id, 8, obj! { "do" => "list" });
        assert!(list.to_string().contains("half"), "{list}");
        assert!(open(id, 9, vec!["half".into()]).get("result").get("text").as_str().is_some());
        handle("stop", &obj! { "id" => id }).unwrap();
    }

    #[test]
    fn pages_sorts_and_filters_grids() {
        let id = begin();
        if !run(id, "a", "import numpy as np, pandas as pd").0 {
            return println!("skipped: numpy or pandas isn't installed");
        }
        run(id, "b", "df = pd.DataFrame({'n': range(1000), 's': [f'row {i}' for i in range(1000)]}); before = df.copy(); a = np.zeros((2, 3, 4)); a[1, 2, 3] = 7");
        let ask = |req, sort: Vec<Json>, filters: Json, offset: i64| {
            let r = vars(id, req, obj! { "do" => "open", "path" => vec!["df"], "sort" => sort, "filters" => filters, "offset" => offset });
            r.get("result").get("grid").clone()
        };
        let g = ask(1, vec![], obj! {}, 999);
        assert_eq!((g.get("offset").as_i64(), g.get("rows").as_i64()), (Some(900), Some(1000)));
        assert_eq!(g.get("cells").as_arr().unwrap().len(), 100);
        let g = ask(2, vec![0.into(), true.into()], obj! { "0" => "< 100", "1" => "ROW 9" }, 0);
        assert_eq!(g.get("index").to_string(), r#"["99","98","97","96","95","94","93","92","91","90","9"]"#);
        assert!(run(id, "c", "df.equals(before)").1.contains("True"));
        let r = vars(id, 3, obj! { "do" => "open", "path" => vec!["a"], "at" => vec![1] });
        assert_eq!(r.get("result").get("grid").get("cells").as_arr().unwrap()[2].to_string(), r#"["0.0","0.0","0.0","7.0"]"#);
        handle("stop", &obj! { "id" => id }).unwrap();
    }

    #[test]
    fn odd_objects_and_packages_break_nothing() {
        let id = begin();
        assert!(run(id, "a", "class E(Exception):\n  def __str__(self): raise ValueError\nraise E()").1.contains("this error can't be shown"));
        assert!(run(id, "b", "class G:\n  def __getattr__(self, n): raise RuntimeError\n  def __repr__(self): return 'shown'\nG()").1.contains("shown"));
        // Packages that are made otherwise than the hooks expect.
        let dir = std::env::temp_dir().join(format!("dewim-odd-{}", std::process::id()));
        for (file, text) in [("comm.py", "mine = 'as it was'"), ("ipywidgets.py", "__version__ = 'dev'")] {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(file), text).unwrap();
        }
        let (ok, out) = run(id, "c", &format!("import sys; sys.path.insert(0, {:?})\nimport comm, ipywidgets\ncomm.mine", os::path_text(&dir)));
        assert!(ok && out.contains("as it was") && out.contains("doesn't know this version of comm"), "{out}");
        if run(id, "d", "import matplotlib.pyplot as plt").0 {
            assert!(!run(id, "e", "plt.title(r'$\\nonsense{$'); None").0);
            assert!(run(id, "f", "1").0, "the figure of the cell before is gone");
        }
        handle("stop", &obj! { "id" => id }).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Uses the small copies of ipywidgets and IPython in tests/standin.
    #[test]
    fn widgets_talk_to_python() {
        let id = begin();
        assert!(run(id, "a", &format!("import sys; sys.path.insert(0, {:?})", concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/standin"))).0);
        let widgets = |name: &str| -> Vec<String> {
            lock(&events()).iter().filter(|(n, p)| n == "jupyter-comm" && p.get("id").as_i64() == Some(id)
                && p.get("data").get("state").get("_model_name").as_str() == Some(name)).map(|(_, p)| p.get("comm").as_str().unwrap().to_owned()).collect()
        };
        let set = |comm: &str, cell: &str, value: i64| {
            let data = obj! { "method" => "update", "state" => obj! { "value" => value } };
            handle("send", &obj! { "id" => id, "message" => obj! { "comm" => comm, "cell" => cell, "data" => data } }).unwrap();
        };
        let (ok, out) = run(id, "1:1", "from ipywidgets import *\n@interact(x=5)\ndef f(x):\n    print('x is', x)\n    return 10 // (x - 7)");
        assert!(ok && out.contains("widget-view+json") && out.contains("x is 5"), "{out}");
        let slider = widgets("IntSliderModel").pop().unwrap();
        let output = widgets("OutputModel").pop().unwrap();
        set(&slider, "1:1", 6);
        set(&slider, "1:1", 7);
        let shown = |text: &str| find("jupyter-output", id, |p| p.get("to").as_str() == Some(&output) && p.get("output").to_string().contains(text));
        assert_eq!(shown("x is 6").get("clear").as_bool(), Some(true));
        assert!(shown("ZeroDivisionError").to_string().contains("return 10 //"));
        assert!(run(id, "2:1", "len(f.widget.out.outputs), f.widget.children[0].value").1.contains("(2, 7)"));
        // A cell that runs again lets go of the widgets it showed before.
        run(id, "3:1", "Text()");
        let text = widgets("TextModel").pop().unwrap();
        run(id, "3:2", "None");
        find("jupyter-comm", id, |p| p.get("kind").as_str() == Some("close") && p.get("comm").as_str() == Some(&text));
        // Fast updates are joined.
        run(id, "4:1", "p = IntProgress(max=5000)\nfor i in range(5001): p.value = i");
        let bar = widgets("IntProgressModel").pop().unwrap();
        let updates: Vec<i64> = lock(&events()).iter().filter(|(n, p)| n == "jupyter-comm" && p.get("comm").as_str() == Some(&bar)
            && p.get("kind").as_str() == Some("msg")).map(|(_, p)| p.get("data").get("state").get("value").as_i64().unwrap()).collect();
        assert!(updates.last() == Some(&5000) && updates.len() < 200, "{updates:?}");
        handle("stop", &obj! { "id" => id }).unwrap();
    }

    #[test]
    fn says_how_to_get_ipywidgets() {
        let id = begin();
        run(id, "a", "import sys; sys.path[:] = [p for p in sys.path if 'packages' not in p]");
        let (ok, t) = run(id, "b", "import ipywidgets");
        assert!(!ok && t.contains("Widgets need the ipywidgets package"), "{t}");
        assert!(!run(id, "c", "import nothing_like_that").1.contains("ipywidgets"));
        handle("stop", &obj! { "id" => id }).unwrap();
    }

    #[test]
    fn interrupts_restarts_and_reports_exit() {
        let id = begin();
        send(id, "a", "y = 1\nprint('go', flush=True)\nwhile True: pass");
        wait("jupyter-output", id, "a");
        handle("interrupt", &obj! { "id" => id }).unwrap();
        assert_eq!(wait("jupyter-done", id, "a").get("ok").as_bool(), Some(false));
        assert!(run(id, "b", "y").0);
        // Sleeping ends at once, and an interrupt between two cells stops nothing.
        send(id, "s", "import time\nprint('go', flush=True)\ntime.sleep(30)");
        wait("jupyter-output", id, "s");
        let t = Instant::now();
        handle("interrupt", &obj! { "id" => id }).unwrap();
        assert_eq!(wait("jupyter-done", id, "s").get("ok").as_bool(), Some(false));
        assert!(t.elapsed() < Duration::from_secs(5));
        handle("interrupt", &obj! { "id" => id }).unwrap();
        thread::sleep(Duration::from_millis(500));
        assert!(run(id, "t", "y").0);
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
        send(id, "a", if cfg!(windows) { "print('go', flush=True)\n!ping -n 30 127.0.0.1" } else { "print('go', flush=True)\n!sleep 30" });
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
        let python = dir.join(if cfg!(windows) { ".venv/Scripts/python.exe" } else { ".venv/bin/python" });
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(&python, "").unwrap();
        assert_eq!(find_python(&dir.join("sub/n.ipynb")), python);
        std::fs::remove_dir_all(&dir).unwrap();
        let installed = find_python(&dir.join("sub/n.ipynb"));
        if cfg!(windows) { assert!(installed.is_absolute(), "{installed:?}") } else { assert_eq!(installed, PathBuf::from("python3")) }
    }

    #[test]
    fn missing_python_is_explained() {
        let path = os::path_text(&std::env::temp_dir().join("x.ipynb"));
        let e = handle("start", &obj! { "path" => path, "python" => "/no/python" }).unwrap_err();
        assert!(e.contains(if cfg!(windows) { "winget" } else { "pacman" }), "{e}");
    }
}
