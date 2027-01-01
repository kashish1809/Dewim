//! Folders on another computer, through the user's own `ssh` and `sshfs`.
//!
//! The other computer's files are mounted below $XDG_RUNTIME_DIR/dewim/ssh/<host>/fs,
//! from its `/`, so every path there has one fixed place here and all file features
//! work unchanged. Programs run over there: `Place::wrap` turns a command into the
//! same command through ssh. Everything shares one connection (ssh's ControlMaster),
//! which the user signs in to in a terminal when keys aren't enough, so Dewim never
//! sees a password.

mod config;
mod monitor;
pub(crate) mod shell;

use crate::{desktop_app, emit, git, os, Json, Res};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fmt,
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        mpsc, Arc, Condvar, Mutex, MutexGuard, OnceLock,
    },
    thread,
    time::Duration,
};

/// Commands at work at once on one connection. Servers allow 10 sessions by
/// default, and terminals, files and the watcher need some too.
const TURNS: usize = 4;
/// More unanswered requests than this mean the other computer hangs.
const MAX_BUSY: usize = 64;
const RESTART: &str = "Reconnect with the button at the bottom left.";

static CONNS: Mutex<BTreeMap<String, Arc<Conn>>> = Mutex::new(BTreeMap::new());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "hosts" => Ok(config::hosts(&os::home().ok_or("HOME is not set.")?).into()),
        "connect" => connect(a.str_arg("host")?),
        "disconnect" => {
            let host = Host::parse(a.str_arg("host")?)?.to_string();
            let conn = lock(&CONNS).get(&host).cloned();
            if let Some(conn) = conn {
                let _one = lock(&conn.connecting);
                conn.close();
                conn.tell("off", false);
            }
            Ok(Json::Null)
        }
        // What a crashed window left behind. Not awaited: a dead mount can take seconds.
        "clean" => {
            thread::spawn(clean);
            Ok(Json::Null)
        }
        _ => Err(format!("unknown command ssh.{cmd}")),
    }
}

pub fn shutdown() {
    let all: Vec<_> = lock(&CONNS).values().cloned().collect();
    let closing: Vec<_> = all.into_iter().map(|c| thread::spawn(move || c.close())).collect();
    closing.into_iter().for_each(|t| drop(t.join()));
}

// ---------- Hosts ----------

/// `[user@]name[:port]`, with only characters that neither ssh, a ProxyCommand
/// nor a path could take for anything else.
#[derive(Clone, Debug, PartialEq)]
pub struct Host {
    user: Option<String>,
    name: String,
    port: Option<u16>,
}

impl Host {
    pub fn parse(text: &str) -> Result<Host, String> {
        let bad = || format!("\"{text}\" isn't an address Dewim can use. Write it like box, me@example.com or me@example.com:2222.");
        let plain = |s: &str, more: &str| {
            s.starts_with(|c: char| c.is_alphanumeric() || c == '_') && s.chars().all(|c| c.is_alphanumeric() || more.contains(c))
        };
        let rest = text.trim();
        let (user, rest) = match rest.rsplit_once('@') {
            Some((user, rest)) => (Some(user.to_owned()), rest),
            None => (None, rest),
        };
        // An IPv6 address has colons itself, so it needs brackets.
        let (name, port) = match rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            Some((name, port)) if name.contains(':') && name.chars().all(|c| c.is_ascii_hexdigit() || ":.".contains(c)) => {
                (name, if port.is_empty() { None } else { Some(port.strip_prefix(':').ok_or_else(bad)?) })
            }
            Some(_) => return Err(bad()),
            None => {
                let (name, port) = rest.split_once(':').map_or((rest, None), |(n, p)| (n, Some(p)));
                if !plain(name, "._-") {
                    return Err(bad());
                }
                (name, port)
            }
        };
        let port = match port {
            Some(p) => Some(p.parse().ok().filter(|p| *p > 0).ok_or_else(bad)?),
            None => None,
        };
        // The address is also a folder's name.
        if user.as_ref().is_some_and(|u| !plain(u, "._-+@")) || text.len() > 200 {
            return Err(bad());
        }
        Ok(Host { user, name: name.to_owned(), port })
    }

    /// For sshfs, which takes the port on its own.
    fn target(&self) -> String {
        let name = if self.name.contains(':') { format!("[{}]", self.name) } else { self.name.clone() };
        self.user.as_ref().map_or(name.clone(), |u| format!("{u}@{name}"))
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.target())?;
        self.port.map_or(Ok(()), |p| write!(f, ":{p}"))
    }
}

