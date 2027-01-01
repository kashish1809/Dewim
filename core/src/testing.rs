//! The test panel's backend: finds tests, runs them, and reads what came out
//! (src/tests.ts). Each kind of project has its own file in testing/. Finding tests
//! runs project code for Python, and running them always does, so both need trust.

mod go;
mod javascript;
mod python;
mod rust;
mod source;

use crate::{files, os::{self, Start}, tool, trust, Json, Res};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc::{self, RecvTimeoutError},
        Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};

const MAX_FILES: usize = 50_000;
const MAX_SOURCE: u64 = 5 * 1024 * 1024;
/// Output shown for one run. The rest is read, but not shown.
const MAX_OUTPUT: usize = 4 * 1024 * 1024;
const MAX_LINE: usize = 1024 * 1024;
const MAX_MESSAGE: usize = 8000;
/// Finding tests loads them, and one that never ends loading must not hang the panel.
const FIND_LIMIT: Duration = Duration::from_secs(90);

/// A test, or a group of them such as a class.
#[derive(Clone, Debug, Default, PartialEq)]
struct Test {
    file: PathBuf,
    /// From the file down, such as class, function and parameters.
    names: Vec<String>,
    line: Option<i64>,
    group: bool,
}

/// The tests of one project folder that one tool runs.
#[derive(Debug, Default)]
struct Suite {
    runner: &'static str,
    dir: PathBuf,
    tests: Vec<Test>,
    /// Files that couldn't be read or loaded: why, and the line.
    broken: Vec<(PathBuf, String, Option<i64>)>,
    /// Why this project's tests can't be listed.
    problem: Option<String>,
}

/// How a test went.
#[derive(Clone, Debug, Default, PartialEq)]
struct Outcome {
    file: PathBuf,
    /// Empty for a file that couldn't be loaded.
    names: Vec<String>,
    /// Where the test is, if the tool says so.
    line: Option<i64>,
    /// "running", "passed", "failed" or "skipped".
    state: &'static str,
    ms: Option<f64>,
    message: String,
    /// Where it failed.
    at: Option<(PathBuf, i64)>,
}

/// What to run: everything, or files, groups and tests by their names.
type Items = Option<Vec<(PathBuf, Vec<String>)>>;

struct Run {
    id: i64,
    /// The process group at work.
    group: Mutex<Option<i32>>,
    stopped: AtomicBool,
    shown: Mutex<usize>,
}

static RUN: Mutex<Option<Arc<Run>>> = Mutex::new(None);
/// Process groups that are looking for tests.
static FINDING: Mutex<Option<HashSet<i32>>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "find" => {
            let root = root(a)?;
            let file = match a.get("file").as_str() {
                // One that was deleted has no tests, but isn't an error. It can be a folder too.
                Some(f) => Some(tidy(Path::new(f))).filter(|f| f.starts_with(&root)).ok_or("That file isn't in the open folder.")?.into(),
                None => None,
            };
            Ok(find(&root, file.as_deref()).iter().map(suite_json).collect::<Vec<_>>().into())
        }
        "run" => {
            let root = root(a)?;
            let id = a.int_arg("run")?;
            let mut jobs = Vec::new();
            for s in a.get("suites").as_arr().unwrap_or(&[]) {
                let dir = tidy(Path::new(s.str_arg("dir")?));
                if !dir.starts_with(&root) || !dir.is_dir() {
                    return Err("That project isn't in the open folder.".into());
                }
                let items = s.get("items").as_arr().map(|list| {
                    let names = |i: &Json| i.get("names").as_arr().unwrap_or(&[]).iter().filter_map(|n| n.as_str().map(str::to_owned)).collect();
                    list.iter().filter_map(|i| Some((tidy(Path::new(i.get("file").as_str()?)), names(i)))).filter(|(f, _)| f.starts_with(&root)).collect()
                });
                jobs.push((s.str_arg("runner")?.to_owned(), dir, items));
            }
            let run = Arc::new(Run { id, group: Mutex::new(None), stopped: AtomicBool::new(false), shown: Mutex::new(0) });
            {
                let mut now = lock(&RUN);
                if now.is_some() {
                    return Err("Tests are running already.".into());
                }
                *now = Some(run.clone());
            }
            thread::spawn(move || {
                let mut problems = Vec::new();
                for (runner, dir, items) in jobs {
                    if run.stopped.load(SeqCst) {
                        break;
                    }
                    if let Err(e) = start(&run, &root, &runner, &dir, items) {
                        problems.push(e);
                    }
                }
                // Free for the next run before the frontend hears of it.
                *lock(&RUN) = None;
                let problem = if run.stopped.load(SeqCst) { String::new() } else { problems.join("\n") };
                crate::emit("test-end", &obj! { "run" => run.id, "stopped" => run.stopped.load(SeqCst), "problem" => problem });
            });
            Ok(Json::Null)
        }
        "stop" => {
            if let Some(run) = lock(&RUN).clone() {
                run.stop();
            }
            Ok(Json::Null)
        }
        _ => Err(format!("unknown command testing.{cmd}")),
    }
}

pub fn shutdown() {
    if let Some(run) = lock(&RUN).clone() {
        run.stopped.store(true, SeqCst);
        run.signal(9);
    }
    for group in lock(&FINDING).iter().flatten() {
        os::kill_tree(*group as u32); // they leave the list before they are waited for
    }
}

fn root(a: &Json) -> Result<PathBuf, String> {
    let root = a.str_arg("root")?;
    trust::require(root)?;
    // Not the resolved path: the paths of tests have to match those of open files.
    Ok(PathBuf::from(root))
}

