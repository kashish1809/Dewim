//! Runs a helper program to its end, with a time limit, a limit on its output
//! and a way to stop it.

use std::{
    collections::BTreeMap,
    io::Read,
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    sync::{Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

const MAX_OUTPUT: u64 = 64 * 1024 * 1024;

struct Running {
    job: &'static str,
    stopped: bool,
}

/// Programs at work, by process id.
static RUNNING: Mutex<BTreeMap<u32, Running>> = Mutex::new(BTreeMap::new());

fn running() -> MutexGuard<'static, BTreeMap<u32, Running>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// The error of a program that `stop` ended.
pub const STOPPED: &str = "Stopped.";

/// Run a program and return what it writes to stdout. The error is what it
/// writes to stderr. After `secs` it is killed, with everything it started.
pub fn run(cmd: &mut Command, job: &'static str, secs: u64) -> Result<Vec<u8>, String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    let mut child = {
        let mut list = running();
        let child = cmd
            .spawn()
            .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { format!("{name} is not installed") } else { e.to_string() })?;
        list.insert(child.id(), Running { job, stopped: false });
        child
    };
    // Past the limit the pipe closes, which ends the program.
    fn drain(r: Option<impl Read + Send + 'static>) -> thread::JoinHandle<Vec<u8>> {
        thread::spawn(move || {
            let mut b = vec![];
            if let Some(r) = r {
                let _ = r.take(MAX_OUTPUT).read_to_end(&mut b);
            }
            b
        })
    }
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let end = Instant::now() + Duration::from_secs(secs);
    let mut late = false;
    let (status, stopped) = loop {
        // Under the lock, so that `stop` never signals a process id that is free again.
        let mut list = running();
        match child.try_wait() {
            Ok(None) if !late && Instant::now() > end => {
                late = true;
                kill_group(child.id());
            }
            Ok(None) => {}
            Ok(Some(status)) => break (Ok(status), list.remove(&child.id()).is_some_and(|r| r.stopped)),
            Err(e) => break (Err(e.to_string()), list.remove(&child.id()).is_some_and(|r| r.stopped)),
        }
        drop(list);
        thread::sleep(Duration::from_millis(15));
    };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    if stopped {
        return Err(STOPPED.into());
    }
    if late {
        return Err(format!("{name} took too long and was stopped"));
    }
    if out.len() as u64 == MAX_OUTPUT {
        return Err(format!("{name} wrote too much and was stopped"));
    }
    if status?.success() {
        return Ok(out);
    }
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    let err = text(&err);
    Err(if err.is_empty() { text(&out) } else { err })
}

fn kill_group(pid: u32) {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // SAFETY: plain system call, on the process group made for that program, which isn't reaped yet.
    unsafe { kill(-(pid as i32), 9) };
}

/// Stop the programs of one job.
pub fn stop(job: &str) {
    for (pid, r) in running().iter_mut().filter(|(_, r)| r.job == job) {
        r.stopped = true;
        kill_group(*pid);
    }
}

pub fn shutdown() {
    for (pid, r) in running().iter_mut() {
        r.stopped = true;
        kill_group(*pid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str, job: &'static str, secs: u64) -> Result<Vec<u8>, String> {
        run(Command::new("sh").args(["-c", script]), job, secs)
    }

    #[test]
    fn runs_limits_and_stops_programs() {
        assert_eq!(sh("echo out; echo err >&2", "a", 5).unwrap(), b"out\n");
        assert_eq!(sh("echo out; echo err >&2; exit 3", "a", 5).unwrap_err(), "err");
        assert_eq!(sh("echo out; exit 3", "a", 5).unwrap_err(), "out");
        assert_eq!(run(&mut Command::new("no-such-program"), "a", 5).unwrap_err(), "no-such-program is not installed");
        let t = Instant::now();
        assert!(sh("sleep 30 & sleep 30", "a", 1).unwrap_err().contains("too long"));
        assert!(sh("yes", "a", 30).unwrap_err().contains("too much"));
        let slow = thread::spawn(|| sh("sleep 30", "tool-test", 60));
        thread::sleep(Duration::from_millis(200));
        stop("another job");
        assert!(!slow.is_finished());
        stop("tool-test");
        assert_eq!(slow.join().unwrap().unwrap_err(), STOPPED);
        assert!(t.elapsed() < Duration::from_secs(20));
    }
}