/// Where the mounts go. The desktop makes $XDG_RUNTIME_DIR for this user alone.
fn base() -> Result<&'static Path, String> {
    if cfg!(windows) {
        return Err("There are no folders of other computers on Windows.".into()); // so every path is one of its own
    }
    static BASE: OnceLock<Option<PathBuf>> = OnceLock::new();
    let dir = BASE.get_or_init(|| {
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|d| d.is_absolute())?;
        Some(os::canonicalize(dir).ok()?.join("dewim/ssh"))
    });
    let dir = dir.as_deref().ok_or("XDG_RUNTIME_DIR isn't set, so Dewim has no private place for the files of another computer.")?;
    // sshfs would need these escaped twice.
    if !dir.to_str().is_some_and(|d| d.chars().all(|c| c.is_alphanumeric() || "/._-".contains(c))) {
        return Err(format!("Dewim can't use {} for the files of another computer, because of its name.", dir.display()));
    }
    Ok(dir)
}

// ---------- Paths ----------

/// A path on another computer, connected or not.
pub struct Place {
    pub host: String,
    /// As the other computer knows it.
    pub path: String,
}

/// Where a path here leads on another computer; None for this computer's own files. Looks at no disk.
pub fn locate(path: &str) -> Option<Place> {
    let rest = Path::new(path).strip_prefix(base().ok()?).ok()?;
    let mut parts = rest.iter();
    let host = parts.next()?.to_str()?.to_owned();
    if parts.next()? != "fs" {
        return None;
    }
    Some(Place { host, path: Path::new("/").join(parts.as_path()).to_string_lossy().into_owned() })
}

/// How the trust of a folder over there is kept: ssh://host/path.
pub fn address(path: &Path) -> Option<PathBuf> {
    locate(path.to_str()?).map(|p| format!("ssh://{}{}", p.host, p.path).into())
}

/// Features that would run the project's programs on this computer.
const LOCAL_ONLY: &[(&str, &str)] = &[
    ("lsp.start", "Language servers work"),
    ("debug.start", "Debugging works"),
    ("jupyter.start", "Running notebook cells works"),
    ("testing.find", "The test panel works"),
    ("testing.run", "The test panel works"),
    ("agent.command", "Coding agents work"),
    ("t3code.open", "T3 Code works"),
    ("t3code.ask", "T3 Code works"),
    ("plugins.run", "Programs of plugins work"),
    ("github.checkout", "Checking out a pull request works"),
];

/// Counts a request that may wait for the other computer.
pub struct Busy(Arc<Conn>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.busy.fetch_sub(1, SeqCst);
    }
}

/// Called before every command. Fails at once when its folder can't be reached,
/// so that no request hangs on a connection that is gone.
pub fn enter(cmd: &str, a: &Json) -> Result<Option<Busy>, String> {
    // Backups are here, and watching looks after itself.
    if ["ssh.", "recovery.", "watch."].iter().any(|m| cmd.starts_with(m)) {
        return Ok(None);
    }
    let Some(place) = ["root", "path", "cwd", "from", "to", "file", "folder", "tex", "pdf"].iter().find_map(|k| locate(a.get(k).as_str()?)) else { return Ok(None) };
    if let Some((_, what)) = LOCAL_ONLY.iter().find(|(c, _)| *c == cmd) {
        return Err(format!("{what} only in folders on this computer. A terminal here opens on {}.", place.host));
    }
    let conn = place.conn()?;
    if conn.busy.fetch_add(1, SeqCst) >= MAX_BUSY {
        conn.busy.fetch_sub(1, SeqCst);
        return Err(format!("{} isn't answering. Wait a moment and try again.", place.host));
    }
    Ok(Some(Busy(conn)))
}

/// Whether a file can be looked at without waiting for a connection that is gone.
pub fn reachable(path: &str) -> bool {
    locate(path).is_none_or(|p| p.conn().is_ok())
}

/// Leave watching a folder there to the connection. The files that this doesn't cover have to be looked at one by one.
pub fn watch(root: Option<&str>, files: Vec<PathBuf>) -> Vec<PathBuf> {
    if let Some(place) = root.and_then(locate) {
        if let Ok(conn) = place.conn() {
            conn.watch(Some(place.path));
        }
    }
    files.into_iter().filter(|f| {
        let Some(place) = f.to_str().and_then(locate) else { return true };
        !place.conn().is_ok_and(|c| lock(&c.state).root.as_ref().is_some_and(|r| Path::new(&place.path).starts_with(r)))
    }).collect()
}