fn suite_json(s: &Suite) -> Json {
    let text = os::path_text;
    let tests: Vec<Json> = s.tests.iter().map(|t| obj! { "file" => text(&t.file), "names" => t.names.clone(), "line" => t.line, "group" => t.group }).collect();
    let broken: Vec<Json> = s.broken.iter().map(|(f, why, line)| obj! { "file" => text(f), "message" => why.as_str(), "line" => *line }).collect();
    obj! { "runner" => s.runner, "dir" => text(&s.dir), "tests" => tests, "broken" => broken, "problem" => s.problem.clone() }
}

/// All suites below `root`, or only what is in one file or folder.
fn find(root: &Path, only: Option<&Path>) -> Vec<Suite> {
    let files = match only {
        Some(f) if f.is_file() => vec![f.to_owned()],
        // One that is left out below `root`, such as target, is left out here too.
        Some(f) if f.strip_prefix(root).is_ok_and(|p| p.iter().any(|d| left_out(&d.to_string_lossy()))) => vec![],
        _ => walk(only.unwrap_or(root)),
    };
    // The kinds don't wait for each other: Python and cargo each take a moment.
    thread::scope(|s| {
        let finders = [python::find, rust::find, javascript::find, go::find].map(|find| s.spawn({
            let files = &files;
            move || find(root, files, only)
        }));
        finders.into_iter().flat_map(|f| f.join().unwrap_or_default()).filter(|s| only.is_none() || !s.tests.is_empty() || !s.broken.is_empty() || s.problem.is_some()).collect()
    })
}

fn start(run: &Run, root: &Path, runner: &str, dir: &Path, items: Items) -> Result<(), String> {
    match runner {
        "python" => python::run(run, root, dir, items),
        "cargo" => rust::run(run, dir, items),
        "node" | "vitest" | "jest" => javascript::run(run, root, runner, dir, items),
        "go" => go::run(run, dir, items),
        _ => Err(format!("unknown runner {runner}")),
    }
}

/// What the debugger launches to run one Python test, or a group of them (see debug.rs).
pub(crate) fn python_launch(test: &Json) -> Res {
    let dir = test.str_arg("dir")?;
    trust::require(dir)?;
    let ask = obj! { "do" => "run", "files" => Json::Arr(vec![]), "items" => vec![Json::Arr(vec![test.str_arg("file")?.into(), test.get("names").clone()])] };
    Ok(obj! { "code" => python::HELPER, "args" => vec![ask.to_string()], "cwd" => dir })
}

fn left_out(folder: &str) -> bool {
    folder.starts_with('.') || files::HIDDEN.contains(&folder) || folder == "site-packages" || folder == "vendor"
}

/// Every file below `root`, without hidden folders and installed packages.
fn walk(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(kind) = e.file_type() else { continue };
            let name = e.file_name();
            let name = name.to_string_lossy();
            if kind.is_dir() {
                let environment = || e.path().join("pyvenv.cfg").is_file();
                if !left_out(&name) && !environment() {
                    dirs.push(e.path());
                }
            } else if kind.is_file() {
                out.push(e.path());
                if out.len() >= MAX_FILES {
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

fn read(path: &Path) -> Option<String> {
    if fs::metadata(path).ok()?.len() > MAX_SOURCE {
        return None;
    }
    Some(String::from_utf8_lossy(&fs::read(path).ok()?).into_owned())
}

/// The nearest folder above `file`, up to `root`, for which `is` holds.
fn above(root: &Path, file: &Path, is: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    file.ancestors().skip(1).take_while(|d| d.starts_with(root)).find(|d| is(d)).map(Path::to_owned)
}

/// `path` as the tool wrote it, made absolute from the first folder that has it.
fn resolve(path: &str, folders: &[&Path]) -> Option<PathBuf> {
    folders.iter().map(|d| tidy(&d.join(path))).find(|p| p.is_file())
}

/// Without "." and "..", and without following links as canonicalize would.
fn tidy(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => drop(out.pop()),
            std::path::Component::CurDir => {}
            p => out.push(p),
        }
    }
    out
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(MAX_MESSAGE) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

/// Text without the codes for colours and the like.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
        } else if chars.next() == Some('[') {
            chars.by_ref().find(|c| ('@'..='~').contains(c));
        }
    }
    out
}

// ---------- Running ----------

enum Said {
    /// A line of output, with its end if it has one.
    Line(String),
    /// A message from Dewim's own helper inside the tool.
    Note(Json),
}

impl Run {
    fn signal(&self, signal: i32) {
        if let Some(group) = *lock(&self.group) {
            // It isn't waited for while it is set.
            if signal == 9 { os::kill_tree(group as u32) } else { os::end_tree(group as u32) }
        }
    }

    /// Ask it to end, and make sure of it a little later.
    fn stop(self: Arc<Self>) {
        self.stopped.store(true, SeqCst);
        self.signal(15);
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(2));
            self.signal(9);
        });
    }

    fn outcome(&self, o: Outcome) {
        crate::emit("test-result", &obj! {
            "run" => self.id, "file" => os::path_text(&o.file), "names" => o.names, "line" => o.line, "state" => o.state,
            "ms" => o.ms, "message" => cut(plain(&o.message).trim_end()),
            "at" => o.at.map(|(path, line)| obj! { "path" => os::path_text(&path), "line" => line }),
        });
    }

    fn show(&self, text: &str) {
        let mut shown = lock(&self.shown);
        if *shown > MAX_OUTPUT || text.is_empty() {
            return;
        }
        *shown += text.len();
        let end = if *shown > MAX_OUTPUT { "\n[There is more output, but it is too long to show.]\n" } else { "" };
        crate::emit("test-output", &obj! { "run" => self.id, "text" => plain(text) + end });
    }

    /// Run a program to its end and pass on what it says. Its exit code, or None
    /// when it was stopped.
    fn program(&self, cmd: &mut Command, input: &str, show: bool, mut said: impl FnMut(Said)) -> Result<Option<i32>, String> {
        let mut text = String::new();
        let mut shown = Instant::now();
        let set = |group: Option<i32>| {
            let mut now = lock(&self.group);
            *now = group;
            // Stopped just before it started.
            if let (Some(group), true) = (group, self.stopped.load(SeqCst)) {
                os::kill_tree(group as u32);
            }
        };
        let code = program(cmd, input, None, &set, &mut |s| {
            if let (Said::Line(line), true) = (&s, show) {
                // Many lines go in one message.
                text += line;
                if text.len() > 16 * 1024 || shown.elapsed() > Duration::from_millis(60) {
                    self.show(&std::mem::take(&mut text));
                    shown = Instant::now();
                }
            }
            said(s);
        });
        self.show(&text);
        code
    }
}

