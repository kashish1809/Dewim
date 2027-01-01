//! Terminals: runs a shell on a pseudo-terminal (pty), which Windows calls a pseudo console.

use crate::{Json, Res};

#[cfg(any(target_os = "linux", windows))]
pub use shared::{handle, shutdown};

#[cfg(not(any(target_os = "linux", windows)))]
pub fn handle(_cmd: &str, _args: &Json) -> Res {
    Err("The terminal only works on Linux and Windows.".into())
}
#[cfg(not(any(target_os = "linux", windows)))]
pub fn shutdown() {}

/// Take the text out of `buf`, leaving a character that is still incomplete.
#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
fn take_utf8(buf: &mut Vec<u8>) -> String {
    // A character has at most 4 bytes, so only the last 3 can be unfinished.
    let mut keep = 0;
    for back in 1..=buf.len().min(3) {
        let b = buf[buf.len() - back];
        if b >= 0xc0 {
            let len = if b >= 0xf0 { 4 } else if b >= 0xe0 { 3 } else { 2 };
            if len > back {
                keep = back;
            }
            break;
        }
        if b < 0x80 {
            break;
        }
    }
    let rest = buf.split_off(buf.len() - keep);
    let text = String::from_utf8_lossy(buf).into_owned();
    *buf = rest;
    text
}

/// What is the same on both systems: the list of terminals, the commands, and how output is sent.
/// The module of each system has `open`, which starts a program, and `Tty`, its part of a terminal.
#[cfg(any(target_os = "linux", windows))]
mod shared {
    use super::*;
    #[cfg(not(test))]
    pub use crate::emit;
    #[cfg(test)]
    pub use super::tests::emit;
    #[cfg(target_os = "linux")]
    use super::linux::{open, Tty};
    #[cfg(windows)]
    use super::windows::{open, Tty};
    use std::{
        collections::HashMap,
        io::{ErrorKind, Read, Write},
        sync::{
            atomic::{AtomicI64, Ordering},
            Arc, Condvar, Mutex, MutexGuard,
        },
        thread,
        time::{Duration, Instant},
    };

    pub struct Pty {
        pub tty: Tty,
        /// Keeps the parts of a long write together.
        write: Mutex<()>,
        ended: Mutex<bool>,
        on_end: Condvar,
    }

    /// How long a program has to end by itself when its terminal is closed.
    pub const PATIENCE: Duration = Duration::from_secs(if cfg!(windows) { 2 } else { 1 });

    static PTYS: Mutex<Option<HashMap<i64, Arc<Pty>>>> = Mutex::new(None);
    static NEXT_ID: AtomicI64 = AtomicI64::new(1);

    pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn find(id: i64) -> Option<Arc<Pty>> {
        lock(&PTYS).as_ref()?.get(&id).cloned()
    }

    pub fn add(tty: Tty) -> (i64, Arc<Pty>) {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let pty = Arc::new(Pty { tty, write: Mutex::new(()), ended: Mutex::new(false), on_end: Condvar::new() });
        lock(&PTYS).get_or_insert_with(HashMap::new).insert(id, pty.clone());
        (id, pty)
    }

    pub fn remove(id: i64) {
        lock(&PTYS).as_mut().map(|m| m.remove(&id));
    }

    pub fn handle(cmd: &str, a: &Json) -> Res {
        match cmd {
            "open" => open(a),
            "write" => {
                let data = a.str_arg("data")?;
                let pty = find(a.int_arg("id")?).ok_or("This terminal has ended.")?;
                let _turn = lock(&pty.write);
                pty.tty.input().write_all(data.as_bytes()).map_err(|e| e.to_string())?;
                Ok(Json::Null)
            }
            "resize" => {
                let pty = find(a.int_arg("id")?).ok_or("This terminal has ended.")?;
                let (cols, rows) = size(a)?;
                pty.tty.resize(cols, rows).map_err(|e| e.to_string())?;
                Ok(Json::Null)
            }
            "close" => {
                if let Some(pty) = find(a.int_arg("id")?) {
                    pty.hang_up();
                    let finish = move || pty.finish(Instant::now() + PATIENCE);
                    // A program with windows uses all that time, so nobody waits for it there.
                    if cfg!(windows) { thread::spawn(finish); } else { finish(); }
                }
                Ok(Json::Null)
            }
            _ => Err(format!("unknown command pty.{cmd}")),
        }
    }

    pub fn shutdown() {
        let all: Vec<_> = lock(&PTYS).iter().flat_map(|m| m.values().cloned()).collect();
        all.iter().for_each(|p| p.hang_up());
        let end = Instant::now() + if cfg!(windows) { PATIENCE } else { Duration::from_millis(500) };
        all.iter().for_each(|p| p.finish(end));
        #[cfg(windows)]
        super::windows::finish(end + Duration::from_secs(1));
    }

    /// The columns and rows that the page asks for.
    pub fn size(a: &Json) -> Result<(u16, u16), String> {
        let size = |key| a.int_arg(key).map(|n| n.clamp(1, 10_000) as u16);
        Ok((size("cols")?, size("rows")?))
    }

    /// Send what a terminal prints, until `wait` says that nothing comes any more, or a read does.
    /// `ready` tells whether there is something to read right now.
    pub fn read_loop(id: i64, mut output: impl Read, mut wait: impl FnMut() -> bool, ready: impl Fn() -> bool) {
        let mut chunk = [0; 16 * 1024];
        let mut buf = vec![];
        let send = |text: String| {
            if !text.is_empty() {
                emit("pty-data", &obj! { "id" => id, "data" => text });
            }
        };
        while wait() {
            // Reads give at most 4 KB; join what is ready into one event.
            let mut open = true;
            while buf.len() < 64 * 1024 {
                match output.read(&mut chunk) {
                    Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    // EIO on Linux: every program has closed its end.
                    _ => { open = false; break }
                }
                if !ready() { break }
            }
            let full = buf.len() >= 64 * 1024;
            send(take_utf8(&mut buf));
            if !open { break }
            // Endless output (`yes`) must not bury the window under events.
            if full { thread::sleep(Duration::from_millis(5)) }
        }
        send(String::from_utf8_lossy(&buf).into_owned());
    }

    impl Pty {
        /// Say that the program has ended.
        pub fn set_ended(&self) {
            *lock(&self.ended) = true;
            self.on_end.notify_all();
        }

        /// Ask the program to end, unless it has: then its number may belong to another one.
        fn hang_up(&self) {
            let ended = lock(&self.ended);
            if !*ended { self.tty.hang_up() }
        }

        fn kill(&self) {
            let ended = lock(&self.ended);
            if !*ended { self.tty.kill() }
        }