// ---------- Commands on the other computer ----------

/// A place in the queue of commands on a connection.
pub struct Turn(Arc<Conn>);

impl Drop for Turn {
    fn drop(&mut self) {
        *lock(&self.0.turns.0) += 1;
        self.0.turns.1.notify_one();
    }
}

impl Place {
    fn conn(&self) -> Result<Arc<Conn>, String> {
        let conn = lock(&CONNS).get(&self.host).cloned();
        conn.filter(|c| lock(&c.state).up).ok_or_else(|| format!("Dewim isn't connected to {}. {RESTART}", self.host))
    }

    /// The path here of a path there. What the other computer says must not lead out of its mount.
    pub fn local(&self, path: &str) -> String {
        let path = if climbs(path) { "" } else { path };
        base().map(|b| format!("{}{path}", mount_of(b, &self.host).display())).unwrap_or_default()
    }

    /// A command that runs over there, without a terminal. Paths in it are translated.
    pub fn wrap(&self, cmd: &Command) -> Result<(Command, Turn), String> {
        let conn = self.conn()?;
        let words: Vec<_> = std::iter::once(cmd.get_program()).chain(cmd.get_args()).map(|w| self.there(w)).collect();
        let env: Vec<_> = cmd.get_envs().filter_map(|(k, v)| Some((k.to_string_lossy().into_owned(), self.there(v?)))).collect();
        let script = script(cmd.get_current_dir().map(|d| self.there(d.as_os_str())).as_deref(), &words, &env);
        let mut out = conn.ssh(&["-T"]);
        out.args(["--", &conn.host.name, &shell::any_shell(&script)]);
        let mut free = lock(&conn.turns.0);
        while *free == 0 {
            free = conn.turns.1.wait(free).unwrap_or_else(|e| e.into_inner());
        }
        *free -= 1;
        drop(free);
        Ok((out, Turn(conn)))
    }

