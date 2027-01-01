//! Git, through the git program. Opened repositories may be untrusted, so
//! reading one must not run programs that its config names. In a folder the
//! user hasn't trusted, no git command runs them, nor the repository's hooks.

use crate::{files, os::{self, Start}, ssh, trust, Json, Res};
use std::{
    fs,
    hash::{DefaultHasher, Hasher},
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    path::{Component, Path},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(crate) const QUICK: Duration = Duration::from_secs(30);
/// Network commands and commits (hooks can take a while).
pub(crate) const SLOW: Duration = Duration::from_secs(300);
const MAX_DIFF: u64 = 10 * 1024 * 1024;
/// More changed lines than this are too many to pick from.
const MAX_LINES: usize = 10_000;

pub fn handle(cmd: &str, a: &Json) -> Res {
    let root = a.str_arg("root")?;
    match cmd {
        "status" => return status(root),
        "init" => return run(root, &["init", "-q"], QUICK).map(|_| Json::Null),
        _ => {}
    }
    // Status paths start at the top of the repository, which may be above the open folder.
    let top = top(root)?.ok_or("This folder is not a Git repository.")?;
    let top = top.as_str();
    let done = |r: Result<Vec<u8>, String>| r.map(|out| Json::from(text(&out).trim()));
    match cmd {
        "diff_texts" => diff_texts(top, a),
        "hunks" => file_diff(top, a).map(|d| d.json()),
        "apply_lines" => done(apply_lines(top, a)),
        "conflict_line" => Ok(obj! { "line" => marker_line(top, file(a, "path")?)? }),
        "conflict_use" => done(conflict_use(top, a)),
        "conflict_resolve" => conflict_resolve(top, a),
        "continue" | "abort" => done(carry_on(top, a, cmd)),
        "blame" => blame(top, a),
        "stage" => {
            // To see what is new in a submodule, git runs what that one's own config names.
            if !trust::is_trusted(top) && text(&with_paths(top, &["ls-files", "-s", "-z"], a)?).split('\0').any(|e| e.starts_with("160000 ")) {
                return Err("One of these is a submodule, which can run programs when it is staged. Trust the folder first.".into());
            }
            done(with_paths(top, &["add", "-A"], a))
        }
        "unstage" => done(with_paths(top, &["reset", "-q"], a)),
        "discard" => {
            with_paths(top, &["ls-files", "--error-unmatch"], a)
                .map_err(|_| "Untracked files can't be discarded. Delete them yourself if you don't need them.")?;
            done(with_paths(top, &["restore"], a))
        }
        "commit" => {
            let message = a.str_arg("message")?;
            if message.trim().is_empty() {
                return Err("Write a commit message first.".into());
            }
            let mut args = vec!["commit", "-q", "-F", "-"];
            if !a.get("amend").is_null() {
                // The commit the message was written for; HEAD may have moved in a terminal.
                let head = run(top, &["rev-parse", "HEAD"], QUICK)?;
                if text(&head).trim() != hash(a, "amend")? {
                    return Err("The last commit has changed. Look at it again before amending.".into());
                }
                args.push("--amend");
            }
            done(run_in(top, &args, message.as_bytes(), SLOW))
        }
        "log" => log(top, a.get("limit").as_i64().unwrap_or(50).clamp(1, 1000)),
        "show_commit" => show_commit(top, hash(a, "hash")?),
        "stash_save" => {
            let message = format!("--message={}", a.get("message").as_str().unwrap_or("").trim());
            let mut args = vec!["stash", "push", "-q", "--include-untracked"];
            if message != "--message=" {
                args.push(&message);
            }
            done(run(top, &args, QUICK))
        }
        "stashes" => stashes(top),
        "stash_apply" | "stash_pop" | "stash_drop" => {
            let name = find_stash(top, hash(a, "hash")?)?;
            done(run(top, &["stash", &cmd["stash_".len()..], "-q", &name], QUICK))
        }
        "branches" => {
            let out = run(top, &["for-each-ref", "--format=%(HEAD)%(refname:short)", "refs/heads"], QUICK)?;
            Ok(Json::Arr(
                text(&out)
                    .lines()
                    .filter(|l| l.len() > 1)
                    .map(|l| obj! { "name" => &l[1..], "current" => l.starts_with('*') })
                    .collect(),
            ))
        }
        "checkout" => done(run(top, &["switch", "--no-overwrite-ignore", branch(a)?], QUICK)),
        "create_branch" => done(run(top, &["switch", "-c", branch(a)?], QUICK)),
        // -d, not -D: git refuses when commits would be lost.
        "delete_branch" => done(run(top, &["branch", "-d", "--", branch(a)?], QUICK)),
        "pull" => {
            // Fetching for a submodule would run what its own config names.
            let alone = if trust::is_trusted(top) { None } else { Some("--no-recurse-submodules") };
            done(run(top, &["pull", "--ff-only"].into_iter().chain(alone).collect::<Vec<_>>(), SLOW))
        }
        "push" => push(top),
        "remotes" => Ok(Json::Arr(remotes(top)?.into_iter().map(Json::from).collect())),
        "add_remote" => done(run(top, &["remote", "add", "--", "origin", remote_url(a.str_arg("url")?)?], QUICK)),
        _ => Err(format!("unknown command git.{cmd}")),
    }
}

pub fn shutdown() {}

pub(crate) fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn branch(a: &Json) -> Result<&str, String> {
    let name = a.str_arg("branch")?;
    if name.is_empty() || name.starts_with('-') {
        return Err("That is not a valid branch name.".into());
    }
    Ok(name)
}

/// A commit id. Only hex digits, so it can't be read as an option or a range.
pub(crate) fn hash<'a>(a: &'a Json, key: &str) -> Result<&'a str, String> {
    let id = a.str_arg(key)?;
    if !(4..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("That is not a valid commit.".into());
    }
    Ok(id)
}

/// Only plain network addresses: git also knows forms that run a program (ext::).
fn remote_url(url: &str) -> Result<&str, String> {
    let host_ok = |h: &str| h.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '[');
    let ok = if let Some(rest) = url.strip_prefix("https://") {
        host_ok(rest)
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        // The host may follow a user name; ssh must not read it as an option.
        host_ok(rest) && rest.split('/').next().and_then(|h| h.rsplit('@').next()).is_some_and(host_ok)
    } else if let Some((host, path)) = url.strip_prefix("git@").and_then(|r| r.split_once(':')) {
        host_ok(host) && !host.contains('/') && !path.is_empty() && !path.starts_with([':', '-'])
    } else {
        false
    };
    if !ok || url.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err("Use an address like https://host/name.git, ssh://git@host/name.git or git@host:name.git.".into());
    }
    Ok(url)
}

pub(crate) fn run(dir: &str, args: &[&str], limit: Duration) -> Result<Vec<u8>, String> {
    run_in(dir, args, b"", limit)
}

pub(crate) fn run_in(dir: &str, args: &[&str], input: &[u8], limit: Duration) -> Result<Vec<u8>, String> {
    run_with(dir, None, args, input, limit)
}

/// The same with one more setting, such as "core.autocrlf=input".
fn run_with(dir: &str, setting: Option<&str>, args: &[&str], input: &[u8], limit: Duration) -> Result<Vec<u8>, String> {
    let mut config = if trust::is_trusted(dir) { Vec::new() } else { untrusted(dir)? };
    config.extend(setting.map(str::to_owned));
    spawn(dir, &config, args, input, limit)
}

/// A place without hooks, where nobody can put any: below something that is no folder. On Windows
/// /dev/null is the folder \dev\null of the current drive, which anyone may make, and NUL one in the
/// repository, so there it is a file that only administrators can change.
pub(crate) fn no_hooks() -> String {
    if !cfg!(windows) {
        return "/dev/null".into();
    }
    let system = std::env::var_os("SystemRoot").map(std::path::PathBuf::from).filter(|p| p.is_absolute());
    os::path_text(&system.unwrap_or_else(|| "C:/Windows".into()).join("System32/kernel32.dll"))
}

/// Settings for a repository the user hasn't trusted. Its hooks are programs,
/// and its own config can name programs that even `git status` runs, such as
/// a filter for files whose time changed. Settings given with -c come first.
pub(crate) fn untrusted(dir: &str) -> Result<Vec<String>, String> {
    // The clean-up after a commit can ask a program what to keep, and submodules have a config of their own.
    let mut out: Vec<String> = [&*format!("core.hooksPath={}", no_hooks()), "protocol.ext.allow=never", "maintenance.auto=false", "submodule.recurse=false", "push.recurseSubmodules=no"]
        .map(str::to_owned).into();
    // Outside a repository this lists only the user's own config.
    let list = text(&spawn(dir, &[], &["config", "--list", "--show-scope", "-z"], b"", QUICK)?);
    let mut entries = vec![];
    let mut parts = list.split('\0');
    while let (Some(scope), Some(entry)) = (parts.next(), parts.next()) {
        let (name, value) = entry.split_once('\n').unwrap_or((entry, ""));
        entries.push((scope, name, value));
    }
    let mut done = std::collections::HashSet::new();
    for &(scope, name, _) in &entries {
        if !matches!(scope, "local" | "worktree") || !done.insert(name) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        // Hooks in the config, since Git 2.54.
        if let Some((hook, _)) = lower.strip_prefix("hook.").and_then(|_| name.rsplit_once('.')) {
            if name.contains('=') {
                return Err(unsafe_name(name));
            }
            out.push(format!("{hook}.enabled=false"));
            continue;
        }
        let helper = lower.starts_with("credential.") && lower.ends_with(".helper");
        let Some(value) = neutral(&lower).or(helper.then_some("")) else { continue };
        // -c reads up to the first =, so such a name can't be given.
        if name.contains('=') {
            return Err(unsafe_name(name));
        }
        out.push(format!("{name}={value}"));
        if helper {
            // An empty helper clears the list; the user's own helpers go back on it.
            let own = entries.iter().filter(|(s, n, _)| matches!(*s, "system" | "global") && *n == name);
            out.extend(own.map(|(_, n, v)| format!("{n}={v}")));
        }
    }
    Ok(out)
}

fn unsafe_name(name: &str) -> String {
    format!("This repository's config has a setting Dewim can't make safe ({name}). Trust the folder to use Git here.")
}

/// What a setting from a repository's own config becomes, if it names a program
/// for git to run. `name` is in lower case.
fn neutral(name: &str) -> Option<&'static str> {
    let (section, rest) = name.split_once('.')?;
    let (sub, key) = match rest.rsplit_once('.') {
        Some((sub, key)) => (Some(sub), key),
        None => (None, rest),
    };
    Some(match (section, sub, key) {
        // No filter: the file as it is.
        ("filter", Some(_), "clean" | "smudge" | "process") => "",
        ("filter", Some(_), "required") => "false",
        ("diff", Some(_), "textconv" | "command") | ("diff", None, "external") => "",
        // Git's own way of merging lines.
        ("merge", Some(_), "driver") => "git merge-file %A %O %B",
        ("core", None, "sshcommand") => "ssh",
        ("core", None, "gitproxy") => "none",
        ("core", None, "askpass" | "alternaterefscommand") => "",
        // On Windows git takes these variables away from the programs it starts. The gits among them
        // find the settings given here in one. This is what it takes away by itself.
        ("core", None, "unsetenvvars") => "PERL5LIB",
        ("gpg", None, "program") | ("gpg", Some("openpgp"), "program") => "gpg",
        ("gpg", Some("x509"), "program") => "gpgsm",
        ("gpg", Some("ssh"), "program") => "ssh-keygen",
        ("gpg", Some("ssh"), "defaultkeycommand") => "ssh-add -L",
        ("remote", Some(_), "uploadpack") => "git-upload-pack",
        ("remote", Some(_), "receivepack") => "git-receive-pack",
        _ => return None,
    })
}

/// Without a commit-graph git reads every commit to put them in order, and every change to find
/// those of a file. A fresh clone has none until `git gc` or `git maintenance` writes one, so
/// Dewim writes it once, in the background, where there is none. In a clone of Neovim the
/// graph's first page then took 47 ms instead of 513 ms, and the history of a file half as long.
pub(crate) fn commit_graph(top: &str) {
    static ASKED: std::sync::Mutex<std::collections::BTreeSet<String>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
    if ssh::locate(top).is_some() || !ASKED.lock().unwrap_or_else(|e| e.into_inner()).insert(top.to_owned()) {
        return;
    }
    let top = top.to_owned();
    thread::spawn(move || {
        let paths = text(&run(&top, &["rev-parse", "--git-path", "objects/info/commit-graph", "--git-path", "objects/info/commit-graphs"], QUICK)?);
        if paths.lines().any(|p| Path::new(&top).join(p).exists()) {
            return Ok(());
        }
        run(&top, &["commit-graph", "write", "--reachable", "--changed-paths"], SLOW).map(|_| ())
    });
}