/// Run a program that only looks at the tests. Its exit code and all it said.
fn look(cmd: &mut Command, input: &str) -> Result<(Option<i32>, String, Vec<Json>), String> {
    let (mut out, mut notes) = (String::new(), Vec::new());
    let mine = Mutex::new(None);
    let set = |group: Option<i32>| {
        let mut all = lock(&FINDING);
        let all = all.get_or_insert_with(HashSet::new);
        if let Some(old) = std::mem::replace(&mut *lock(&mine), group) {
            all.remove(&old);
        }
        all.extend(group);
    };
    let code = program(cmd, input, Some(FIND_LIMIT), &set, &mut |s| match s {
        Said::Line(l) if out.len() < MAX_OUTPUT => out += &l,
        Said::Line(_) => {}
        Said::Note(n) => notes.push(n),
    })?;
    Ok((code, out, notes))
}

/// Where the messages of Dewim's helper come out, and what keeps that open. What a test prints
/// goes elsewhere, so nothing in it can be taken for a message. This is a pipe, whose number is
/// in DEWIM_TEST_FD.
#[cfg(unix)]
fn notes(cmd: &mut Command) -> std::io::Result<(std::io::PipeReader, std::io::PipeWriter)> {
    extern "C" {
        fn fcntl(fd: i32, cmd: i32, arg: i32) -> i32;
    }
    let (notes, end) = std::io::pipe()?;
    let fd = std::os::fd::AsRawFd::as_raw_fd(&end);
    cmd.env("DEWIM_TEST_FD", fd.to_string());
    // Safe: fcntl may be called between fork and exec. It keeps this one pipe open in the program.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(cmd, move || if fcntl(fd, 2, 0) < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
    }
    Ok((notes, end))
}

/// On Windows, Node can't open a pipe by a number that another program gives it. There it is a
/// file, whose path is in DEWIM_TEST_FD: the helper adds to it, and it is read as it grows.
#[cfg(windows)]
fn notes(cmd: &mut Command) -> std::io::Result<(Growing, mpsc::Sender<()>)> {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    loop {
        let path = std::env::temp_dir().join(format!("dewim-tests-{}-{}.jsonl", std::process::id(), NEXT.fetch_add(1, SeqCst)));
        match fs::File::options().read(true).write(true).create_new(true).open(&path) {
            Ok(file) => {
                cmd.env("DEWIM_TEST_FD", &path);
                let (end, open) = mpsc::channel();
                return Ok((Growing { file, path, open }, end));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
}

/// A file that another program adds to. It ends when nothing can add to it any more, which is
/// when the other side of `open` is gone.
#[cfg(windows)]
struct Growing {
    file: fs::File,
    path: PathBuf,
    open: mpsc::Receiver<()>,
}

#[cfg(windows)]
impl Read for Growing {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        loop {
            let n = self.file.read(into)?;
            if n > 0 {
                return Ok(n);
            }
            if self.open.recv_timeout(Duration::from_millis(20)) == Err(RecvTimeoutError::Disconnected) {
                return self.file.read(into); // what came since the last look
            }
        }
    }
}

#[cfg(windows)]
impl Drop for Growing {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Something that waits until the program has ended, and leaves its number its own, so that
/// this still means its group.
#[cfg(unix)]
fn end_of(child: &Child) -> std::io::Result<impl FnOnce() + Send> {
    extern "C" {
        fn waitid(kind: i32, id: u32, info: *mut [u64; 16], options: i32) -> i32;
    }
    let pid = child.id();
    // Safe: `info` is bigger than a siginfo_t. WEXITED | WNOWAIT leaves the program unreaped.
    Ok(move || while unsafe { waitid(1, pid, &mut [0; 16], 4 | 0x0100_0000) } != 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {})
}

/// On Windows the number stays as long as there is a handle, such as the one in `child`.
#[cfg(windows)]
fn end_of(child: &Child) -> std::io::Result<impl FnOnce() + Send> {
    use std::os::windows::io::{AsHandle, AsRawHandle};
    #[link(name = "kernel32")]
    extern "system" {
        fn WaitForSingleObject(handle: *mut std::ffi::c_void, milliseconds: u32) -> u32;
    }
    let process = child.as_handle().try_clone_to_owned()?;
    Ok(move || {
        // SAFETY: the closure owns the handle, so it is open. 0xffffffff waits without a limit.
        unsafe { WaitForSingleObject(process.as_raw_handle(), u32::MAX) };
    })
}

/// Runs `cmd` in a process group of its own. Standard output and errors come as one
/// stream, in the order they were written, and the helper's messages on their own.
/// `set` is told the group while it can be signalled.
fn program(cmd: &mut Command, input: &str, limit: Option<Duration>, set: &dyn Fn(Option<i32>), said: &mut dyn FnMut(Said)) -> Result<Option<i32>, String> {
    let name = cmd_name(cmd);
    let broken = |e: std::io::Error| format!("Couldn't start {name}: {e}");
    let (out, out_end) = std::io::pipe().map_err(broken)?;
    let (notes, notes_end) = notes(cmd).map_err(broken)?;
    cmd.stdin(Stdio::piped()).stdout(out_end.try_clone().map_err(|e| e.to_string())?).stderr(out_end).own_group()
        .env("NO_COLOR", "1").env_remove("FORCE_COLOR");
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("{name} isn't installed."),
        _ => format!("Couldn't start {name}: {e}"),
    })?;
    let group = tool::Group::of(&child);
    // Our copies of its ends, or the pipes would never close.
    #[cfg(unix)]
    drop(notes_end);
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    let pid = child.id() as i32;
    let wait = match end_of(&child) {
        Ok(wait) => wait,
        Err(e) => {
            group.kill();
            let _ = child.wait();
            return Err(broken(e));
        }
    };
    set(Some(pid));

    if let Some(mut stdin) = child.stdin.take() {
        let input = input.to_owned();
        thread::spawn(move || stdin.write_all(input.as_bytes()));
    }
    let (tx, rx) = mpsc::channel();
    let output = tx.clone();
    thread::spawn(move || lines(out, |l| output.send(Said::Line(l)).is_ok()));
    thread::spawn(move || lines(notes, |l| Json::parse(&l).map_or(true, |n| tx.send(Said::Note(n)).is_ok())));
    let (ended, end) = mpsc::channel();
    thread::spawn(move || {
        wait();
        // What it left running would keep the pipes open.
        group.kill();
        #[cfg(windows)]
        drop(notes_end);
        let _ = ended.send(());
    });

    let start = Instant::now();
    let mut late = false;
    let mut over = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(s) => said(s),
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if over.is_none() && end.try_recv().is_ok() {
            over = Some(Instant::now());
        }
        // Something that left the group can still hold the pipes; don't wait for it.
        if over.is_some_and(|t| t.elapsed() > Duration::from_secs(1)) {
            break;
        }
        if !late && over.is_none() && limit.is_some_and(|l| start.elapsed() > l) {
            late = true;
            os::kill_tree(pid as u32);
        }
    }
    if over.is_none() {
        let _ = end.recv();
    }
    set(None);
    let status = child.wait().map_err(|e| e.to_string())?;
    if late {
        return Err(format!("{name} took longer than {} seconds to list the tests, so it was stopped.", FIND_LIMIT.as_secs()));
    }
    // Windows has no signals: a program that crashed has the number of an error as its exit code.
    Ok(status.code().filter(|c| !cfg!(windows) || *c as u32 >> 28 != 0xC))
}