    /// Run a script of Dewim's own over there; `$1` and so on are `args`.
    pub fn run(&self, script: &str, args: &[&str], secs: u64) -> Result<Vec<u8>, String> {
        let (cmd, _turn) = self.wrap(os::command("sh").args(["-c", script, "sh"]).args(args))?;
        match git::run_program(cmd, b"", Duration::from_secs(secs), |_| {}).map_err(|e| e.to_string())? {
            Some(out) if out.status.success() => Ok(out.stdout),
            Some(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
            None => Err(format!("{} took too long to answer.", self.host)),
        }
    }

    /// A program in a terminal over there, or a shell when `words` is empty.
    pub fn terminal(&self, words: &[&str], env: &[(&str, &str)]) -> Result<Command, String> {
        let conn = self.conn()?;
        let translate = |w: &str| self.there(OsStr::new(w));
        let line = if words.is_empty() {
            // A shell in the home folder is better than none.
            shell::any_shell(&format!("cd -- {}; export COLORTERM=truecolor; exec \"${{SHELL:-/bin/sh}}\" -l", shell::quote(&self.path)))
        } else {
            let words: Vec<_> = words.iter().map(|w| translate(w)).collect();
            let env: Vec<_> = env.iter().map(|(k, v)| (k.to_string(), translate(v))).collect();
            shell::login_shell(&script(Some(&self.path), &words, &env))
        };
        let mut out = conn.ssh(&["-tt"]);
        out.args(["--", &conn.host.name, &line]).current_dir("/");
        Ok(out)
    }

    /// Whether ripgrep is installed over there.
    pub fn has_rg(&self) -> bool {
        self.conn().is_ok_and(|c| lock(&c.state).rg)
    }

    /// Text with the paths in it as the other computer knows them.
    fn there(&self, text: &OsStr) -> String {
        let mount = self.local("");
        let text = text.to_string_lossy().replace(&format!("{mount}/"), "/");
        if text == mount { "/".into() } else { text }
    }
}

/// Whether a path has a ".." in it.
pub(crate) fn climbs(path: &str) -> bool {
    path.split('/').any(|part| part == "..")
}

fn script(dir: Option<&str>, words: &[String], env: &[(String, String)]) -> String {
    let mut out = dir.map(|d| format!("cd -- {} && ", shell::quote(d))).unwrap_or_default();
    out += "exec";
    if !env.is_empty() {
        out += " env";
        env.iter().for_each(|(k, v)| out += &format!(" {}", shell::quote(&format!("{k}={v}"))));
    }
    words.iter().for_each(|w| out += &format!(" {}", shell::quote(w)));
    out
}

/// Move something to the trash of the other computer.
pub fn trash(place: &Place) -> Result<(), String> {
    const SCRIPT: &str = r#"
t="${XDG_DATA_HOME:-$HOME/.local/share}/Trash"
mkdir -p -- "$t/files" "$t/info" && chmod 700 "$t" || exit 1
n=$2 i=1
until (set -C; : >"$t/info/$n.trashinfo") 2>/dev/null; do
  i=$((i + 1)); n="$2.$i"
  [ "$i" -lt 1000 ] || { echo "The trash can't be written to." >&2; exit 1; }
done
printf '[Trash Info]\nPath=%s\nDeletionDate=%s\n' "$3" "$(date +%Y-%m-%dT%H:%M:%S)" >"$t/info/$n.trashinfo"
if [ -e "$t/files/$n" ] || ! mv -- "$1" "$t/files/$n"; then rm -f -- "$t/info/$n.trashinfo"; exit 1; fi"#;
    let name = Path::new(&place.path).file_name().and_then(OsStr::to_str).ok_or("bad file name")?;
    // Room for the number and ".trashinfo" in the 255 bytes of a name.
    let short: String = name.char_indices().take_while(|(i, c)| i + c.len_utf8() <= 230).map(|(_, c)| c).collect();
    place.run(SCRIPT, &[&place.path, &short, &crate::files::percent(place.path.as_bytes())], 60)
        .map(|_| ())
        .map_err(|e| format!("Can't move this to the trash on {}: {e}", place.host))
}

// ---------- Connections ----------

#[derive(Default)]
struct State {
    up: bool,
    /// Signed in without a question, so Dewim may also reconnect by itself.
    keys: bool,
    home: String,
    rg: bool,
    /// The folder that is watched.
    root: Option<String>,
    /// Ends the current watcher.
    stop: Arc<AtomicBool>,
    /// Shared by every window that uses this host, so the last one can clear up.
    lease: Option<File>,
}

struct Conn {
    host: Host,
    mount: PathBuf,
    /// ssh's control socket. A socket's path must be short, so its name is a number.
    socket: PathBuf,
    state: Mutex<State>,
    connecting: Mutex<()>,
    turns: (Mutex<usize>, Condvar),
    busy: AtomicUsize,
}

fn mount_of(base: &Path, host: &str) -> PathBuf {
    base.join(host).join("fs")
}

enum Refused {
    /// The user has to answer something first.
    SignIn(String),
    Other(String),
}

fn connect(host: &str) -> Res {
    if cfg!(windows) {
        return Err("Dewim can't open folders on another computer from Windows yet.".into()); // there is no sshfs
    }
    let host = Host::parse(host)?;
    let base = base()?;
    if desktop_app::find(&["ssh"]).is_none() || desktop_app::find(&["sshfs"]).is_none() || fusermount().is_none() {
        return Err("Opening a folder on another computer needs ssh and sshfs. Install them with: sudo pacman -S --needed openssh sshfs".into());
    }
    os::private_dir(base).map_err(|e| format!("Couldn't create {}: {e}", base.display()))?;
    let conn = lock(&CONNS).entry(host.to_string()).or_insert_with(|| Arc::new(Conn::new(base, host))).clone();
    let _one = lock(&conn.connecting);
    conn.open()
}

impl Conn {
    fn new(base: &Path, host: Host) -> Conn {
        let id = host.to_string().bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
        Conn {
            mount: mount_of(base, &host.to_string()),
            socket: base.join(format!(".{id:016x}")),
            host,
            state: Mutex::default(),
            connecting: Mutex::default(),
            turns: (Mutex::new(TURNS), Condvar::new()),
            busy: AtomicUsize::new(0),
        }
    }

