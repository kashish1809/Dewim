//! Terminals: runs a shell on a pseudo-terminal (pty). Linux only for now.

use crate::{Json, Res};

#[cfg(target_os = "linux")]
pub use linux::{handle, shutdown};

#[cfg(not(target_os = "linux"))]
pub fn handle(_cmd: &str, _args: &Json) -> Res {
    Err("The terminal only works on Linux for now.".into())
}
#[cfg(not(target_os = "linux"))]
pub fn shutdown() {}

/// Take the text out of `buf`, leaving a character that is still incomplete.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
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

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    #[cfg(not(test))]
    use crate::emit;
    #[cfg(test)]
    use tests::emit;
    use std::{
        collections::HashMap,
        ffi::{c_char, c_int, c_ulong, CStr, OsStr},
        fs::{File, OpenOptions},
        io::{Error, ErrorKind, Read, Write},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{ffi::OsStrExt, fs::OpenOptionsExt, net::UnixStream, process::{CommandExt, ExitStatusExt}},
        },
        process::{Command, ExitStatus},
        sync::{
            atomic::{AtomicI64, Ordering},
            Arc, Condvar, Mutex, MutexGuard,
        },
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

    struct Pty {
        master: File,
        /// Keeps the parts of a long write together.
        write: Mutex<()>,
        /// Also the process group, because the shell leads its own session.
        pid: c_int,
        ended: Mutex<bool>,
        on_end: Condvar,
    }

    static PTYS: Mutex<Option<HashMap<i64, Arc<Pty>>>> = Mutex::new(None);
    static NEXT_ID: AtomicI64 = AtomicI64::new(1);

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn find(id: i64) -> Option<Arc<Pty>> {
        lock(&PTYS).as_ref()?.get(&id).cloned()
    }

    pub fn handle(cmd: &str, a: &Json) -> Res {
        match cmd {
            "open" => open(a),
            "write" => {
                let data = a.str_arg("data")?;
                let pty = find(a.int_arg("id")?).ok_or("This terminal has ended.")?;
                let _turn = lock(&pty.write);
                (&pty.master).write_all(data.as_bytes()).map_err(|e| e.to_string())?;
                Ok(Json::Null)
            }
            "resize" => {
                let pty = find(a.int_arg("id")?).ok_or("This terminal has ended.")?;
                resize(&pty.master, a)?;
                Ok(Json::Null)
            }
            "close" => {
                if let Some(pty) = find(a.int_arg("id")?) {
                    pty.hang_up();
                    pty.finish(Instant::now() + Duration::from_secs(1));
                }
                Ok(Json::Null)
            }
            _ => Err(format!("unknown command pty.{cmd}")),
        }
    }

    pub fn shutdown() {
        let all: Vec<_> = lock(&PTYS).iter().flat_map(|m| m.values().cloned()).collect();
        all.iter().for_each(|p| p.hang_up());
        let end = Instant::now() + Duration::from_millis(500);
        all.iter().for_each(|p| p.finish(end));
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

    fn resize(master: &File, a: &Json) -> Result<(), String> {
        let size = |key| a.int_arg(key).map(|n| n.clamp(1, 10_000) as u16);
        let ws = WinSize { rows: size("rows")?, cols: size("cols")?, x: 0, y: 0 };
        check(unsafe { ioctl(master.as_raw_fd(), TIOCSWINSZ, &ws) }).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn open(a: &Json) -> Res {
        let args: Vec<&str> = a.get("cmd").as_arr().unwrap_or(&[]).iter().filter_map(Json::as_str).collect();
        let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
        let (program, args) = args.split_first().map_or((shell.as_str(), &[][..]), |(p, rest)| (*p, rest));

        // In a folder on another computer, everything runs over there.
        let place = a.get("cwd").as_str().and_then(crate::ssh::locate);

        let (master, slave) = new_pty().map_err(|e| format!("Couldn't open a terminal: {e}"))?;
        resize(&master, a)?;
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
                let mut cmd = Command::new(program);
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

        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let pty = Arc::new(Pty {
            master,
            write: Mutex::new(()),
            pid: child.id() as c_int,
            ended: Mutex::new(false),
            on_end: Condvar::new(),
        });
        lock(&PTYS).get_or_insert_with(HashMap::new).insert(id, pty.clone());

        // One thread waits for the exit, the other reads. A background job can
        // keep the pty open after the shell ends, so the reader needs a signal:
        // `alive` closes when the shell has ended.
        let pair = UnixStream::pair();
        let (alive, ended) = match pair {
            Ok(p) => p,
            Err(e) => {
                pty.signal(SIGKILL);
                let _ = child.wait();
                lock(&PTYS).as_mut().map(|m| m.remove(&id));
                return Err(e.to_string());
            }
        };
        let waiter = {
            let pty = pty.clone();
            thread::spawn(move || {
                // Not child.wait(), which doesn't tell what the program used.
                let (status, usage) = wait_measured(pty.pid, start, own_kb, measure);
                *lock(&pty.ended) = true;
                pty.on_end.notify_all();
                drop(alive);
                // Like a shell: 128 + signal number when it was killed.
                (status.and_then(|s| s.code().or(s.signal().map(|n| 128 + n))), usage)
            })
        };
        thread::spawn(move || {
            read_loop(id, &pty.master, &ended);
            let (code, mut usage) = waiter.join().unwrap_or((None, Json::Null));
            if let (true, Json::Obj(u)) = (far, &mut usage) {
                u.retain(|k, _| k == "ms");
            }
            lock(&PTYS).as_mut().map(|m| m.remove(&id));
            emit("pty-exit", &obj! { "id" => id, "code" => code, "usage" => if measure { usage } else { Json::Null } });
        });
        Ok(id.into())
    }

    fn read_loop(id: i64, mut master: &File, ended: &UnixStream) {
        let mut chunk = [0; 16 * 1024];
        let mut buf = vec![];
        let mut stop_at = None;
        let send = |text: String| {
            if !text.is_empty() {
                emit("pty-data", &obj! { "id" => id, "data" => text });
            }
        };
        loop {
            let mut fds = [
                PollFd { fd: master.as_raw_fd(), events: POLLIN, revents: 0 },
                PollFd { fd: ended.as_raw_fd(), events: POLLIN, revents: 0 },
            ];
            if unsafe { poll(fds.as_mut_ptr(), 2, -1) } < 0 {
                if Error::last_os_error().kind() == ErrorKind::Interrupted { continue }
                break;
            }
            if fds[1].revents != 0 {
                // Show what is left, but don't follow a background job forever.
                let end = *stop_at.get_or_insert_with(|| Instant::now() + Duration::from_millis(500));
                if fds[0].revents == 0 || Instant::now() > end { break }
            }
            if fds[0].revents == 0 { continue }
            // Reads give at most 4 KB; join what is ready into one event.
            let mut open = true;
            while buf.len() < 64 * 1024 {
                match master.read(&mut chunk) {
                    Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    // EIO: every program has closed its end.
                    _ => { open = false; break }
                }
                fds[0].revents = 0;
                if unsafe { poll(fds.as_mut_ptr(), 1, 0) } < 1 { break }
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
        /// Signal the shell and whatever runs in the foreground, which has a
        /// process group of its own.
        fn signal(&self, sig: c_int) {
            let ended = lock(&self.ended);
            if *ended { return }
            unsafe {
                let front = tcgetpgrp(self.master.as_raw_fd());
                if front > 1 && front != self.pid {
                    kill(-front, sig);
                }
                kill(-self.pid, sig);
            }
        }

        fn hang_up(&self) {
            self.signal(SIGHUP);
        }

        /// Wait for the shell to end; kill it if it hasn't by `end`.
        fn finish(&self, end: Instant) {
            let wait = |limit: Instant| {
                let left = limit.saturating_duration_since(Instant::now());
                let ended = lock(&self.ended);
                *self.on_end.wait_timeout_while(ended, left, |e| !*e).unwrap_or_else(|e| e.into_inner()).0
            };
            if !wait(end) {
                self.signal(SIGKILL);
                wait(Instant::now() + Duration::from_secs(1));
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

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
        fn wait_exit(id: i64) -> (String, i64) {
            for _ in 0..500 {
                if let (text, Some(code)) = seen(id) { return (text, code) }
                thread::sleep(Duration::from_millis(10));
            }
            panic!("terminal didn't end: {:?}", seen(id));
        }
        fn wait_text(id: i64, want: &str) {
            for _ in 0..500 {
                if seen(id).0.contains(want) { return }
                thread::sleep(Duration::from_millis(10));
            }
            panic!("no {want:?} in {:?}", seen(id).0);
        }

        /// Run a shell script on a pty and return its id.
        fn run(script: &str) -> i64 {
            let cmd = Json::from(vec!["sh", "-c", script]);
            handle("open", &obj! { "cols" => 80, "rows" => 24, "cwd" => "/", "cmd" => cmd }).unwrap().as_i64().unwrap()
        }
        fn write(id: i64, data: &str) {
            handle("write", &obj! { "id" => id, "data" => data }).unwrap();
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
            let exe = std::fs::read_link(format!("/proc/{}/exe", find(id).unwrap().pid)).unwrap();
            assert_eq!(exe, std::fs::canonicalize(&shell).unwrap());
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
            let pid = find(id).unwrap().pid;
            thread::sleep(Duration::from_millis(200));
            handle("close", &obj! { "id" => id }).unwrap();
            assert_eq!(wait_exit(id).1, 128 + SIGKILL as i64);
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

#[cfg(test)]
mod tests {
    use super::take_utf8;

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
}