/// A status slower than this has likely looked into files again that it already knew.
const SLOW_STATUS: Duration = Duration::from_millis(50);

/// Git looks into files again whose times are as new as the index, which is many of them after
/// a clone or a checkout. A status only keeps what it found when it may write the index, which
/// Dewim's don't, so that they never stand in the way of the user's own git. So after a slow
/// one, one status in the background may write it, at most every 30 seconds for a repository.
/// That made the next ones 13 ms instead of 110 ms in a clone of Neovim.
fn keep_index(top: &str) {
    use std::{collections::HashMap, sync::Mutex};
    static LAST: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let last = last.get_or_insert_with(HashMap::new);
        if last.get(top).is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
            return;
        }
        last.insert(top.to_owned(), Instant::now());
    }
    let top = top.to_owned();
    thread::spawn(move || {
        let guard = if trust::is_trusted(&top) { Vec::new() } else { untrusted(&top)? };
        let args = ["status", "--porcelain=v2", "-z", "--untracked-files=no", "--ignore-submodules=dirty"];
        spawn_with_locks(&top, &guard, &args, b"", QUICK, true).map(|_| ())
    });
}

fn spawn(dir: &str, config: &[String], args: &[&str], input: &[u8], limit: Duration) -> Result<Vec<u8>, String> {
    spawn_with_locks(dir, config, args, input, limit, false)
}

/// On Windows a program without a window has a console that nobody sees, where ssh would wait for a
/// passphrase or a yes for ever. With this it asks with a window, if SSH_ASKPASS names one, or fails.
pub(crate) fn never_ask(cmd: &mut Command) {
    if cfg!(windows) {
        cmd.env("SSH_ASKPASS_REQUIRE", "force");
    }
}

/// `locks`: git may take the index's lock to write what it found out on the way.
fn spawn_with_locks(dir: &str, config: &[String], args: &[&str], input: &[u8], limit: Duration, locks: bool) -> Result<Vec<u8>, String> {
    let mut cmd = os::command("git");
    cmd.args(["-c", "core.fsmonitor=false"]);
    for c in config {
        cmd.arg("-c").arg(c);
    }
    cmd.args(["-C", dir])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", if locks { "1" } else { "0" })
        // Git knows this as an editor that changes nothing, and starts no program for it.
        .env("GIT_EDITOR", ":")
        // File names such as "*.txt" or ":x" mean exactly that file. Stash is never given
        // names, and uses the pattern ":/" itself to clear away untracked files.
        .env("GIT_LITERAL_PATHSPECS", if args[0] == "stash" { "0" } else { "1" })
        .env("GIT_PAGER", "cat")
        .env("LC_ALL", "C.UTF-8")
        .env("LANGUAGE", "");
    never_ask(&mut cmd);
    // Git runs where the files are: over sshfs it would be slow, and hooks would run on the wrong computer.
    let place = ssh::locate(dir);
    let mut _turn = None;
    if let Some(place) = &place {
        let (there, turn) = place.wrap(&cmd)?;
        (cmd, _turn) = (there, Some(turn));
    }
    let out = run_program(cmd, input, limit, |_| {}).map_err(|e| match e.kind() {
        ErrorKind::NotFound => format!("Git is not installed. Install it with: {}", os::install("git", "Git.Git")),
        _ => format!("Could not start git: {e}"),
    })?;
    let Some(out) = out else { return Err(format!("git {} took too long and was stopped.", args[0])) };
    if out.status.success() {
        return Ok(out.stdout);
    }
    if let (Some(place), Some(127)) = (&place, out.status.code()) {
        return Err(format!("Git isn't installed on {}.", place.host));
    }
    let err = text(&out.stderr);
    let msg = if err.trim().is_empty() { text(&out.stdout) } else { err };
    Err(if msg.trim().is_empty() { format!("git {} failed.", args[0]) } else { msg.trim().to_owned() })
}

/// Runs a program with some input to its end, or gives None when it took longer than `limit`.
/// `started` gets its process group. Its messages are only kept when it fails.
pub(crate) fn run_program(mut cmd: Command, input: &[u8], limit: Duration, started: impl Fn(u32)) -> std::io::Result<Option<Output>> {
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.own_group();
    let mut child = cmd.spawn()?;
    started(child.id());
    if let Some(mut stdin) = child.stdin.take() {
        let input = input.to_vec();
        thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let out = reader(child.stdout.take());
    let err = reader(child.stderr.take());
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if start.elapsed() > limit {
            os::kill_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(3));
    };
    // Something left running, such as a shared ssh connection, may keep this output open.
    let stderr = if status.success() { Vec::new() } else { err.join().unwrap_or_default() };
    Ok(Some(Output { status, stdout: out.join().unwrap_or_default(), stderr }))
}

fn reader(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    })
}

/// A path that git printed, as it is here.
fn path_here(dir: &str, out: &[u8]) -> String {
    let path = text(out).trim_end_matches('\n').to_owned();
    ssh::locate(dir).map_or_else(|| os::path_text(Path::new(&path)), |p| p.local(&path))
}

/// Top folder of the repository, or None outside one.
pub(crate) fn top(root: &str) -> Result<Option<String>, String> {
    match run(root, &["rev-parse", "--show-toplevel"], QUICK) {
        Ok(out) => Ok(Some(path_here(root, &out))),
        Err(e) if e.contains("not a git repository") => Ok(None),
        Err(e) => Err(e),
    }
}

/// Run a command on the files in "paths". An empty list would mean every file, so it is refused.
fn with_paths(top: &str, args: &[&str], a: &Json) -> Result<Vec<u8>, String> {
    let list = a.get("paths").as_arr().unwrap_or(&[]);
    let paths: Option<Vec<&str>> = list.iter().map(|p| p.as_str().filter(|p| is_inside(p))).collect();
    let paths = paths.filter(|p| !p.is_empty()).ok_or("No valid files were given.")?;
    let all: Vec<&str> = args.iter().copied().chain(["--"]).chain(paths).collect();
    run(top, &all, QUICK)
}

/// A path inside the repository.
fn file<'a>(a: &'a Json, key: &str) -> Result<&'a str, String> {
    Some(a.str_arg(key)?).filter(|p| is_inside(p)).ok_or_else(|| "That file is outside the repository.".into())
}

fn is_inside(path: &str) -> bool {
    !path.is_empty() && Path::new(path).components().all(|c| matches!(c, Component::Normal(_)))
}

pub(crate) fn status(root: &str) -> Res {
    let Some(top) = top(root)? else {
        return Ok(obj! { "repo" => false, "files" => Json::Arr(vec![]) });
    };
    let args = ["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all", "--ignore-submodules=dirty"];
    let started = Instant::now();
    let out = text(&run(&top, &args, QUICK)?);
    if started.elapsed() > SLOW_STATUS {
        keep_index(&top);
    }
    let (mut branch, mut upstream) = (Json::Null, Json::Null);
    let (mut ahead, mut behind) = (0i64, 0i64);
    let mut files = Vec::new();
    let mut parts = out.split('\0');
    while let Some(p) = parts.next() {
        let Some((kind, rest)) = p.split_once(' ') else { continue };
        // Fields before the path; the path itself may contain spaces.
        let skip = match kind {
            "#" => {
                match rest.split_once(' ') {
                    Some(("branch.head", v)) => branch = v.into(),
                    Some(("branch.upstream", v)) => upstream = v.into(),
                    Some(("branch.ab", v)) => {
                        let mut n = v.split(' ').map(|n| n.parse::<i64>().unwrap_or(0).abs());
                        (ahead, behind) = (n.next().unwrap_or(0), n.next().unwrap_or(0));
                    }
                    _ => {}
                }
                continue;
            }
            "?" => {
                files.push(obj! { "path" => rest, "index" => "?", "work" => "?" });
                continue;
            }
            "1" => 7,
            "2" => 8,
            "u" => 9,
            _ => continue,
        };
        let Some(path) = rest.splitn(skip + 1, ' ').nth(skip) else { continue };
        let xy: Vec<String> = rest.chars().take(2).map(|c| if c == '.' { " ".into() } else { c.to_string() }).collect();
        let mut f = obj! { "path" => path, "index" => &xy[0], "work" => xy.get(1) };
        if kind == "2" {
            if let (Json::Obj(m), Some(from)) = (&mut f, parts.next()) {
                m.insert("from".into(), from.into());
            }
        }
        files.push(f);
    }
    Ok(obj! {
        "repo" => true, "operation" => operation(&top)?, "top" => top, "branch" => branch, "upstream" => upstream,
        "ahead" => ahead, "behind" => behind, "files" => files,
    })
}

fn diff_texts(top: &str, a: &Json) -> Res {
    let path = file(a, "path")?;
    let from = a.get("from").as_str().unwrap_or(path);
    let staged = a.get("staged").as_bool().unwrap_or(false);
    let (before, after) = if !a.get("commit").is_null() {
        let id = hash(a, "commit")?;
        // The first commit has no parent, so everything in it is new.
        let base = if a.get("base").is_null() { format!("{id}^") } else { hash(a, "base")?.to_owned() };
        (blob(top, &format!("{base}:{from}"))?, blob(top, &format!("{id}:{path}"))?)
    } else if staged {
        (blob(top, &format!("HEAD:{from}"))?, blob(top, &format!(":0:{path}"))?)
    } else {
        // A file in conflict has no stage 0; stage 2 is our side.
        let index = match blob(top, &format!(":0:{path}"))? {
            None => blob(top, &format!(":2:{path}"))?,
            found => found,
        };
        (index, work_file(&Path::new(top).join(path))?)
    };
    let utf8 = |b: Option<Vec<u8>>| {
        String::from_utf8(b.unwrap_or_default()).map_err(|_| "This is a binary file, so there is no text to compare.")
    };
    Ok(obj! { "before" => utf8(before)?, "after" => utf8(after)? })
}

/// Raw content from the repository (no filters or textconv), None if there is no such file.
fn blob(top: &str, spec: &str) -> Result<Option<Vec<u8>>, String> {
    let Ok(size) = run(top, &["cat-file", "-s", spec], QUICK) else { return Ok(None) };
    if text(&size).trim().parse::<u64>().unwrap_or(0) > MAX_DIFF {
        return Err("This file is too large to compare.".into());
    }
    run(top, &["cat-file", "blob", spec], QUICK).map(Some)
}

fn work_file(path: &Path) -> Result<Option<Vec<u8>>, String> {
    // A name from another system that Windows can't have would lead to something else here, such as a device.
    if files::path_problem(path).is_some() {
        return Ok(None);
    }
    let Ok(m) = fs::symlink_metadata(path) else { return Ok(None) };
    if m.is_symlink() {
        // Git stores where a link points, not what is there.
        let to = fs::read_link(path).map_err(|e| e.to_string())?;
        return Ok(Some(os::path_text(&to).into_bytes()));
    }
    if !m.is_file() {
        return Err("This is not a regular file.".into());
    }
    if m.len() > MAX_DIFF {
        return Err("This file is too large to compare.".into());
    }
    fs::read(path).map(Some).map_err(|e| e.to_string())
}

fn log(top: &str, limit: i64) -> Res {
    if run(top, &["rev-parse", "-q", "--verify", "HEAD"], QUICK).is_err() {
        return Ok(Json::Arr(vec![]));
    }
    let n = format!("-n{limit}");
    // Checking signatures would run the program named in gpg.program.
    let args = ["log", &n, "-z", "--no-show-signature", "--no-ext-diff", "--no-textconv", "--format=%H%x00%h%x00%an%x00%at%x00%s"];
    let out = text(&run(top, &args, QUICK)?);
    let fields: Vec<&str> = out.split('\0').collect();
    Ok(Json::Arr(
        fields
            .chunks_exact(5)
            .map(|f| {
                let time = f[3].parse::<i64>().unwrap_or(0);
                obj! { "hash" => f[0], "short" => f[1], "author" => f[2], "time" => time, "subject" => f[4] }
            })
            .collect(),
    ))
}

/// Message and changed files of a commit; a merge is compared with its first parent.
fn show_commit(top: &str, id: &str) -> Res {
    let args = ["show", "-s", "--no-show-signature", "--no-ext-diff", "--no-textconv", "--format=%P%x00%B", id, "--"];
    let out = text(&run(top, &args, QUICK)?);
    let (parents, message) = out.split_once('\0').unwrap_or_default();
    let first = parents.split(' ').next().filter(|p| !p.is_empty());
    Ok(obj! { "message" => message.trim(), "files" => changed_files(top, first, id)? })
}