    /// Connect, unless it is already. The caller holds `connecting`.
    fn open(self: &Arc<Conn>) -> Res {
        if !lock(&self.state).up {
            // One window at a time, or two would mount the same files.
            let setup = self.lock_file("setup")?;
            setup.lock().map_err(|e| e.to_string())?;
            let lease = self.lock_file("lock")?;
            lease.lock_shared().map_err(|e| e.to_string())?;
            let alone = !self.has_master();
            let (home, rg) = match self.hello() {
                Ok(facts) => facts,
                Err(Refused::SignIn(why)) => return Ok(obj! { "signin" => self.sign_in(), "why" => why }),
                Err(Refused::Other(e)) => return Err(e),
            };
            if let Err(e) = self.mount() {
                self.leave(lease);
                return Err(e);
            }
            {
                let mut s = lock(&self.state);
                (s.up, s.home, s.rg, s.lease) = (true, home, rg, Some(lease));
                s.keys |= alone;
            }
            let root = lock(&self.state).root.take();
            self.watch(root);
            self.tell("up", false);
        }
        Ok(obj! { "mount" => self.mount.to_string_lossy().into_owned(), "home" => &lock(&self.state).home })
    }

    fn tell(&self, state: &str, retrying: bool) {
        emit("ssh-state", &obj! { "host" => self.host.to_string(), "state" => state, "retrying" => retrying });
    }

    fn lock_file(&self, kind: &str) -> Result<File, String> {
        File::options().create(true).truncate(false).write(true).open(self.socket.with_extension(kind)).map_err(|e| e.to_string())
    }

    /// Options for every ssh. StrictHostKeyChecking stays as the user has it.
    fn options(&self, master: &str) -> Vec<String> {
        let mut out = vec![format!("-oControlPath={}", self.socket.display()), format!("-oControlMaster={master}")];
        // Two missed answers in a row are a lost connection. A RemoteCommand would take the place of ours.
        out.extend(["-oServerAliveInterval=5", "-oServerAliveCountMax=2", "-oConnectTimeout=10", "-oRemoteCommand=none"].map(String::from));
        out
    }

    fn target(&self) -> Vec<String> {
        let mut out = vec![];
        out.extend(self.host.port.map(|p| format!("-p{p}")));
        out.extend(self.host.user.as_ref().map(|u| format!("-l{u}")));
        out
    }

    /// ssh over the shared connection. It never asks anything.
    fn ssh(&self, options: &[&str]) -> Command {
        let mut cmd = os::command("ssh");
        cmd.args(self.options("no")).args(self.target()).args(["-oBatchMode=yes", "-oLogLevel=ERROR", "-oClearAllForwardings=yes"]).args(options);
        cmd.env("SSH_ASKPASS_REQUIRE", "never");
        cmd
    }

    fn has_master(&self) -> bool {
        let mut cmd = self.ssh(&["-O", "check", "--"]);
        cmd.arg(&self.host.name);
        matches!(git::run_program(cmd, b"", Duration::from_secs(5), |_| {}), Ok(Some(out)) if out.status.success())
    }

    /// The command that signs in, for a terminal. The connection stays when it ends.
    fn sign_in(&self) -> Vec<String> {
        let mut cmd = vec!["ssh".to_owned()];
        cmd.extend(self.options("auto"));
        cmd.push("-oControlPersist=60".into());
        cmd.extend(self.target());
        cmd.extend(["-T", "--", &self.host.name, "true"].map(String::from));
        cmd
    }

    /// Start the shared connection if there is none, and look around: the home folder, and whether there is ripgrep.
    fn hello(&self) -> Result<(String, bool), Refused> {
        const LOOK: &str = "printf '\\ndewim-home=%s\\n' \"$HOME\"; if command -v rg >/dev/null 2>&1; then echo dewim-rg; fi";
        let host = &self.host;
        let mut cmd = os::command("ssh");
        // It ends by itself a minute after the last use, should Dewim crash.
        cmd.args(self.options("auto")).args(["-oControlPersist=60", "-oBatchMode=yes", "-oLogLevel=ERROR"]).args(self.target());
        cmd.args(["-T", "--", &host.name, &shell::any_shell(LOOK)]).env("SSH_ASKPASS_REQUIRE", "never").current_dir("/");
        let out = git::run_program(cmd, b"", Duration::from_secs(25), |_| {}).map_err(|e| Refused::Other(format!("Couldn't start ssh: {e}")))?;
        // A computer in between may be asking something.
        let Some(out) = out else { return Err(Refused::SignIn(format!("{host} didn't answer in time."))) };
        let said = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        if !out.status.success() {
            let asks = ["Permission denied", "Host key verification failed", "HOST IDENTIFICATION HAS CHANGED", "Too many authentication failures"];
            return Err(if out.status.code() == Some(255) && asks.iter().any(|a| said.contains(a)) {
                Refused::SignIn(said)
            } else {
                Refused::Other(format!("Couldn't connect to {host}: {}", if said.is_empty() { "ssh gave no reason." } else { &said }))
            });
        }
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let home = text.lines().find_map(|l| l.strip_prefix("dewim-home=")).filter(|h| h.starts_with('/') && !climbs(h));
        let home = home.ok_or_else(|| Refused::Other(format!("{host} doesn't run commands over ssh, so Dewim can't open folders there.")))?;
        Ok((home.to_owned(), text.lines().any(|l| l == "dewim-rg")))
    }

