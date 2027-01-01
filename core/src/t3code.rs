//! Runs T3 Code, a separate program that controls coding agents, for the open
//! folder. Its page refuses to be framed, so Dewim shows it in its own window.

use crate::{desktop_app as app, os::{self, Start}, trust, Json, Res};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{mpsc, Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

const DESKTOP: &[&str] = &["t3code", "t3code-nightly"];
const MISSING: &str = if cfg!(windows) {
    "T3 Code isn't installed. Install the app with: winget install T3Tools.T3Code\n\
    To use it in a Dewim window, install its command line instead: npm install -g t3"
} else {
    "T3 Code isn't installed. Install the app with: paru -S t3code-bin\n\
    To use it in a Dewim window, install its command line instead: npm install -g t3"
};
/// The first start prepares a database, which can take a while.
const START: Duration = Duration::from_secs(90);
const ASK: Duration = Duration::from_secs(30);

/// The server Dewim started, if any. Locked only briefly, so quitting never waits for a start.
static SERVER: Mutex<Option<Child>> = Mutex::new(None);
/// Held while a folder is being opened, so two clicks can't start two servers.
static OPENING: Mutex<()> = Mutex::new(());

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "status" => Ok(obj! {
            "installed" => app::find(&["t3"]).or_else(|| app::find(DESKTOP)).is_some(),
            "icon" => app::icon(DESKTOP).or_else(|| page_icon(&app::find(&["t3"])?, &home()?)),
        }),
        "running" => Ok(running().into()),
        "open" => {
            let root = a.str_arg("root")?;
            // Agents run commands in the folder.
            trust::require(root)?;
            if let Some(t3) = app::find(&["t3"]) {
                return open(&t3, root).map(|url| obj! { "url" => url });
            }
            let desktop = app::find(DESKTOP).ok_or(MISSING)?;
            app::launch(&desktop, "T3 Code", None)?;
            Ok(obj! { "url" => Json::Null })
        }
        "ask" => {
            let root = a.str_arg("root")?;
            trust::require(root)?;
            // The app alone has no way to hand it a question.
            let Some(t3) = app::find(&["t3"]) else { return Ok(obj! { "url" => Json::Null, "started" => false }) };
            ask(&t3, root, a.str_arg("prompt")?)
        }
        _ => Err(format!("unknown command t3code.{cmd}")),
    }
}

/// Where T3 Code keeps its data and its downloaded versions.
fn home() -> Option<PathBuf> {
    let absolute = |name| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    absolute("T3CODE_HOME").or_else(|| os::home().map(|h| h.join(".t3")))
}

/// The logo from T3 Code's web page, which its command line brings along in a folder named client.
fn page_icon(t3: &Path, home: &Path) -> Option<String> {
    // Either beside the command, or, with the one from npm, in what that downloads on its first run.
    let beside = os::canonicalize(t3).ok().and_then(|p| Some(p.parent()?.to_owned()));
    let mut versions: Vec<_> = std::fs::read_dir(home.join("runtime/versions")).into_iter().flatten().flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    versions.sort();
    let places: Vec<PathBuf> = beside.into_iter().chain(versions.into_iter().rev().map(|(_, path)| path)).collect();
    // Best size for a button first.
    let files = ["client/icon-192x192.png", "client/apple-touch-icon.png", "client/favicon-32x32.png"];
    places.iter().find_map(|place| files.iter().find_map(|file| app::image(&place.join(file))))
}

/// Ends the server Dewim started; one started elsewhere is left alone.
pub fn shutdown() {
    if let Some(child) = server().take() {
        stop(child);
    }
}

fn server() -> MutexGuard<'static, Option<Child>> {
    SERVER.lock().unwrap_or_else(|e| e.into_inner())
}

fn running() -> bool {
    server().as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)))
}

/// The folder as T3 Code writes it.
fn native(root: &str) -> String {
    app::native(Path::new(root)).to_string_lossy().into_owned()
}