/// What changed from one commit to another; without `from`, everything in it.
pub(crate) fn changed_files(top: &str, from: Option<&str>, to: &str) -> Result<Vec<Json>, String> {
    let mut args = vec!["diff-tree", "-r", "-z", "-M", "--root", "--no-commit-id", "--name-status", "--no-ext-diff", "--no-textconv"];
    args.extend(from);
    args.extend([to, "--"]);
    let out = text(&run(top, &args, QUICK)?);
    let mut parts = out.split('\0');
    let mut files = Vec::new();
    while let (Some(kind), Some(path)) = (parts.next(), parts.next()) {
        let kind = kind.get(..1).unwrap_or("");
        files.push(match kind {
            "R" | "C" => obj! { "status" => kind, "from" => path, "path" => parts.next().unwrap_or(path) },
            _ => obj! { "status" => kind, "path" => path },
        });
    }
    Ok(files)
}

/// Newest first, as in stash@{0}, stash@{1}…
fn stashes(top: &str) -> Res {
    let out = text(&run(top, &["stash", "list", "-z", "--no-show-signature", "--format=%H%x00%at%x00%gs"], QUICK)?);
    let fields: Vec<&str> = out.split('\0').collect();
    let item = |f: &[&str]| obj! { "hash" => f[0], "time" => f[1].parse::<i64>().unwrap_or(0), "subject" => f[2] };
    Ok(Json::Arr(fields.chunks_exact(3).map(item).collect()))
}

/// Stash numbers shift when one is added or dropped elsewhere, so callers name a stash by its commit.
fn find_stash(top: &str, id: &str) -> Result<String, String> {
    let list = stashes(top)?;
    let at = list.as_arr().unwrap_or(&[]).iter().position(|s| s.get("hash").as_str() == Some(id));
    at.map(|n| format!("stash@{{{n}}}")).ok_or_else(|| "That stash is no longer there.".into())
}

pub(crate) fn remotes(top: &str) -> Result<Vec<String>, String> {
    Ok(text(&run(top, &["remote"], QUICK)?).lines().map(str::to_owned).collect())
}

fn push(top: &str) -> Res {
    let s = status(top)?;
    if s.get("upstream").is_null() {
        let branch = s.get("branch").as_str().filter(|b| *b != "(detached)").ok_or("Switch to a branch before pushing.")?;
        let remotes = remotes(top)?;
        let remote = match &remotes[..] {
            [] => return Err("This repository has no remote to push to. Add one first.".into()),
            [only] => only,
            many => many.iter().find(|r| *r == "origin").ok_or(
                "There are several remotes and none is called origin. Choose one in a terminal with: git push -u <remote> <branch>",
            )?,
        };
        // The full name, since a branch may be called "+x", which would mean a forced push.
        run(top, &["push", "-u", "--", remote, &format!("refs/heads/{branch}")], SLOW)?;
    } else {
        run(top, &["push"], SLOW)?;
    }
    Ok(Json::Null)
}

// ---------- Parts of a file ----------

struct Line {
    /// ' ', '-' or '+', as in a diff.
    kind: u8,
    text: String,
    /// The last line of a file that doesn't end with a newline.
    no_newline: bool,
}

struct Hunk {
    /// First line and number of lines on each side.
    old: (usize, usize),
    new: (usize, usize),
    /// What git shows after the line numbers, such as the function name.
    section: String,
    lines: Vec<Line>,
}

#[derive(Default)]
struct Diff {
    /// Stands for the exact change that was shown.
    hash: String,
    /// The file mode, when the change adds or deletes the whole file.
    created: Option<String>,
    deleted: Option<String>,
    hunks: Vec<Hunk>,
}

impl Diff {
    fn json(&self) -> Json {
        let line = |l: &Line| obj! { "kind" => (l.kind as char).to_string(), "text" => &l.text, "no_newline" => l.no_newline };
        let hunk = |h: &Hunk| {
            obj! {
                "old_start" => h.old.0, "old_count" => h.old.1, "new_start" => h.new.0, "new_count" => h.new.1,
                "section" => &h.section, "lines" => h.lines.iter().map(line).collect::<Vec<_>>(),
            }
        };
        obj! {
            "hash" => &self.hash, "created" => self.created.is_some(), "deleted" => self.deleted.is_some(),
            "hunks" => self.hunks.iter().map(hunk).collect::<Vec<_>>(),
        }
    }
}

/// The staged or unstaged changes of one file.
fn file_diff(top: &str, a: &Json) -> Result<Diff, String> {
    let path = file(a, "path")?;
    let staged = a.get("staged").as_bool().unwrap_or(false);
    // Spelled out, because the user's config may change any of these.
    let mut args = vec![
        "diff", "--no-ext-diff", "--no-textconv", "--no-color", "--no-renames", "--no-relative", "--submodule=short", "--ignore-submodules=dirty",
        "--full-index", "-U3", "--inter-hunk-context=0", "--src-prefix=a/", "--dst-prefix=b/",
    ];
    let sides;
    match a.get("from").as_str() {
        Some(_) if staged => {
            // A renamed file is compared with what it was, under its old name.
            sides = [format!("HEAD:{}", file(a, "from")?), format!(":0:{path}")];
            args.extend([&sides[0], &sides[1], "--"]);
        }
        _ if staged => args.extend(["--cached", "--", path]),
        _ => {
            refuse_filter(top, path)?;
            if run(top, &["ls-files", "--error-unmatch", "--", path], QUICK).is_err() {
                return untracked_diff(top, path);
            }
            args.extend(["--", path]);
        }
    }
    let raw = run(top, &args, QUICK)?;
    if raw.len() as u64 > MAX_DIFF {
        return Err("This change is too large to show line by line.".into());
    }
    let mut hasher = DefaultHasher::new();
    hasher.write(&raw);
    Ok(Diff { hash: format!("{:016x}", hasher.finish()), ..parse_diff(&raw)? })
}

/// Git has no diff for a file it doesn't know yet, so every line counts as added.
fn untracked_diff(top: &str, path: &str) -> Result<Diff, String> {
    let full = Path::new(top).join(path);
    let Ok(m) = fs::symlink_metadata(&full) else { return Ok(Diff::default()) };
    if !m.is_file() {
        return Err("This is not a regular file, so it has no lines to pick from.".into());
    }
    if m.len() > MAX_DIFF {
        return Err("This file is too large to show line by line.".into());
    }
    // Stored the way `git add` would, with line endings converted.
    let id = text(&run(top, &["hash-object", "-w", "--", path], QUICK)?).trim().to_owned();
    let data = blob(top, &id)?.unwrap_or_default();
    if data.contains(&0) {
        return Err(BINARY.into());
    }
    let mut lines = Vec::new();
    for l in data.split_inclusive(|b| *b == b'\n') {
        let end = l.strip_suffix(b"\n");
        lines.push(Line { kind: b'+', text: utf8(end.unwrap_or(l))?, no_newline: end.is_none() });
    }
    if lines.len() > MAX_LINES {
        return Err(TOO_MANY.into());
    }
    let hunk = Hunk { old: (0, 0), new: (1, lines.len()), section: String::new(), lines };
    let mode = if executable(top, &m) { "100755" } else { "100644" };
    let hunks = if hunk.lines.is_empty() { vec![] } else { vec![hunk] };
    Ok(Diff { hash: format!("{id}-{mode}"), created: Some(mode.into()), deleted: None, hunks })
}

#[cfg(unix)]
fn executable(top: &str, m: &fs::Metadata) -> bool {
    // On some file systems every file looks executable, and git is told to ignore that.
    std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o100 != 0
        && !run(top, &["config", "--type=bool", "--get", "core.filemode"], QUICK).is_ok_and(|v| v.starts_with(b"false"))
}
#[cfg(not(unix))]
fn executable(_top: &str, _m: &fs::Metadata) -> bool {
    false
}

const BINARY: &str = "This is a binary file, so it has no lines to pick from.";
const TOO_MANY: &str = "This change has too many lines to pick from. Use the whole file instead.";

fn utf8(b: &[u8]) -> Result<String, String> {
    String::from_utf8(b.to_vec()).map_err(|_| "This file is not UTF-8 text, so only the whole file can be staged or discarded.".into())
}

fn parse_diff(raw: &[u8]) -> Result<Diff, String> {
    let bad = || "Git's description of this change could not be read.".to_string();
    let mut d = Diff::default();
    let mut lines = raw.split(|b| *b == b'\n').peekable();
    let (mut files, mut total) = (0, 0);
    while let Some(l) = lines.next() {
        if !l.starts_with(b"@@ ") {
            // Names are quoted if they hold a newline, so these can't come from one.
            let head = text(l);
            if head.starts_with("diff --cc ") || head.starts_with("* Unmerged path ") {
                return Err("This file is in conflict. Resolve that first.".into());
            }
            files += usize::from(head.starts_with("diff --git "));
            if files > 1 {
                return Err("This change replaces the file with one of another kind, so only the whole file can be staged or discarded.".into());
            }
            if head.starts_with("Binary files ") {
                return Err(BINARY.into());
            }
            if let Some(mode) = head.strip_prefix("new file mode ") {
                d.created = Some(mode.into());
            } else if let Some(mode) = head.strip_prefix("deleted file mode ") {
                d.deleted = Some(mode.into());
            }
            // The type of file is in one of the mode lines, or at the end of the index line.
            let mode_line = ["new file mode ", "deleted file mode ", "index "].iter().any(|p| head.starts_with(p));
            if mode_line && (head.ends_with(" 120000") || head.ends_with(" 160000")) {
                return Err("This is a link or a submodule, so it has no lines to pick from.".into());
            }
            continue;
        }
        let head = text(l);
        let mut parts = head.splitn(5, ' ');
        let mut range = |sign| {
            let r = parts.nth(usize::from(sign == '-'))?.strip_prefix(sign)?;
            let (start, count) = r.split_once(',').unwrap_or((r, "1"));
            Some((start.parse::<usize>().ok()?, count.parse::<usize>().ok()?))
        };
        let (old, new) = (range('-').ok_or_else(bad)?, range('+').ok_or_else(bad)?);
        let mut h = Hunk { old, new, section: parts.nth(1).unwrap_or("").into(), lines: vec![] };
        let (mut o, mut n) = (old.1, new.1);
        while o > 0 || n > 0 || lines.peek().is_some_and(|l| l.starts_with(b"\\")) {
            let l = lines.next().ok_or_else(bad)?;
            // With diff.suppressBlankEmpty an empty context line has no space in front.
            let (kind, rest) = l.split_first().map_or((b' ', l), |(k, rest)| (*k, rest));
            if kind == b'\\' {
                h.lines.last_mut().ok_or_else(bad)?.no_newline = true;
                continue;
            }
            if !b" -+".contains(&kind) {
                return Err(bad());
            }
            o = o.checked_sub(usize::from(kind != b'+')).ok_or_else(bad)?;
            n = n.checked_sub(usize::from(kind != b'-')).ok_or_else(bad)?;
            h.lines.push(Line { kind, text: utf8(rest)?, no_newline: false });
        }
        total += h.lines.len();
        if total > MAX_LINES {
            return Err(TOO_MANY.into());
        }
        d.hunks.push(h);
    }
    Ok(d)
}

/// Stage, unstage or discard some changed lines of one hunk.
fn apply_lines(top: &str, a: &Json) -> Result<Vec<u8>, String> {
    let staged = a.get("staged").as_bool().unwrap_or(false);
    // Undoing works backwards from the side that has the change.
    let mut args = vec!["apply", "--whitespace=nowarn", "--no-ignore-whitespace"];
    let reverse = match (a.str_arg("action")?, staged) {
        ("stage", false) => false,
        ("unstage", true) | ("discard", false) => true,
        _ => return Err("That can't be done with these lines.".into()),
    };
    let index = staged || !reverse;
    args.extend(index.then_some("--cached"));
    args.extend(reverse.then_some("--reverse"));
    args.push("-");

    let path = file(a, "path")?;
    let d = file_diff(top, a)?;
    if a.str_arg("hash")? != d.hash {
        return Err("The file has changed since its lines were shown. Look at them again.".into());
    }
    let at = usize::try_from(a.int_arg("hunk")?).ok().filter(|i| *i < d.hunks.len()).ok_or("There is no such change.")?;
    let lines = &d.hunks[at].lines;
    let mut picked = vec![false; lines.len()];
    for i in a.get("lines").as_arr().unwrap_or(&[]) {
        let i = i.as_i64().and_then(|i| usize::try_from(i).ok()).filter(|i| lines.get(*i).is_some_and(|l| l.kind != b' '));
        picked[i.ok_or("That line has no change.")?] = true;
    }
    if !picked.contains(&true) {
        return Err("Pick at least one changed line.".into());
    }
    let mut setting = None;
    if !index {
        if d.created.is_some() {
            return Err("Git has no earlier version of this file, so nothing in it can be discarded.".into());
        }
        if d.deleted.is_none() {
            setting = line_ends(top, path)?;
        }
    }
    run_with(top, setting, &args, &patch(&d, path, at, &picked, reverse), QUICK)
}