        /// Wait for the shell to end; kill it if it hasn't by `end`.
        fn finish(&self, end: Instant) {
            let wait = |limit: Instant| {
                let left = limit.saturating_duration_since(Instant::now());
                let ended = lock(&self.ended);
                *self.on_end.wait_timeout_while(ended, left, |e| !*e).unwrap_or_else(|e| e.into_inner()).0
            };
            if !wait(end) {
                self.kill();
                wait(Instant::now() + Duration::from_secs(1));
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{shared::{add, emit, lock, read_loop, remove, size}, *};
    use std::{
        ffi::{c_char, c_int, c_ulong, CStr, OsStr},
        fs::{File, OpenOptions},
        io::{Error, ErrorKind},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{ffi::OsStrExt, fs::OpenOptionsExt, net::UnixStream, process::{CommandExt, ExitStatusExt}},
        },
        process::ExitStatus,
        sync::{Arc, Condvar, Mutex},
        thread,
        time::{Duration, Instant},
    };

    const O_RDWR: c_int = 2;
    const O_NOCTTY: c_int = 0o400;
    const O_CLOEXEC: c_int = 0o2000000;
    const TIOCSCTTY: c_ulong = 0x540e;
    const TIOCSWINSZ: c_ulong = 0x5414;
    const POLLIN: i16 = 1;
    const SIGHUP: c_int = 1;
    const SIGKILL: c_int = 9;

    #[repr(C)]
    struct WinSize { rows: u16, cols: u16, x: u16, y: u16 }
    #[repr(C)]
    struct PollFd { fd: c_int, events: i16, revents: i16 }

    extern "C" {
        fn posix_openpt(flags: c_int) -> c_int;
        fn grantpt(fd: c_int) -> c_int;
        fn unlockpt(fd: c_int) -> c_int;
        fn ptsname_r(fd: c_int, buf: *mut c_char, len: usize) -> c_int;
        fn setsid() -> c_int;
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        fn poll(fds: *mut PollFd, n: c_ulong, timeout: c_int) -> c_int;
        fn kill(pid: c_int, sig: c_int) -> c_int;
        fn tcgetpgrp(fd: c_int) -> c_int;
        fn wait4(pid: c_int, status: *mut c_int, options: c_int, usage: *mut RUsage) -> c_int;
    }

    /// struct rusage of 64-bit Linux.
    #[repr(C)]
    #[derive(Default)]
    struct RUsage { user: [i64; 2], system: [i64; 2], max_rss_kb: i64, rest: [i64; 13] }

    /// A number in kB from /proc/<pid>/status.
    fn status_kb(pid: &str, name: &str) -> Option<i64> {
        let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        text.lines().find_map(|l| l.strip_prefix(name))?.split_whitespace().next()?.parse().ok()
    }

    /// Waits for a program: its exit status, and if asked, {ms, cpu_ms, peak_kb}.
    /// The peak is null for programs that end before it can be seen.
    fn wait_measured(pid: c_int, start: Instant, own_kb: i64, measure: bool) -> (Option<ExitStatus>, Json) {
        let (mut status, mut usage) = (0, RUsage::default());
        let mut wait = |options| loop {
            // Safe: both pointers are valid, and nothing else waits for this program.
            let got = unsafe { wait4(pid, &mut status, options, &mut usage) };
            if got >= 0 || Error::last_os_error().kind() != ErrorKind::Interrupted { break got }
        };
        let name = pid.to_string();
        let sample = move || status_kb(&name, "VmHWM:").unwrap_or(0);
        let (mut got, mut seen, mut looks) = (0, 0, 0);
        // Look all the time at first, or short programs would be gone before they are seen.
        while measure && got == 0 && start.elapsed() < Duration::from_millis(8) {
            seen = sample().max(seen);
            got = wait(1); // WNOHANG
            looks += 1;
        }
        if looks < 4 {
            seen = 0; // Gone while it was still starting, so this says nothing about its peak.
        }
        if got == 0 {
            let done = Arc::new((Mutex::new(false), Condvar::new()));
            let watcher = measure.then(|| {
                let done = done.clone();
                thread::spawn(move || {
                    let mut ended = lock(&done.0);
                    while !*ended {
                        seen = sample().max(seen);
                        ended = done.1.wait_timeout(ended, Duration::from_millis(5)).unwrap_or_else(|e| e.into_inner()).0;
                    }
                    seen
                })
            });
            got = wait(0);
            let ms = start.elapsed();
            *lock(&done.0) = true;
            done.1.notify_all();
            seen = watcher.and_then(|w| w.join().ok()).unwrap_or(0);
            return (exit(got, pid, status), used(ms, &usage, seen, own_kb));
        }
        (exit(got, pid, status), used(start.elapsed(), &usage, seen, own_kb))
    }

    fn exit(got: c_int, pid: c_int, status: c_int) -> Option<ExitStatus> {
        (got == pid).then(|| ExitStatus::from_raw(status))
    }

    fn used(time: Duration, usage: &RUsage, seen_kb: i64, own_kb: i64) -> Json {
        // The kernel's peak is exact, but starts at Dewim's own size, which the
        // program had for a moment before it took over. Below that, use what was seen.
        let peak = if usage.max_rss_kb > own_kb { Some(usage.max_rss_kb) } else { (seen_kb > 0).then_some(seen_kb) };
        let millis = |t: [i64; 2]| t[0] as f64 * 1000.0 + t[1] as f64 / 1000.0;
        obj! { "ms" => time.as_secs_f64() * 1000.0, "cpu_ms" => millis(usage.user) + millis(usage.system), "peak_kb" => peak }
    }

    pub struct Tty {
        master: File,
        /// Also the process group, because the shell leads its own session.
        pub pid: c_int,
    }

    impl Tty {
        pub fn input(&self) -> &File {
            &self.master
        }

        pub fn resize(&self, cols: u16, rows: u16) -> std::io::Result<()> {
            resize(&self.master, cols, rows)
        }

        /// Signal the shell and whatever runs in the foreground, which has a
        /// process group of its own.
        fn signal(&self, sig: c_int) {
            unsafe {
                let front = tcgetpgrp(self.master.as_raw_fd());
                if front > 1 && front != self.pid {
                    kill(-front, sig);
                }
                kill(-self.pid, sig);
            }
        }

        pub fn hang_up(&self) {
            self.signal(SIGHUP);
        }

        pub fn kill(&self) {
            self.signal(SIGKILL);
        }
    }

    fn check(result: c_int) -> std::io::Result<c_int> {
        if result < 0 { Err(Error::last_os_error()) } else { Ok(result) }
    }

    /// A new pty: our end and the program's end. Both close on exec, so other
    /// programs we start don't inherit them.
    fn new_pty() -> std::io::Result<(File, File)> {
        let master = unsafe { File::from_raw_fd(check(posix_openpt(O_RDWR | O_NOCTTY | O_CLOEXEC))?) };
        let fd = master.as_raw_fd();
        let mut name = [0 as c_char; 128];
        unsafe {
            check(grantpt(fd))?;
            check(unlockpt(fd))?;
            if ptsname_r(fd, name.as_mut_ptr(), name.len()) != 0 {
                return Err(Error::last_os_error());
            }
        }
        let name = OsStr::from_bytes(unsafe { CStr::from_ptr(name.as_ptr()) }.to_bytes());
        let slave = OpenOptions::new().read(true).write(true).custom_flags(O_NOCTTY).open(name)?;
        Ok((master, slave))
    }

    fn resize(master: &File, cols: u16, rows: u16) -> std::io::Result<()> {
        let ws = WinSize { rows, cols, x: 0, y: 0 };
        check(unsafe { ioctl(master.as_raw_fd(), TIOCSWINSZ, &ws) }).map(|_| ())
    }

    pub fn open(a: &Json) -> Res {
        let args: Vec<&str> = a.get("cmd").as_arr().unwrap_or(&[]).iter().filter_map(Json::as_str).collect();
        let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
        let (program, args) = args.split_first().map_or((shell.as_str(), &[][..]), |(p, rest)| (*p, rest));

        // In a folder on another computer, everything runs over there.
        let place = a.get("cwd").as_str().and_then(crate::ssh::locate);

        let (master, slave) = new_pty().map_err(|e| format!("Couldn't open a terminal: {e}"))?;
        let (cols, rows) = size(a)?;
        resize(&master, cols, rows).map_err(|e| e.to_string())?;
        let slave2 = slave.try_clone().map_err(|e| e.to_string())?;
        let slave3 = slave.try_clone().map_err(|e| e.to_string())?;
        let mut cmd = match &place {
            Some(place) => {
                let env = match a.get("env") {
                    Json::Obj(vars) => vars.iter().filter_map(|(name, value)| Some((name.as_str(), value.as_str()?))).collect(),
                    _ => vec![],
                };
                let words: Vec<&str> = a.get("cmd").as_arr().unwrap_or(&[]).iter().filter_map(Json::as_str).collect();
                place.terminal(&words, &env)?
            }
            None => {
                let mut cmd = crate::os::command(program);
                cmd.args(args);
                cmd
            }
        };
        cmd.stdin(slave).stdout(slave2).stderr(slave3);
        cmd.env("TERM", "xterm-256color").env("COLORTERM", "truecolor");
        if place.is_none() {
            if let Some(dir) = a.get("cwd").as_str() {
                if !std::path::Path::new(dir).is_dir() {
                    return Err(format!("Folder not found: {dir}"));
                }
                cmd.current_dir(dir);
            }
            if let Json::Obj(vars) = a.get("env") {
                cmd.envs(vars.iter().filter_map(|(name, value)| Some((name, value.as_str()?))));
            }
        }
        // Give the program its own session with this pty as its terminal, so
        // job control and Ctrl+C work. Only async-signal-safe calls in here.
        unsafe {
            cmd.pre_exec(|| {
                check(setsid())?;
                check(ioctl(0, TIOCSCTTY, 0))?;
                Ok(())
            });
        }
        // Only for programs run from the editor; a shell just needs its exit code.
        let measure = a.get("measure").as_bool() == Some(true);
        // Of a program on another computer only the time is known.
        let far = place.is_some();
        let start = Instant::now();
        let mut child = cmd.spawn().map_err(|e| match e.kind() {
            ErrorKind::NotFound => format!("{program} isn't installed."),
            _ => format!("Couldn't start {program}: {e}"),
        })?;
        // The most memory Dewim had so far, which includes the moment of the start.
        let own_kb = status_kb("self", "VmHWM:").unwrap_or(0);
        drop(cmd); // Closes our copies of the program's end.

        let (id, pty) = add(Tty { master, pid: child.id() as c_int });

        // One thread waits for the exit, the other reads. A background job can
        // keep the pty open after the shell ends, so the reader needs a signal:
        // `alive` closes when the shell has ended.
        let pair = UnixStream::pair();
        let (alive, ended) = match pair {
            Ok(p) => p,
            Err(e) => {
                pty.tty.kill();
                let _ = child.wait();
                remove(id);
                return Err(e.to_string());
            }
        };
        let waiter = {
            let pty = pty.clone();
            thread::spawn(move || {
                // Not child.wait(), which doesn't tell what the program used.
                let (status, usage) = wait_measured(pty.tty.pid, start, own_kb, measure);
                pty.set_ended();
                drop(alive);
                // Like a shell: 128 + signal number when it was killed.
                (status.and_then(|s| s.code().or(s.signal().map(|n| 128 + n))), usage)
            })
        };
        thread::spawn(move || {
            read(id, &pty.tty.master, &ended);
            let (code, mut usage) = waiter.join().unwrap_or((None, Json::Null));
            if let (true, Json::Obj(u)) = (far, &mut usage) {
                u.retain(|k, _| k == "ms");
            }
            remove(id);
            emit("pty-exit", &obj! { "id" => id, "code" => code, "usage" => if measure { usage } else { Json::Null } });
        });
        Ok(id.into())
    }

    fn read(id: i64, master: &File, ended: &UnixStream) {
        let mut stop_at = None;
        let wait = || loop {
            let mut fds = [
                PollFd { fd: master.as_raw_fd(), events: POLLIN, revents: 0 },
                PollFd { fd: ended.as_raw_fd(), events: POLLIN, revents: 0 },
            ];
            if unsafe { poll(fds.as_mut_ptr(), 2, -1) } < 0 {
                if Error::last_os_error().kind() == ErrorKind::Interrupted { continue }
                return false;
            }
            if fds[1].revents != 0 {
                // Show what is left, but don't follow a background job forever.
                let end = *stop_at.get_or_insert_with(|| Instant::now() + Duration::from_millis(500));
                if fds[0].revents == 0 || Instant::now() > end { return false }
            }
            if fds[0].revents != 0 { return true }
        };
        let ready = || {
            let mut fd = PollFd { fd: master.as_raw_fd(), events: POLLIN, revents: 0 };
            unsafe { poll(&mut fd, 1, 0) > 0 }
        };
        read_loop(id, master, wait, ready);
    }
}

/// What a program on Windows gets when it starts: one text with all arguments, which it takes
/// apart itself, and one block with all variables.
#[cfg(any(windows, test))]
mod start {
    use std::collections::BTreeMap;