/// A one-time sign-in link to T3 Code with this folder as a project.
fn open(t3: &Path, root: &str) -> Result<String, String> {
    let root = &*native(root);
    let _guard = OPENING.lock().unwrap_or_else(|e| e.into_inner());
    if !running() {
        match start(t3, root) {
            Ok(url) => return Ok(url),
            // Started by its desktop app, as a service or in a terminal: join that one.
            Err(e) if e.contains("already running") => {}
            Err(e) => return Err(e),
        }
    }
    // It may know the folder already, so an error here is no reason to stop.
    let _ = run(command(t3, root).args(["project", "add", root]), ASK);
    // Not from the project: inside a Git worktree, `t3 pair` looks for a server of its own.
    let out = run(command(t3, "/").arg("pair"), ASK)?;
    out.lines().find_map(link).ok_or_else(|| format!("T3 Code didn't give a sign-in link.\n{}", last_lines(&out)))
}

/// Opens the folder and starts a thread in it with a question. `error` says why there is no thread.
fn ask(t3: &Path, root: &str, prompt: &str) -> Res {
    let url = open(t3, root)?;
    let root = &*native(root);
    // Straight after its start it may not list the folder yet.
    for left in (0..5).rev() {
        // The question goes in as input, so it can be long, and start with a dash.
        match run_with(command(t3, "/").args(["thread", "start", "--json", root, "-"]), prompt, ASK) {
            Ok(_) => return Ok(obj! { "url" => url, "started" => true }),
            Err(e) if left > 0 && (e.contains("No running T3 Code server") || e.contains("No T3 Code project")) => thread::sleep(Duration::from_secs(1)),
            Err(e) => return Ok(obj! { "url" => url, "started" => false, "error" => e }),
        }
    }
    unreachable!()
}

fn command(t3: &Path, dir: &str) -> Command {
    let mut cmd = os::command(t3);
    cmd.current_dir(dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).own_group();
    cmd
}

fn start(t3: &Path, root: &str) -> Result<String, String> {
    let mut cmd = command(t3, root);
    cmd.args(["start", "--host", "127.0.0.1", "--no-browser", "--auto-bootstrap-project-from-cwd", root]);
    let (child, lines) = spawn(&mut cmd)?;
    *server() = Some(child);
    let end = Instant::now() + START;
    let mut seen = String::new();
    // Its output goes on being read by `spawn`'s threads, so it never blocks on a full pipe.
    while let Ok(line) = lines.recv_timeout(end.saturating_duration_since(Instant::now())) {
        if let Some(url) = link(&line) {
            return Ok(url);
        }
        seen.push_str(&line);
        seen.push('\n');
    }
    shutdown();
    Err(format!("T3 Code didn't start.\n{}", last_lines(&seen)))
}

/// Everything a command prints, on both outputs.
fn run(cmd: &mut Command, limit: Duration) -> Result<String, String> {
    run_with(cmd, "", limit)
}

fn run_with(cmd: &mut Command, input: &str, limit: Duration) -> Result<String, String> {
    let (mut child, lines) = spawn(cmd.stdin(Stdio::piped()))?;
    if let Some(mut stdin) = child.stdin.take() {
        let input = input.to_owned();
        thread::spawn(move || {
            let _ = stdin.write_all(input.as_bytes());
        });
    }
    let end = Instant::now() + limit;
    let mut out = String::new();
    loop {
        match lines.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(line) => out.push_str(&(line + "\n")),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                stop(child);
                return Err("T3 Code didn't answer.".into());
            }
        }
    }
    match child.wait() {
        Ok(status) if status.success() => Ok(out),
        _ => Err(last_lines(&out)),
    }
}

