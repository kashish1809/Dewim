//! What differs between Linux and Windows, in one place: programs and their processes, the
//! user's folders, private files, and how paths are written. The rest of the crate uses this
//! instead of asking which system it runs on, unless the whole job differs, as in pty.rs.

use std::{
    env,
    ffi::OsStr,
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
    process::Command,
};

// ---------- Paths ----------

/// A path as text for the page, and in files that other systems read too: with `/` between the
/// names, also on Windows, where both work. The page only ever sees paths written like this.
pub fn path_text(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) { with_slashes(&text) } else { text.into_owned() }
}

/// `C:\a\b` as `C:/a/b`. What Windows calls a verbatim path, `\\?\C:\a`, is `C:/a` too.
#[cfg_attr(not(windows), allow(dead_code))]
fn with_slashes(text: &str) -> String {
    let plain = match text.strip_prefix(r"\\?\") {
        Some(share) if share.starts_with(r"UNC\") => format!(r"\\{}", &share[4..]),
        Some(rest) => rest.to_owned(),
        None => text.to_owned(),
    };
    plain.replace('\\', "/")
}

/// The real path of something that exists, links and all. Unlike `fs::canonicalize` it never
/// gives the `\\?\` form on Windows, which many programs don't take and which equals no other path.
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    let real = fs::canonicalize(path)?;
    if cfg!(windows) { Ok(PathBuf::from(path_text(&real))) } else { Ok(real) }
}

/// Where output goes that nobody wants, as a path for other programs.
pub const NOWHERE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

// ---------- The user's folders ----------

fn absolute(variable: &str) -> Option<PathBuf> {
    env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute())
}

pub fn home() -> Option<PathBuf> {
    absolute("HOME").or_else(|| if cfg!(windows) { absolute("USERPROFILE") } else { None })
}

/// One of the user's base folders: from its XDG variable, which counts on every system, or else
/// its usual place. That is `usual` in the home folder, such as ".config", and on Windows
/// AppData\Roaming for settings and AppData\Local for the rest.
pub fn folder(variable: &str, usual: &str) -> Option<PathBuf> {
    absolute(variable).or_else(|| match usual {
        ".config" if cfg!(windows) => absolute("APPDATA"),
        ".cache" | ".local/state" | ".local/share" if cfg!(windows) => absolute("LOCALAPPDATA"),
        _ => home().map(|h| h.join(usual)),
    })
}

/// Dewim's own folder in one of these. On Windows its installer puts the program into
/// AppData\Local\Dewim, which would be the same folder, as capitals don't count there.
pub fn own_folder(variable: &str, usual: &str) -> Option<PathBuf> {
    let beside_program = cfg!(windows) && usual != ".config" && absolute(variable).is_none();
    folder(variable, usual).map(|f| f.join(if beside_program { "dewim-data" } else { "dewim" }))
}

// ---------- Programs ----------

/// The folders in PATH, and those that are often missing from it when Dewim is started from the desktop.
pub fn search_path() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = env::var_os("PATH").map(|p| env::split_paths(&p).collect()).unwrap_or_default();
    // An empty or relative one means the current folder, which may be a stranger's repository with
    // an rg.exe of its own. A PATH that ends in a semicolon has one, as many do on Windows.
    dirs.retain(|d| d.is_absolute());
    let more: &[&str] = if cfg!(windows) {
        &[".local/bin", ".cargo/bin", "go/bin", "AppData/Roaming/npm", "scoop/shims", "AppData/Local/Microsoft/WinGet/Links"]
    } else {
        &[".local/bin", ".cargo/bin", "go/bin", ".npm-global/bin"]
    };
    dirs.extend(home().iter().flat_map(|h| more.iter().map(|d| h.join(d))));
    dirs
}

/// A program by name in these folders. On Windows its file has an ending, such as .exe or .cmd.
pub fn find_in(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().flat_map(|d| names(name).into_iter().map(move |n| d.join(n))).find(|p| is_program(p))
}

/// A program by name, in `search_path`.
pub fn find(name: &str) -> Option<PathBuf> {
    find_in(name, &search_path())
}

/// The file names a program may have.
fn names(name: &str) -> Vec<String> {
    if !cfg!(windows) || Path::new(name).extension().is_some_and(|e| ["exe", "cmd", "bat", "com"].iter().any(|x| e.eq_ignore_ascii_case(x))) {
        return vec![name.to_owned()];
    }
    // Not PATHEXT: that also has scripts, which a program can't start.
    ["exe", "cmd", "bat", "com"].iter().map(|e| format!("{name}.{e}")).collect()
}

pub fn is_program(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    // Not what a link leads to: the ones that the Store makes for its programs can only be started.
    #[cfg(not(unix))]
    fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir())
}

/// A command that opens no console window on Windows, where every console program started by one
/// with a window would. A plain name is also found there when it is a script, such as npm.cmd.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[cfg(windows)]
    {
        let program = program.as_ref();
        let plain = program.to_str().filter(|n| !n.contains(['/', '\\', ':']));
        let mut cmd = Command::new(plain.and_then(find).map_or_else(|| program.to_owned(), Into::into));
        cmd.quiet();
        cmd
    }
    #[cfg(not(windows))]
    Command::new(program)
}

