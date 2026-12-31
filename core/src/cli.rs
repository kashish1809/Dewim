//! The command line, `dewim [folder|file[:line[:col]]]...`, and handing those
//! files to a Dewim window that is already open.

use crate::{Json, Res};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

const HELP: &str = "\
Dewim, an editor for code, LaTeX, notebooks and office documents

Usage: dewim [options] [folder | file[:line[:column]]]...
       dewim mcp [folder]

Files open in the Dewim window that is already open, if there is one.
`dewim mcp` serves the notes of a folder (the current one by default) to
coding agents over the Model Context Protocol, on standard input and output.

  -n, --new-window  open a separate window
  -h, --help        show this text
  -V, --version     show the version
";

/// A folder and files to open. Files are `{path, line, col}`, with absolute paths.
#[derive(Debug, Default, PartialEq)]
struct Open {
    folder: Option<String>,
    files: Vec<Json>,
}

impl Open {
    fn json(self) -> Json {
        obj! { "folder" => self.folder, "files" => self.files }
    }

    fn from_json(v: &Json) -> Open {
        let files = v.get("files").as_arr().unwrap_or(&[]);
        Open {
            folder: v.get("folder").as_str().map(str::to_owned),
            files: files.iter().filter(|f| f.get("path").as_str().is_some()).cloned().collect(),
        }
    }
}

struct State {
    /// What to open once the page asks for it.
    waiting: Open,
    /// The page has asked, so later files go to it as events.
    ready: bool,
    closing: bool,
    new_window: bool,
    /// Proof for Wayland that the user asked for the window, from the last start.
    token: Option<String>,
    socket: Option<PathBuf>,
}

static STATE: Mutex<State> = Mutex::new(State {
    waiting: Open { folder: None, files: Vec::new() },
    ready: false,
    closing: false,
    new_window: false,
    token: None,
    socket: None,
});

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn handle(cmd: &str, _a: &Json) -> Res {
    match cmd {
        // Only the first call gets the files, so reloading the page doesn't open them again.
        "args" => {
            let mut s = state();
            s.ready = true;
            let new_window = s.new_window;
            let mut out = std::mem::take(&mut s.waiting).json();
            if let Json::Obj(m) = &mut out {
                m.insert("newWindow".into(), new_window.into());
            }
            Ok(out)
        }
        _ => Err(format!("unknown command cli.{cmd}")),
    }
}

/// Reads the command line. Returns an exit code when no window is needed:
/// after `--help`, after a mistake, or when an open window took the files.
pub fn start() -> Option<i32> {
    let cwd = env::current_dir().unwrap_or_else(|_| "/".into());
    // `dewim mcp [folder]`: a server for coding agents, with no window.
    let mut words = env::args_os().skip(1);
    if words.next().is_some_and(|w| w == "mcp") {
        let folder = words.next().map_or_else(|| cwd.clone(), |f| cwd.join(f));
        return Some(crate::mcp::serve(&folder));
    }
    let args = match parse(env::args_os().skip(1), &cwd) {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(io::stderr(), "dewim: {e}\nTry 'dewim --help'.");
            return Some(2);
        }
    };
    if let Some(text) = args.print {
        let _ = write!(io::stdout(), "{text}");
        return Some(0);
    }
    #[cfg(unix)]
    if !args.new_window {
        if let Some(dir) = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
            let token = env::var("XDG_ACTIVATION_TOKEN").ok();
            match socket::hand_over(&dir, &args.open, token, |open, token| receive(open, token, |v| crate::emit("cli-open", v))) {
                Ok(true) => return Some(0),
                Ok(false) => state().socket = Some(dir.join(socket::NAME)),
                Err(e) => {
                    let _ = writeln!(io::stderr(), "dewim: opening a separate window: {e}");
                }
            }
        }
    }
    let mut s = state();
    s.new_window = args.new_window;
    // Another start may have handed over files already.
    let later = std::mem::replace(&mut s.waiting, args.open);
    add(&mut s.waiting, later);
    None
}

/// The Wayland activation token of the last start, for raising the window.
pub fn take_token() -> Option<String> {
    state().token.take()
}

/// Stops taking files. Call it first when closing: a start after this opens its own window.
pub fn shutdown() {
    let mut s = state();
    s.closing = true;
    if let Some(path) = s.socket.take() {
        let _ = fs::remove_file(path);
    }
}

fn add(to: &mut Open, more: Open) {
    to.folder = more.folder.or(to.folder.take());
    to.files.extend(more.files);
}

