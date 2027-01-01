//! The command line, `dewim [folder|file[:line[:col]]]...`, and handing those
//! files to a Dewim window that is already open.

use crate::{os, trust::key, Json, Res};
use std::{
    env,
    ffi::OsString,
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

#[cfg(windows)]
mod pipe;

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
    #[cfg(unix)]
    socket: Option<PathBuf>,
    #[cfg(windows)]
    pipe: Option<pipe::Listener>,
}

static STATE: Mutex<State> = Mutex::new(State {
    waiting: Open { folder: None, files: Vec::new() },
    ready: false,
    closing: false,
    new_window: false,
    token: None,
    #[cfg(unix)]
    socket: None,
    #[cfg(windows)]
    pipe: None,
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
    #[cfg(windows)]
    if !args.new_window {
        match pipe::name().and_then(|name| pipe::hand_over(&name, &args.open, |open| receive(open, None, |v| crate::emit("cli-open", v)))) {
            Ok(None) => return Some(0),
            Ok(listener) => state().pipe = listener,
            Err(e) => {
                let _ = writeln!(io::stderr(), "dewim: opening a separate window: {e}");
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
    #[cfg(unix)]
    if let Some(path) = s.socket.take() {
        let _ = std::fs::remove_file(path);
    }
    #[cfg(windows)]
    {
        let pipe = s.pipe.take();
        drop(s); // its thread may be waiting for this
        drop(pipe);
    }
}

fn add(to: &mut Open, more: Open) {
    to.folder = more.folder.or(to.folder.take());
    to.files.extend(more.files);
}

/// Files from another start. False when this window is closing.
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
    // "C:\a b\" comes as C:\a b", because in Windows' command lines \" is a quote that belongs to the text.
    let unquoted = arg.strip_suffix('"').filter(|_| cfg!(windows)).map(|start| format!("{start}\\"));
    let arg = unquoted.as_deref().unwrap_or(arg);
    let name = match arg.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("file") => url_path(rest).ok_or_else(|| format!("can't read the address {arg}"))?,
        // C://x is a path on a drive.
        Some((scheme, _)) if !(cfg!(windows) && scheme.len() == 1) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) && !cwd.join(arg).exists() => {
            return Err(format!("{arg} is not a local file"));
        }
        _ => arg.to_owned(),
    };
    let (path, line, col) = split_position(&name, |p| cwd.join(p).exists());
    let path = absolute(path, cwd);
    let is_dir = path.is_dir();
    if path.to_str().is_none() {
        return Err(format!("{} is not valid UTF-8", path.to_string_lossy()));
    }
    let path = os::path_text(&path);
    if !is_dir {
        open.files.push(obj! { "path" => path, "line" => line, "col" => col });
    } else if open.folder.as_ref().is_some_and(|f| key(Path::new(f)) != key(Path::new(&path))) {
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
#[cfg(not(windows))]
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

/// An absolute path without "." and "..", and with the names that the disk has, as the page compares it
/// with those of the file tree. Windows itself leaves out ".." with the name before it, be that a link or not.
#[cfg(windows)]
fn absolute(path: &str, cwd: &Path) -> PathBuf {
    let typed = cwd.join(path);
    let mut text = os::path_text(&std::path::absolute(&typed).unwrap_or(typed));
    if text.get(1..2) == Some(":") {
        text[..1].make_ascii_uppercase();
    }
    let full = Path::new(&text);
    let top: PathBuf = full.components().take_while(|c| !matches!(c, Component::Normal(_))).collect();
    on_disk(&top, full.strip_prefix(&top).unwrap_or(full))
}

/// `names` in a folder, written as the disk has them. Windows also finds a file by its name in other
/// letters, and by the short form that it makes of long names, such as PROGRA~1. A link stays a link.
#[cfg(windows)]
pub(crate) fn on_disk(folder: &Path, names: &Path) -> PathBuf {
    use std::{ffi::OsString, os::windows::ffi::{OsStrExt, OsStringExt}};
    /// WIN32_FIND_DATAW
    #[repr(C)]
    struct Found {
        attributes: u32,
        created_accessed_written: [u32; 6],
        size: [u32; 2],
        reserved: [u32; 2],
        name: [u16; 260],
        short_name: [u16; 14],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn FindFirstFileW(path: *const u16, found: *mut Found) -> *mut std::ffi::c_void;
        fn FindClose(search: *mut std::ffi::c_void) -> i32;
    }
    let mut out = folder.to_owned();
    for name in names {
        out.push(name);
        // These two would find any file.
        if name.as_encoded_bytes().iter().any(|b| b"*?".contains(b)) {
            continue;
        }
        let path: Vec<u16> = out.as_os_str().encode_wide().chain([0]).collect();
        let mut found = Found { attributes: 0, created_accessed_written: [0; 6], size: [0; 2], reserved: [0; 2], name: [0; 260], short_name: [0; 14] };
        // SAFETY: the path ends with a zero, `found` has the layout of WIN32_FIND_DATAW, and the search is closed once.
        let there = unsafe {
            let search = FindFirstFileW(path.as_ptr(), &mut found);
            search as isize != -1 && FindClose(search) != 0
        };
        let end = found.name.iter().position(|c| *c == 0).unwrap_or(0);
        if there && end > 0 {
            out.set_file_name(OsString::from_wide(&found.name[..end]));
        }
    }
    out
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
    let path = String::from_utf8(out).ok().filter(|p| !p.contains('\0'))?;
    // On Windows a drive comes after the slash: file:///C:/a
    Some(match path.get(1..) {
        Some(rest) if cfg!(windows) && rest.get(1..2) == Some(":") => rest.to_owned(),
        _ => path,
    })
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
    use std::{fs, sync::mpsc};

    fn temp(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("dewim-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        os::canonicalize(dir).unwrap()
    }

    fn file(path: impl AsRef<Path>, line: Option<i64>, col: Option<i64>) -> Json {
        obj! { "path" => os::path_text(path.as_ref()), "line" => line, "col" => col }
    }

    #[test]
    fn reads_files_folders_and_positions() {
        let dir = temp("args");
        fs::create_dir_all(dir.join("sub/deep")).unwrap();
        for name in ["a.py", "sub/b é#1.txt", "-x"] {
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
        #[cfg(unix)]
        {
            fs::write(dir.join("odd:12"), "").unwrap();
            assert_eq!(one("odd:12"), file(dir.join("odd:12"), None, None));
            assert_eq!(one("odd:12:4"), file(dir.join("odd:12"), Some(4), None));
            assert_eq!(one("/etc/passwd:2"), file("/etc/passwd", Some(2), None));
        }
        assert_eq!(one("sub/../a.py"), file(dir.join("a.py"), None, None));
        assert_eq!(one("new.txt"), file(dir.join("new.txt"), None, None));

        // A path on Windows has no slash before its drive, so there is one more in its address.
        let url = format!("file://{}{}/sub/b%20%C3%A9%231.txt", if cfg!(windows) { "/" } else { "" }, os::path_text(&dir));
        assert_eq!(one(&url), file(dir.join("sub/b é#1.txt"), None, None));
        assert_eq!(one(&url.replace("file://", "file://localhost")), one(&url));
        for bad in ["file://server/x", "file:///%zz", "file:///%+1", "file:///%00", "file:///a%2", "sftp://host/x"] {
            assert!(run(&[bad]).is_err(), "{bad}");
        }

        let both = run(&["sub", "a.py", "sub/"]).unwrap();
        let folder = |args: &[&str]| run(args).unwrap().folder.unwrap();
        let sub = os::path_text(&dir.join("sub"));
        assert_eq!(both.folder.as_ref(), Some(&sub));
        assert_eq!(both.files.len(), 1);
        assert_eq!(folder(&["."]), os::path_text(&dir));
        assert_eq!(folder(&["sub/deep/.."]), sub);
        assert!(run(&["sub", "."]).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn reads_paths_as_windows_writes_them() {
        let dir = temp("drives");
        fs::create_dir_all(dir.join("Some Folder/deep")).unwrap();
        fs::write(dir.join("Some Folder/A long name.txt"), "").unwrap();
        let run = |args: &[&str]| parse(args.iter().map(OsString::from), &dir).map(|a| a.open);
        let one = |arg: &str| run(&[arg]).unwrap().files.remove(0);
        let text = os::path_text(&dir);
        assert!(text[1..].starts_with(":/") && text[..1] == text[..1].to_uppercase(), "{text}");
        let wanted = |line, col| file(dir.join("Some Folder/A long name.txt"), line, col);

        // With a drive, either slash, other letters and a position.
        let back = format!(r"{}\Some Folder\A long name.txt", text.replace('/', r"\"));
        for path in [back.clone(), back.replace('\\', "/"), back.to_lowercase(), back.to_uppercase()] {
            assert_eq!(one(&path), wanted(None, None), "{path}");
            assert_eq!(one(&format!("{path}:12")), wanted(Some(12), None));
            assert_eq!(one(&format!("{path}:12:3")), wanted(Some(12), Some(3)));
            assert_eq!(one(&format!("{path}:12:3:")), wanted(Some(12), Some(3)));
        }
        // Without one, and on the drive of the current folder.
        assert_eq!(one(r"some folder\a LONG name.txt:7"), wanted(Some(7), None));
        assert_eq!(one(r".\some folder\deep\..\a long name.txt"), wanted(None, None));
        assert_eq!(one(&back[2..]), wanted(None, None));
        assert_eq!(one(&format!("{}/new.txt", text.replacen(":/", "://", 1).replace("dewim-cli", "DEWIM-cli"))), file(dir.join("new.txt"), None, None));

        // A file that isn't there keeps its own letters, in the folder that is.
        assert_eq!(one(r"SOME folder\New.TXT:2"), file(dir.join("Some Folder/New.TXT"), Some(2), None));
        assert_eq!(one(r"SOME folder\*.txt"), file(dir.join("Some Folder/*.txt"), None, None));
        // On another computer, whose name and share stay as typed.
        assert_eq!(one(r"\\127.0.0.1\no-such-share\x.txt:4"), file("//127.0.0.1/no-such-share/x.txt", Some(4), None));

        // One folder, written in several ways. The last one is what "…\Some Folder\" in quotes becomes.
        let quoted = format!("{}\"", back.rsplit_once('\\').unwrap().0);
        let both = run(&["some folder", r"SOME FOLDER\", &quoted]).unwrap();
        assert_eq!(both.folder, Some(os::path_text(&dir.join("Some Folder"))));
        // The short form of a name, on drives that have them.
        let short = dir.join("SOMEFO~1");
        if short.exists() {
            assert_eq!(run(&[short.to_str().unwrap()]).unwrap().folder, both.folder);
        }
        // A link keeps its own name, in the letters it has.
        crate::files::link(dir.join("Some Folder"), dir.join("Link"));
        assert_eq!(run(&["link"]).unwrap().folder, Some(os::path_text(&dir.join("Link"))));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_options() {
        let top = Path::new(if cfg!(windows) { "C:/" } else { "/" });
        let run = |args: &[&str]| parse(args.iter().map(OsString::from), top);
        assert!(run(&["--help"]).unwrap().print.unwrap().contains("Usage"));
        assert_eq!(run(&["-V"]).unwrap().print.unwrap(), concat!("dewim ", env!("CARGO_PKG_VERSION"), "\n"));
        assert!(run(&["-n"]).unwrap().new_window);
        assert!(run(&["--nope"]).is_err());
        assert_eq!(run(&["--", "--nope"]).unwrap().open.files, [file(top.join("--nope"), None, None)]);
    }

    fn wanted(name: &str) -> Open {
        Open { folder: Some("/tmp".into()), files: vec![file(name, Some(3), None)] }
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

    #[cfg(windows)]
    mod one_window {
        use super::*;
        use std::{
            fs::File,
            process::{Child, Stdio},
            thread,
            time::{Duration, Instant},
        };

        const WAIT: Duration = Duration::from_secs(10);

        fn name(test: &str) -> String {
            format!("{}-{test}-{}", pipe::name().unwrap(), std::process::id())
        }

        fn connect(name: &str) -> io::Result<File> {
            File::options().read(true).write(true).open(name)
        }

        /// Not a test by itself: the second process of the tests below.
        #[test]
        fn helper() {
            let (Some(dir), Ok(name)) = (env::var_os("DEWIM_TEST_DIR").map(PathBuf::from), env::var("DEWIM_TEST_PIPE")) else { return };
            let listener = pipe::hand_over(&name, &wanted("C:/from child é.txt"), |_| true).unwrap();
            fs::write(dir.join("result"), if listener.is_some() { "listening" } else { "sent" }).unwrap();
            if listener.is_some() {
                thread::sleep(WAIT * 3); // until the test kills it
            }
        }

        fn spawn(dir: &Path, name: &str) -> Child {
            os::command(env::current_exe().unwrap())
                .args(["--exact", "cli::tests::one_window::helper"])
                .env("DEWIM_TEST_DIR", dir)
                .env("DEWIM_TEST_PIPE", name)
                .stdout(Stdio::null())
                .spawn()
                .unwrap()
        }

        #[test]
        fn a_second_process_hands_its_files_over() {
            let (dir, name) = (temp("two"), name("two"));
            let (tx, rx) = mpsc::channel();
            let listener = pipe::hand_over(&name, &Open::default(), move |open| tx.send(open).is_ok()).unwrap();
            assert!(listener.is_some());

            // Someone who connects and says nothing useful must not break it.
            for text in ["", "[1]\n", "no end"] {
                let end = Instant::now() + WAIT;
                let mut pipe = loop {
                    match connect(&name) {
                        Ok(pipe) => break pipe,
                        Err(e) => assert!(Instant::now() < end, "{e}"),
                    }
                    thread::sleep(Duration::from_millis(10));
                };
                pipe.write_all(text.as_bytes()).unwrap();
            }

            assert!(spawn(&dir, &name).wait().unwrap().success());
            assert_eq!(fs::read_to_string(dir.join("result")).unwrap(), "sent");
            assert_eq!(rx.recv_timeout(WAIT).unwrap(), wanted("C:/from child é.txt"));
            // Much more than the pipe holds at a time.
            let many = Open { folder: None, files: (0..5000).map(|n| file(format!("C:/a folder/file {n}"), Some(n), None)).collect() };
            assert!(pipe::hand_over(&name, &many, |_| true).unwrap().is_none());
            assert_eq!(rx.recv_timeout(WAIT).unwrap(), many);

            // The name is free as soon as the window closes, and the next one takes it.
            drop(listener);
            assert!(connect(&name).is_err());
            assert!(pipe::hand_over(&name, &Open::default(), |_| true).unwrap().is_some());
            fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn a_killed_window_leaves_no_trouble() {
            let (dir, name) = (temp("killed"), name("killed"));
            let mut child = spawn(&dir, &name);
            let start = Instant::now();
            while !fs::read_to_string(dir.join("result")).is_ok_and(|r| r == "listening") {
                assert!(start.elapsed() < WAIT, "timed out");
                thread::sleep(Duration::from_millis(20));
            }
            assert!(pipe::hand_over(&name, &wanted("C:/x"), |_| true).unwrap().is_none());
            child.kill().unwrap();
            child.wait().unwrap();
            assert!(pipe::hand_over(&name, &wanted("C:/x"), |_| true).unwrap().is_some());
            fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn many_starts_at_once_give_one_window() {
            let name = name("race");
            let starts: Vec<_> = (0..12)
                .map(|_| {
                    let name = name.clone();
                    thread::spawn(move || pipe::hand_over(&name, &wanted("C:/z"), |_| true).unwrap())
                })
                .collect();
            // All of them are kept until the end, so the one window stays open.
            let all: Vec<_> = starts.into_iter().map(|t| t.join().unwrap()).collect();
            assert_eq!(all.iter().filter(|listener| listener.is_some()).count(), 1);
        }

        #[test]
        fn a_window_that_refuses_or_hangs_or_is_not_ours_is_an_error() {
            let busy = name("refuse");
            let listener = pipe::hand_over(&busy, &Open::default(), |_| false).unwrap();
            assert!(listener.is_some() && pipe::hand_over(&busy, &wanted("C:/x"), |_| true).is_err());

            // It takes the message and never answers: the second start gives up after 3 seconds.
            let hangs = name("hang");
            let (tx, rx) = mpsc::channel::<()>();
            let listener = pipe::hand_over(&hangs, &Open::default(), move |_| rx.recv_timeout(WAIT).is_ok()).unwrap();
            let start = Instant::now();
            assert!(listener.is_some() && pipe::hand_over(&hangs, &wanted("C:/x"), |_| true).is_err());
            assert!(start.elapsed() >= Duration::from_secs(2) && start.elapsed() < WAIT);
            drop(tx);

            // A pipe with the right name that belongs to someone else, as far as this user may make one.
            let other = name("other");
            if pipe::owned_by_administrators(&other, || assert!(pipe::hand_over(&other, &wanted("C:/x"), |_| true).is_err())).is_err() {
                println!("this user is no administrator, so the owner isn't tested");
            }
        }
    }

    #[cfg(unix)]
    mod one_window {
        use super::*;
        use std::{
            os::unix::{fs::PermissionsExt, net::{UnixListener, UnixStream}},
            process::{Child, Stdio},
            thread,
            time::{Duration, Instant},
        };

        const WAIT: Duration = Duration::from_secs(10);

        fn private(name: &str) -> PathBuf {
            let dir = temp(name);
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
            dir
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
            crate::os::command(env::current_exe().unwrap())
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
    }
}