    /// The most that Windows takes, in UTF-16 units, and the most that cmd.exe does.
    const MAX: usize = 32_766;
    const MAX_CMD: usize = 8_191;

    /// The command line for the program in `file`, and whether cmd.exe has to run it, because it
    /// is a script. What can't reach the program unchanged is refused.
    pub fn command_line(file: &str, args: &[&str]) -> Result<(String, bool), String> {
        // Windows leaves out dots and spaces at the end of a name, so a script can't hide behind them.
        let name = file.rsplit(['\\', '/']).next().unwrap_or(file).trim_end_matches([' ', '.']).to_ascii_lowercase();
        let script = name.ends_with(".cmd") || name.ends_with(".bat");
        let prompt = name == "cmd.exe";
        if file.contains(['\0', '"']) || args.iter().any(|a| a.contains('\0')) {
            return Err("An argument has a character that Windows can't pass to a program.".into());
        }
        if (script || prompt) && args.iter().any(|a| a.contains(['\r', '\n'])) {
            return Err(format!("{name} can't take text with several lines on Windows."));
        }
        let line = if script {
            let args: String = args.iter().map(|a| format!(" {}", for_script(a))).collect();
            format!("cmd.exe /e:ON /v:OFF /d /c \"\"{}\"{args}\"", file.replace('%', NOTHING))
        } else if prompt {
            format!("\"{file}\"{}", for_prompt(args))
        } else {
            format!("\"{file}\"{}", quoted(args))
        };
        if line.encode_utf16().count() > if script || prompt { MAX_CMD } else { MAX } {
            return Err(format!("That is too much text to pass to {name} on Windows."));
        }
        Ok((line, script))
    }

    /// Arguments the way CommandLineToArgvW reads them, and with it nearly every program, each
    /// after a space.
    fn quoted(args: &[&str]) -> String {
        args.iter().map(|arg| {
            if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\u{b}', '"']) {
                return format!(" {arg}");
            }
            let mut out = String::from(" \"");
            let mut slashes = 0;
            for c in arg.chars() {
                // Backslashes stand for themselves, except before a quote, where each is written twice.
                match c {
                    '\\' => slashes += 1,
                    '"' => { out += &"\\".repeat(slashes + 1); slashes = 0 }
                    _ => slashes = 0,
                }
                out.push(c);
            }
            out + &"\\".repeat(slashes) + "\""
        }).collect()
    }

    /// cmd.exe doesn't read its arguments like other programs: after /C or /K comes a line as one
    /// would type it. One argument is that line, and several are the words of it.
    fn for_prompt(args: &[&str]) -> String {
        match args.iter().position(|a| ["/c", "/k"].contains(&a.to_ascii_lowercase().as_str())) {
            Some(at) if at + 1 < args.len() => {
                let line = match &args[at + 1..] {
                    [line] => line.to_string(),
                    words => quoted(words).trim_start().to_owned(),
                };
                // With /S it takes away these two quotes and leaves the rest alone.
                let given = args[..at].iter().any(|a| a.eq_ignore_ascii_case("/s"));
                format!("{}{} {} \"{line}\"", quoted(&args[..at]), if given { "" } else { " /S" }, args[at])
            }
            _ => quoted(args),
        }
    }

    /// A percent sign for cmd.exe, which looks for %variables% even between quotes. It comes after
    /// an empty part of the variable "cd", so that no name can begin with it.
    const NOTHING: &str = "%%cd:~,%";

    /// One argument of a script, which cmd.exe reads before the script does. These are the rules
    /// of Rust's standard library.
    fn for_script(arg: &str) -> String {
        let plain = |c: char| if c.is_ascii() { c.is_ascii_alphanumeric() || "#$*+-./:?@\\_".contains(c) } else { !c.is_control() };
        let quote = if arg.is_empty() || arg.ends_with('\\') || !arg.chars().all(plain) { "\"" } else { "" };
        let mut out = String::from(quote);
        let mut slashes = 0;
        for c in arg.chars() {
            match c {
                '%' => out += NOTHING,
                '"' => out += &("\\".repeat(slashes) + "\"\""),
                _ => out.push(c),
            }
            slashes = if c == '\\' { slashes + 1 } else { 0 };
        }
        if !quote.is_empty() { out += &"\\".repeat(slashes) }
        out + quote
    }

    /// The variables the way Windows wants them: sorted by name, each ending in a zero, and one
    /// more zero at the end. Of names that differ only in case, the last one counts.
    pub fn environment(vars: impl IntoIterator<Item = (Vec<u16>, Vec<u16>)>) -> Vec<u16> {
        // Windows compares names unit by unit, in capitals.
        let capital = |&unit: &u16| {
            let mut all = char::from_u32(unit.into()).into_iter().flat_map(char::to_uppercase);
            match (all.next(), all.next()) {
                (Some(c), None) => u16::try_from(c as u32).unwrap_or(unit),
                _ => unit,
            }
        };
        let sorted: BTreeMap<Vec<u16>, _> = vars.into_iter().map(|(name, value)| (name.iter().map(capital).collect(), (name, value))).collect();
        let mut block = vec![];
        for (name, value) in sorted.into_values() {
            block.extend(name);
            block.push('=' as u16);
            block.extend(value);
            block.push(0);
        }
        block.push(0);
        block
    }
}

#[cfg(windows)]
mod windows {
    use super::{shared::{add, emit, lock, read_loop, remove, size, PATIENCE}, start, *};
    use std::{
        env,
        ffi::{c_void, OsStr, OsString},
        fs::File,
        io::{Error, ErrorKind, Read, Result as IoResult, Seek, SeekFrom},
        mem::{size_of, zeroed},
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
        },
        path::{Path, PathBuf},
        ptr::{null, null_mut},
        sync::{atomic::{AtomicUsize, Ordering}, Arc, Mutex},
        thread,
        time::{Duration, Instant},
    };

    const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
    const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
    const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
    const PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE: usize = 0x0002_0016;
    const PROC_THREAD_ATTRIBUTE_JOB_LIST: usize = 0x0002_000d;
    const JOB_ACCOUNTING: i32 = 1; // JobObjectBasicAccountingInformation
    const JOB_LIMITS: i32 = 9; // JobObjectExtendedLimitInformation
    const JOB_OBJECT_LIMIT_BREAKAWAY_OK: u32 = 0x0000_0800;
    const PROCESS_TERMINATE: u32 = 0x0000_0001;
    const PROCESS_QUERY_INFORMATION: u32 = 0x0000_0400;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const CONSOLE_HOST: i32 = 49; // ProcessConsoleHostProcess
    const INFINITE: u32 = u32::MAX;

    /// COORD
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Coord { x: i16, y: i16 }

    /// STARTUPINFOEXW: the fields of STARTUPINFOW, and one more.
    #[repr(C)]
    struct StartupInfo {
        cb: u32,
        reserved: *mut u16,
        desktop: *mut u16,
        title: *mut u16,
        x: u32,
        y: u32,
        x_size: u32,
        y_size: u32,
        x_count_chars: u32,
        y_count_chars: u32,
        fill_attribute: u32,
        flags: u32,
        show_window: u16,
        cb_reserved2: u16,
        reserved2: *mut u8,
        stdin: RawHandle,
        stdout: RawHandle,
        stderr: RawHandle,
        attributes: *mut c_void,
    }

    /// PROCESS_INFORMATION
    #[repr(C)]
    struct ProcessInformation { process: RawHandle, thread: RawHandle, pid: u32, tid: u32 }

    /// PROCESS_MEMORY_COUNTERS
    #[repr(C)]
    struct MemoryCounters { cb: u32, page_faults: u32, peak_working_set: usize, working_set: usize, pools: [usize; 4], pagefile: usize, peak_pagefile: usize }

    /// JOBOBJECT_BASIC_ACCOUNTING_INFORMATION. The times are in steps of 100 ns.
    #[repr(C)]
    struct JobAccounting { user: i64, kernel: i64, period: [i64; 2], page_faults: u32, processes: u32, active: u32, terminated: u32 }

    /// JOBOBJECT_EXTENDED_LIMIT_INFORMATION, which starts with JOBOBJECT_BASIC_LIMIT_INFORMATION and IO_COUNTERS.
    #[repr(C)]
    struct JobLimits {
        process_time: i64,
        job_time: i64,
        flags: u32,
        working_set: [usize; 2],
        processes: u32,
        affinity: usize,
        priority: u32,
        scheduling: u32,
        io: [u64; 6],
        process_memory: usize,
        job_memory: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }

    // The sizes of these on 64-bit Windows.
    #[cfg(target_pointer_width = "64")]
    const _: () = assert!(
        size_of::<Coord>() == 4 && size_of::<StartupInfo>() == 112 && size_of::<ProcessInformation>() == 24
            && size_of::<MemoryCounters>() == 72 && size_of::<JobAccounting>() == 48 && size_of::<JobLimits>() == 144
    );