fn spawn(cmd: &mut Command) -> Result<(Child, mpsc::Receiver<String>), String> {
    let mut child = cmd.spawn().map_err(|e| format!("Couldn't start T3 Code: {e}"))?;
    let (tx, rx) = mpsc::channel();
    let outputs: [Option<Box<dyn Read + Send>>; 2] =
        [child.stdout.take().map(|o| Box::new(o) as _), child.stderr.take().map(|o| Box::new(o) as _)];
    for output in outputs.into_iter().flatten() {
        let tx = tx.clone();
        thread::spawn(move || {
            for line in BufReader::new(output).split(b'\n').map_while(Result::ok) {
                // Nobody listening any more is fine: keep emptying the pipe.
                let _ = tx.send(String::from_utf8_lossy(&line).into_owned());
            }
        });
    }
    Ok((child, rx))
}

/// The sign-in link in a line such as "Pairing URL: http://127.0.0.1:3773/pair#token=…".
/// It always points at this computer: the token must not travel over the network.
fn link(line: &str) -> Option<String> {
    let line = line.trim();
    let url = line.strip_prefix("Pairing URL:").or_else(|| line.strip_prefix("pairingUrl:"))?.trim();
    let (host, rest) = url.strip_prefix("http://")?.split_once("/pair")?;
    let port: u16 = host.rsplit_once(':')?.1.parse().ok()?;
    let ok = rest.chars().all(|c| c.is_ascii_alphanumeric() || "#?=&%-_.~+".contains(c));
    ok.then(|| format!("http://127.0.0.1:{port}/pair{rest}"))
}

fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(6)..].join("\n")
}