/// What Dewim sets on the programs it starts.
pub trait Start {
    /// Open no console window on Windows.
    fn quiet(&mut self) -> &mut Self;
    /// Run in a group of its own, so that `kill_tree` ends everything it starts too, and a
    /// Ctrl+C in the terminal that started Dewim doesn't reach it. Implies `quiet`.
    fn own_group(&mut self) -> &mut Self;
}

impl Start for Command {
    fn quiet(&mut self) -> &mut Self {
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(self, NO_WINDOW);
        self
    }

    fn own_group(&mut self) -> &mut Self {
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(self, 0);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(self, NO_WINDOW | NEW_GROUP);
        self
    }
}

#[cfg(windows)]
const NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const NEW_GROUP: u32 = 0x0000_0200;

/// End a program that was started with `own_group`, and all it started. Only for one that
/// hasn't been waited for yet: after that its number may belong to another program.
pub fn kill_tree(pid: u32) {
    #[cfg(unix)]
    {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: plain system call, on the process group made for that program, which isn't reaped yet.
        unsafe { kill(-(pid as i32), 9) };
    }
    #[cfg(windows)]
    {
        // It knows who started whom. Its folder is written out, so nothing in PATH takes its place.
        let system = absolute("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let null = std::process::Stdio::null;
        let _ = Command::new(system.join(r"System32\taskkill.exe"))
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(null()).stdout(null()).stderr(null())
            .quiet()
            .status();
    }
}

/// Ask a program that was started with `own_group`, and all it started, to end. Windows has no
/// way to ask a program without a window, so there this ends them. The same rule as for `kill_tree`.
pub fn end_tree(pid: u32) {
    #[cfg(unix)]
    {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: as in `kill_tree`.
        unsafe { kill(-(pid as i32), 15) };
    }
    #[cfg(windows)]
    kill_tree(pid);
}

/// How to install a program: the package's name for pacman, and its id for winget.
pub fn install(arch: &str, windows: &str) -> String {
    if cfg!(windows) { format!("winget install {windows}") } else { format!("sudo pacman -S --needed {arch}") }
}

// ---------- Files only the user may read ----------

/// Make a folder, and those above it, that only the user can open. On Windows the folders in the
/// user's profile are private already.
pub fn private_dir(path: &Path) -> io::Result<()> {
    let mut new = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut new, 0o700);
    new.recursive(true).create(path)
}

/// The same for one new folder. It fails when something is there already, which someone else may have put there.
pub fn new_private_dir(path: &Path) -> io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut new = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut new, 0o700);
    new.create(path)
}

/// Tells a file from another one that took its name.
pub fn file_id(m: &fs::Metadata) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (m.dev(), m.ino())
    }
    #[cfg(windows)]
    (std::os::windows::fs::MetadataExt::creation_time(m), 0)
}

/// Files that these options create are for the user alone.
pub fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_paths_are_written_with_slashes() {
        for (path, wanted) in [
            (r"C:\Users\me\a b.txt", "C:/Users/me/a b.txt"),
            (r"C:/Users/me\notes", "C:/Users/me/notes"),
            (r"\\?\C:\Users\me", "C:/Users/me"),
            (r"\\?\UNC\server\share\x", "//server/share/x"),
            (r"\\server\share", "//server/share"),
        ] {
            assert_eq!(with_slashes(path), wanted);
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_path_keeps_its_backslashes_on_linux() {
        assert_eq!(path_text(Path::new(r"/tmp/a\b")), r"/tmp/a\b");
    }

    #[test]
    fn finds_programs_and_ends_all_they_started() {
        assert!(find("git").is_some());
        assert!(find("no-such-program").is_none());
        let sleep: &[&str] = if cfg!(windows) { &["cmd", "/C", "ping -n 30 127.0.0.1"] } else { &["sh", "-c", "sleep 30; true"] };
        let mut child = command(sleep[0]).args(&sleep[1..]).stdout(std::process::Stdio::piped()).own_group().spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let begin = std::time::Instant::now();
        kill_tree(child.id());
        // The pipe closes only when the program it started is gone too.
        let mut out = vec![];
        io::Read::read_to_end(child.stdout.as_mut().unwrap(), &mut out).unwrap();
        assert!(!child.wait().unwrap().success());
        assert!(begin.elapsed().as_secs() < 10);
    }

    #[test]
    fn a_private_folder_can_be_made_twice() {
        let dir = env::temp_dir().join(format!("dewim-os-{}", std::process::id()));
        private_dir(&dir.join("a/b")).unwrap();
        private_dir(&dir.join("a/b")).unwrap();
        private(OpenOptions::new().create(true).append(true)).open(dir.join("a/b/c")).unwrap();
        #[cfg(unix)]
        for (path, mode) in [("a/b", 0o700), ("a/b/c", 0o600)] {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(dir.join(path)).unwrap().permissions().mode() & 0o777, mode);
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
