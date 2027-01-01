//! Watches a folder on the other computer from over there, since inotify sees
//! nothing through sshfs, and notices when the connection is gone.

use super::{shell, Conn};
use crate::{emit, files::HIDDEN};
use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Read},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc::{channel, RecvTimeoutError},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

/// Without a sign of life for this long, the connection is lost.
const SILENCE: Duration = Duration::from_secs(13);
/// sshfs and the kernel remember for a second each what a file was like, so news waits until they look again.
const CACHED: Duration = Duration::from_millis(2100);
const MAX_PATHS: usize = 500;

/// Says every 3 seconds on stderr that it lives. On stdout come the files and folders
/// that are newer than the last look, then "end". Big folders are looked at less often,
/// so that looking takes about a tenth of the time, but at least every ten minutes: the
/// clock may jump. It waits in short steps, or it would outlive a lost connection.
fn script(root: Option<&str>) -> String {
    let Some(root) = root else { return "while echo . >&2; do sleep 3; done".into() };
    let hidden = HIDDEN.iter().map(|n| format!("-name {}", shell::quote(n))).collect::<Vec<_>>().join(" -o ");
    format!(
        r#"cd -- {root} || exit 1
t=$(mktemp -d "${{TMPDIR:-/tmp}}/dewim.XXXXXX") || exit 1
trap 'exit' HUP INT PIPE TERM
trap 'rm -rf "$t"; kill "$h" 2>/dev/null' EXIT
(trap - EXIT; while echo . >&2; do sleep 3; done) &
h=$! w=3
g=$(git rev-parse --absolute-git-dir 2>/dev/null)
: >"$t/a"
while
  while [ "$w" -gt 0 ] && sleep 3 && kill -0 "$h" 2>/dev/null; do w=$((w - 3)); done
  [ "$w" -le 0 ]
do
  : >"$t/b"; s=$(date +%s)
  nice find . -xdev \( {hidden} \) -prune -o \( -type d -o -type f \) -newer "$t/a" -print 2>/dev/null | head -n {most}
  [ -z "$g" ] || [ -z "$(find "$g/HEAD" "$g/index" "$g/refs" -newer "$t/a" 2>/dev/null | head -n 1)" ] || echo git
  mv "$t/b" "$t/a"; w=$(($(date +%s) - s)); w=$((w > 60 ? 600 : w > 1 ? 10 * w : 3))
  echo end
done"#,
        root = shell::quote(root),
        most = MAX_PATHS + 1,
    )
}

enum End {
    Stopped,
    /// The watcher ended.
    Broken,
    /// Nothing comes through any more.
    Silent,
}

pub fn run(conn: &Arc<Conn>, stop: &AtomicBool, root: Option<&str>) {
    let rest = |secs: u64| (0..secs * 5).any(|_| stop.load(SeqCst) || { thread::sleep(Duration::from_millis(200)); false });
    // While it was away, anything may have changed.
    let mut news = root.map(|_| News { all: true, git: true, ..News::default() });
    loop {
        match follow(conn, stop, root, news.take().unwrap_or_default()) {
            End::Stopped => return,
            End::Silent => break,
            // Only the watcher may have ended, for want of a folder or of space.
            End::Broken if stop.load(SeqCst) || conn.hello().is_err() => break,
            End::Broken => {}
        }
        if rest(5) {
            return;
        }
    }
    let retry = super::lock(&conn.state).keys;
    if !conn.lose(stop) {
        return;
    }
    conn.tell("lost", retry);
    let mut pause = 2;
    while retry && !rest(pause) {
        let _one = super::lock(&conn.connecting);
        if stop.load(SeqCst) {
            return;
        }
        // When it works, a new watcher has taken over.
        match conn.open() {
            Ok(answer) if answer.get("signin").is_null() => return,
            Ok(_) => return conn.tell("lost", false),
            Err(_) => pause = (pause * 2).min(30),
        }
    }
}

#[derive(Default)]
struct News {
    paths: BTreeSet<String>,
    git: bool,
    all: bool,
}