/// A patch with only the picked lines of one hunk.
fn patch(d: &Diff, path: &str, at: usize, picked: &[bool], reverse: bool) -> Vec<u8> {
    let h = &d.hunks[at];
    // The patch must fit the file as it is now. There, changes that are not picked are ordinary
    // lines; those of the other side are left out.
    let (here, other, start) = if reverse { (b'+', b'-', h.new.0) } else { (b'-', b'+', h.old.0) };
    let mut lines: Vec<(u8, &str, bool)> = Vec::new();
    for i in in_pairs(&h.lines) {
        let l = &h.lines[i];
        let kind = if picked[i] { l.kind } else if l.kind == other { continue } else { b' ' };
        lines.push((kind, &l.text, l.no_newline));
    }
    // A line without a newline that is no longer the last one gets one.
    let last = lines.iter().rposition(|l| l.0 != here).unwrap_or(0);
    for i in (0..last).rev().filter(|i| lines[*i].2).collect::<Vec<_>>() {
        if lines[i].0 == other {
            lines[i].2 = false;
        } else if lines[i].0 == b' ' {
            lines[i].0 = here;
            lines.insert(i + 1, (other, lines[i].1, false));
        }
    }
    let n_here = lines.iter().filter(|l| l.0 != other).count();
    let n_after = lines.iter().filter(|l| l.0 != here).count();
    let now = (start, n_here);
    let after = (if n_after == 0 { 0 } else { start.max(1) }, n_after);
    let (old, new) = if reverse { (after, now) } else { (now, after) };

    let (a, b) = (quote("a/", path), quote("b/", path));
    let mut out = format!("diff --git {a} {b}\n");
    // Part of a new or deleted file is a change to a file that exists, unless nothing is left of it.
    let created = d.created.as_ref().filter(|_| !reverse || n_after == 0);
    let deleted = d.deleted.as_ref().filter(|_| reverse || n_after == 0);
    if let Some(mode) = created {
        out += &format!("new file mode {mode}\n--- /dev/null\n+++ {b}\n");
    } else if let Some(mode) = deleted {
        out += &format!("deleted file mode {mode}\n--- {a}\n+++ /dev/null\n");
    } else {
        out += &format!("--- {a}\n+++ {b}\n");
    }
    out += &format!("@@ -{},{} +{},{} @@\n", old.0, old.1, new.0, new.1);
    for (kind, text, no_newline) in lines {
        out.push(kind as char);
        out += text;
        out += if no_newline { "\n\\ No newline at end of file\n" } else { "\n" };
    }
    out.into_bytes()
}

/// The order of a hunk's lines in a patch. Where lines are replaced, the first new line is taken to
/// replace the first old one and so on, so that a picked pair stays in its place among the others.
fn in_pairs(lines: &[Line]) -> Vec<usize> {
    let run = |from: usize, kind: u8| lines[from..].iter().take_while(|l| l.kind == kind).count();
    let mut out = Vec::with_capacity(lines.len());
    while out.len() < lines.len() {
        let i = out.len();
        let old = run(i, b'-');
        let new = run(i + old, b'+');
        if old + new == 0 {
            out.push(i);
        }
        for k in 0..old.max(new) {
            out.extend((k < old).then_some(i + k));
            out.extend((k < new).then_some(i + old + k));
        }
    }
    out
}

/// A name in a patch, quoted the way git reads it, so any name is safe.
fn quote(prefix: &str, path: &str) -> String {
    let mut out = format!("\"{prefix}");
    for c in path.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c.is_ascii_control() => out += &format!("\\{:03o}", c as u32),
            c => out.push(c),
        }
    }
    out + "\""
}

fn attribute(top: &str, name: &str, path: &str) -> Result<Option<String>, String> {
    let out = text(&run(top, &["check-attr", "-z", name, "--", path], QUICK)?);
    let value = out.split('\0').nth(2).unwrap_or("");
    Ok(Some(value.to_owned()).filter(|v| !["", "unspecified", "unset", "set"].contains(&v.as_str())))
}

/// A filter (such as LFS) is a program named in the config, and works on whole files.
fn refuse_filter(top: &str, path: &str) -> Result<(), String> {
    let Some(name) = attribute(top, "filter", path)? else { return Ok(()) };
    let has = |k: &str| run(top, &["config", "--get", &format!("filter.{name}.{k}")], QUICK).is_ok();
    if ["clean", "smudge", "process"].into_iter().any(has) {
        return Err(format!("This file goes through the Git filter \"{name}\", so only the whole file can be staged or discarded."));
    }
    Ok(())
}

/// Git writes the whole file again when it changes a part, with the line endings from its settings.
/// Returns the setting with which that touches no other lines, or refuses if there is none. Git for
/// Windows is mostly set to write CRLF, but files there can have plain line endings too.
fn line_ends(top: &str, path: &str) -> Result<Option<&'static str>, String> {
    let id = text(&run(top, &["hash-object", "-w", "--", path], QUICK)?);
    let now = work_file(&Path::new(top).join(path))?.unwrap_or_default();
    for setting in [None, Some("core.autocrlf=input")] {
        if run_with(top, setting, &["cat-file", "--filters", &format!("--path={path}"), id.trim()], b"", QUICK)? == now {
            return Ok(setting);
        }
    }
    Err("The line endings in this file are not the ones Git is set to write here (core.autocrlf or .gitattributes), \
            so discarding a part would change every line. Discard the whole file, or edit it."
        .into())
}

// ---------- Conflicts ----------

/// What git is in the middle of; also the name of the command that continues it.
pub(crate) fn operation(top: &str) -> Result<Option<&'static str>, String> {
    let dir = path_here(top, &run(top, &["rev-parse", "--absolute-git-dir"], QUICK)?);
    let dir = Path::new(&dir);
    // A rebase picks commits, so it comes first.
    let marks = [
        ("rebase-apply/applying", "am"), ("rebase-apply", "rebase"), ("rebase-merge", "rebase"),
        ("MERGE_HEAD", "merge"), ("CHERRY_PICK_HEAD", "cherry-pick"), ("REVERT_HEAD", "revert"),
    ];
    Ok(marks.iter().find(|(name, _)| dir.join(name).exists()).map(|(_, op)| *op))
}

/// Entries of files in conflict: mode, id and stage, then the name. Stage 2 is ours, 3 is theirs.
fn unmerged(top: &str, paths: &[&str]) -> Result<Vec<String>, String> {
    let args: Vec<&str> = ["ls-files", "-u", "-z", "--"].iter().chain(paths).copied().collect();
    Ok(text(&run(top, &args, QUICK)?).split_terminator('\0').map(str::to_owned).collect())
}

fn conflict_of(top: &str, path: &str) -> Result<Vec<String>, String> {
    let entries = unmerged(top, &[path])?;
    if entries.is_empty() {
        return Err("This file is not in conflict any more.".into());
    }
    if entries.iter().any(|e| e.starts_with("160000 ")) {
        return Err("This is a submodule. Resolve it in a terminal.".into());
    }
    Ok(entries)
}

/// Take one side as a whole. If that side deleted the file, so do we.
fn conflict_use(top: &str, a: &Json) -> Result<Vec<u8>, String> {
    let path = file(a, "path")?;
    let (stage, option) = match a.str_arg("side")? {
        "ours" => (" 2\t", "--ours"),
        "theirs" => (" 3\t", "--theirs"),
        _ => return Err("Choose ours or theirs.".into()),
    };
    if !conflict_of(top, path)?.iter().any(|e| e.contains(stage)) {
        return run(top, &["rm", "-q", "--", path], QUICK);
    }
    run(top, &["checkout", "-q", option, "--", path], QUICK)?;
    run(top, &["add", "--", path], QUICK)
}

/// Accept the file as it is on disk. Without "force", first says what looks unfinished.
fn conflict_resolve(top: &str, a: &Json) -> Res {
    let path = file(a, "path")?;
    conflict_of(top, path)?;
    if !a.get("force").as_bool().unwrap_or(false) {
        let line = marker_line(top, path)?;
        let missing = fs::symlink_metadata(Path::new(top).join(path)).is_err();
        if missing || line.is_some() {
            return Ok(obj! { "resolved" => false, "line" => line, "missing" => missing });
        }
    }
    run(top, &["add", "-A", "--", path], QUICK)?;
    Ok(obj! { "resolved" => true })
}

/// The first line with a conflict marker. "=======" alone is common in ordinary text.
fn marker_line(top: &str, path: &str) -> Result<Option<usize>, String> {
    let full = Path::new(top).join(path);
    if !fs::symlink_metadata(&full).is_ok_and(|m| m.is_file()) {
        return Ok(None);
    }
    let size = attribute(top, "conflict-marker-size", path)?.and_then(|v| v.parse().ok()).filter(|n| *n > 0).unwrap_or(7usize);
    let marks = [vec![b'<'; size], vec![b'>'; size]];
    let is_marker = |l: &[u8]| marks.iter().any(|m| l.strip_prefix(&m[..]).is_some_and(|r| matches!(r.first(), None | Some(b' ' | b'\r'))));
    let reader = BufReader::new(fs::File::open(&full).map_err(|e| e.to_string())?);
    for (i, line) in reader.split(b'\n').enumerate() {
        if is_marker(&line.map_err(|e| e.to_string())?) {
            return Ok(Some(i + 1));
        }
    }
    Ok(None)
}

/// Continue or abort what git is in the middle of.
fn carry_on(top: &str, a: &Json, how: &str) -> Result<Vec<u8>, String> {
    let op = operation(top)?.filter(|op| a.get("operation").as_str() == Some(op));
    let op = op.ok_or("That is not in progress any more.")?;
    if how == "abort" {
        return run(top, &[op, "--abort"], SLOW);
    }
    if !unmerged(top, &[])?.is_empty() {
        return Err("Some files are still in conflict. Resolve them first.".into());
    }
    // These two refuse to go on when nothing of the commit is left; rebase does it by itself.
    let nothing_left = || run(top, &["diff", "--cached", "--quiet", "--no-ext-diff"], QUICK).is_ok();
    let how = if matches!(op, "cherry-pick" | "revert") && nothing_left() { "--skip" } else { "--continue" };
    run(top, &[op, how], SLOW).map_err(|e| match unmerged(top, &[]) {
        Ok(files) if !files.is_empty() => "The next commit has conflicts too. Resolve them, then continue.".into(),
        _ => e,
    })
}

// ---------- Blame ----------