/// Ask the whole process group to end, and insist after a while.
fn stop(mut child: Child) {
    if !matches!(child.try_wait(), Ok(None)) {
        return; // its number may belong to another program by now
    }
    os::end_tree(child.id());
    for _ in 0..50 {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    os::kill_tree(child.id());
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn links_always_point_at_this_computer() {
        let want = Some("http://127.0.0.1:3773/pair#token=aB-9_".to_string());
        assert_eq!(link("  pairingUrl: http://127.0.0.1:3773/pair#token=aB-9_"), want);
        assert_eq!(link("Pairing URL: http://192.168.1.5:3773/pair#token=aB-9_\r"), want);
        for bad in [
            "App link: t3code://pair",
            "Pairing URL: https://box.ts.net/pair#token=x",
            "Pairing URL: http://evil.example/pair#token=x",
            "Pairing URL: http://127.0.0.1:99999/pair#token=x",
            "Pairing URL: http://127.0.0.1:3773/pair#token=x y",
        ] {
            assert_eq!(link(bad), None, "{bad}");
        }
    }

    #[test]
    fn finds_the_logo() {
        let dir = std::env::temp_dir().join(format!("dewim-t3-logo-{}", std::process::id()));
        let command = dir.join(if cfg!(windows) { "t3/t3" } else { "command" });
        let logo = |home: &str| page_icon(&command, &dir.join(home));
        fs::create_dir_all(dir.join("t3/client")).unwrap();
        fs::write(dir.join("t3/t3"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("t3/t3", &command).unwrap();
        assert_eq!(logo("home"), None);

        fs::create_dir_all(dir.join("home/runtime/versions/0.1.17/client")).unwrap();
        fs::write(dir.join("home/runtime/versions/0.1.17/client/icon-192x192.png"), "new").unwrap();
        assert_eq!(logo("home").unwrap(), "data:image/png;base64,bmV3");
        fs::write(dir.join("t3/client/apple-touch-icon.png"), "foo").unwrap();
        assert_eq!(logo("home").unwrap(), "data:image/png;base64,Zm9v");
        assert_eq!(logo("none").unwrap(), "data:image/png;base64,Zm9v");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A stand-in for `t3` that remembers a running server in a file.
    fn fake(dir: &Path) -> PathBuf {
        let script = r#"#!/bin/sh
D="$(dirname "$0")"
echo "$(pwd -W 2>/dev/null || pwd)|$*" >> "$D/log"
case "$1" in
  start) if [ -f "$D/up" ]; then echo "A T3 Code server is already running for ~/.t3" >&2; exit 1; fi
    if [ -f "$D/broken" ]; then echo "no database" >&2; exit 1; fi
    trap 'echo bye >> "$D/log"; exit 0' TERM
    echo "Authentication required."; echo "  pairingUrl: http://127.0.0.1:4001/pair#token=first"
    while :; do echo >> "$D/beat"; sleep 0.05; done;;
  project) echo "exists" >&2; exit 1;;
  thread) if [ -f "$D/old" ]; then echo "Unknown subcommand" >&2; exit 1; fi
    if [ ! -f "$D/listed" ]; then touch "$D/listed"; echo "No T3 Code project matches '$4'." >&2; exit 1; fi
    cat > "$D/asked"; echo '{"threadId":"t1","projectId":"p1","runId":"r1"}';;
  pair) echo "Pairing with this computer."; echo "Pairing URL: http://10.0.0.2:4001/pair#token=second";;
esac
"#;
        let file = dir.join("t3");
        fs::write(&file, script).unwrap();
        #[cfg(unix)]
        fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        if !cfg!(windows) {
            return file;
        }
        // As npm makes one there: a script for cmd that starts the program.
        let start = dir.join("t3.cmd");
        fs::write(&start, "@sh \"%~dp0t3\" %*\r\n").unwrap();
        start
    }

    #[test]
    fn hands_over_a_question() {
        let dir = std::env::temp_dir().join(format!("dewim-t3-ask-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dir = os::canonicalize(&dir).unwrap();
        let t3 = fake(&dir);
        fs::write(dir.join("up"), "").unwrap(); // running elsewhere, so this test owns no server
        let root = dir.to_str().unwrap();
        let prompt = format!("-why?\n```\né{}\n```", "x".repeat(200_000));
        let answer = ask(&t3, root, &prompt).unwrap();
        assert_eq!(answer, obj! { "url" => "http://127.0.0.1:4001/pair#token=second", "started" => true });
        assert_eq!(fs::read_to_string(dir.join("asked")).unwrap(), prompt);
        assert!(fs::read_to_string(dir.join("log")).unwrap().contains(&format!("/|thread start --json {} -\n", native(root))));
        // A version without threads on its command line
        fs::write(dir.join("old"), "").unwrap();
        let answer = ask(&t3, root, "why?").unwrap();
        assert_eq!((answer.get("started"), answer.get("error").as_str()), (&Json::Bool(false), Some("Unknown subcommand")));
        assert!(answer.get("url").as_str().is_some());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn starts_joins_and_stops() {
        let dir = std::env::temp_dir().join(format!("dewim-t3-{}", std::process::id()));
        let root = dir.join("my project");
        fs::create_dir_all(&root).unwrap();
        let root = os::path_text(&os::canonicalize(&root).unwrap());
        let t3 = fake(&dir);
        let log = || fs::read_to_string(dir.join("log")).unwrap();

        assert_eq!(open(&t3, &root).unwrap(), "http://127.0.0.1:4001/pair#token=first");
        assert!(running());
        assert!(log().contains(&format!("{root}|start --host 127.0.0.1 --no-browser")));

        // A second time it joins the running one.
        assert_eq!(open(&t3, &root).unwrap(), "http://127.0.0.1:4001/pair#token=second");
        assert!(log().contains(&format!("project add {}", native(&root))));
        shutdown();
        // On Windows it can't be asked to end, so it has no last word.
        assert!(cfg!(windows) || log().ends_with("bye\n"), "{}", log());
        let beat = || fs::metadata(dir.join("beat")).unwrap().len();
        let before = beat();
        thread::sleep(Duration::from_millis(400));
        assert!(before > 0 && beat() == before, "its server still runs");

        // One that was started elsewhere is joined, not owned.
        fs::write(dir.join("up"), "").unwrap();
        assert_eq!(open(&t3, &root).unwrap(), "http://127.0.0.1:4001/pair#token=second");
        assert!(!running());

        fs::remove_file(dir.join("up")).unwrap();
        fs::write(dir.join("broken"), "").unwrap();
        assert!(open(&t3, &root).unwrap_err().contains("no database"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