    fn mount(&self) -> Result<(), String> {
        if mounted(&self.mount) {
            // sshfs finds the new connection by itself, unless it has given up.
            if answers(&self.mount) {
                return Ok(());
            }
            unmount(&self.mount);
        }
        let fail = |e: String| format!("Couldn't show the files of {}: {e}", self.host);
        os::private_dir(&self.mount).map_err(|e| fail(e.to_string()))?;
        let mut ssh = vec!["ssh".to_owned()];
        ssh.extend(self.options("no"));
        ssh.extend(["-oBatchMode=yes", "-oLogLevel=ERROR"].map(String::from));
        let mut cmd = os::command("sshfs");
        // A short cache, or changes made over there would show up late.
        cmd.args(["-o", "reconnect,transform_symlinks,idmap=user,dcache_timeout=1", "-o", &format!("ssh_command={}", ssh.join(" "))]);
        if let Some(port) = self.host.port {
            cmd.args(["-p", &port.to_string()]);
        }
        cmd.arg(format!("{}:/", self.host.target())).arg(&self.mount).env("SSH_ASKPASS_REQUIRE", "never").current_dir("/");
        let out = git::run_program(cmd, b"", Duration::from_secs(30), |_| {}).map_err(|e| fail(e.to_string()))?;
        let result = match out {
            Some(out) if out.status.success() && mounted(&self.mount) => return Ok(()),
            Some(out) if out.status.success() => fail("sshfs ended without an error.".into()),
            Some(out) => fail(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
            None => fail("sshfs took too long.".into()),
        };
        unmount(&self.mount);
        Err(result)
    }

    /// Watch a folder over there, and whether the connection still lives.
    fn watch(self: &Arc<Conn>, root: Option<String>) {
        let mut s = lock(&self.state);
        if s.root.is_some() && s.root == root {
            return;
        }
        s.stop.store(true, SeqCst);
        s.stop = Arc::default();
        s.root = root.clone();
        let (conn, stop) = (self.clone(), s.stop.clone());
        thread::spawn(move || monitor::run(&conn, &stop, root.as_deref()));
    }

    /// The connection is gone. Ends what still waits for it. False when that is known already.
    fn lose(&self, stop: &AtomicBool) -> bool {
        {
            let mut s = lock(&self.state);
            if stop.load(SeqCst) || !s.up {
                return false;
            }
            s.up = false;
            s.lease = None;
        }
        // Ends the hanging sessions too, sshfs's among them, so that waiting requests fail.
        self.end_master();
        true
    }

    fn end_master(&self) {
        let mut cmd = self.ssh(&["-O", "exit", "--"]);
        cmd.arg(&self.host.name);
        let _ = git::run_program(cmd, b"", Duration::from_secs(3), |_| {});
    }

    /// Disconnect, also when the connection was lost before.
    fn close(&self) {
        let lease = {
            let mut s = lock(&self.state);
            s.stop.store(true, SeqCst);
            s.up = false;
            s.lease.take()
        };
        if let Some(lease) = lease.or_else(|| self.lock_file("lock").ok()) {
            self.leave(lease);
        }
    }

    /// Unmount and end the connection, unless another window uses them.
    fn leave(&self, lease: File) {
        let _ = lease.unlock();
        if lease.try_lock().is_ok() {
            unmount(&self.mount);
            self.end_master();
        }
    }
}

/// Clear up after windows that crashed. Those that still run hold their lock.
fn clean() {
    let Ok(base) = base() else { return };
    for entry in fs::read_dir(base).into_iter().flatten().flatten() {
        let Some(host) = entry.file_name().to_str().filter(|n| !n.starts_with('.')).and_then(|n| Host::parse(n).ok()) else { continue };
        let conn = Conn::new(base, host);
        if let Ok(lease) = conn.lock_file("lock") {
            conn.leave(lease);
        }
    }
}

fn fusermount() -> Option<PathBuf> {
    desktop_app::find(&["fusermount3", "fusermount"])
}

/// Asks the kernel, not the mount, which may hang.
fn mounted(dir: &Path) -> bool {
    let list = fs::read("/proc/self/mountinfo").unwrap_or_default();
    String::from_utf8_lossy(&list).lines().any(|l| l.split(' ').nth(4).is_some_and(|p| Path::new(p) == dir))
}

/// Whether the mount works, without waiting for ever.
fn answers(dir: &Path) -> bool {
    let (tx, rx) = mpsc::channel();
    let dir = dir.to_owned();
    thread::spawn(move || tx.send(fs::read_dir(dir).is_ok()));
    rx.recv_timeout(Duration::from_secs(15)).unwrap_or(false)
}

fn unmount(dir: &Path) {
    // Lazily if a program still uses it. Only empty folders are ever removed.
    for option in ["-u", "-uz"] {
        if !mounted(dir) {
            break;
        }
        let Some(program) = fusermount() else { return };
        let mut cmd = os::command(program);
        cmd.arg(option).arg(dir).current_dir("/");
        let _ = git::run_program(cmd, b"", Duration::from_secs(5), |_| {});
    }
    if !mounted(dir) && fs::remove_dir(dir).is_ok() {
        let _ = dir.parent().map(fs::remove_dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_only_plain_addresses() {
        let same = ["box", "me@box", "me@box.example.com:2222", "büro", "a_b-c", "me@corp.com@box", "[::1]", "me@[fe80::1]:22", "10.0.0.1:1"];
        for text in same {
            assert_eq!(Host::parse(text).unwrap().to_string(), text);
        }
        assert_eq!(Host::parse(" me@box:022 ").unwrap(), Host { user: Some("me".into()), name: "box".into(), port: Some(22) });
        for bad in [
            "", "-oProxyCommand=x", "-l@box", "me@-box", "a b", "box;id", "$(id)", "`id`@box", "me'@box", "box:", "box:x", "box:0", "box:99999", "::1", "[box]", "[::1]x",
            "@box", "me@", ".", "..", "../x", "a/b", "box:22:22", "a\nb", "%h", "box,b", "\\a", "[::1", "[-::1]",
        ] {
            assert!(Host::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn words_and_folders_are_quoted() {
        let env = [("A".to_owned(), "it's".to_owned())];
        assert_eq!(script(Some("/a b"), &["git".into(), "-x".into()], &env), r"cd -- '/a b' && exec env 'A=it'\''s' 'git' '-x'");
        assert_eq!(script(None, &["$(id)".into()], &[]), "exec '$(id)'");
    }

    #[test]
    fn answers_stay_in_the_mount() {
        assert!(climbs("/a/../../etc") && climbs("..") && !climbs("/a/..b/c.."));
    }

    #[cfg(windows)]
    #[test]
    fn every_folder_is_here_on_windows() {
        for path in ["C:/x", r"C:\x", "//host/share/x", "/run/user/1000/dewim/ssh/box/fs/home", ""] {
            assert!(locate(path).is_none() && reachable(path) && address(Path::new(path)).is_none());
            assert!(enter("git.status", &obj! { "root" => path }).unwrap().is_none());
        }
        assert_eq!(watch(Some("C:/x"), vec!["C:/x/a".into()]), [PathBuf::from("C:/x/a")]);
        assert!(handle("connect", &obj! { "host" => "me@box" }).unwrap_err().contains("Windows"));
        assert!(handle("disconnect", &obj! { "host" => "me@box" }).is_ok() && handle("clean", &Json::Null).is_ok());
        shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn folders_that_are_not_mounted() {
        assert!(!mounted(Path::new("/no/such")) && mounted(Path::new("/proc")));
        let dir = std::env::temp_dir().join(format!("dewim-mount-{}/fs", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("kept"), "").unwrap();
        unmount(&dir); // not a mount, and not empty: nothing is lost
        assert!(dir.join("kept").exists());
        fs::remove_file(dir.join("kept")).unwrap();
        unmount(&dir);
        assert!(!dir.parent().unwrap().exists());
    }
}