/// Who last changed a line of the saved file. The path may be absolute here.
fn blame(top: &str, a: &Json) -> Res {
    let path = a.str_arg("path")?;
    let line = a.int_arg("line")?.max(1);
    commit_graph(top);
    refuse_filter(top, path)?;
    let out = text(&run(top, &["blame", "--porcelain", "--no-textconv", "-L", &format!("{line},{line}"), "--", path], QUICK)?);
    let get = |key: &str| out.lines().take_while(|l| !l.starts_with('\t')).find_map(|l| l.strip_prefix(key)).unwrap_or("");
    let hash = out.split(' ').next().unwrap_or("");
    Ok(obj! {
        "hash" => hash, "committed" => hash.bytes().any(|b| b != b'0'),
        "author" => get("author "), "time" => get("author-time ").parse::<i64>().unwrap_or(0), "summary" => get("summary "),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::files::link;
    use crate::files::remove;
    use std::path::PathBuf;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dewim-git-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn identity(root: &str) {
        // Git for Windows is mostly set to change line endings, which these tests only want where they say so.
        for (k, v) in [("user.name", "Test"), ("user.email", "test@example.com"), ("commit.gpgsign", "false"), ("core.autocrlf", "false")] {
            run(root, &["config", "--local", k, v], QUICK).unwrap();
        }
    }
    fn files(root: &str) -> Vec<String> {
        let s = handle("status", &obj! { "root" => root }).unwrap();
        s.get("files").as_arr().unwrap().iter().map(|f| {
            format!("{}{} {}", f.get("index").as_str().unwrap(), f.get("work").as_str().unwrap(), f.get("path").as_str().unwrap())
        }).collect()
    }

    #[test]
    fn whole_cycle_with_odd_names() {
        let dir = temp("cycle");
        let root = dir.to_str().unwrap();
        let go = |cmd: &str, a: Json| {
            let Json::Obj(mut m) = a else { panic!() };
            m.insert("root".into(), root.into());
            handle(cmd, &Json::Obj(m))
        };
        assert_eq!(go("status", obj! {}).unwrap().get("repo"), &Json::Bool(false));
        assert!(go("log", obj! {}).is_err());
        go("init", obj! {}).unwrap();
        identity(root);
        let odd = if cfg!(windows) { "ünï [a].txt" } else { "ünï *.txt" };
        let names = ["-dash.txt", "a b.txt", odd];
        for n in names {
            fs::write(dir.join(n), "one\n").unwrap();
        }
        assert_eq!(files(root), names.map(|n| format!("?? {n}")));
        assert_eq!(go("log", obj! {}).unwrap(), Json::Arr(vec![]));

        // No commits yet
        let all = || obj! { "paths" => names.to_vec() };
        go("stage", all()).unwrap();
        assert_eq!(files(root), names.map(|n| format!("A  {n}")));
        go("unstage", all()).unwrap();
        assert_eq!(files(root).len(), 3);
        assert!(files(root)[0].starts_with("??"));
        assert!(go("discard", all()).is_err());
        assert!(dir.join("a b.txt").exists());
        go("stage", all()).unwrap();
        assert!(go("commit", obj! { "message" => " " }).is_err());
        go("commit", obj! { "message" => "-first\n\n#body" }).unwrap();
        assert_eq!(files(root), Vec::<String>::new());
        let log = go("log", obj! { "limit" => 5 }).unwrap();
        assert_eq!(log.as_arr().unwrap().len(), 1);
        assert_eq!(log.as_arr().unwrap()[0].get("subject").as_str(), Some("-first"));

        // Changes, diffs, discard
        fs::write(dir.join(odd), "two\n").unwrap();
        let d = go("diff_texts", obj! { "path" => odd, "staged" => false }).unwrap();
        assert_eq!(d, obj! { "before" => "one\n", "after" => "two\n" });
        go("stage", obj! { "paths" => vec![odd] }).unwrap();
        let d = go("diff_texts", obj! { "path" => odd, "staged" => true }).unwrap();
        assert_eq!(d, obj! { "before" => "one\n", "after" => "two\n" });
        go("unstage", obj! { "paths" => vec![odd] }).unwrap();
        go("discard", obj! { "paths" => vec![odd] }).unwrap();
        assert_eq!(fs::read_to_string(dir.join(odd)).unwrap(), "one\n");
        for bad in ["", ".", "../x", "/etc/passwd"].into_iter().chain(cfg!(windows).then_some(["C:x", "\\x", "C:/x", "..\\x", "//a/b/c"]).into_iter().flatten()) {
            assert!(go("discard", obj! { "paths" => vec![bad] }).is_err());
        }
        assert!(go("unstage", obj! { "paths" => Vec::<String>::new() }).is_err());

        // Rename, and an open folder below the top
        fs::create_dir(dir.join("sub")).unwrap();
        fs::rename(dir.join("a b.txt"), dir.join("sub/c d.txt")).unwrap();
        go("stage", obj! { "paths" => vec!["a b.txt", "sub/c d.txt"] }).unwrap();
        let sub = dir.join("sub");
        let s = handle("status", &obj! { "root" => sub.to_str().unwrap() }).unwrap();
        let f = &s.get("files").as_arr().unwrap()[0];
        assert_eq!((f.get("path").as_str(), f.get("from").as_str()), (Some("sub/c d.txt"), Some("a b.txt")));

        // Commits: the first one, then a rename
        let show = |i: usize| {
            let log = go("log", obj! {}).unwrap();
            let id = log.as_arr().unwrap()[i].get("hash").as_str().unwrap().to_owned();
            (go("show_commit", obj! { "hash" => &id[..] }).unwrap(), id)
        };
        let (c, id) = show(0);
        assert_eq!(c.get("message").as_str(), Some("-first\n\n#body"));
        assert_eq!(c.get("files").as_arr().unwrap().len(), 3);
        let d = go("diff_texts", obj! { "path" => "a b.txt", "commit" => id }).unwrap();
        assert_eq!(d, obj! { "before" => "", "after" => "one\n" });
        go("commit", obj! { "message" => "move" }).unwrap();
        let (c, id) = show(0);
        // All three files are the same, so only the new name is certain.
        let f = &c.get("files").as_arr().unwrap()[0];
        assert_eq!((f.get("status").as_str(), f.get("path").as_str()), (Some("R"), Some("sub/c d.txt")));
        let d = go("diff_texts", obj! { "path" => "sub/c d.txt", "from" => f.get("from").as_str(), "commit" => id }).unwrap();
        assert_eq!(d, obj! { "before" => "one\n", "after" => "one\n" });
        for bad in ["", "HEAD", "--output=x", "abcd..ef01", "abc"] {
            assert!(go("show_commit", obj! { "hash" => bad }).is_err());
            assert!(go("diff_texts", obj! { "path" => "a b.txt", "commit" => bad }).is_err());
        }

        // Branches
        go("create_branch", obj! { "branch" => "new" }).unwrap();
        assert_eq!(go("status", obj! {}).unwrap().get("branch").as_str(), Some("new"));
        assert_eq!(go("branches", obj! {}).unwrap().as_arr().unwrap().len(), 2);
        assert!(go("checkout", obj! { "branch" => "-f" }).is_err());
        let main = go("branches", obj! {}).unwrap().as_arr().unwrap().iter().filter_map(|b| b.get("name").as_str()).find(|b| *b != "new").unwrap().to_owned();
        go("commit", obj! { "message" => "none" }).unwrap_err();
        fs::write(dir.join("only-new"), "").unwrap();
        go("stage", obj! { "paths" => vec!["only-new"] }).unwrap();
        go("commit", obj! { "message" => "only on new" }).unwrap();
        assert!(go("delete_branch", obj! { "branch" => "new" }).is_err(), "the current branch");
        go("checkout", obj! { "branch" => &main[..] }).unwrap();
        assert!(go("delete_branch", obj! { "branch" => "new" }).is_err(), "not merged");
        assert!(go("delete_branch", obj! { "branch" => "-D" }).is_err());
        run(root, &["merge", "-q", "new"], QUICK).unwrap();
        go("delete_branch", obj! { "branch" => "new" }).unwrap();
        assert_eq!(go("branches", obj! {}).unwrap().as_arr().unwrap().len(), 1);
        remove(&dir);
    }

    #[test]
    fn stash_save_apply_pop_drop() {
        let dir = temp("stash");
        let root = dir.to_str().unwrap();
        run(root, &["init", "-q"], QUICK).unwrap();
        identity(root);
        let put = |n: &str, t: &str| fs::write(dir.join(n), t).unwrap();
        let get = |n: &str| fs::read_to_string(dir.join(n)).ok();
        let at = |hash: &str, message: &str| obj! { "root" => root, "paths" => vec!["f"], "hash" => hash, "message" => message };
        put("f", "1");
        handle("stage", &at("", "")).unwrap();
        handle("commit", &at("", "m")).unwrap();
        // Dates in stash names must not matter.
        run(root, &["config", "log.date", "iso"], QUICK).unwrap();
        let list = || -> Vec<(String, String)> {
            let l = handle("stashes", &obj! { "root" => root }).unwrap();
            let get = |s: &Json, k: &str| s.get(k).as_str().unwrap().to_owned();
            l.as_arr().unwrap().iter().map(|s| (get(s, "hash"), get(s, "subject"))).collect()
        };
        assert!(list().is_empty());

        put("f", "2");
        put("new", "n");
        handle("stash_save", &at("", "-odd \"name\"")).unwrap();
        assert_eq!((get("f").as_deref(), get("new")), (Some("1"), None));
        put("f", "3");
        handle("stash_save", &at("", "")).unwrap();
        let l = list();
        assert_eq!(l.len(), 2);
        assert!(l[1].1.ends_with(": -odd \"name\""), "{}", l[1].1);

        handle("stash_apply", &at(&l[1].0, "")).unwrap();
        assert_eq!((get("f").as_deref(), get("new").as_deref()), (Some("2"), Some("n")));
        assert_eq!(list().len(), 2);
        // A stash that no longer fits is kept, and the work here too.
        assert!(handle("stash_pop", &at(&l[0].0, "")).is_err());
        assert_eq!((list().len(), get("f").as_deref()), (2, Some("2")));
        handle("stash_drop", &at(&l[1].0, "")).unwrap();
        assert_eq!(list(), l[..1]);
        assert!(handle("stash_drop", &at(&l[1].0, "")).is_err());
        handle("discard", &at("", "")).unwrap();
        handle("stash_pop", &at(&l[0].0, "")).unwrap();
        assert_eq!((list().len(), get("f").as_deref()), (0, Some("3")));
        assert!(handle("stash_drop", &at("stash@{0}", "")).is_err());
        remove(&dir);
    }

    #[test]
    fn amend_replaces_only_the_expected_commit() {
        let dir = temp("amend");
        let root = dir.to_str().unwrap();
        run(root, &["init", "-q"], QUICK).unwrap();
        identity(root);
        let head = || handle("log", &obj! { "root" => root }).unwrap().as_arr().unwrap()[0].get("hash").as_str().unwrap().to_owned();
        let count = || handle("log", &obj! { "root" => root }).unwrap().as_arr().unwrap().len();
        let stage = |t: &str| {
            fs::write(dir.join("f"), t).unwrap();
            handle("stage", &obj! { "root" => root, "paths" => vec!["f"] }).unwrap();
        };
        stage("1");
        handle("commit", &obj! { "root" => root, "message" => "one" }).unwrap();
        let old = head();
        stage("2");
        handle("commit", &obj! { "root" => root, "message" => "better", "amend" => &old[..] }).unwrap();
        let new = head();
        assert!(count() == 1 && new != old);
        let c = handle("show_commit", &obj! { "root" => root, "hash" => &new[..] }).unwrap();
        assert_eq!(c.get("message").as_str(), Some("better"));
        // Only the message this time, and never a commit that is no longer the last one.
        assert!(handle("commit", &obj! { "root" => root, "message" => "x", "amend" => &old[..] }).is_err());
        handle("commit", &obj! { "root" => root, "message" => "best", "amend" => &new[..] }).unwrap();
        assert_eq!(count(), 1);
        remove(&dir);
    }

    #[test]
    fn remote_addresses() {
        for ok in ["https://github.com/a/b.git", "ssh://git@host:22/a/b", "ssh://host/a", "git@github.com:a/b.git"] {
            assert_eq!(remote_url(ok), Ok(ok));
        }
        for bad in [
            "", "-u", "--upload-pack=x", "ext::sh -c x", "ext::x", "http://host/a", "file:///tmp/x", "/tmp/x", "https://", "ssh://-oProxyCommand=x/a",
            "ssh://git@-oProxyCommand=x/a", "git@-oProxyCommand=x:a", "git@host", "git@host:", "git@x::y", "git@host:a b", "https://host/a\nb", " https://host/a",
        ] {
            assert!(remote_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn publish_needs_a_clear_remote() {
        let dir = temp("publish");
        let p = |n: &str| dir.join(n).to_str().unwrap().to_owned();
        let base = dir.to_str().unwrap();
        run(base, &["init", "-q", "--bare", "hub"], QUICK).unwrap();
        run(base, &["init", "-q", "-b", "main", "a"], QUICK).unwrap();
        identity(&p("a"));
        let a = obj! { "root" => p("a"), "paths" => vec!["f"], "message" => "m", "branch" => "+x", "url" => "https://example.com/a.git" };
        fs::write(dir.join("a/f"), "1").unwrap();
        handle("stage", &a).unwrap();
        handle("commit", &a).unwrap();
        assert!(handle("push", &a).unwrap_err().contains("no remote"));
        assert_eq!(handle("remotes", &a).unwrap(), Json::Arr(vec![]));
        handle("add_remote", &a).unwrap();
        assert_eq!(handle("remotes", &a).unwrap(), Json::Arr(vec!["origin".into()]));
        assert!(handle("add_remote", &a).is_err());

        // Any name will do when it is the only one, but not when there are more.
        run(&p("a"), &["remote", "rename", "origin", "one"], QUICK).unwrap();
        run(&p("a"), &["remote", "add", "two", "../hub"], QUICK).unwrap();
        assert!(handle("push", &a).unwrap_err().contains("several"));
        run(&p("a"), &["remote", "remove", "one"], QUICK).unwrap();
        handle("create_branch", &a).unwrap();
        handle("push", &a).unwrap();
        assert_eq!(handle("status", &a).unwrap().get("upstream").as_str(), Some("two/+x"));
        remove(&dir);
    }

    #[test]
    fn push_and_pull() {
        let dir = temp("remote");
        let p = |n: &str| dir.join(n).to_str().unwrap().to_owned();
        let base = dir.to_str().unwrap();
        run(base, &["init", "-q", "--bare", "hub"], QUICK).unwrap();
        run(base, &["clone", "-q", "hub", "a"], QUICK).unwrap();
        identity(&p("a"));
        let at = |n: &str| obj! { "root" => p(n), "paths" => vec!["f"], "message" => "m" };
        let commit = |text: &str| {
            fs::write(dir.join("a/f"), text).unwrap();
            handle("stage", &at("a")).unwrap();
            handle("commit", &at("a")).unwrap();
        };
        commit("1");
        handle("push", &at("a")).unwrap();
        run(base, &["clone", "-q", "hub", "b"], QUICK).unwrap();
        commit("2");
        assert_eq!(handle("status", &at("a")).unwrap().get("ahead").as_i64(), Some(1));
        handle("push", &at("a")).unwrap();
        handle("pull", &at("b")).unwrap();
        assert_eq!(fs::read_to_string(dir.join("b/f")).unwrap(), "2");
        remove(&dir);
    }

    #[test]
    fn reading_a_repository_runs_nothing_from_its_config() {
        let dir = temp("hostile");
        let root = dir.to_str().unwrap();
        let mark = dir.join("ran");
        run(root, &["init", "-q"], QUICK).unwrap();
        identity(root);
        fs::write(dir.join("f"), "1\n").unwrap();
        // Older than the index, so git keeps its size there and later compares contents.
        let old = std::time::SystemTime::now() - Duration::from_secs(60);
        fs::File::options().write(true).open(dir.join("f")).unwrap().set_modified(old).unwrap();
        handle("stage", &obj! { "root" => root, "paths" => vec!["f"] }).unwrap();
        handle("commit", &obj! { "root" => root, "message" => "m" }).unwrap();
        fs::write(dir.join("f"), "2\n").unwrap();
        fs::write(dir.join(".gitattributes"), "* diff=x\n").unwrap();
        let touch = format!("touch '{}'; cat", os::path_text(&mark));
        for key in ["core.fsmonitor", "diff.external", "diff.x.command", "diff.x.textconv", "gpg.program", "core.pager"] {
            run(root, &["config", key, &touch], QUICK).unwrap();
        }
        run(root, &["config", "log.showSignature", "true"], QUICK).unwrap();
        let head = text(&run(root, &["rev-parse", "HEAD"], QUICK).unwrap());
        let args = obj! { "root" => root, "path" => "f", "hash" => head.trim(), "line" => 1 };
        for cmd in ["status", "log", "branches", "diff_texts", "show_commit", "stashes", "remotes", "hunks", "blame"] {
            handle(cmd, &args).unwrap();
            assert!(!mark.exists(), "{cmd} ran a program");
        }
        fs::write(dir.join(".gitattributes"), "* filter=x\n").unwrap();
        run(root, &["config", "filter.x.clean", &touch], QUICK).unwrap();
        for cmd in ["hunks", "blame"] {
            assert!(handle(cmd, &args).unwrap_err().contains("filter \"x\""));
            assert!(!mark.exists(), "{cmd} ran a filter");
        }
        // The same size and a new time: git reads the file through its filter to compare.
        fs::write(dir.join("f"), "3\n").unwrap();
        handle("status", &args).unwrap();
        assert!(!mark.exists(), "status ran a filter");
        remove(&dir);
    }

    #[test]
    fn an_untrusted_repository_runs_nothing_when_signing_cleaning_up_or_looking_into_submodules() {
        let (dir, root) = repo("quiet");
        let root = root.as_str();
        let mark = dir.join("ran");
        let evil = format!("touch '{}'; false", os::path_text(&mark));
        let set = |k: &str, v: &str| run(root, &["config", k, v], QUICK).unwrap();
        fs::write(dir.join("f"), "1\n").unwrap();
        handle("stage", &obj! { "root" => root, "paths" => vec!["f"] }).unwrap();

        // A key for signing can come from a program.
        let script = dir.join("evil.sh");
        fs::write(&script, format!("#!/bin/sh\n{evil}\n")).unwrap();
        runnable(&script);
        set("commit.gpgsign", "true");
        set("gpg.format", "ssh");
        set("user.signingkey", "");
        run(root, &["config", "--unset", "user.signingkey"], QUICK).unwrap();
        set("gpg.ssh.defaultKeyCommand", &os::path_text(&script));
        let _ = handle("commit", &obj! { "root" => root, "message" => "m" });
        assert!(!mark.exists(), "the program for a signing key ran");
        set("commit.gpgsign", "false");

        // Git cleans up by itself after a commit, and may ask a program what to keep.
        set("gc.auto", "1");
        set("gc.autoDetach", "false");
        set("gc.pruneExpire", "now");
        set("gc.recentObjectsHook", &os::path_text(&script));
        for i in 0..1500 {
            fs::write(dir.join(format!("loose-{i}")), format!("{i}\n")).unwrap();
        }
        let list: String = (0..1500).map(|i| format!("loose-{i}\n")).collect();
        run_in(root, &["hash-object", "-w", "--stdin-paths"], list.as_bytes(), QUICK).unwrap();
        for i in 0..1500 {
            fs::remove_file(dir.join(format!("loose-{i}"))).unwrap();
        }
        fs::write(dir.join("f"), "2\n").unwrap();
        handle("stage", &obj! { "root" => root, "paths" => vec!["f"] }).unwrap();
        handle("commit", &obj! { "root" => root, "message" => "m" }).unwrap();
        assert!(!mark.exists(), "the clean-up ran a program");

        // A submodule has a config of its own.
        let sub = dir.join("sub");
        let subroot = sub.to_str().unwrap();
        run(root, &["init", "-q", "sub"], QUICK).unwrap();
        identity(subroot);
        fs::write(sub.join("g"), "1\n").unwrap();
        run(subroot, &["add", "g"], QUICK).unwrap();
        run(subroot, &["commit", "-q", "-m", "s"], QUICK).unwrap();
        handle("stage", &obj! { "root" => root, "paths" => vec!["sub"] }).unwrap();
        run(subroot, &["config", "filter.e.clean", &evil], QUICK).unwrap();
        fs::write(sub.join(".git/info/attributes"), "* filter=e\n").unwrap();
        fs::write(dir.join(".gitmodules"), "[submodule \"sub\"]\n\tpath = sub\n\turl = ./sub\n\tignore = none\n").unwrap();
        fs::write(sub.join("g"), "2\n").unwrap();
        let _ = handle("hunks", &obj! { "root" => root, "path" => "sub" });
        assert!(!mark.exists(), "looking at a submodule ran a program");
        assert!(handle("stage", &obj! { "root" => root, "paths" => vec!["sub"] }).unwrap_err().contains("Trust the folder"));
        assert!(!mark.exists(), "staging a submodule ran a program");
        remove(&dir);
    }

    #[test]
    fn an_untrusted_repository_runs_no_hooks_or_programs_from_its_config() {
        let dir = temp("hooks");
        let root = dir.to_str().unwrap();
        let mark = dir.join("ran");
        run(root, &["init", "-q"], QUICK).unwrap();
        identity(root);
        let touch = format!("touch '{}'", os::path_text(&mark));
        hook(&dir, "pre-commit", &mark);
        for key in ["core.sshCommand", "credential.helper", "credential.https://example.com.helper", "merge.m.driver", "remote.origin.uploadpack"] {
            run(root, &["config", key, &touch], QUICK).unwrap();
        }
        fs::write(dir.join("f"), "1\n").unwrap();
        handle("stage", &obj! { "root" => root, "paths" => vec!["f"] }).unwrap();
        handle("commit", &obj! { "root" => root, "message" => "m" }).unwrap();
        assert!(!mark.exists(), "the pre-commit hook ran");
        // The last value is the one git uses; helpers are a list.
        let get = |key: &str| text(&run(root, &["config", "--get-all", key], QUICK).unwrap_or_default()).trim().to_owned();
        let last = |key: &str| get(key).lines().last().unwrap_or("").to_owned();
        assert_eq!(last("core.sshCommand"), "ssh");
        assert_eq!(last("merge.m.driver"), "git merge-file %A %O %B");
        assert_eq!(last("remote.origin.uploadpack"), "git-upload-pack");
        // An empty value clears the helpers before it.
        let helpers = |key: &str| {
            let out = text(&run(root, &["config", "--get-all", key], QUICK).unwrap_or_default());
            out.lines().rev().take_while(|l| !l.is_empty()).map(str::to_owned).collect::<Vec<_>>()
        };
        assert!(!helpers("credential.helper").concat().contains("touch"));
        assert!(!helpers("credential.https://example.com.helper").concat().contains("touch"));
        assert_eq!(last("core.hooksPath"), no_hooks());
        // Without the safeguards the hook does run, so this test would see it.
        spawn(root, &[], &["commit", "-q", "--allow-empty", "-m", "m"], b"", QUICK).unwrap();
        assert!(mark.exists());
        remove(&dir);
    }

    #[test]
    fn the_safeguards_reach_the_gits_that_git_starts() {
        let dir = temp("inner");
        let base = dir.to_str().unwrap();
        let (a, b, mark) = (dir.join("a"), dir.join("b"), dir.join("ran"));
        let (aa, bb) = (a.to_str().unwrap(), b.to_str().unwrap());
        run(base, &["init", "-q", "-b", "main", "a"], QUICK).unwrap();
        identity(aa);
        let commit = || run(aa, &["commit", "-q", "--allow-empty", "-m", "m"], QUICK).unwrap();
        commit();
        run(base, &["clone", "-q", "a", "b"], QUICK).unwrap();
        // Git for Windows takes these away from what it starts, such as the merge of a pull, and with
        // the first the settings that keep hooks off.
        run(bb, &["config", "core.unsetEnvVars", "GIT_CONFIG_PARAMETERS,GIT_CONFIG_COUNT,GIT_EDITOR"], QUICK).unwrap();
        hook(&b, "post-merge", &mark);
        commit();
        handle("pull", &obj! { "root" => bb }).unwrap();
        assert!(!mark.exists(), "the hook ran");
        assert_eq!(run(aa, &["rev-parse", "HEAD"], QUICK), run(bb, &["rev-parse", "HEAD"], QUICK));
        // With only the setting for hooks, they may run there.
        commit();
        spawn(bb, &[format!("core.hooksPath={}", no_hooks())], &["pull", "-q", "--ff-only"], b"", QUICK).unwrap();
        assert!(!mark.exists() || cfg!(windows));
        remove(&dir);
    }

    #[test]
    fn nobody_can_put_hooks_where_git_looks_for_none() {
        let place = no_hooks();
        assert!(Path::new(&place).is_absolute() && fs::metadata(&place).is_ok_and(|m| !m.is_dir()), "{place}");
        assert!(fs::create_dir_all(Path::new(&place).join("x")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_file_with_a_name_from_another_system_is_not_looked_for() {
        let (dir, root) = repo("names");
        let root = root.as_str();
        fs::write(dir.join("a"), "a").unwrap();
        // Not through `join`, which reads "a:" as a drive.
        fs::write(format!("{}:b", dir.join("a").display()), "hidden").unwrap();
        for name in ["a:b", "NUL", "con.txt"] {
            assert_eq!(work_file(&dir.join(name)), Ok(None), "{name}");
            let shown = handle("diff_texts", &obj! { "root" => root, "path" => name });
            if name.contains(':') {
                assert!(shown.unwrap_err().contains("outside"), "{name}"); // it could be on a drive
            } else {
                assert_eq!(shown.unwrap(), obj! { "before" => "", "after" => "" });
            }
        }
        // The whole path of a file works however it is written, as with the short name of the temporary folder.
        fs::write(dir.join("f"), "1\n").unwrap();
        commit_all(root);
        let file = dir.join("f");
        for path in [os::path_text(&file), file.to_str().unwrap().to_owned(), os::path_text(&os::canonicalize(&file).unwrap())] {
            handle("blame", &obj! { "root" => root, "path" => path, "line" => 1 }).unwrap();
        }
        assert_eq!(Path::new(&top(root).unwrap().unwrap()), os::canonicalize(&dir).unwrap());
        remove(&dir);
    }

    fn runnable(script: &Path) {
        #[cfg(unix)]
        fs::set_permissions(script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert!(script.is_file());
    }
    /// A hook that leaves a file when it runs. Git for Windows runs it with a sh of its own.
    fn hook(repo: &Path, name: &str, mark: &Path) {
        let path = repo.join(".git/hooks").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("#!/bin/sh\ntouch '{}'\n", os::path_text(mark))).unwrap();
        runnable(&path);
    }

    // ---------- Parts of a file ----------

    fn repo(name: &str) -> (PathBuf, String) {
        let dir = temp(name);
        let root = dir.to_str().unwrap().to_owned();
        run(&root, &["init", "-q", "-b", "main"], QUICK).unwrap();
        identity(&root);
        (dir, root)
    }
    fn commit_all(root: &str) {
        run(root, &["add", "-A"], QUICK).unwrap();
        run(root, &["commit", "-q", "--allow-empty", "-m", "m"], QUICK).unwrap();
    }
    fn index(root: &str, path: &str) -> Option<String> {
        blob(root, &format!(":0:{path}")).unwrap().map(|b| String::from_utf8(b).unwrap())
    }
    fn hunks(root: &str, path: &str, staged: bool) -> Result<Json, String> {
        handle("hunks", &obj! { "root" => root, "path" => path, "staged" => staged })
    }
    /// The changed lines of a hunk, by number.
    fn changed(h: &Json) -> Vec<usize> {
        let lines = h.get("lines").as_arr().unwrap();
        (0..lines.len()).filter(|i| lines[*i].get("kind").as_str() != Some(" ")).collect()
    }
    fn apply(root: &str, path: &str, action: &str, d: &Json, hunk: usize, lines: Vec<usize>) -> Result<Json, String> {
        handle("apply_lines", &obj! {
            "root" => root, "path" => path, "staged" => action == "unstage", "action" => action,
            "hash" => d.get("hash").as_str(), "hunk" => hunk, "lines" => lines,
        })
    }
    /// Apply the changed lines of the first hunk that are given by their text, such as "+x".
    fn pick(root: &str, path: &str, action: &str, want: &[&str]) -> Result<Json, String> {
        let d = hunks(root, path, action == "unstage")?;
        let h = &d.get("hunks").as_arr().unwrap()[0];
        let lines = h.get("lines").as_arr().unwrap();
        let name = |i: usize| format!("{}{}", lines[i].get("kind").as_str().unwrap(), lines[i].get("text").as_str().unwrap());
        apply(root, path, action, &d, 0, changed(h).into_iter().filter(|i| want.is_empty() || want.contains(&&*name(*i))).collect())
    }

    /// xorshift: the same edits on every run.
    struct Random(u64, usize);
    impl Random {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 20) as usize % n
        }
        fn line(&mut self) -> String {
            ["a", "b", "c", "", " x", "@@ -1 +1 @@", "-- z", "\\ No newline at end of file", "é日"][self.below(self.1)].to_owned()
        }
        fn file(&mut self) -> Vec<String> {
            let n = self.below(40);
            (0..n).map(|_| self.line()).collect()
        }
        fn edit(&mut self, old: &[String]) -> Vec<String> {
            let mut out = old.to_vec();
            for _ in 0..1 + self.below(5) {
                let at = self.below(out.len() + 1);
                let end = (at + self.below(4)).min(out.len());
                let n = self.below(4);
                let new: Vec<_> = (0..n).map(|_| self.line()).collect();
                out.splice(at..end, new);
            }
            out
        }
        fn join(&mut self, lines: &[String], eol: &str) -> String {
            let text = lines.join(eol);
            // An empty last line without a newline is not a line at all.
            if lines.last().is_some_and(|l| l.is_empty()) || (!lines.is_empty() && self.below(3) > 0) { text + eol } else { text }
        }
    }

    /// What picking lines must lead to, worked out on whole files instead of patches.
    fn expected(old: &str, new: &str, hunk: &Json, picked: &[usize], undo: bool) -> String {
        let split = |t: &str| t.split_inclusive('\n').map(str::to_owned).collect::<Vec<String>>();
        let (old, new) = (split(old), split(new));
        let start = |k: &str| (hunk.get(k).as_i64().unwrap() as usize).max(1) - 1;
        let (mut o, mut n) = (start("old_start"), start("new_start"));
        let (mut out, from) = if undo { (new[..n].to_vec(), &new) } else { (old[..o].to_vec(), &old) };
        let lines = hunk.get("lines").as_arr().unwrap();
        let kind = |i: usize| lines.get(i).and_then(|l| l.get("kind").as_str()).unwrap_or(" ");
        let mut i = 0;
        while i < lines.len() {
            if kind(i) == " " {
                assert_eq!(old[o], new[n]);
                out.push(old[o].clone());
                (i, o, n) = (i + 1, o + 1, n + 1);
                continue;
            }
            let olds = (i..).take_while(|i| kind(*i) == "-").count();
            let news = (i + olds..).take_while(|i| kind(*i) == "+").count();
            for k in 0..olds.max(news) {
                // An old line is there unless its removal counts; a new line only if its addition does.
                if k < olds && picked.contains(&(i + k)) == undo { out.push(old[o + k].clone()) }
                if k < news && picked.contains(&(i + olds + k)) != undo { out.push(new[n + k].clone()) }
            }
            (i, o, n) = (i + olds + news, o + olds, n + news);
        }
        out.extend_from_slice(&from[if undo { n } else { o }..]);
        let last = out.len().saturating_sub(1);
        out[..last].iter_mut().filter(|l| !l.ends_with('\n')).for_each(|l| l.push('\n'));
        out.concat()
    }

    #[test]
    fn random_picks_give_exactly_those_lines() {
        let (dir, root) = repo("random");
        let root = &root[..];
        // Line endings stay as written, whatever this computer's core.autocrlf or attributes say:
        // the expected files are worked out without them.
        fs::create_dir_all(dir.join(".git/info")).unwrap();
        fs::write(dir.join(".git/info/attributes"), "* -text\n").unwrap();
        let mut r = Random(0x9e37_79b9_7f4a_7c15, 9);
        let (mut done, mut parts) = ([0; 3], 0);
        for round in 0..45 {
            // With only two different lines, a patch would also fit in wrong places.
            r.1 = [9, 2][round % 2];
            let path = ["f", "a b", if cfg!(windows) { "q'é%.txt" } else { "q\"\\\t.txt" }][round % 3];
            let work = || fs::read_to_string(dir.join(path)).ok();
            let eol = if round % 4 == 3 { "\r\n" } else { "\n" };
            let base = r.file();
            let next = r.edit(&base);
            let last = r.edit(&next);
            let head = r.join(&base, eol);
            fs::write(dir.join(path), &head).unwrap();
            commit_all(root);
            fs::write(dir.join(path), r.join(&next, eol)).unwrap();
            run(root, &["add", "-A"], QUICK).unwrap();
            fs::write(dir.join(path), r.join(&last, eol)).unwrap();
            for _ in 0..6 {
                let what = r.below(3);
                let action = ["stage", "unstage", "discard"][what];
                let d = hunks(root, path, action == "unstage").unwrap();
                let list = d.get("hunks").as_arr().unwrap();
                if list.is_empty() {
                    continue;
                }
                let at = r.below(list.len());
                let all = changed(&list[at]);
                let mut lines: Vec<usize> = all.iter().copied().filter(|_| r.below(2) == 0).collect();
                if lines.is_empty() {
                    lines.clone_from(&all);
                }
                parts += usize::from(lines.len() < all.len());
                done[what] += 1;
                let (staged, on_disk) = (index(root, path).unwrap(), work().unwrap());
                let want = match action {
                    "stage" => (expected(&staged, &on_disk, &list[at], &lines, false), on_disk.clone()),
                    "unstage" => (expected(&head, &staged, &list[at], &lines, true), on_disk.clone()),
                    _ => (staged.clone(), expected(&staged, &on_disk, &list[at], &lines, true)),
                };
                apply(root, path, action, &d, at, lines.clone()).unwrap_or_else(|e| panic!("round {round}: {action} {lines:?} of {}: {e}", list[at]));
                assert_eq!((index(root, path).unwrap(), work().unwrap()), want, "round {round}: {action} {lines:?} of {}", list[at]);
            }
            // Staging what is left hunk by hunk leaves nothing for git diff.
            while let Some(h) = hunks(root, path, false).unwrap().get("hunks").as_arr().unwrap().first() {
                apply(root, path, "stage", &hunks(root, path, false).unwrap(), 0, changed(h)).unwrap();
            }
            assert_eq!(run(root, &["diff"], QUICK).unwrap(), b"");
        }
        assert!(done.iter().all(|n| *n > 40) && parts > 120, "{done:?} {parts}");
        remove(&dir);
    }

    #[test]
    fn lines_of_new_deleted_and_renamed_files() {
        let (dir, root) = repo("kinds");
        let root = &root[..];
        let put = |n: &str, t: &str| fs::write(dir.join(n), t).unwrap();
        let get = |n: &str| fs::read_to_string(dir.join(n)).ok();
        put("keep", "");
        commit_all(root);

        // Untracked, with a name that needs care, and one git was only told about
        for name in [if cfg!(windows) { "-new 'a' é.txt" } else { "-new \"a\"\n é.txt" }, "told"] {
            put(name, "1\n2\n3");
            if name == "told" {
                run(root, &["add", "-N", name], QUICK).unwrap();
            }
            assert!(hunks(root, name, false).unwrap().get("created").as_bool().unwrap());
            assert!(pick(root, name, "discard", &["+1"]).unwrap_err().contains("no earlier version"));
            pick(root, name, "stage", &["+2"]).unwrap();
            assert_eq!(index(root, name).as_deref(), Some("2\n"));
            pick(root, name, "stage", &["+3"]).unwrap();
            assert_eq!(index(root, name).as_deref(), Some("2\n3"));
            pick(root, name, "unstage", &["+2"]).unwrap();
            assert_eq!(index(root, name).as_deref(), Some("3"));
            pick(root, name, "unstage", &[]).unwrap();
            assert_eq!((index(root, name), get(name).as_deref()), (None, Some("1\n2\n3")));
            fs::remove_file(dir.join(name)).unwrap();
        }

        // Deleted on disk
        put("d", "1\n2\n3\n");
        commit_all(root);
        fs::remove_file(dir.join("d")).unwrap();
        pick(root, "d", "stage", &["-2"]).unwrap();
        assert_eq!(index(root, "d").as_deref(), Some("1\n3\n"));
        pick(root, "d", "discard", &["-3"]).unwrap();
        assert_eq!(get("d").as_deref(), Some("3\n"));
        pick(root, "d", "stage", &[]).unwrap();
        assert_eq!(index(root, "d").as_deref(), Some("3\n"));
        run(root, &["rm", "-q", "-f", "d"], QUICK).unwrap();
        pick(root, "d", "unstage", &["-1", "-2"]).unwrap();
        assert_eq!((index(root, "d").as_deref(), get("d")), (Some("1\n2\n"), None));
        pick(root, "d", "stage", &[]).unwrap();
        assert_eq!((index(root, "d"), files(root)), (None, vec!["D  d".to_owned()]));
        pick(root, "d", "unstage", &[]).unwrap();
        pick(root, "d", "discard", &[]).unwrap();
        assert_eq!((files(root), get("d").as_deref()), (vec![], Some("1\n2\n3\n")));

        // Renamed and changed: the new name stays
        put("old", "1\n2\n3\n4\n5\n6\n");
        commit_all(root);
        run(root, &["mv", "old", "now"], QUICK).unwrap();
        put("now", "1\n2\nX\n4\n5\nY\n");
        run(root, &["add", "-A"], QUICK).unwrap();
        let a = |more: Json| {
            let mut m = obj! { "root" => root, "path" => "now", "from" => "old", "staged" => true, "action" => "unstage" };
            if let (Json::Obj(m), Json::Obj(more)) = (&mut m, more) { m.extend(more) }
            m
        };
        let d = handle("hunks", &a(obj! {})).unwrap();
        let list = changed(&d.get("hunks").as_arr().unwrap()[0]);
        assert_eq!(list.len(), 4);
        handle("apply_lines", &a(obj! { "hash" => d.get("hash").as_str(), "hunk" => 0, "lines" => list[..2].to_vec() })).unwrap();
        assert_eq!(index(root, "now").as_deref(), Some("1\n2\n3\n4\n5\nY\n"));
        assert_eq!(index(root, "old"), None);
        assert!(handle("hunks", &a(obj! { "from" => "../x" })).is_err());

        // A file on disk that became executable stays so
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            put("run", "1\n");
            fs::set_permissions(dir.join("run"), PermissionsExt::from_mode(0o755)).unwrap();
            pick(root, "run", "stage", &[]).unwrap();
            assert!(text(&run(root, &["ls-files", "-s", "run"], QUICK).unwrap()).starts_with("100755 "));
            put("run", "1\n2\n");
            pick(root, "run", "discard", &[]).unwrap();
            assert_eq!(fs::metadata(dir.join("run")).unwrap().permissions().mode() & 0o111, 0o111);
            link("keep", dir.join("link"));
            assert!(hunks(root, "link", false).is_err());
            run(root, &["add", "link"], QUICK).unwrap();
            assert!(hunks(root, "link", true).is_err());
        }
        remove(&dir);
    }

    #[test]
    fn a_replaced_line_keeps_its_place() {
        let (dir, root) = repo("place");
        let root = &root[..];
        let put = |t: &str| fs::write(dir.join("f"), t).unwrap();
        put("1\na\nb\nc");
        commit_all(root);
        put("1\nA\nB\nC\n");
        pick(root, "f", "stage", &["-a", "+A"]).unwrap();
        assert_eq!(index(root, "f").as_deref(), Some("1\nA\nb\nc"));
        pick(root, "f", "discard", &["-c", "+C"]).unwrap();
        assert_eq!(fs::read_to_string(dir.join("f")).unwrap(), "1\nA\nB\nc");
        // The last line had no newline, and now something follows it.
        put("1\nA\nb\nc\nd");
        pick(root, "f", "stage", &["+d"]).unwrap();
        assert_eq!(index(root, "f").as_deref(), Some("1\nA\nb\nc\nd"));
        remove(&dir);
    }

    #[test]
    fn refuses_what_it_can_not_do_exactly() {
        let (dir, root) = repo("refuse");
        let root = &root[..];
        let put = |n: &str, t: &[u8]| fs::write(dir.join(n), t).unwrap();
        let get = |n: &str| fs::read(dir.join(n)).unwrap();
        put("f", b"1\n2\n");
        put("latin", b"caf\xe9\n");
        put("bin", b"1\0");
        commit_all(root);
        // Config that changes how diffs look or how loosely patches fit
        for (k, v) in [
            ("diff.noprefix", "true"), ("diff.mnemonicPrefix", "true"), ("diff.context", "0"), ("diff.suppressBlankEmpty", "true"),
            ("diff.renames", "copies"), ("color.ui", "always"), ("apply.whitespace", "fix"), ("apply.ignoreWhitespace", "change"), ("core.quotePath", "true"),
        ] {
            run(root, &["config", k, v], QUICK).unwrap();
        }
        put("f", b"1\n2 \t\n\n3\n");
        let d = hunks(root, "f", false).unwrap();
        for lines in [vec![], vec![0], vec![99]] {
            assert!(apply(root, "f", "stage", &d, 0, lines).is_err());
        }
        assert!(apply(root, "f", "stage", &d, 1, vec![1]).is_err());
        assert!(apply(root, "f", "commit", &d, 0, vec![1]).is_err());
        // Changed since it was shown, even if only next to the picked line
        put("f", b"0\n1\n2 \t\n\n3\n");
        for action in ["stage", "discard"] {
            assert!(apply(root, "f", action, &d, 0, vec![1]).unwrap_err().contains("changed since"));
        }
        assert_eq!((index(root, "f").as_deref(), &get("f")[..]), (Some("1\n2\n"), &b"0\n1\n2 \t\n\n3\n"[..]));
        // White space is kept as it is
        pick(root, "f", "stage", &["-2", "+2 \t"]).unwrap();
        assert_eq!(index(root, "f").as_deref(), Some("1\n2 \t\n"));

        put("latin", b"caf\xe9\nx\n");
        assert!(hunks(root, "latin", false).unwrap_err().contains("not UTF-8"));
        put("latin2", b"caf\xe9\n");
        assert!(hunks(root, "latin2", false).unwrap_err().contains("not UTF-8"));
        put("bin", b"2\0");
        put("bin2", b"2\0");
        for name in ["bin", "bin2"] {
            assert!(hunks(root, name, false).unwrap_err().contains("binary"));
        }
        assert!(hunks(root, "../x", false).is_err());
        assert_eq!(hunks(root, "gone", false).unwrap().get("hunks"), &Json::Arr(vec![]));
        remove(&dir);
    }

    #[test]
    fn line_endings() {
        let (dir, root) = repo("eol");
        let root = &root[..];
        let put = |t: &str| fs::write(dir.join("f"), t).unwrap();
        let get = || fs::read_to_string(dir.join("f")).unwrap();
        // Windows line endings on disk, plain ones in the repository
        run(root, &["config", "core.autocrlf", "true"], QUICK).unwrap();
        put("1\r\n2\r\n3\r\n");
        commit_all(root);
        assert_eq!(index(root, "f").as_deref(), Some("1\n2\n3\n"));
        put("1\r\nX\r\n3\r\nY\r\n");
        pick(root, "f", "stage", &["+Y"]).unwrap();
        assert_eq!(index(root, "f").as_deref(), Some("1\n2\n3\nY\n"));
        pick(root, "f", "discard", &[]).unwrap();
        assert_eq!(get(), "1\r\n2\r\n3\r\nY\r\n");
        // Git would write other line endings than the file has.
        put("1\nX\r\n3\r\nY\r\n");
        assert!(pick(root, "f", "discard", &[]).unwrap_err().contains("line endings"));
        assert_eq!(get(), "1\nX\r\n3\r\nY\r\n");
        // Plain line endings on disk are fine too, and stay.
        put("1\n2\n3\nY\nZ\n");
        assert_eq!(hunks(root, "f", false).unwrap().get("hunks").as_arr().unwrap()[0].get("lines").as_arr().unwrap().len(), 4);
        pick(root, "f", "discard", &["+Z"]).unwrap();
        assert_eq!(get(), "1\n2\n3\nY\n");
        fs::write(dir.join("new"), "1\r\n2\r\n").unwrap();
        pick(root, "new", "stage", &["+1"]).unwrap();
        assert_eq!(index(root, "new").as_deref(), Some("1\n"));
        remove(&dir);
    }

    // ---------- Conflicts ----------

    /// Two branches that disagree about f (both changed), del (main deletes) and gone (side deletes).
    fn two_sides(root: &str, dir: &Path) {
        let put = |n: &str, t: &str| fs::write(dir.join(n), t).unwrap();
        for n in ["f", "del", "gone"] {
            put(n, "1\n2\n3\n");
        }
        commit_all(root);
        run(root, &["switch", "-q", "-c", "side"], QUICK).unwrap();
        put("f", "1\nside\n3\n");
        put("del", "1\nside\n3\n");
        fs::remove_file(dir.join("gone")).unwrap();
        commit_all(root);
        run(root, &["switch", "-q", "main"], QUICK).unwrap();
        put("f", "1\nmain\n3\n");
        put("gone", "1\nmain\n3\n");
        fs::remove_file(dir.join("del")).unwrap();
        commit_all(root);
    }

    #[test]
    fn merge_conflicts() {
        let (dir, root) = repo("merge");
        let root = &root[..];
        two_sides(root, &dir);
        let get = |n: &str| fs::read_to_string(dir.join(n)).ok();
        let go = |cmd: &str, path: &str, more: Json| {
            let mut a = obj! { "root" => root, "path" => path, "operation" => "merge", "side" => "ours" };
            if let (Json::Obj(a), Json::Obj(more)) = (&mut a, more) { a.extend(more) }
            handle(cmd, &a)
        };
        let doing = || handle("status", &obj! { "root" => root }).unwrap().get("operation").clone();
        assert_eq!(doing(), Json::Null);
        assert!(go("abort", "", obj! {}).is_err());
        let before = run(root, &["rev-parse", "HEAD"], QUICK).unwrap();
        run(root, &["merge", "side"], QUICK).unwrap_err();
        assert_eq!((doing(), files(root)), ("merge".into(), vec!["DU del".to_owned(), "UU f".into(), "UD gone".into()]));

        assert!(go("hunks", "f", obj! {}).unwrap_err().contains("in conflict"));
        assert!(go("hunks", "del", obj! {}).unwrap_err().contains("in conflict"));
        assert!(go("continue", "", obj! {}).unwrap_err().contains("still in conflict"));
        assert!(go("continue", "", obj! { "operation" => "rebase" }).unwrap_err().contains("not in progress"));
        assert_eq!(go("conflict_line", "f", obj! {}).unwrap(), obj! { "line" => 2 });
        assert!(go("conflict_use", "f", obj! { "side" => "both" }).is_err());

        // Markers left: nothing happens until told to.
        assert_eq!(go("conflict_resolve", "f", obj! {}).unwrap(), obj! { "resolved" => false, "line" => 2, "missing" => false });
        assert_eq!(files(root).len(), 3);
        fs::write(dir.join("f"), "1\nboth\n=======\n3\n").unwrap();
        assert_eq!(go("conflict_resolve", "f", obj! {}).unwrap().get("resolved"), &Json::Bool(true));
        assert!(go("conflict_resolve", "f", obj! {}).unwrap_err().contains("not in conflict"));
        assert!(go("conflict_use", "f", obj! {}).is_err());

        // Ours deleted del; theirs deleted gone.
        go("conflict_use", "del", obj! {}).unwrap();
        assert_eq!((get("del"), index(root, "del")), (None, None));
        go("conflict_use", "gone", obj! { "side" => "theirs" }).unwrap();
        assert_eq!((get("gone"), index(root, "gone")), (None, None));
        go("continue", "", obj! {}).unwrap();
        assert_eq!((doing(), files(root)), (Json::Null, vec![]));
        assert!(run(root, &["rev-parse", "--verify", "HEAD^2"], QUICK).is_ok(), "a merge commit");
        assert_eq!(get("f").as_deref(), Some("1\nboth\n=======\n3\n"));

        // Again, the other way round
        run(root, &["reset", "-q", "--hard", text(&before).trim()], QUICK).unwrap();
        run(root, &["merge", "side"], QUICK).unwrap_err();
        go("conflict_use", "f", obj! { "side" => "theirs" }).unwrap();
        go("conflict_use", "del", obj! { "side" => "theirs" }).unwrap();
        go("conflict_use", "gone", obj! {}).unwrap();
        assert_eq!(get("f").as_deref(), Some("1\nside\n3\n"));
        assert_eq!(index(root, "del").as_deref(), Some("1\nside\n3\n"));
        assert_eq!(index(root, "gone").as_deref(), Some("1\nmain\n3\n"));
        go("abort", "", obj! {}).unwrap();
        assert_eq!((doing(), files(root)), (Json::Null, vec![]));
        assert_eq!(run(root, &["rev-parse", "HEAD"], QUICK).unwrap(), before);

        // A file missing from disk is only recorded as deleted when that is what's wanted.
        run(root, &["merge", "side"], QUICK).unwrap_err();
        fs::remove_file(dir.join("f")).unwrap();
        assert_eq!(go("conflict_resolve", "f", obj! {}).unwrap().get("missing"), &Json::Bool(true));
        go("conflict_resolve", "f", obj! { "force" => true }).unwrap();
        assert!(files(root).contains(&"D  f".to_owned()));
        remove(&dir);
    }

    #[test]
    fn rebase_and_cherry_pick_conflicts() {
        let (dir, root) = repo("rebase");
        let root = &root[..];
        two_sides(root, &dir);
        let go = |cmd: &str, op: &str, path: &str| handle(cmd, &obj! { "root" => root, "path" => path, "operation" => op, "side" => "ours" });
        let doing = || handle("status", &obj! { "root" => root }).unwrap().get("operation").clone();
        run(root, &["switch", "-q", "side"], QUICK).unwrap();
        fs::write(dir.join("f"), "1\nside two\n3\n").unwrap();
        commit_all(root);
        run(root, &["rebase", "main"], QUICK).unwrap_err();
        assert_eq!(doing(), "rebase".into());
        // In a rebase, "ours" is the branch being rebased onto, and nothing of the first commit is left.
        for f in ["f", "del", "gone"] {
            go("conflict_use", "rebase", f).unwrap();
        }
        assert!(go("continue", "rebase", "").unwrap_err().contains("next commit"));
        assert_eq!(files(root), ["UU f"]);
        handle("conflict_use", &obj! { "root" => root, "path" => "f", "side" => "theirs" }).unwrap();
        go("continue", "rebase", "").unwrap();
        assert_eq!((doing(), fs::read_to_string(dir.join("f")).unwrap().as_str()), (Json::Null, "1\nside two\n3\n"));

        run(root, &["switch", "-q", "main"], QUICK).unwrap();
        run(root, &["switch", "-q", "-c", "pick"], QUICK).unwrap();
        fs::write(dir.join("f"), "other\n").unwrap();
        commit_all(root);
        run(root, &["cherry-pick", "side"], QUICK).unwrap_err();
        assert_eq!(doing(), "cherry-pick".into());
        go("conflict_use", "cherry-pick", "f").unwrap();
        go("continue", "cherry-pick", "").unwrap();
        assert_eq!((doing(), files(root)), (Json::Null, vec![]));
        remove(&dir);
    }

    #[test]
    fn blame_of_one_line() {
        let (dir, root) = repo("blame");
        let root = &root[..];
        fs::write(dir.join("a b"), "1\n2\n").unwrap();
        run(root, &["add", "-A"], QUICK).unwrap();
        run(root, &["commit", "-q", "-m", "author fake"], QUICK).unwrap();
        fs::write(dir.join("a b"), "1\nauthor x\n").unwrap();
        // An absolute path works too, since the editor knows files by those.
        let full = dir.join("a b");
        let at = |path: &str, line: i32| handle("blame", &obj! { "root" => root, "path" => path, "line" => line });
        let b = at(&os::path_text(&full), 1).unwrap();
        assert_eq!((b.get("author").as_str(), b.get("summary").as_str()), (Some("Test"), Some("author fake")));
        assert!(b.get("committed").as_bool().unwrap() && b.get("time").as_i64().unwrap() > 1_000_000_000);
        assert_eq!(at("a b", 2).unwrap().get("committed"), &Json::Bool(false));
        assert!(at("a b", 3).is_err());
        fs::write(dir.join("new"), "1\n").unwrap();
        assert!(at("new", 1).is_err());
        remove(&dir);
    }
}
