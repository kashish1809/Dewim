//! Runs a helper program to its end, with a time limit, a limit on its output
//! and a way to stop it.

use std::{
    collections::BTreeMap,
    io::{Read, Write},
    os::unix::process::CommandExt,
    process::{Command, Output, Stdio},
    sync::{Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

const MAX_OUTPUT: u64 = 64 * 1024 * 1024;

struct Running {
    job: String,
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
pub fn run(cmd: &mut Command, job: &str, secs: u64) -> Result<Vec<u8>, String> {
    let out = output(cmd, &[], job, secs, MAX_OUTPUT)?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    let err = text(&out.stderr);
    Err(if err.is_empty() { text(&out.stdout) } else { err })
}

/// The same with some input, and whatever the program's exit code is. It may write up to `max` bytes.
pub fn output(cmd: &mut Command, input: &[u8], job: &str, secs: u64, max: u64) -> Result<Output, String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    cmd.stdin(if input.is_empty() { Stdio::null() } else { Stdio::piped() }).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    let mut child = {
        let mut list = running();
        let child = cmd
            .spawn()
            .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { format!("{name} is not installed") } else { e.to_string() })?;
        list.insert(child.id(), Running { job: job.to_owned(), stopped: false });
        child
    };
    if let Some(mut stdin) = child.stdin.take() {
        let input = input.to_vec();
        thread::spawn(move || stdin.write_all(&input)); // a program may end without reading it
    }
    // Past the limit the pipe closes, which ends the program.
    fn drain(r: Option<impl Read + Send + 'static>, max: u64) -> thread::JoinHandle<Vec<u8>> {
        thread::spawn(move || {
            let mut b = vec![];
            if let Some(r) = r {
                let _ = r.take(max).read_to_end(&mut b);
            }
            b
        })
    }
    let (out, err) = (drain(child.stdout.take(), max), drain(child.stderr.take(), max));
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
    // Something it left running may keep the pipes open.
    while !stopped && !late && !(out.is_finished() && err.is_finished()) {
        if Instant::now() > end {
            late = true;
            kill_group(child.id()); // its group still has that program, so the number isn't free
        }
        thread::sleep(Duration::from_millis(5));
    }
    if stopped {
        return Err(STOPPED.into());
    }
    if late {
        return Err(format!("{name} took too long and was stopped"));
    }
    let (stdout, stderr) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    if stdout.len().max(stderr.len()) as u64 == max {
        return Err(format!("{name} wrote too much and was stopped"));
    }
    Ok(Output { status: status?, stdout, stderr })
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
        // What a program leaves running doesn't keep Dewim waiting for ever.
        assert!(sh("sleep 30 & echo done", "a", 1).unwrap_err().contains("too long"));
        let cat = |text: &[u8], max| output(&mut Command::new("cat"), text, "a", 5, max);
        assert_eq!(cat(&[b'x'; 300_000], 1 << 20).unwrap().stdout.len(), 300_000);
        assert!(cat(&[b'x'; 300_000], 1000).unwrap_err().contains("too much"));
        let mut early = Command::new("sh");
        assert_eq!(output(early.args(["-c", "exit 4"]), &[b'x'; 300_000], "a", 5, 1000).unwrap().status.code(), Some(4));
        assert!(t.elapsed() < Duration::from_secs(20));
    }
}