fn follow(conn: &Conn, stop: &AtomicBool, root: Option<&str>, mut news: News) -> End {
    let mut cmd = conn.ssh(&["-T"]);
    cmd.args(["--", &conn.host.name, &shell::any_shell(&script(root))]);
    let Ok(mut child) = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).current_dir("/").spawn() else { return End::Broken };
    // None is a sign of life.
    let (tx, rx) = channel::<Option<String>>();
    if let (Some(out), Some(mut err)) = (child.stdout.take(), child.stderr.take()) {
        let alive = tx.clone();
        thread::spawn(move || {
            let mut buf = [0; 256];
            while err.read(&mut buf).is_ok_and(|n| n > 0) && alive.send(None).is_ok() {}
        });
        thread::spawn(move || {
            for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
                if tx.send(Some(String::from_utf8_lossy(&line).into_owned())).is_err() {
                    break;
                }
            }
        });
    }
    let base = root.map(|r| format!("{}{}", conn.mount.display(), r.trim_end_matches('/'))).unwrap_or_default();
    let mut heard = Instant::now();
    let mut due = (news.all).then(|| Instant::now() + CACHED);
    let end = loop {
        if stop.load(SeqCst) {
            break End::Stopped;
        }
        if due.is_some_and(|t| t <= Instant::now()) {
            due = None;
            let News { paths, git, all } = std::mem::take(&mut news);
            emit("files-watch", &obj! { "paths" => if all { vec![] } else { paths.into_iter().collect::<Vec<_>>() }, "git" => git, "all" => all });
        }
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(line) => {
                heard = Instant::now();
                match line.as_deref() {
                    None => {}
                    Some("end") if news.all || news.git || !news.paths.is_empty() => due = Some(due.unwrap_or(heard + CACHED)),
                    Some("git") => news.git = true,
                    Some(".") => drop(news.paths.insert(base.clone())),
                    Some(path) => if let Some(path) = path.strip_prefix("./").filter(|p| !super::climbs(p)) {
                        news.paths.insert(format!("{base}/{path}"));
                        news.all |= news.paths.len() > MAX_PATHS;
                    },
                }
            }
            Err(RecvTimeoutError::Timeout) if heard.elapsed() < SILENCE => {}
            Err(RecvTimeoutError::Timeout) => break End::Silent,
            Err(RecvTimeoutError::Disconnected) => break End::Broken,
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    end
}

/// The script is for the other computer, so it is only tried on systems like those.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn the_script_reports_what_is_new() {
        let dir = std::env::temp_dir().join(format!("dewim-monitor {}", std::process::id()));
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::create_dir_all(dir.join("node_modules")).unwrap();
        fs::write(dir.join("old"), "").unwrap();
        // The same loop without the waiting.
        let quick = script(dir.to_str()).replace("sleep 3", "sleep 1");
        let mut child = crate::os::command("sh").args(["-c", &quick]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        thread::sleep(Duration::from_millis(400));
        fs::write(dir.join("sub/é new"), "").unwrap();
        fs::write(dir.join("node_modules/x"), "").unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map(Result::unwrap);
        let first: Vec<String> = lines.by_ref().take_while(|l| l != "end").collect();
        assert_eq!(first, ["./sub", "./sub/é new"]);
        assert!(lines.by_ref().take_while(|l| l != "end").next().is_none());
        drop(lines);
        extern "C" { fn kill(pid: i32, sig: i32) -> i32; }
        unsafe { kill(child.id() as i32, 15) };
        assert!(child.wait().is_ok());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_script_ends_with_the_connection() {
        // As sshd leaves it: its output is closed, and nothing else tells it. A big folder made it wait for a minute.
        let slow = script(Some("/")).replace("sleep 3", "sleep 1").replace("w=3", "w=60");
        let mut child = crate::os::command("sh").args(["-c", &slow]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        thread::sleep(Duration::from_millis(500));
        drop((child.stdout.take(), child.stderr.take()));
        let end = Instant::now() + Duration::from_secs(20);
        while child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "still there");
            thread::sleep(Duration::from_millis(100));
        }
    }
}