/// Files from another start. False when this window is closing.
#[cfg(unix)]
fn receive(open: Open, token: Option<String>, emit: impl Fn(&Json)) -> bool {
    let mut s = state();
    if s.closing {
        return false;
    }
    s.token = token;
    if s.ready {
        drop(s);
        emit(&open.json());
    } else {
        add(&mut s.waiting, open);
    }
    true
}

// ---------- Arguments ----------

#[derive(Debug, Default)]
struct Args {
    /// Text for --help or --version: show it and stop.
    print: Option<String>,
    new_window: bool,
    open: Open,
}

fn parse(args: impl IntoIterator<Item = OsString>, cwd: &Path) -> Result<Args, String> {
    let mut out = Args::default();
    let mut options = true;
    for arg in args {
        let text = arg.to_str().ok_or_else(|| format!("{} is not valid UTF-8", arg.to_string_lossy()))?;
        match text {
            "--" if options => options = false,
            "-h" | "--help" if options => {
                out.print = Some(HELP.into());
                return Ok(out);
            }
            "-V" | "--version" if options => {
                out.print = Some(format!("dewim {}\n", env!("CARGO_PKG_VERSION")));
                return Ok(out);
            }
            "-n" | "--new-window" if options => out.new_window = true,
            _ if options && text.starts_with('-') => return Err(format!("unknown option {text}")),
            "" => {}
            _ => place(text, cwd, &mut out.open)?,
        }
    }
    Ok(out)
}

/// Adds one folder or file to `open`. A file that doesn't exist is kept, so the window can say so.
fn place(arg: &str, cwd: &Path, open: &mut Open) -> Result<(), String> {
    let name = match arg.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("file") => url_path(rest).ok_or_else(|| format!("can't read the address {arg}"))?,
        Some((scheme, _)) if scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) && !cwd.join(arg).exists() => {
            return Err(format!("{arg} is not a local file"));
        }
        _ => arg.to_owned(),
    };
    let (path, line, col) = split_position(&name, |p| cwd.join(p).exists());
    let path = absolute(path, cwd);
    let is_dir = path.is_dir();
    let path = path.into_os_string().into_string().map_err(|p| format!("{} is not valid UTF-8", p.to_string_lossy()))?;
    if !is_dir {
        open.files.push(obj! { "path" => path, "line" => line, "col" => col });
    } else if open.folder.as_ref().is_some_and(|f| *f != path) {
        return Err("only one folder can be opened at a time".into());
    } else {
        open.folder = Some(path);
    }
    Ok(())
}

/// "a.rs:12:5" is line 12, column 5. A colon at the end, as compilers print it, is ignored.
/// A real file called "a:12" wins over line 12 of "a".
fn split_position(text: &str, exists: impl Fn(&str) -> bool) -> (&str, Option<i64>, Option<i64>) {
    fn number(text: &str) -> Option<(&str, i64)> {
        let (rest, n) = text.rsplit_once(':')?;
        let ok = !rest.is_empty() && !n.is_empty() && n.len() < 10 && n.bytes().all(|b| b.is_ascii_digit());
        ok.then(|| (rest, n.parse().unwrap_or(1).max(1)))
    }
    if exists(text) {
        return (text, None, None);
    }
    let Some((rest, last)) = number(text.strip_suffix(':').unwrap_or(text)) else { return (text, None, None) };
    match number(rest) {
        Some((path, line)) if !exists(rest) => (path, Some(line), Some(last)),
        _ => (rest, Some(last), None),
    }
}

/// An absolute path without "." and "..". Links stay as typed unless ".." has to look through them.
fn absolute(path: &str, cwd: &Path) -> PathBuf {
    let full: PathBuf = cwd.join(path).components().collect();
    if !full.components().any(|c| c == Component::ParentDir) {
        return full;
    }
    let resolved = match (full.parent(), full.file_name()) {
        (Some(parent), Some(name)) => parent.canonicalize().map(|p| p.join(name)),
        _ => full.canonicalize(),
    };
    resolved.unwrap_or(full)
}

/// The path in "file://<host>/<path>", given what follows "file://".
fn url_path(rest: &str) -> Option<String> {
    let slash = rest.find('/')?;
    if !["", "localhost"].contains(&&rest[..slash]) {
        return None;
    }
    let mut out = Vec::new();
    let mut bytes = rest[slash..].bytes();
    while let Some(b) = bytes.next() {
        if b != b'%' {
            out.push(b);
            continue;
        }
        let hex = [bytes.next()?, bytes.next()?];
        if !hex.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
    }
    String::from_utf8(out).ok().filter(|p| !p.contains('\0'))
}