fn cmd_name(cmd: &Command) -> String {
    let path = Path::new(cmd.get_program());
    let name = if cfg!(windows) { path.file_stem() } else { path.file_name() };
    name.unwrap_or_default().to_string_lossy().into_owned()
}

/// Lines with their ends, which are always \n. One that never ends comes in pieces.
fn lines(from: impl Read, mut each: impl FnMut(String) -> bool) {
    let mut from = BufReader::new(from);
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut from).take(MAX_LINE as u64).read_until(b'\n', &mut line) {
            Ok(n) if n > 0 => {
                if cfg!(windows) && line.ends_with(b"\r\n") {
                    line.truncate(line.len() - 2);
                    line.push(b'\n');
                }
                if !each(String::from_utf8_lossy(&line).into_owned()) {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            _ => return,
        }
    }
}

/// The state that a helper names.
fn state(name: Option<&str>) -> Option<&'static str> {
    ["running", "passed", "failed", "skipped"].into_iter().find(|s| Some(*s) == name)
}

/// The end of what a program said, for when it failed without a word about any test.
fn tail(output: &str) -> String {
    let text = plain(output);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(6)..].join("\n")
}

/// Tests by file, as the tools want them.
fn by_file(items: &[(PathBuf, Vec<String>)]) -> BTreeMap<&Path, Vec<&[String]>> {
    let mut out: BTreeMap<&Path, Vec<&[String]>> = BTreeMap::new();
    for (file, names) in items {
        out.entry(file).or_default().push(names);
    }
    out
}

/// Whether `names` is one of `wanted`, or inside a group that is.
fn chosen(wanted: &[&[String]], names: &[String]) -> bool {
    wanted.iter().any(|w| names.starts_with(w))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicI64;

    fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dewim tests-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let dir = os::canonicalize(dir).unwrap();
        for (path, text) in files {
            fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
            fs::write(dir.join(path), text).unwrap();
        }
        dir
    }

    fn missing(program: &str) -> bool {
        let gone = crate::desktop_app::find(&[program]).is_none();
        if gone {
            eprintln!("skipped: {program} isn't installed");
        }
        gone
    }

    /// "file > group > test:line" of everything found.
    fn listed(root: &Path, only: Option<&Path>) -> Vec<String> {
        find(root, only).iter().flat_map(|s| {
            assert_eq!(s.problem, None);
            let name = |f: &Path| os::path_text(f.strip_prefix(root).unwrap());
            let tests = s.tests.iter().map(move |t| format!("{} > {}:{}{}", name(&t.file), t.names.join(" > "), t.line.unwrap_or(0), if t.group { "+" } else { "" }));
            tests.chain(s.broken.iter().map(move |(f, why, line)| format!("{} broken:{} {why}", name(f), line.unwrap_or(0)))).collect::<Vec<_>>()
        }).collect()
    }

    /// Runs tests and gives the last result of each, as "file > test = state message @ file:line".
    fn ran(root: &Path, items: Option<&[(&str, &[&str])]>) -> (Vec<String>, String, String) {
        static NEXT: AtomicI64 = AtomicI64::new(1_000_000);
        let events = crate::test_events();
        let run = Run { id: NEXT.fetch_add(1, SeqCst), group: Mutex::new(None), stopped: AtomicBool::new(false), shown: Mutex::new(0) };
        let mut problems = String::new();
        for s in find(root, None) {
            let items = items.map(|list| list.iter().map(|(f, n)| (root.join(f), n.iter().map(|n| n.to_string()).collect::<Vec<_>>())).filter(|(f, _)| s.tests.iter().any(|t| t.file == *f)).collect::<Vec<_>>());
            if items.as_ref().is_some_and(Vec::is_empty) {
                continue;
            }
            if let Err(e) = start(&run, root, s.runner, &s.dir, items) {
                problems += &e;
            }
        }
        let (mut results, mut output) = (Vec::<(String, String)>::new(), String::new());
        while let Ok((name, e)) = events.try_recv() {
            if e.get("run").as_i64() != Some(run.id) {
                continue;
            }
            if name == "test-output" {
                output += e.get("text").as_str().unwrap();
                continue;
            }
            let short = |p: &Json| p.as_str().unwrap().replace(&format!("{}/", os::path_text(root)), "");
            let names: Vec<&str> = e.get("names").as_arr().unwrap().iter().filter_map(Json::as_str).collect();
            let key = [&[&*short(e.get("file"))], &names[..]].concat().join(" > ");
            let mut text = format!(" = {}", e.get("state").as_str().unwrap());
            if let Some(m) = e.get("message").as_str().filter(|m| !m.is_empty()) {
                text += &format!(" {}", m.replace('\n', " | "));
            }
            if !e.get("at").is_null() {
                text += &format!(" @ {}:{}", short(e.get("at").get("path")), e.get("at").get("line").as_i64().unwrap());
            }
            match results.iter_mut().find(|r| r.0 == key) {
                Some(r) => r.1 = text,
                None => results.push((key, text)),
            }
        }
        results.sort();
        (results.into_iter().map(|(k, v)| k + &v).collect(), problems, output)
    }

    fn strs(list: &[String]) -> Vec<&str> {
        list.iter().map(String::as_str).collect()
    }

    const PY: &str = r#"import unittest