    #[link(name = "kernel32")]
    extern "system" {
        fn CreatePipe(read: *mut RawHandle, write: *mut RawHandle, security: *const c_void, size: u32) -> i32;
        fn PeekNamedPipe(pipe: RawHandle, buf: *mut c_void, size: u32, read: *mut u32, available: *mut u32, left: *mut u32) -> i32;
        fn CreatePseudoConsole(size: Coord, input: RawHandle, output: RawHandle, flags: u32, console: *mut RawHandle) -> i32;
        fn ResizePseudoConsole(console: RawHandle, size: Coord) -> i32;
        fn ClosePseudoConsole(console: RawHandle);
        fn SetConsoleCtrlHandler(handler: *const c_void, add: i32) -> i32;
        fn InitializeProcThreadAttributeList(list: *mut c_void, count: u32, flags: u32, size: *mut usize) -> i32;
        fn UpdateProcThreadAttribute(list: *mut c_void, flags: u32, attribute: usize, value: *const c_void, size: usize, previous: *mut c_void, returned: *const usize) -> i32;
        fn DeleteProcThreadAttributeList(list: *mut c_void);
        fn CreateProcessW(
            file: *const u16, line: *mut u16, process_security: *const c_void, thread_security: *const c_void, inherit: i32,
            flags: u32, env: *const c_void, dir: *const u16, startup: *const StartupInfo, made: *mut ProcessInformation,
        ) -> i32;
        fn WaitForSingleObject(handle: RawHandle, ms: u32) -> u32;
        fn GetExitCodeProcess(process: RawHandle, code: *mut u32) -> i32;
        fn TerminateProcess(process: RawHandle, code: u32) -> i32;
        fn CancelSynchronousIo(thread: RawHandle) -> i32;
        fn CreateJobObjectW(security: *const c_void, name: *const u16) -> RawHandle;
        fn SetInformationJobObject(job: RawHandle, class: i32, info: *const c_void, size: u32) -> i32;
        fn QueryInformationJobObject(job: RawHandle, class: i32, info: *mut c_void, size: u32, returned: *mut u32) -> i32;
        fn K32GetProcessMemoryInfo(process: RawHandle, counters: *mut MemoryCounters, size: u32) -> i32;
        fn K32EnumProcesses(pids: *mut u32, size: u32, needed: *mut u32) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> RawHandle;
        fn QueryFullProcessImageNameW(process: RawHandle, flags: u32, path: *mut u16, len: *mut u32) -> i32;
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryInformationProcess(process: RawHandle, class: i32, info: *mut c_void, size: u32, returned: *mut u32) -> i32;
    }

    /// For functions that give 0 when they fail.
    fn check(result: i32) -> IoResult<()> {
        if result == 0 { Err(Error::last_os_error()) } else { Ok(()) }
    }

    /// For functions that give an HRESULT, which is negative when they fail.
    fn check_hresult(result: i32) -> IoResult<()> {
        if result < 0 { Err(Error::from_raw_os_error(result)) } else { Ok(()) }
    }

    fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain([0]).collect()
    }

    // ---------- The console ----------

    /// A pseudo console. Closing it ends the programs that are still in it, and may wait for
    /// them and until its output is read, or the pipe for that is gone.
    struct Console(RawHandle);

    // SAFETY: these functions work on any thread, and the lock in `Tty` keeps them apart.
    unsafe impl Send for Console {}

    impl Drop for Console {
        fn drop(&mut self) {
            // SAFETY: it came from CreatePseudoConsole, and nothing else closes it.
            unsafe { ClosePseudoConsole(self.0) }
        }
    }

    /// A pipe: the end to read from and the end to write to. Programs don't inherit them.
    fn pipe() -> IoResult<(File, File)> {
        let (mut read, mut write) = (null_mut(), null_mut());
        // SAFETY: both pointers are valid, and no security attributes are allowed.
        check(unsafe { CreatePipe(&mut read, &mut write, null(), 64 * 1024) })?;
        // SAFETY: these are new handles that nothing else owns.
        Ok(unsafe { (File::from_raw_handle(read), File::from_raw_handle(write)) })
    }

    fn coord(cols: u16, rows: u16) -> Coord {
        let number = |n: u16| n.min(i16::MAX as u16) as i16;
        Coord { x: number(cols), y: number(rows) }
    }

    /// A new console, the pipe for what is typed, and the pipe with what it prints.
    fn new_console(size: Coord) -> IoResult<(Console, File, File)> {
        let (its_input, input) = pipe()?;
        let (output, its_output) = pipe()?;
        let mut console = null_mut();
        // SAFETY: the pipes are open, and the pointer is valid.
        check_hresult(unsafe { CreatePseudoConsole(size, its_input.as_raw_handle(), its_output.as_raw_handle(), 0, &mut console) })?;
        // Its ends close here. It has copies, and only without ours do the pipes end when it does.
        Ok((Console(console), input, output))
    }

    pub struct Tty {
        input: File,
        /// None when the program has ended and the console closes.
        console: Mutex<Option<Console>>,
        process: OwnedHandle,
    }

    impl Tty {
        pub fn input(&self) -> &File {
            &self.input
        }

        pub fn resize(&self, cols: u16, rows: u16) -> IoResult<()> {
            match &*lock(&self.console) {
                // SAFETY: the console is open, and stays so while the lock is held.
                Some(console) => check_hresult(unsafe { ResizePseudoConsole(console.0, coord(cols, rows)) }),
                None => Ok(()),
            }
        }

        /// Close the console, without waiting for it. Windows tells every program in it to end.
        /// One with windows of its own, such as Notepad, isn't in it and stays, as with every
        /// other terminal: it may have something that isn't saved.
        pub fn hang_up(&self) {
            let Some(console) = lock(&self.console).take() else { return };
            let host = host(&self.process);
            thread::spawn(move || drop(console));
            let Some(host) = host else { return };
            CLOSING.fetch_add(1, Ordering::SeqCst);
            thread::spawn(move || {
                end_attached(&host);
                CLOSING.fetch_sub(1, Ordering::SeqCst);
            });
        }

        pub fn kill(&self) {
            terminate(&self.process);
        }

        /// The names of the programs in the console.
        #[cfg(test)]
        pub fn programs(&self) -> Vec<String> {
            let name = |p: &OwnedHandle| Some(image(p)?.file_stem()?.to_str()?.to_ascii_lowercase());
            host(&self.process).map_or(vec![], |h| attached(h.pid).iter().filter_map(name).collect())
        }
    }

    fn terminate(process: &OwnedHandle) {
        // SAFETY: the handle is open, and was made with the right to do this.
        unsafe { TerminateProcess(process.as_raw_handle(), 1) };
    }

    // ---------- Closing a console ----------

    /// How many consoles are closing and may still have programs in them.
    static CLOSING: AtomicUsize = AtomicUsize::new(0);

    /// Wait for the consoles that are closing, before Dewim ends.
    pub fn finish(end: Instant) {
        while CLOSING.load(Ordering::SeqCst) > 0 && Instant::now() < end {
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// The process that keeps a console (conhost.exe). While its handle is open, no other
    /// process gets its number.
    struct Host { pid: u32, _process: OwnedHandle }

    /// The console that a program is in, if it is in one.
    fn host(process: &OwnedHandle) -> Option<Host> {
        let pid = host_pid(process)?;
        let process = open_process(pid, PROCESS_QUERY_INFORMATION)?;
        // For a program without a console the number may be that of any other process.
        let found = image(&process)?.file_name()?.eq_ignore_ascii_case("conhost.exe");
        found.then_some(Host { pid, _process: process })
    }

    /// The number of a program's console host, which has two flags in its lowest bits. Microsoft
    /// doesn't describe this, but Node.js relies on it too. Without an answer, programs end only
    /// the way Windows ends them.
    fn host_pid(process: &OwnedHandle) -> Option<u32> {
        let mut host = 0usize;
        // SAFETY: the handle is open, and what this asks for is one number of this size.
        let status = unsafe { NtQueryInformationProcess(process.as_raw_handle(), CONSOLE_HOST, (&raw mut host).cast(), size_of::<usize>() as u32, null_mut()) };
        (status >= 0).then_some(host as u32 & !3).filter(|pid| *pid != 0)
    }

    /// End the programs that are still in a closed console after a while. Some ignore that it
    /// closes, and before Windows 11 24H2 it may not tell all of them.
    fn end_attached(host: &Host) {
        let end = Instant::now() + PATIENCE;
        loop {
            let rest = attached(host.pid);
            if rest.is_empty() { break }
            if Instant::now() > end {
                rest.iter().for_each(terminate);
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// The programs that are in a console and were made for one.
    fn attached(host: u32) -> Vec<OwnedHandle> {
        let mut pids = vec![0u32; 2048];
        loop {
            let (size, mut needed) = (pids.len() * size_of::<u32>(), 0);
            // SAFETY: pointer and size belong together.
            if unsafe { K32EnumProcesses(pids.as_mut_ptr(), size as u32, &mut needed) } == 0 {
                return vec![];
            }
            if (needed as usize) < size {
                pids.truncate(needed as usize / size_of::<u32>());
                break;
            }
            pids.resize(pids.len() * 2, 0); // There may be more.
        }
        pids.into_iter().filter_map(|pid| {
            // Those of other users can't be opened.
            let process = open_process(pid, PROCESS_QUERY_INFORMATION | PROCESS_TERMINATE | SYNCHRONIZE)?;
            // SAFETY: the handle is open. Without a time to wait, 0 says that the process has ended.
            let ended = unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } == 0;
            let attached = !ended && host_pid(&process) == Some(host) && image(&process).and_then(|f| is_for_console(&f)) == Some(true);
            attached.then_some(process)
        }).collect()
    }

    fn open_process(pid: u32, access: u32) -> Option<OwnedHandle> {
        // SAFETY: any number may be asked for, and the result is a new handle or null.
        let process = unsafe { OpenProcess(access, 0, pid) };
        // SAFETY: nothing else owns it.
        (!process.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(process) })
    }

    /// The file of a running program.
    fn image(process: &OwnedHandle) -> Option<PathBuf> {
        let mut path = vec![0; 32_768];
        let mut len = path.len() as u32;
        // SAFETY: the handle is open, and the text has room for `len` units.
        check(unsafe { QueryFullProcessImageNameW(process.as_raw_handle(), 0, path.as_mut_ptr(), &mut len) }).ok()?;
        Some(OsString::from_wide(&path[..len as usize]).into())
    }

    /// Whether a program's file says that it is one for the console, and not one with windows.
    fn is_for_console(file: &Path) -> Option<bool> {
        let mut file = File::open(file).ok()?;
        let (mut header, mut subsystem) = ([0; 4], [0; 2]);
        file.seek(SeekFrom::Start(0x3c)).ok()?;
        file.read_exact(&mut header).ok()?;
        // Behind the signature (4 bytes) and the file header (20), it is 68 bytes into the next one.
        file.seek(SeekFrom::Start(u64::from(u32::from_le_bytes(header)) + 4 + 20 + 68)).ok()?;
        file.read_exact(&mut subsystem).ok()?;
        Some(u16::from_le_bytes(subsystem) == 3)
    }

    // ---------- Starting a program ----------

    fn in_system32(name: &str) -> String {
        let windows = env::var("SystemRoot").ok().filter(|d| Path::new(d).is_absolute()).unwrap_or_else(|| r"C:\Windows".into());
        format!(r"{windows}\System32\{name}")
    }

    /// PowerShell, the newer one if it is installed, or else the command prompt.
    fn shell() -> PathBuf {
        let prompt = || env::var_os("ComSpec").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| in_system32("cmd.exe").into());
        crate::os::find("pwsh").or_else(|| crate::os::find("powershell")).unwrap_or_else(prompt)
    }

    /// The file of a program. A plain name is searched for, and a path may lack its ending.
    fn find_program(name: &str, dir: &Path) -> Option<PathBuf> {
        if !name.contains(['/', '\\', ':']) {
            return crate::os::find(name);
        }
        let path = dir.join(name);
        let found = crate::os::find_in(path.file_name()?.to_str()?, &[path.parent()?.to_owned()]);
        // Of a file that is no program, Windows says so itself.
        found.or_else(|| path.is_file().then_some(path))
    }

    /// The list of what Windows is told beside the usual when it starts a program.
    struct Attributes(Vec<usize>);

    impl Attributes {
        fn new(count: u32) -> IoResult<Attributes> {
            let mut size = 0;
            // SAFETY: without a list it only tells the size, and fails on purpose.
            unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size) };
            let mut list = vec![0usize; size.div_ceil(size_of::<usize>())];
            // SAFETY: the list has the size it asked for, and is aligned like a pointer.
            check(unsafe { InitializeProcThreadAttributeList(list.as_mut_ptr().cast(), count, 0, &mut size) })?;
            Ok(Attributes(list))
        }

        /// SAFETY: `value` must be right for the attribute and stay valid for as long as this list.
        unsafe fn set(&mut self, attribute: usize, value: *const c_void) -> IoResult<()> {
            check(UpdateProcThreadAttribute(self.0.as_mut_ptr().cast(), 0, attribute, value, size_of::<RawHandle>(), null_mut(), null()))
        }
    }

    impl Drop for Attributes {
        fn drop(&mut self) {
            // SAFETY: `new` only gives lists that were made.
            unsafe { DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast()) }
        }
    }

    /// Start a program in a console, and in a job if there is one. Gives its handle.
    fn spawn(file: &str, line: &str, env: &[u16], dir: Option<&str>, console: &Console, job: Option<&OwnedHandle>) -> IoResult<OwnedHandle> {
        let (file, mut line, dir) = (wide(file), wide(line), dir.map(wide));
        let jobs = [job.map_or(null_mut(), |j| j.as_raw_handle())];
        let mut attributes = Attributes::new(1 + job.is_some() as u32)?;
        // SAFETY: the value of this one is the console itself, which is open.
        unsafe { attributes.set(PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, console.0) }?;
        if job.is_some() {
            // SAFETY: the value is a list with one open job, and lives longer than `attributes`.
            unsafe { attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, jobs.as_ptr().cast()) }?;
        }
        // SAFETY: zeros are valid for every field of both, and mean "not given".
        let (mut startup, mut made): (StartupInfo, ProcessInformation) = unsafe { (zeroed(), zeroed()) };
        startup.cb = size_of::<StartupInfo>() as u32;
        // With no handles given, it takes those of its console, and not the files or pipes that
        // Dewim's own output may go to.
        startup.flags = STARTF_USESTDHANDLES;
        startup.attributes = attributes.0.as_mut_ptr().cast();
        let dir = dir.as_ref().map_or(null(), |d| d.as_ptr());
        // No new process group here: in one, Ctrl+C would be turned off.
        let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT;
        // SAFETY: the texts end in a zero, the line may be written to, the environment ends in two
        // zeros, `startup` has the size and the list that its flag promises, and all outlive the call.
        check(unsafe { CreateProcessW(file.as_ptr(), line.as_mut_ptr(), null(), null(), 0, flags, env.as_ptr().cast(), dir, &startup, &mut made) })?;
        // SAFETY: these are new handles that nothing else owns. The thread's isn't needed.
        let (process, _thread) = unsafe { (OwnedHandle::from_raw_handle(made.process), OwnedHandle::from_raw_handle(made.thread)) };
        Ok(process)
    }

    pub fn open(a: &Json) -> Res {
        let native = |path: &str| path.replace('/', "\\");
        let words: Vec<&str> = a.get("cmd").as_arr().unwrap_or(&[]).iter().filter_map(Json::as_str).collect();
        let dir = a.get("cwd").as_str();
        if let Some(dir) = dir.filter(|d| !Path::new(d).is_dir()) {
            return Err(format!("Folder not found: {dir}"));
        }
        let dir = dir.map(native);
        let (file, args) = match words.split_first() {
            Some((name, args)) => (find_program(name, Path::new(dir.as_deref().unwrap_or(""))).ok_or_else(|| format!("{name} isn't installed."))?, args),
            None => (shell(), &[][..]),
        };
        let file = native(&file.to_string_lossy());
        let name = words.first().map_or(file.as_str(), |w| w);
        let failed = |e: Error| match e.kind() {
            ErrorKind::NotFound => format!("{name} isn't installed."),
            _ => format!("Couldn't start {name}: {e}"),
        };
        let (line, script) = start::command_line(&file, args)?;
        let file = if script { in_system32("cmd.exe") } else { file.clone() };

        let given = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")].into_iter().chain(match a.get("env") {
            Json::Obj(vars) => vars.iter().filter_map(|(name, value)| Some((name.as_str(), value.as_str()?))).collect(),
            _ => vec![],
        });
        let given: Vec<_> = given.map(|(name, value)| (name.encode_utf16().collect::<Vec<_>>(), value.encode_utf16().collect::<Vec<_>>())).collect();
        if given.iter().any(|(name, value)| name.contains(&0) || value.contains(&0)) {
            return Err("A variable has a character that Windows can't pass to a program.".into());
        }
        let own = env::vars_os().map(|(name, value)| (name.encode_wide().collect(), value.encode_wide().collect()));
        let env = start::environment(own.chain(given));

        // Only for programs run from the editor; a shell just needs its exit code.
        let measure = a.get("measure").as_bool() == Some(true);
        let job = if measure { Some(new_job().map_err(failed)?) } else { None };
        let (cols, rows) = size(a)?;
        let (console, input, output) = new_console(coord(cols, rows)).map_err(|e| format!("Couldn't open a terminal: {e}"))?;
        // Whoever started Dewim may have turned Ctrl+C off for it, which every program it starts inherits.
        // SAFETY: with no handler this only sets that back to normal.
        unsafe { SetConsoleCtrlHandler(null(), 0) };
        let start = Instant::now();
        let process = match spawn(&file, &line, &env, dir.as_deref(), &console, job.as_ref()) {
            Ok(process) => process,
            Err(e) => {
                // Nobody reads, so the pipe has to go first, or closing the console could wait forever.
                drop(output);
                drop(console);
                return Err(failed(e));
            }
        };
        let (id, pty) = add(Tty { input, console: Mutex::new(Some(console)), process });

        // One thread reads. The pipe doesn't end with the program, only when the console closes,
        // and the other thread does that.
        let reads = Arc::new(AtomicUsize::new(0));
        let reader = {
            let reads = reads.clone();
            thread::spawn(move || {
                // A read waits by itself, and fails when the console is gone.
                let wait = || { reads.fetch_add(1, Ordering::Relaxed); true };
                read_loop(id, &output, wait, || available(&output) > 0);
                // `output` closes here, so that the console never waits for someone to read.
            })
        };
        thread::spawn(move || {
            let tty = &pty.tty;
            // SAFETY: the handle is open for as long as `pty` is.
            unsafe { WaitForSingleObject(tty.process.as_raw_handle(), INFINITE) };
            let time = start.elapsed();
            let code = exit_code(&tty.process);
            let usage = job.map(|job| used(time, &tty.process, &job));
            pty.set_ended();

            // The console writes the last text a moment later, and not every version of Windows
            // waits for that when it closes. A program in the background may go on forever.
            let end = Instant::now() + Duration::from_millis(500);
            loop {
                let before = reads.load(Ordering::Relaxed);
                thread::sleep(Duration::from_millis(50));
                if reads.load(Ordering::Relaxed) == before || Instant::now() > end { break }
            }
            // Also for a program that ended by itself: the console doesn't close with it.
            tty.hang_up();
            // Now the pipe ends, unless a program in the background takes its time, or one that
            // Dewim started at the same moment got a copy of it.
            let end = Instant::now() + PATIENCE;
            while !reader.is_finished() {
                if Instant::now() > end {
                    // SAFETY: the thread's handle is open until it is joined or dropped.
                    unsafe { CancelSynchronousIo(reader.as_raw_handle()) };
                }
                thread::sleep(Duration::from_millis(5));
            }
            remove(id);
            emit("pty-exit", &obj! { "id" => id, "code" => code, "usage" => usage.unwrap_or(Json::Null) });
        });
        Ok(id.into())
    }

    /// How much there is to read right now. Only for the thread that reads: others would wait for it.
    fn available(pipe: &File) -> u32 {
        let mut available = 0;
        // SAFETY: the pipe is open, and only the count is asked for.
        unsafe { PeekNamedPipe(pipe.as_raw_handle(), null_mut(), 0, null_mut(), &mut available, null_mut()) };
        available
    }

    // ---------- How a program ended ----------

    fn exit_code(process: &OwnedHandle) -> Option<i64> {
        let mut code = 0;
        // SAFETY: the handle is open, and the pointer is valid.
        check(unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) }).ok()?;
        Some(like_a_shell(code))
    }

    /// For a crash the code that a shell on Linux gives, 128 + signal number, which the page knows.
    fn like_a_shell(code: u32) -> i64 {
        match code {
            0xc000_013a => 130,                             // ended by Ctrl+C
            0xc000_001d => 132,                             // an impossible instruction
            0xc000_0374 | 0xc000_0409 => 134,               // a broken heap, or it aborted
            0xc000_008e | 0xc000_0094 | 0xc000_0095 => 136, // a division by zero, or an overflow
            0xc000_0005 | 0xc000_00fd => 139,               // memory it doesn't own, or a full stack
            _ => code as i32 as i64,
        }
    }

    /// A job counts what a program uses together with all that it starts. It doesn't end them.
    fn new_job() -> IoResult<OwnedHandle> {
        // SAFETY: a job needs neither security attributes nor a name.
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() {
            return Err(Error::last_os_error());
        }
        // SAFETY: this is a new handle that nothing else owns.
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        // Some programs start others outside of their job, and fail where that isn't allowed.
        // SAFETY: zeros mean that there is no limit.
        let mut limits: JobLimits = unsafe { zeroed() };
        limits.flags = JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        // SAFETY: the handle is open, and pointer and size belong together.
        check(unsafe { SetInformationJobObject(job.as_raw_handle(), JOB_LIMITS, (&raw const limits).cast(), size_of::<JobLimits>() as u32) })?;
        Ok(job)
    }

    /// {ms, cpu_ms, peak_kb} of a program that has ended.
    fn used(time: Duration, process: &OwnedHandle, job: &OwnedHandle) -> Json {
        // SAFETY: zeros are valid for these three, which hold only numbers.
        let (mut total, mut limits, mut own): (JobAccounting, JobLimits, MemoryCounters) = unsafe { (zeroed(), zeroed(), zeroed()) };
        let ask = |class, info: *mut c_void, size| {
            // SAFETY: the handle is open, and the callers below give the struct of each class and its size.
            unsafe { QueryInformationJobObject(job.as_raw_handle(), class, info, size as u32, null_mut()) }
        };
        ask(JOB_ACCOUNTING, (&raw mut total).cast(), size_of::<JobAccounting>());
        ask(JOB_LIMITS, (&raw mut limits).cast(), size_of::<JobLimits>());
        own.cb = size_of::<MemoryCounters>() as u32;
        // SAFETY: the handle is open, and the struct has the size that is given.
        unsafe { K32GetProcessMemoryInfo(process.as_raw_handle(), &mut own, own.cb) };
        // What the program really had in memory is known, but of those it started, such as the
        // Python of a virtual environment, only what the biggest one asked for.
        let peak = if limits.peak_process_memory > own.peak_pagefile { limits.peak_process_memory } else { own.peak_working_set };
        let peak = (peak > 0).then_some(peak / 1024);
        obj! { "ms" => time.as_secs_f64() * 1000.0, "cpu_ms" => (total.user + total.kernel) as f64 / 10_000.0, "peak_kb" => peak }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn names_crashes_like_a_shell() {
            for (code, wanted) in [(0, 0), (7, 7), (u32::MAX, -1), (0xc000_0005, 139), (0xc000_013a, 130), (0xc000_0135, -1073741515)] {
                assert_eq!(like_a_shell(code), wanted);
            }
        }

        #[test]
        fn finds_programs_by_name_and_path() {
            let system = PathBuf::from(in_system32(""));
            for (name, dir) in [("cmd", Path::new("")), ("cmd.exe", Path::new("")), (r".\cmd", &system), ("C:/Windows/System32/cmd", Path::new(""))] {
                let found = find_program(name, dir).unwrap_or_else(|| panic!("no {name}"));
                assert!(found.file_name().unwrap().eq_ignore_ascii_case("cmd.exe"), "{found:?}");
            }
            assert!(find_program("no-such-program", Path::new("")).is_none());
            assert!(crate::os::is_program(&shell()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{shared::*, *};
    use std::{sync::Mutex, thread, time::Duration};

    static EVENTS: Mutex<Vec<(String, Json)>> = Mutex::new(vec![]);
    pub fn emit(name: &str, v: &Json) {
        lock(&EVENTS).push((name.into(), v.clone()));
    }
    /// Everything a terminal printed, and its exit code once it has ended.
    fn seen(id: i64) -> (String, Option<i64>) {
        let events = lock(&EVENTS);
        let mine = || events.iter().filter(|(_, v)| v.get("id").as_i64() == Some(id));
        let text = mine().filter_map(|(_, v)| v.get("data").as_str()).collect();
        (text, mine().find(|(n, _)| n == "pty-exit").and_then(|(_, v)| v.get("code").as_i64()))
    }
    /// How often to look, 10 ms apart. Programs start slowly on a busy Windows machine.
    const LOOKS: usize = if cfg!(windows) { 6000 } else { 500 };
    fn wait_exit(id: i64) -> (String, i64) {
        for _ in 0..LOOKS {
            if let (text, Some(code)) = seen(id) { return (text, code) }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("terminal didn't end: {:?}", seen(id));
    }
    fn wait_text(id: i64, want: &str) {
        for _ in 0..LOOKS {
            if seen(id).0.contains(want) { return }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("no {want:?} in {:?}", seen(id).0);
    }
    fn write(id: i64, data: &str) {
        handle("write", &obj! { "id" => id, "data" => data }).unwrap();
    }

    #[test]
    fn holds_back_incomplete_characters() {
        let all = "aé€😀z".as_bytes();
        for cut in 0..=all.len() {
            let mut buf = all[..cut].to_vec();
            let mut text = take_utf8(&mut buf);
            assert!(!text.contains('\u{fffd}'));
            buf.extend(&all[cut..]);
            text += &take_utf8(&mut buf);
            assert_eq!(text, "aé€😀z");
            assert!(buf.is_empty());
        }
        let mut bad = vec![0xff, b'a', 0x80, 0x80, 0x80];
        assert!(take_utf8(&mut bad).contains('a'));
        assert!(bad.is_empty());
    }
    #[test]
    fn writes_command_lines_for_windows() {
        let line = |file: &str, args: &[&str]| start::command_line(file, args).unwrap();
        // The examples from Microsoft's page on how C programs read arguments, and a few more.
        for (args, wanted) in [
            (&["abc", "d", "e"][..], "abc d e"),
            (&[r"a\\b", "d\"e f\"g", "h"], r#"a\\b "d\"e f\"g" h"#),
            (&["a\\\"b", "c", "d"], r#""a\\\"b" c d"#),
            (&[r"a\\b c", "d", "e"], r#""a\\b c" d e"#),
            (&["", "a\nb", "\tc"], "\"\" \"a\nb\" \"\tc\""),
            (&[r"C:\a b\", r"C:\a\"], r#""C:\a b\\" C:\a\"#),
            (&["%PATH%", "a&b", "é€"], "%PATH% a&b é€"),
        ] {
            assert_eq!(line(r"C:\x\a b.exe", args), (format!(r#""C:\x\a b.exe" {wanted}"#), false));
        }
        assert_eq!(line(r"C:\x\sh.exe", &[]), (r#""C:\x\sh.exe""#.into(), false));
        // cmd.exe takes a line as it is.
        let cmd = |args| line(r"C:\W\cmd.exe", args).0;
        assert_eq!(cmd(&["/C", r#"echo "a b" & dir "C:\x y""#]), r#""C:\W\cmd.exe" /S /C "echo "a b" & dir "C:\x y"""#);
        assert_eq!(cmd(&["/D", "/S", "/C", "exit 1"]), r#""C:\W\cmd.exe" /D /S /C "exit 1""#);
        assert_eq!(cmd(&["/V:ON", "/k", "python", "-c", "print(1, 2)"]), r#""C:\W\cmd.exe" /V:ON /S /k "python -c "print(1, 2)"""#);
        assert_eq!(cmd(&["/K"]), r#""C:\W\cmd.exe" /K"#);
        // A script can't be made to run anything else.
        for (args, wanted) in [
            (&["install", "left-pad@1.0"][..], "install left-pad@1.0"),
            (&["a b", "x&calc", "", r"c:\d\"], r#""a b" "x&calc" "" "c:\d\\""#),
            (&["\"&calc&\"", "%PATH%"], r#""""&calc&""" "%%cd:~,%PATH%%cd:~,%""#),
            (&["a\\\"b"], r#""a\\""b""#),
        ] {
            assert_eq!(line(r"C:\a b\npm.CMD", args), (format!(r#"cmd.exe /e:ON /v:OFF /d /c ""C:\a b\npm.CMD" {wanted}""#), true));
        }
        assert!(line(r"C:\x.bat . ", &[]).1);
        assert!(start::command_line(r"C:\x.bat", &["a\nb"]).unwrap_err().contains("several lines"));
        assert!(start::command_line(r"C:\x.exe", &["a\0b"]).is_err());
        assert!(start::command_line(r"C:\x.cmd", &[&"a".repeat(9000)]).unwrap_err().contains("too much"));
        assert!(start::command_line(r"C:\x.exe", &[&"a".repeat(9000)]).is_ok());
        assert!(start::command_line(r"C:\x.exe", &[&"a".repeat(33_000)]).is_err());
    }

    #[test]
    fn writes_the_variables_for_windows() {
        let wide = |t: &str| t.encode_utf16().collect::<Vec<_>>();
        let vars = [("Path", "old"), ("b", "2"), ("=C:", r"C:\x"), ("A_B", "3"), ("AB", "4"), ("PATH", "ä=ö"), ("empty", "")];
        let block = start::environment(vars.map(|(name, value)| (wide(name), wide(value))));
        assert_eq!(String::from_utf16(&block).unwrap(), "=C:=C:\\x\0AB=4\0A_B=3\0b=2\0empty=\0PATH=ä=ö\0\0");
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use crate::os::path_text;
        use std::{fs, path::{Path, PathBuf}};

        fn open(mut args: Json, cmd: &[&str]) -> Result<i64, String> {
            if let Json::Obj(a) = &mut args {
                a.insert("cmd".into(), cmd.to_vec().into());
                // Wide, so that no line is broken into two.
                a.entry("cols".into()).or_insert(200.into());
                a.entry("rows".into()).or_insert(50.into());
            }
            handle("open", &args).map(|id| id.as_i64().unwrap())
        }
        fn run(cmd: &[&str]) -> i64 {
            open(obj! {}, cmd).unwrap()
        }

        /// What a terminal shows, without the escape sequences between it.
        fn plain(text: &str) -> String {
            let mut out = String::new();
            let mut rest = text.chars().peekable();
            while let Some(c) = rest.next() {
                if c != '\x1b' {
                    out.push(c);
                    continue;
                }
                match rest.next() {
                    Some('[') => while rest.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                    // A title, which ends with a bell or ESC \.
                    Some(']') => while rest.next().is_some_and(|c| c != '\x07' && !(c == '\x1b' && rest.next_if_eq(&'\\').is_some())) {},
                    _ => {}
                }
            }
            out
        }

        fn folder(name: &str) -> PathBuf {
            let dir = std::env::temp_dir().join(format!("dewim pty {name} {}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            dir
        }

        #[test]
        fn shows_all_output_and_the_exit_code() {
            let (text, code) = wait_exit(run(&["cmd", "/C", "echo hi"]));
            assert!(plain(&text).contains("hi") && code == 0, "{code} {text:?}");
            assert_eq!(wait_exit(run(&["cmd", "/C", "exit 7"])).1, 7);
            // All of what a program prints right before it ends, and every line of a long output.
            let (text, code) = wait_exit(run(&["cmd", "/C", "for /L %i in (1,1,3000) do @echo line-%i."]));
            let text = plain(&text);
            let missing: Vec<_> = (1..=3000).filter(|i| !text.contains(&format!("line-{i}."))).collect();
            assert!(missing.is_empty() && code == 0, "{code} {missing:?}");
        }

        #[test]
        fn input_reaches_the_program() {
            let id = run(&["cmd", "/V:ON", "/C", "set /p x=name? & echo got-!x!-"]);
            wait_text(id, "name?");
            write(id, "abé\x7fc\r");
            let (text, _) = wait_exit(id);
            assert!(plain(&text).contains("got-abc-"), "{text:?}");
            assert!(handle("write", &obj! { "id" => id, "data" => "x" }).is_err());
        }

        #[test]
        fn ctrl_c_reaches_the_program() {
            let id = run(&["ping", "-n", "300", "127.0.0.1"]);
            wait_text(id, "127.0.0.1");
            thread::sleep(Duration::from_millis(1500));
            write(id, "\x03");
            assert_ne!(wait_exit(id).1, 0);
        }

        #[test]
        fn a_program_sees_the_size() {
            let id = open(obj! { "cols" => 90, "rows" => 20 }, &["cmd", "/C", "mode con & set /p x=ready & mode con"]).unwrap();
            wait_text(id, "ready");
            handle("resize", &obj! { "id" => id, "cols" => 100, "rows" => 40 }).unwrap();
            // The size and the input come to the console in different ways.
            thread::sleep(Duration::from_secs(1));
            write(id, "\r");
            let text = plain(&wait_exit(id).0).replace(char::is_whitespace, "");
            // Lines, then columns, in the language of this computer.
            let (before, after) = text.split_once("ready").unwrap();
            assert!(before.contains(":20") && before.contains(":90") && after.contains(":40") && after.contains(":100"), "{text:?}");
        }

        #[test]
        fn a_size_of_zero_is_fine() {
            // A hidden panel has no size.
            let id = open(obj! { "cols" => 0, "rows" => 0 }, &["cmd", "/C", "set /p x=go & exit 4"]).unwrap();
            handle("resize", &obj! { "id" => id, "cols" => 0, "rows" => 0 }).unwrap();
            handle("resize", &obj! { "id" => id, "cols" => 80, "rows" => 24 }).unwrap();
            write(id, "\r");
            assert_eq!(wait_exit(id).1, 4);
        }

        #[test]
        fn takes_a_folder_a_script_and_variables() {
            let dir = folder("folder");
            fs::write(dir.join("say it.cmd"), "@echo in %CD%\r\n@echo args %*\r\n").unwrap();
            let args = || obj! { "cwd" => path_text(&dir), "env" => obj! { "DEWIM_X" => "a b=c", "username" => "someone", "no" => Json::Null } };
            // By its path, without the ending.
            let script = path_text(&dir.join("say it"));
            let (text, code) = wait_exit(open(args(), &[&script, "a b", "x&echo bad", "%USERNAME%", "\"q\""]).unwrap());
            let text = plain(&text);
            let name = dir.file_name().unwrap().to_str().unwrap();
            assert!(text.contains(&format!("\\{name}")) && code == 0, "{code} {text:?}");
            assert!(text.contains(r#"args "a b" "x&echo bad" "%USERNAME%" """q""""#), "{text:?}");
            let (text, _) = wait_exit(open(args(), &["cmd", "/C", r#"echo "[%DEWIM_X%]" [%USERNAME%] [%TERM%] [%SystemRoot%]"#]).unwrap());
            let text = plain(&text);
            assert!(text.contains(r#""[a b=c]" [someone] [xterm-256color] ["#) && !text.contains("SystemRoot"), "{text:?}");
            assert!(open(args(), &[&script, "two\nlines"]).unwrap_err().contains("several lines"));
            assert!(open(obj! { "cwd" => path_text(&dir.join("none")) }, &[]).unwrap_err().starts_with("Folder not found"));
            assert_eq!(open(obj! {}, &["no-such-program"]).unwrap_err(), "no-such-program isn't installed.");
            fs::remove_dir_all(&dir).unwrap();
        }

        /// Whether a file can be deleted within some seconds, which it can't be while a program writes to it.
        fn goes(path: &Path) -> bool {
            (0..1000).any(|_| fs::remove_file(path).is_ok() || { thread::sleep(Duration::from_millis(20)); false })
        }

        #[test]
        fn closing_ends_all_programs() {
            let dir = folder("close");
            // ping is started by the second cmd, which the first one started.
            let id = open(obj! { "cwd" => path_text(&dir) }, &["cmd", "/C", "echo ready & cmd /C ping -n 300 127.0.0.1 > out.txt"]).unwrap();
            wait_text(id, "ready");
            let out = dir.join("out.txt");
            // The file is there before ping is.
            (0..LOOKS).take_while(|_| !out.exists()).for_each(|_| thread::sleep(Duration::from_millis(10)));
            thread::sleep(Duration::from_secs(2));
            assert!(fs::remove_file(&out).is_err());
            handle("close", &obj! { "id" => id }).unwrap();
            wait_exit(id);
            assert!(goes(&out));
            // And again, when there is nothing left to close.
            handle("close", &obj! { "id" => id }).unwrap();
            fs::remove_dir_all(&dir).unwrap();
        }

        /// Keeps the file with the first name open, until there is one named "stop". With a second
        /// argument it ignores that its console closes.
        const HOLD: &str = r#"
import ctypes, os, sys, time
if len(sys.argv) > 2:
    ignore = ctypes.WINFUNCTYPE(ctypes.c_int, ctypes.c_uint)(lambda event: time.sleep(300) or 1)
    ctypes.windll.kernel32.SetConsoleCtrlHandler(ignore, 1)
file = open(sys.argv[1], "w")
end = time.time() + 200
while time.time() < end and not os.path.exists("stop"):
    time.sleep(0.05)
"#;
        fn hold(dir: &Path, cmd: &[&str], files: &[&str]) -> i64 {
            fs::write(dir.join("hold.py"), HOLD).unwrap();
            let id = open(obj! { "cwd" => path_text(dir) }, cmd).unwrap();
            for file in files {
                (0..LOOKS).take_while(|_| !dir.join(file).exists()).for_each(|_| thread::sleep(Duration::from_millis(10)));
                assert!(fs::remove_file(dir.join(file)).is_err(), "{file}: {:?}", seen(id));
            }
            id
        }

        #[test]
        fn closing_keeps_programs_with_windows() {
            let dir = folder("windows");
            // pythonw is Python for programs with windows, so it gets no console.
            let line = r#"start "" pythonw hold.py window & start /b python hold.py ignores x & python hold.py waits"#;
            let id = hold(&dir, &["cmd", "/C", line], &["window", "ignores", "waits"]);
            let mut inside = find(id).unwrap().tty.programs();
            inside.sort();
            assert_eq!(inside, ["cmd", "python", "python"]);
            handle("close", &obj! { "id" => id }).unwrap();
            wait_exit(id);
            assert!(goes(&dir.join("waits")) && goes(&dir.join("ignores")));
            thread::sleep(Duration::from_secs(1));
            assert!(fs::remove_file(dir.join("window")).is_err());
            fs::write(dir.join("stop"), "").unwrap();
            assert!(goes(&dir.join("window")));
            let _ = fs::remove_dir_all(&dir);
        }

        #[test]
        fn stopping_ends_the_program_itself_even_with_windows() {
            let dir = folder("direct");
            let id = hold(&dir, &["pythonw", "hold.py", "window"], &["window"]);
            handle("close", &obj! { "id" => id }).unwrap();
            wait_exit(id);
            assert!(goes(&dir.join("window")));
            let _ = fs::remove_dir_all(&dir);
        }

        #[test]
        fn background_job_does_not_keep_it_open() {
            let dir = folder("background");
            let id = open(obj! { "cwd" => path_text(&dir) }, &["cmd", "/C", "start /b ping -n 300 127.0.0.1 > out.txt & exit 3"]).unwrap();
            assert_eq!(wait_exit(id).1, 3);
            assert!(goes(&dir.join("out.txt")));
            fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn several_at_once() {
            let ids: Vec<_> = (0..8).map(|i| thread::spawn(move || run(&["cmd", "/C", &format!("echo number-{i}. & exit {i}")]))).collect();
            for (i, id) in ids.into_iter().enumerate() {
                let (text, code) = wait_exit(id.join().unwrap());
                assert!(plain(&text).contains(&format!("number-{i}.")) && code == i as i64, "{i} {code} {text:?}");
            }
        }

        #[test]
        fn opens_powershell() {
            let id = run(&[]);
            write(id, "echo \"is-$(40+2)\"\r");
            wait_text(id, "is-42");
            write(id, "exit 5\r");
            assert_eq!(wait_exit(id).1, 5);
        }

        #[test]
        fn measures_time_and_memory() {
            let measured = |cmd: &[&str]| {
                let id = open(obj! { "measure" => true }, cmd).unwrap();
                let (text, code) = wait_exit(id);
                assert_eq!(code, 0, "{text:?}");
                let events = lock(&EVENTS);
                let end = events.iter().find(|(n, v)| n == "pty-exit" && v.get("id").as_i64() == Some(id)).unwrap();
                let get = |k: &str| end.1.get("usage").get(k).as_f64().unwrap_or(0.0);
                (get("ms"), get("cpu_ms"), get("peak_kb") / 1024.0)
            };
            // ping waits a second between its two tries.
            let (ms, cpu, mb) = measured(&["ping", "-n", "2", "127.0.0.1"]);
            assert!(ms >= 900.0 && cpu < 900.0 && mb > 0.3 && mb < 50.0, "{ms} {cpu} {mb}");
            let big = "import time; x = bytearray(300 << 20); [0 for _ in iter(lambda: time.process_time() < 0.5, False)]";
            // Also when it was started by the program that Dewim started.
            for cmd in [&["python", "-c", big][..], &["cmd", "/C", "python", "-c", big]] {
                let (ms, cpu, mb) = measured(cmd);
                assert!(ms >= 400.0 && cpu >= 400.0 && (300.0..420.0).contains(&mb), "{cmd:?} {ms} {cpu} {mb}");
            }
        }
    }

    #[cfg(target_os = "linux")]
    mod linux {
        use super::*;

        /// Run a shell script on a pty and return its id.
        fn run(script: &str) -> i64 {
            let cmd = Json::from(vec!["sh", "-c", script]);
            handle("open", &obj! { "cols" => 80, "rows" => 24, "cwd" => "/", "cmd" => cmd }).unwrap().as_i64().unwrap()
        }

        /// An empty folder to be a shell's home, so no one's own startup files run.
        fn empty_home(name: &str) -> String {
            let dir = std::env::temp_dir().join(format!("dewim-pty-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            dir.to_str().unwrap().to_owned()
        }

        #[test]
        fn opens_the_users_shell() {
            // With no command it is $SHELL. What that prints depends on its startup
            // files (zsh may start a setup wizard), so only the program is checked here.
            let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
            let home = empty_home("login");
            let env = obj! { "HOME" => &home, "ZDOTDIR" => &home, "XDG_CONFIG_HOME" => &home };
            let id = handle("open", &obj! { "cols" => 80, "rows" => 24, "cwd" => "/", "env" => env }).unwrap().as_i64().unwrap();
            let exe = std::fs::read_link(format!("/proc/{}/exe", find(id).unwrap().tty.pid)).unwrap();
            assert_eq!(exe, crate::os::canonicalize(&shell).unwrap());
            handle("close", &obj! { "id" => id }).unwrap();
            wait_exit(id);
            let _ = std::fs::remove_dir_all(&home);
        }

        #[test]
        fn runs_a_shell() {
            // A plain sh with no startup files, history or key bindings of this computer.
            let home = empty_home("sh");
            let env = obj! { "HOME" => &home, "ENV" => "", "INPUTRC" => "/dev/null", "LC_ALL" => "C.UTF-8" };
            let args = obj! { "cols" => 80, "rows" => 24, "cwd" => "/", "cmd" => Json::from(vec!["sh"]), "env" => env };
            let id = handle("open", &args).unwrap().as_i64().unwrap();
            // $((…)) so the echoed command line doesn't match by itself.
            write(id, "stty size; tty; echo $TERM $PWD é$((40+2))\n");
            wait_text(id, "xterm-256color / é42");
            wait_text(id, "24 80\r\n/dev/pts/");
            handle("resize", &obj! { "id" => id, "cols" => 100, "rows" => 40 }).unwrap();
            write(id, "stty size\n");
            wait_text(id, "40 100\r\n");
            write(id, "exit 7\n");
            assert_eq!(wait_exit(id).1, 7);
            assert!(handle("write", &obj! { "id" => id, "data" => "x" }).is_err());
            let _ = std::fs::remove_dir_all(&home);
        }

        #[test]
        fn measures_time_and_memory() {
            let measured = |cmd: Vec<&str>| {
                let args = obj! { "cols" => 80, "rows" => 24, "cwd" => "/", "cmd" => Json::from(cmd), "measure" => true };
                let id = handle("open", &args).unwrap().as_i64().unwrap();
                assert_eq!(wait_exit(id).1, 0);
                let events = lock(&EVENTS);
                let end = events.iter().find(|(n, v)| n == "pty-exit" && v.get("id").as_i64() == Some(id)).unwrap();
                let get = |k: &str| end.1.get("usage").get(k).as_f64().unwrap_or(0.0);
                (get("ms"), get("cpu_ms"), get("peak_kb") / 1024.0)
            };
            let (ms, cpu, mb) = measured(vec!["sleep", "0.4"]);
            assert!((390.0..900.0).contains(&ms) && cpu < 100.0 && mb > 0.3 && mb < 20.0, "{ms} {cpu} {mb}");
            // Even a program that is gone at once, though its memory may not be seen.
            let (ms, cpu, mb) = measured(vec!["true"]);
            assert!(ms < 200.0 && ms >= cpu && mb < 20.0, "{ms} {cpu} {mb}");
            let big = "import time\nx = bytearray(300 << 20)\nend = time.process_time() + 0.3\nwhile time.process_time() < end: pass";
            let (ms, cpu, mb) = measured(vec!["python3", "-c", big]);
            assert!(ms >= 300.0 && cpu >= 300.0 && (300.0..360.0).contains(&mb), "{ms} {cpu} {mb}");
        }

        #[test]
        fn ctrl_c_and_long_output() {
            let id = run("sleep 30");
            thread::sleep(Duration::from_millis(200));
            write(id, "\x03");
            assert_eq!(wait_exit(id).1, 130);
            let (text, code) = wait_exit(run("seq 1 60000; echo done"));
            assert!(code == 0 && text.ends_with("60000\r\ndone\r\n"));
            assert_eq!(text.lines().count(), 60001);
        }

        #[test]
        fn close_kills_stubborn_programs() {
            let id = run("trap '' HUP TERM INT; while :; do sleep 1; done");
            let pid = find(id).unwrap().tty.pid;
            thread::sleep(Duration::from_millis(200));
            handle("close", &obj! { "id" => id }).unwrap();
            assert_eq!(wait_exit(id).1, 128 + 9);
            assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        }

        #[test]
        fn background_job_does_not_keep_it_open() {
            let id = run("(trap '' HUP; sleep 8) & exit 0");
            assert_eq!(wait_exit(id).1, 0);
        }

        #[test]
        fn missing_program() {
            let cmd = Json::from(vec!["no-such-program"]);
            assert!(handle("open", &obj! { "cols" => 80, "rows" => 24, "cmd" => cmd }).is_err());
        }
    }
}