// ---------- One window ----------

#[cfg(unix)]
mod socket {
    use super::{Json, Open};
    use std::{
        fs::{self, File, Permissions},
        io::{self, BufRead, BufReader, Error, ErrorKind, Read, Write},
        os::unix::{
            fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
        path::Path,
        thread,
        time::Duration,
    };

    /// Development builds use their own socket, so `npm run tauri dev` starts
    /// even while the installed Dewim is open.
    pub const NAME: &str = if cfg!(debug_assertions) { "dewim-dev.sock" } else { "dewim.sock" };
    const TIMEOUT: Duration = Duration::from_secs(3);
    const MAX_MESSAGE: u64 = 1024 * 1024;

    extern "C" {
        fn getuid() -> u32;
    }

    fn ours(m: &fs::Metadata) -> bool {
        // SAFETY: getuid takes nothing and can't fail.
        m.uid() == unsafe { getuid() }
    }

    /// Gives `open` to the window that is already open (true), or becomes the
    /// window that later starts give their files to (false).
    pub fn hand_over(
        dir: &Path,
        open: &Open,
        token: Option<String>,
        receive: impl Fn(Open, Option<String>) -> bool + Send + 'static,
    ) -> io::Result<bool> {
        // Whoever can write to this folder could replace the socket and read file names.
        let m = fs::metadata(dir)?;
        if !m.is_dir() || !ours(&m) || m.mode() & 0o077 != 0 {
            return Err(Error::other(format!("{} is not a private folder of yours", dir.display())));
        }
        let path = dir.join(NAME);
        // Of two starts at the same moment, the second waits here until the first one listens.
        let lock = File::options().create(true).truncate(false).write(true).mode(0o600).open(path.with_extension("lock"))?;
        lock.lock()?;
        match fs::symlink_metadata(&path) {
            Ok(m) if !m.file_type().is_socket() || !ours(&m) => {
                return Err(Error::other(format!("{} is not Dewim's socket", path.display())));
            }
            Ok(_) => match UnixStream::connect(&path) {
                Ok(stream) => {
                    drop(lock);
                    return send(stream, open, token).map(|_| true);
                }
                // Nobody listens: that Dewim crashed or was killed.
                Err(e) if e.kind() == ErrorKind::ConnectionRefused => fs::remove_file(&path)?,
                Err(e) => return Err(e),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, Permissions::from_mode(0o600))?;
        thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(s) => drop(answer(s, &receive)),
                    // Such as too many open files: don't spin until it passes.
                    Err(_) => thread::sleep(Duration::from_millis(200)),
                }
            }
        });
        Ok(false)
    }

    fn send(mut s: UnixStream, open: &Open, token: Option<String>) -> io::Result<()> {
        s.set_read_timeout(Some(TIMEOUT))?;
        s.set_write_timeout(Some(TIMEOUT))?;
        let message = obj! { "folder" => open.folder.clone(), "files" => open.files.clone(), "token" => token };
        s.write_all(format!("{message}\n").as_bytes())?;
        let mut reply = String::new();
        // A window that hangs or is closing must not swallow the files.
        match s.take(16).read_to_string(&mut reply) {
            Ok(_) if reply == "ok\n" => Ok(()),
            _ => Err(Error::other("the open window doesn't answer")),
        }
    }

    fn answer(mut s: UnixStream, receive: &impl Fn(Open, Option<String>) -> bool) -> io::Result<()> {
        s.set_read_timeout(Some(TIMEOUT))?;
        s.set_write_timeout(Some(TIMEOUT))?;
        let mut line = String::new();
        BufReader::new(s.try_clone()?).take(MAX_MESSAGE).read_line(&mut line)?;
        let Ok(message @ Json::Obj(_)) = Json::parse(&line) else { return Ok(()) };
        if receive(Open::from_json(&message), message.get("token").as_str().map(str::to_owned)) {
            s.write_all(b"ok\n")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("dewim-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn file(path: impl AsRef<Path>, line: Option<i64>, col: Option<i64>) -> Json {
        obj! { "path" => path.as_ref().to_str().unwrap(), "line" => line, "col" => col }
    }

    #[test]
    fn reads_files_folders_and_positions() {
        let dir = temp("args");
        fs::create_dir_all(dir.join("sub/deep")).unwrap();
        for name in ["a.py", "odd:12", "sub/b é#1.txt", "-x"] {
            fs::write(dir.join(name), "").unwrap();
        }
        let run = |args: &[&str]| parse(args.iter().map(OsString::from), &dir).map(|a| a.open);
        let one = |arg: &str| run(&[arg]).unwrap().files.remove(0);

        assert_eq!(run(&[]).unwrap(), Open::default());
        assert_eq!(one("a.py"), file(dir.join("a.py"), None, None));
        assert_eq!(one("./a.py:3"), file(dir.join("a.py"), Some(3), None));
        assert_eq!(one("a.py:3:7"), file(dir.join("a.py"), Some(3), Some(7)));
        assert_eq!(one("a.py:3:7:"), file(dir.join("a.py"), Some(3), Some(7)));
        assert_eq!(one("a.py:0"), file(dir.join("a.py"), Some(1), None));
        assert_eq!(one("odd:12"), file(dir.join("odd:12"), None, None));
        assert_eq!(one("odd:12:4"), file(dir.join("odd:12"), Some(4), None));
        assert_eq!(one("sub/../a.py"), file(dir.join("a.py"), None, None));
        assert_eq!(one("new.txt"), file(dir.join("new.txt"), None, None));
        assert_eq!(one("/etc/passwd:2"), file("/etc/passwd", Some(2), None));

        let url = format!("file://{}/sub/b%20%C3%A9%231.txt", dir.display());
        assert_eq!(one(&url), file(dir.join("sub/b é#1.txt"), None, None));
        assert_eq!(one(&url.replace("file://", "file://localhost")), one(&url));
        for bad in ["file://server/x", "file:///%zz", "file:///%+1", "file:///%00", "file:///a%2", "sftp://host/x"] {
            assert!(run(&[bad]).is_err(), "{bad}");
        }

        let both = run(&["sub", "a.py", "sub/"]).unwrap();
        assert_eq!(both.folder.as_deref(), dir.join("sub").to_str());
        assert_eq!(both.files.len(), 1);
        assert_eq!(run(&["."]).unwrap().folder.as_deref(), dir.to_str());
        assert_eq!(run(&["sub/deep/.."]).unwrap().folder.as_deref(), dir.join("sub").to_str());
        assert!(run(&["sub", "."]).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_options() {
        let run = |args: &[&str]| parse(args.iter().map(OsString::from), Path::new("/"));
        assert!(run(&["--help"]).unwrap().print.unwrap().contains("Usage"));
        assert_eq!(run(&["-V"]).unwrap().print.unwrap(), concat!("dewim ", env!("CARGO_PKG_VERSION"), "\n"));
        assert!(run(&["-n"]).unwrap().new_window);
        assert!(run(&["--nope"]).is_err());
        assert_eq!(run(&["--", "--nope"]).unwrap().open.files, [file("/--nope", None, None)]);
    }

    #[cfg(unix)]
    mod one_window {
        use super::*;
        use std::{
            os::unix::{fs::PermissionsExt, net::{UnixListener, UnixStream}},
            process::{Child, Command, Stdio},
            sync::mpsc,
            thread,
            time::{Duration, Instant},
        };

        const WAIT: Duration = Duration::from_secs(10);

        fn private(name: &str) -> PathBuf {
            let dir = temp(name);
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
            dir
        }

        fn wanted(name: &str) -> Open {
            Open { folder: Some("/tmp".into()), files: vec![file(name, Some(3), None)] }
        }

        /// Not a test by itself: the second process of the tests below.
        #[test]
        fn helper() {
            let Some(dir) = env::var_os("DEWIM_TEST_DIR").map(PathBuf::from) else { return };
            let sent = socket::hand_over(&dir, &wanted("/from-child"), Some("token".into()), |_, _| true).unwrap();
            fs::write(dir.join("result"), if sent { "sent" } else { "listening" }).unwrap();
            if !sent {
                thread::sleep(WAIT * 3); // until the test kills it
            }
        }

        fn spawn(dir: &Path) -> Child {
            Command::new(env::current_exe().unwrap())
                .args(["--exact", "cli::tests::one_window::helper"])
                .env("DEWIM_TEST_DIR", dir)
                .stdout(Stdio::null())
                .spawn()
                .unwrap()
        }

        fn wait_for(test: impl Fn() -> bool) {
            let start = Instant::now();
            while !test() {
                assert!(start.elapsed() < WAIT, "timed out");
                thread::sleep(Duration::from_millis(20));
            }
        }

        #[test]
        fn a_second_process_hands_its_files_over() {
            let dir = private("two");
            let (tx, rx) = mpsc::channel();
            let listen = move |open, token| tx.send((open, token)).is_ok();
            assert!(!socket::hand_over(&dir, &Open::default(), None, listen).unwrap());
            let mode = fs::metadata(dir.join(socket::NAME)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);

            // Someone who connects and says nothing useful must not break it.
            drop(UnixStream::connect(dir.join(socket::NAME)).unwrap());
            UnixStream::connect(dir.join(socket::NAME)).unwrap().write_all(b"[1]\n").unwrap();

            assert!(spawn(&dir).wait().unwrap().success());
            assert_eq!(fs::read_to_string(dir.join("result")).unwrap(), "sent");
            assert_eq!(rx.recv_timeout(WAIT).unwrap(), (wanted("/from-child"), Some("token".into())));
            fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn a_killed_window_leaves_no_trouble() {
            let dir = private("stale");
            let mut child = spawn(&dir);
            wait_for(|| fs::read_to_string(dir.join("result")).is_ok_and(|r| r == "listening"));
            assert!(socket::hand_over(&dir, &wanted("/x"), None, |_, _| true).unwrap());
            child.kill().unwrap();
            child.wait().unwrap();
            assert!(dir.join(socket::NAME).exists());
            let (tx, rx) = mpsc::channel();
            assert!(!socket::hand_over(&dir, &wanted("/x"), None, move |o, _| tx.send(o).is_ok()).unwrap());
            assert!(socket::hand_over(&dir, &wanted("/y"), None, |_, _| true).unwrap());
            assert_eq!(rx.recv_timeout(WAIT).unwrap(), wanted("/y"));
            fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn many_starts_at_once_give_one_window() {
            let dir = private("race");
            // Start from a stale socket, which every one of them wants to replace.
            drop(UnixListener::bind(dir.join(socket::NAME)).unwrap());
            let starts: Vec<_> = (0..12)
                .map(|_| {
                    let dir = dir.clone();
                    thread::spawn(move || socket::hand_over(&dir, &wanted("/z"), None, |_, _| true).unwrap())
                })
                .collect();
            let sent = starts.into_iter().map(|t| t.join().unwrap()).filter(|sent| *sent).count();
            assert_eq!(sent, 11);
            fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn a_window_that_refuses_or_a_shared_folder_is_an_error() {
            let dir = private("refuse");
            assert!(!socket::hand_over(&dir, &Open::default(), None, |_, _| false).unwrap());
            assert!(socket::hand_over(&dir, &wanted("/x"), None, |_, _| true).is_err());

            fs::remove_file(dir.join(socket::NAME)).unwrap();
            fs::write(dir.join(socket::NAME), "mine").unwrap();
            assert!(socket::hand_over(&dir, &wanted("/x"), None, |_, _| true).is_err());
            assert_eq!(fs::read_to_string(dir.join(socket::NAME)).unwrap(), "mine");

            fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(socket::hand_over(&dir, &wanted("/x"), None, |_, _| true).is_err());
            fs::remove_dir_all(&dir).unwrap();
        }

        /// The only test that touches the shared state, so it runs as one piece.
        #[test]
        fn files_wait_for_the_page_and_then_arrive_as_events() {
            let (tx, rx) = mpsc::channel();
            let give = |name, token| receive(wanted(name), token, |v| tx.send(v.clone()).unwrap());
            assert!(give("/early", None));
            assert!(rx.try_recv().is_err());
            let first = handle("args", &Json::Null).unwrap();
            assert_eq!(first.get("files"), &Json::from(wanted("/early").files));
            assert_eq!(first.get("folder").as_str(), Some("/tmp"));
            assert_eq!(first.get("newWindow"), &Json::Bool(false));
            let again = handle("args", &Json::Null).unwrap();
            assert_eq!((again.get("files"), again.get("folder")), (&Json::Arr(vec![]), &Json::Null));

            assert!(give("/late", Some("t".into())));
            assert_eq!(rx.try_recv().unwrap(), wanted("/late").json());
            assert_eq!(take_token().as_deref(), Some("t"));
            assert_eq!(take_token(), None);

            shutdown();
            assert!(!give("/x", None));
        }
    }
}