class Math(unittest.TestCase):
    def test_add(self):
        self.assertEqual(1 + 1, 2)

    def test_wrong(self):
        self.assertEqual(1 + 1, 3)

    @unittest.skip("not yet")
    def test_later(self):
        pass

    @unittest.expectedFailure
    def test_known(self):
        self.fail("known")

    def test_parts(self):
        for i in range(3):
            with self.subTest(i=i):
                self.assertLess(i, 2)

class SetUp(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        raise RuntimeError("no server")

    def test_a(self):
        pass
"#;

    const PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };

    fn python(dir: &Path, pytest: bool) -> bool {
        if missing(PYTHON) {
            return false;
        }
        if !pytest {
            // An environment of its own, without pytest.
            let made = os::command(PYTHON).args(["-m", "venv", "--without-pip"]).arg(dir.join(".venv")).status();
            return made.is_ok_and(|s| s.success());
        }
        os::command(PYTHON).args(["-c", "import pytest"]).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    }

    #[test]
    fn unittest_without_pytest() {
        let dir = folder("unittest", &[("tests/test_a b.py", ""), ("tests/test_math.py", PY), ("pkg/__init__.py", ""), ("pkg/test_in.py", "import unittest\nfrom . import nothing_here\n"), ("app.py", "X = 1\n"), ("token.py", "raise RuntimeError\n"), ("test_app.py", "import unittest, app\n\nclass T(unittest.TestCase):\n    def test_é(self):\n        print('said', input_closed())\n\ndef input_closed():\n    import sys\n    return sys.stdin.read() == ''\n")]);
        if !python(&dir, false) {
            return eprintln!("skipped: python3 -m venv doesn't work");
        }
        let all = listed(&dir, None);
        let init = dir.join("pkg/__init__.py").to_string_lossy().replace('/', std::path::MAIN_SEPARATOR_STR); // as Python writes it
        assert_eq!(strs(&all), [
            "test_app.py > T:3+", "test_app.py > T > test_é:4",
            "tests/test_math.py > Math:3+", "tests/test_math.py > Math > test_add:4", "tests/test_math.py > Math > test_known:15",
            "tests/test_math.py > Math > test_later:11", "tests/test_math.py > Math > test_parts:18", "tests/test_math.py > Math > test_wrong:7",
            "tests/test_math.py > SetUp:23+", "tests/test_math.py > SetUp > test_a:28",
            "pkg/test_in.py broken:2 ImportError: cannot import name 'nothing_here' from 'pkg' (INIT)".replace("INIT", &init).as_str(),
        ]);
        let (results, problem, output) = ran(&dir, None);
        assert_eq!(problem, "");
        assert!(output.contains("said True"), "{output}");
        let has = |line: &str| assert!(results.iter().any(|r| r == line), "{line}\n{results:#?}");
        has("test_app.py > T > test_é = passed");
        has("tests/test_math.py > Math > test_wrong = failed AssertionError: 2 != 3 @ tests/test_math.py:8");
        has("tests/test_math.py > Math > test_later = skipped not yet");
        has("tests/test_math.py > Math > test_known = skipped Failed, as expected.");
        has("tests/test_math.py > Math > test_parts = failed (i=2) AssertionError: 2 not less than 2 @ tests/test_math.py:21");
        has("tests/test_math.py > SetUp = failed In setUpClass: RuntimeError: no server @ tests/test_math.py:26");
        assert!(results.iter().any(|r| r.starts_with("pkg/test_in.py = failed ImportError")));
        let (results, _, _) = ran(&dir, Some(&[("tests/test_math.py", &["Math", "test_add"]), ("test_app.py", &[])]));
        assert_eq!(strs(&results), ["test_app.py > T > test_é = passed", "tests/test_math.py > Math > test_add = passed"]);
        assert_eq!(listed(&dir, Some(&dir.join("test_app.py"))).len(), 2);
        assert_eq!(listed(&dir, Some(&dir.join("tests"))).len(), 8);
        assert!(listed(&dir, Some(&dir.join("gone"))).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    const PYTEST: &str = r#"import pytest

@pytest.mark.parametrize("a, b", [(1, 1), ("x::y [z]", 2), ("é", "é")])
def test_same(a, b):
    assert a == b

class TestThings:
    @pytest.fixture
    def broken(self):
        raise ValueError("no fixture")

    def test_setup(self, broken):
        pass

    def test_deep(self):
        helper()

    @pytest.mark.skip(reason="not yet")
    def test_later(self): ...

    @pytest.mark.xfail(reason="bug 12")
    def test_known(self):
        assert 0

def helper():
    int("nope")
"#;

    #[test]
    fn pytest_in_a_project() {
        let dir = folder("pytest", &[("test_a.py", PYTEST), ("sub/test_broken.py", "def test_x(:\n"), ("inner/pyproject.toml", ""), ("inner/test_own.py", "import os\ndef test_cwd():\n    assert os.path.exists('pyproject.toml')\n"), ("no_tests.py", "raise SystemExit"), ("token.py", "raise RuntimeError\n")]);
        if !python(&dir, true) {
            return eprintln!("skipped: pytest isn't installed");
        }
        let all = listed(&dir, None);
        let has = |line: &str| assert!(all.iter().any(|r| r.starts_with(line)), "{line}\n{all:#?}");
        for line in ["test_a.py > test_same:4+", "test_a.py > test_same > [1-1]:4", "test_a.py > test_same > [x::y [z]-2]:4", "test_a.py > TestThings:7+", "test_a.py > TestThings > test_later:19", "inner/test_own.py > test_cwd:2", "sub/test_broken.py broken:1"] {
            has(line);
        }
        assert_eq!(all.iter().filter(|l| l.starts_with("inner/")).count(), 1, "{all:#?}");
        let (results, problem, output) = ran(&dir, None);
        assert_eq!(problem, "");
        assert!(output.contains("SyntaxError"), "{output}");
        let has = |line: &str| assert!(results.iter().any(|r| r.starts_with(line)), "{line}\n{results:#?}");
        // pytest doesn't run anything while a file is broken.
        has("sub/test_broken.py = failed ");
        has("inner/test_own.py > test_cwd = passed");
        fs::remove_dir_all(dir.join("sub")).unwrap();
        let (results, _, _) = ran(&dir, None);
        let has = |line: &str| assert!(results.iter().any(|r| r.starts_with(line)), "{line}\n{results:#?}");
        has("test_a.py > test_same > [1-1] = passed");
        has("test_a.py > test_same > [x::y [z]-2] = failed AssertionError: assert 'x::y [z]' == 2 @ test_a.py:5");
        has("test_a.py > TestThings > test_setup = failed In the setup: ValueError: no fixture @ test_a.py:10");
        has("test_a.py > TestThings > test_later = skipped not yet");
        has("test_a.py > TestThings > test_known = skipped Failed, as expected. bug 12");
        has("test_a.py > TestThings > test_deep = failed ValueError: invalid literal for int() with base 10: 'nope' @ test_a.py:26");
        let (results, problem, _) = ran(&dir, Some(&[("test_a.py", &["test_same", "[x::y [z]-2]"]), ("test_a.py", &["TestThings", "test_later"])]));
        assert_eq!((results.len(), problem.as_str()), (2, ""), "{results:#?}");
        assert_eq!(ran(&dir, Some(&[("test_a.py", &["test_same"])])).0.len(), 3);
        // A broken configuration is said, not taken for "no tests".
        fs::write(dir.join("pytest.ini"), "[pytest]\naddopts = --no-such-option\n").unwrap();
        let problem = find(&dir, None).into_iter().find(|s| s.dir == dir).unwrap().problem.unwrap();
        assert!(problem.contains("--no-such-option"), "{problem}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cargo_workspace() {
        if missing("cargo") {
            return;
        }
        let dir = folder("cargo", &[
            ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b-b\"]\nresolver = \"2\"\n"),
            ("a/Cargo.toml", "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            ("a/src/lib.rs", "//! ```\n//! assert!(true);\n//! ```\npub mod net;\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn works() {}\n    #[test]\n    fn wrong() {\n        println!(\"test fake ... ok\");\n        assert_eq!(1, 2, \"not the same\");\n    }\n    macro_rules! made { ($($n:ident)*) => { $(#[test] fn $n() {})* } }\n    made!(one two);\n}\n"),
            ("a/src/net.rs", "#[test]\n#[should_panic(expected = \"b\")]\nfn panics() { panic!(\"b\") }\n#[test]\n#[ignore = \"slow, very\"]\nfn slow() {}\n#[test]\nfn result() -> Result<(), String> { Err(\"bad é\".into()) }\n"),
            ("a/src/main.rs", "mod net;\nfn main() {}\n#[test]\nfn works() {}\n"),
            ("b-b/Cargo.toml", "[package]\nname = \"b-b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            ("b-b/src/lib.rs", ""),
            ("b-b/tests/it.rs", "#[test]\nfn works() {}\n#[test]\nfn far() { inner::check() }\nmod inner;\n"),
            ("b-b/tests/inner/mod.rs", "pub fn check() { None::<i32>.unwrap(); }\n"),
        ]);
        let all = listed(&dir, None);
        assert_eq!(strs(&all), [
            "a/src/net.rs > panics:3", "a/src/net.rs > slow:6", "a/src/net.rs > result:8",
            "a/src/lib.rs > tests:7+", "a/src/lib.rs > tests > works:9", "a/src/lib.rs > tests > wrong:11", "a/src/main.rs > works:4",
            "b-b/tests/it.rs > works:2", "b-b/tests/it.rs > far:4",
        ]);
        let (results, problem, output) = ran(&dir, None);
        assert_eq!(problem, "");
        assert!(output.contains("Compiling"), "{output}");
        let has = |line: &str| assert!(results.iter().any(|r| r == line), "{line}\n{results:#?}");
        has("a/src/lib.rs > tests > works = passed");
        has("a/src/lib.rs > tests > one = passed");
        has("a/src/lib.rs > tests > wrong = failed assertion `left == right` failed: not the same |   left: 1 |  right: 2 @ a/src/lib.rs:13");
        has("a/src/net.rs > panics = passed");
        has("a/src/net.rs > slow = skipped");
        has("a/src/net.rs > result = failed Error: \"bad é\"");
        has("a/src/main.rs > works = passed");
        has("b-b/tests/it.rs > works = passed");
        has("b-b/tests/it.rs > far = failed called `Option::unwrap()` on a `None` value @ b-b/tests/inner/mod.rs:1");
        assert!(results.iter().any(|r| r.starts_with("a/src/lib.rs > Documentation examples > (line 1) = passed")), "{results:#?}");
        assert!(!results.iter().any(|r| r.contains("fake")), "{results:#?}");

        let (results, _, _) = ran(&dir, Some(&[("a/src/lib.rs", &["tests", "works"]), ("a/src/lib.rs", &["tests", "one"])]));
        assert_eq!(strs(&results), ["a/src/lib.rs > tests > one = passed", "a/src/lib.rs > tests > works = passed"]);
        let (results, _, _) = ran(&dir, Some(&[("b-b/tests/it.rs", &["works"])]));
        assert_eq!(strs(&results), ["b-b/tests/it.rs > works = passed"]);
        assert_eq!(find(&dir, Some(&dir.join("b-b/tests/it.rs")))[0].dir, dir);
        assert_eq!(listed(&dir, Some(&dir.join("b-b"))).len(), 2);
        assert_eq!(listed(&dir, Some(&dir.join("a/src/net.rs"))).len(), 3);

        fs::write(dir.join("b-b/tests/it.rs"), "#[test]\nfn works() { let x: i32 = \"\"; }\n#[test]\nfn aborts() {}\n").unwrap();
        let (results, problem, _) = ran(&dir, Some(&[("b-b/tests/it.rs", &[])]));
        assert!(results.is_empty() && problem.contains("mismatched types"), "{problem}");
        fs::write(dir.join("b-b/tests/it.rs"), "#[test]\nfn aborts() { std::process::abort() }\n").unwrap();
        let (_, problem, _) = ran(&dir, Some(&[("b-b/tests/it.rs", &[])]));
        assert!(problem.contains("crashed") && problem.contains(if cfg!(windows) { "0xc0000409" } else { "SIGABRT" }), "{problem}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn go_module() {
        if missing("go") {
            return;
        }
        let dir = folder("go", &[
            ("go.mod", "module example.com/m // the name\n\ngo 1.21\n"),
            ("a.go", "package m\n"),
            ("a_test.go", "package m\n\nimport (\n\t\"fmt\"\n\t\"testing\"\n)\n\nfunc TestMain(m *testing.M) { m.Run() }\n\nfunc TestParts(t *testing.T) {\n\tfor _, n := range []string{\"one\", \"a b (c)\"} {\n\t\tt.Run(n, func(t *testing.T) {\n\t\t\tif n != \"one\" {\n\t\t\t\tt.Errorf(\"bad %s\", n)\n\t\t\t}\n\t\t})\n\t}\n}\n\nfunc TestLater(t *testing.T) { t.Skip(\"not yet\") }\n\n/*\nfunc TestNo(t *testing.T) {}\n*/\nfunc Testing() {}\n\nfunc Example() {\n\tfmt.Println(\"hi\")\n\t// Output: ho\n}\n\nfunc Example_quiet() {\n}\n"),
            ("sub/b_test.go", "package sub\n\nimport \"testing\"\n\nfunc TestPanics(t *testing.T) {\n\tvar m map[string]int\n\tm[\"a\"] = 1\n}\n"),
            ("bad/c_test.go", "package bad\n\nimport \"testing\"\n\nfunc TestNope(t *testing.T) {\n\tundefinedName()\n}\n"),
        ]);
        assert_eq!(strs(&listed(&dir, None)), ["a_test.go > TestParts:10", "a_test.go > TestLater:20", "a_test.go > Example:27", "bad/c_test.go > TestNope:5", "sub/b_test.go > TestPanics:5"]);
        let (results, problem, output) = ran(&dir, None);
        assert_eq!(problem, "", "{output}");
        // The compiler may write its paths with the other slash.
        let has = |line: &str| assert!(results.iter().any(|r| r.replace('\\', "/").starts_with(line)), "{line}\n{results:#?}\n{output}");
        has("a_test.go > TestParts > one = passed");
        has("a_test.go > TestParts > a_b_(c) = failed a_test.go:14: bad a b (c) @ a_test.go:14");
        has("a_test.go > TestLater = skipped a_test.go:20: not yet");
        has("a_test.go > Example = failed got: | hi | want: | ho");
        has("sub/b_test.go > TestPanics = failed panic: assignment to entry in nil map [recovered, repanicked] @ sub/b_test.go:7");
        has("bad/c_test.go = failed bad/c_test.go:6:2: undefined: undefinedName @ bad/c_test.go:6");
        let (results, _, _) = ran(&dir, Some(&[("a_test.go", &["TestParts", "a_b_(c)"]), ("a_test.go", &["TestLater"])]));
        assert!(results.iter().all(|r| !r.contains("one")) && results.len() == 3, "{results:#?}");
        fs::remove_dir_all(dir).unwrap();
    }

    const NODE: &str = r#"import test, { describe, it } from "node:test";
import assert from "node:assert";
test("top é", () => {});
test("fails", () => {
  assert.equal(1, 2);
});
describe("group", () => {
  it("twice", () => {});
  it("twice", () => { throw new Error("second") });
  describe('in "it"', () => { it("a.b [x] (y)", () => {}); });
  for (const n of [1, 2]) it(`n is ${n}!`, () => assert.ok(n < 2, "too big"));
});
test("parts", async (t) => {
  await t.test("one", () => {});
  /x/.test("no test");
});
test("later", { skip: "not yet" }, () => {});
// test("comment", () => {});
const s = "test('string', () => {})";
"#;

    #[test]
    fn node_test_runner() {
        if missing("node") {
            return;
        }
        let dir = folder("node", &[
            ("package.json", "{ \"type\": \"module\", \"scripts\": { \"test\": \"node --import ./setup.js --test\" } }"),
            ("setup.js", "globalThis.ready = true;"),
            ("a.test.js", NODE),
            ("test/[id].js", "import test from \"node:test\";\ntest(\"set up\", () => { if (!ready) throw 1 });\n"),
            ("broken.test.mjs", "import test from 'node:test';\nimport './nope.mjs';\ntest('never', () => {});\n"),
            ("other.test.js", "it('is for a tool that is not known', () => {});\n"),
            ("node_modules/x/x.test.js", "import test from 'node:test'; test('no', () => {})"),
        ]);
        let all = listed(&dir, None);
        assert_eq!(strs(&all), [
            "a.test.js > top é:3", "a.test.js > fails:4", "a.test.js > group:7+", "a.test.js > group > twice:8", "a.test.js > group > twice (2):9",
            "a.test.js > group > in \"it\":10+", "a.test.js > group > in \"it\" > a.b [x] (y):10", "a.test.js > group > n is ${n}!:11+",
            "a.test.js > parts:13+", "a.test.js > parts > one:14", "a.test.js > later:17",
            "broken.test.mjs > never:3", "test/[id].js > set up:2",
        ]);
        let (results, problem, output) = ran(&dir, None);
        assert_eq!(problem, "");
        assert!(output.contains("top é"), "{output}");
        let has = |line: &str| assert!(results.iter().any(|r| r.starts_with(line)), "{line}\n{results:#?}");
        has("a.test.js > top é = passed");
        has("a.test.js > fails = failed 1 == 2 @ a.test.js:5");
        has("a.test.js > group > twice = passed");
        has("a.test.js > group > twice (2) = failed second @ a.test.js:9");
        has("a.test.js > group > n is ${n}! > n is 1! = passed");
        has("a.test.js > group > n is ${n}! > n is 2! = failed too big @ a.test.js:11");
        has("a.test.js > parts > one = passed");
        has("a.test.js > later = skipped not yet");
        has("test/[id].js > set up = passed");
        has("broken.test.mjs = failed Error [ERR_MODULE_NOT_FOUND]: Cannot find module");
        let ended = |r: Vec<String>| r.into_iter().filter(|r| !r.contains(" > group = ") && !r.contains("in \"it\" = ")).collect::<Vec<_>>();
        let only = |names: &[&str]| ended(ran(&dir, Some(&[("a.test.js", names)])).0);
        assert_eq!(only(&["group", "n is ${n}!", "n is 2!"]).len(), 1);
        assert_eq!(only(&["group", "n is ${n}!"]).len(), 2);
        assert_eq!(strs(&only(&["group", "in \"it\"", "a.b [x] (y)"])), ["a.test.js > group > in \"it\" > a.b [x] (y) = passed"]);
        assert_eq!(only(&["group"]).len(), 5);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stops_and_leaves_nothing_behind() {
        let run = Arc::new(Run { id: 1, group: Mutex::new(None), stopped: AtomicBool::new(false), shown: Mutex::new(0) });
        let start = Instant::now();
        let other = run.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            other.stop();
        });
        // One child ignores the polite request, and holds the pipes.
        let mut cmd = os::command("sh");
        cmd.args(["-c", "(trap '' TERM; sleep 60) & echo started; wait"]);
        let mut said = String::new();
        run.program(&mut cmd, "", false, |s| if let Said::Line(l) = s { said += &l }).unwrap();
        assert!(said == "started\n" && start.elapsed() < Duration::from_secs(5), "{said} {:?}", start.elapsed());

        // Much output, no last newline, and a program that isn't there.
        let run = Run { id: 2, group: Mutex::new(None), stopped: AtomicBool::new(false), shown: Mutex::new(0) };
        let mut n = 0;
        let mut cmd = os::command("sh");
        cmd.args(["-c", "head -c 3000000 /dev/zero | tr '\\0' x; printf '\\303\\251'; exit 3"]);
        assert_eq!(run.program(&mut cmd, "", false, |s| if let Said::Line(l) = s { n += l.len() }).unwrap(), Some(3));
        assert_eq!(n, 3_000_002);
        assert!(run.program(&mut os::command("/no/such-program"), "", false, |_| {}).unwrap_err().contains("such-program isn't installed"));
    }

    #[test]
    fn messages_are_only_what_the_helper_says() {
        let run = Run { id: 3, group: Mutex::new(None), stopped: AtomicBool::new(false), shown: Mutex::new(0) };
        // DEWIM_TEST_FD is a number, or on Windows a file.
        let script = r#"echo "$DEWIM_TEST_FD"
case $DEWIM_TEST_FD in *[!0-9]*) exec 9>>"$DEWIM_TEST_FD";; *) exec 9>"/proc/self/fd/$DEWIM_TEST_FD";; esac
echo '{"n":0}'
for n in 1 2 3; do printf '{"n":' >&9; sleep 0.1; printf "$n}\n" >&9; done
echo '{"n":0}' >&2"#;
        let (mut notes, mut text) = (vec![], String::new());
        let code = run.program(os::command("sh").args(["-c", script]), "", false, |s| match s {
            Said::Note(n) => notes.push(n.get("n").as_i64().unwrap()),
            Said::Line(l) => text += &l,
        });
        let (place, rest) = text.split_once('\n').unwrap();
        assert_eq!((code, notes, rest), (Ok(Some(0)), vec![1, 2, 3], "{\"n\":0}\n{\"n\":0}\n"));
        assert!(!Path::new(place).exists());
    }
}
