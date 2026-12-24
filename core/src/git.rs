//! Git, through the git program. Opened repositories may be untrusted, so
//! reading one must not run programs that its config names.

use crate::{Json, Res};
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    path::{Component, Path},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const QUICK: Duration = Duration::from_secs(30);
/// Network commands and commits (hooks can take a while).
const SLOW: Duration = Duration::from_secs(300);
const MAX_DIFF: u64 = 10 * 1024 * 1024;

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
        "stage" => done(with_paths(top, &["add", "-A"], a)),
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
        "checkout" => done(run(top, &["switch", branch(a)?], QUICK)),
        "create_branch" => done(run(top, &["switch", "-c", branch(a)?], QUICK)),
        // -d, not -D: git refuses when commits would be lost.
        "delete_branch" => done(run(top, &["branch", "-d", "--", branch(a)?], QUICK)),
        "pull" => done(run(top, &["pull", "--ff-only"], SLOW)),
        "push" => push(top),
        "remotes" => Ok(Json::Arr(remotes(top)?.into_iter().map(Json::from).collect())),
        "add_remote" => done(run(top, &["remote", "add", "--", "origin", remote_url(a.str_arg("url")?)?], QUICK)),
        _ => Err(format!("unknown command git.{cmd}")),
    }
}

pub fn shutdown() {}

fn text(b: &[u8]) -> String {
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
fn hash<'a>(a: &'a Json, key: &str) -> Result<&'a str, String> {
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

fn run(dir: &str, args: &[&str], limit: Duration) -> Result<Vec<u8>, String> {
    run_in(dir, args, b"", limit)
}

fn run_in(dir: &str, args: &[&str], input: &[u8], limit: Duration) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new("git");
    cmd.args(["-c", "core.fsmonitor=false", "-C", dir])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        // File names such as "*.txt" or ":x" mean exactly that file. Stash is never given
        // names, and uses the pattern ":/" itself to clear away untracked files.
        .env("GIT_LITERAL_PATHSPECS", if args[0] == "stash" { "0" } else { "1" })
        .env("GIT_EDITOR", "true")
        .env("GIT_PAGER", "cat")
        .env("LC_ALL", "C.UTF-8")
        .env("LANGUAGE", "")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        ErrorKind::NotFound => "Git is not installed. Install it with: sudo pacman -S git".to_string(),
        _ => format!("Could not start git: {e}"),
    })?;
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
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        if start.elapsed() > limit {
            kill_group(child.id());
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("git {} took too long and was stopped.", args[0]));
        }
        thread::sleep(Duration::from_millis(3));
    };
    let out = out.join().unwrap_or_default();
    if status.success() {
        return Ok(out);
    }
    let err = text(&err.join().unwrap_or_default());
    let msg = if err.trim().is_empty() { text(&out) } else { err };
    Err(if msg.trim().is_empty() { format!("git {} failed.", args[0]) } else { msg.trim().to_owned() })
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

/// Also stops what git started, such as ssh or a hook.
#[cfg(unix)]
fn kill_group(pid: u32) {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // SAFETY: plain system call; the group is the one created for this child.
    unsafe { kill(-(pid as i32), 9) };
}
#[cfg(not(unix))]
fn kill_group(_pid: u32) {}

/// Top folder of the repository, or None outside one.
fn top(root: &str) -> Result<Option<String>, String> {
    match run(root, &["rev-parse", "--show-toplevel"], QUICK) {
        Ok(out) => Ok(Some(text(&out).trim_end_matches('\n').to_owned())),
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

fn is_inside(path: &str) -> bool {
    !path.is_empty() && Path::new(path).components().all(|c| matches!(c, Component::Normal(_)))
}

fn status(root: &str) -> Res {
    let Some(top) = top(root)? else {
        return Ok(obj! { "repo" => false, "files" => Json::Arr(vec![]) });
    };
    let args = ["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all", "--ignore-submodules=dirty"];
    let out = text(&run(&top, &args, QUICK)?);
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
        "repo" => true, "top" => top, "branch" => branch, "upstream" => upstream,
        "ahead" => ahead, "behind" => behind, "files" => files,
    })
}

fn diff_texts(top: &str, a: &Json) -> Res {
    let path = a.str_arg("path")?;
    if !is_inside(path) {
        return Err("That file is outside the repository.".into());
    }
    let from = a.get("from").as_str().unwrap_or(path);
    let staged = a.get("staged").as_bool().unwrap_or(false);
    let (before, after) = if !a.get("commit").is_null() {
        let id = hash(a, "commit")?;
        // The first commit has no parent, so everything in it is new.
        (blob(top, &format!("{id}^:{from}"))?, blob(top, &format!("{id}:{path}"))?)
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
    let Ok(m) = fs::symlink_metadata(path) else { return Ok(None) };
    if m.is_symlink() {
        // Git stores where a link points, not what is there.
        let to = fs::read_link(path).map_err(|e| e.to_string())?;
        return Ok(Some(to.to_string_lossy().into_owned().into_bytes()));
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
    let mut args = vec!["diff-tree", "-r", "-z", "-M", "--root", "--no-commit-id", "--name-status", "--no-ext-diff", "--no-textconv"];
    args.extend(parents.split(' ').next().filter(|p| !p.is_empty()));
    args.extend([id, "--"]);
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
    Ok(obj! { "message" => message.trim(), "files" => files })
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

fn remotes(top: &str) -> Result<Vec<String>, String> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dewim-git-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn identity(root: &str) {
        for (k, v) in [("user.name", "Test"), ("user.email", "test@example.com"), ("commit.gpgsign", "false")] {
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
        let names = ["-dash.txt", "a b.txt", "ünï *.txt"];
        for n in names {
            fs::write(dir.join(n), "one\n").unwrap();
        }
        assert_eq!(files(root), ["?? -dash.txt", "?? a b.txt", "?? ünï *.txt"]);
        assert_eq!(go("log", obj! {}).unwrap(), Json::Arr(vec![]));

        // No commits yet
        let all = || obj! { "paths" => names.to_vec() };
        go("stage", all()).unwrap();
        assert_eq!(files(root), ["A  -dash.txt", "A  a b.txt", "A  ünï *.txt"]);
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
        fs::write(dir.join("ünï *.txt"), "two\n").unwrap();
        let d = go("diff_texts", obj! { "path" => "ünï *.txt", "staged" => false }).unwrap();
        assert_eq!(d, obj! { "before" => "one\n", "after" => "two\n" });
        go("stage", obj! { "paths" => vec!["ünï *.txt"] }).unwrap();
        let d = go("diff_texts", obj! { "path" => "ünï *.txt", "staged" => true }).unwrap();
        assert_eq!(d, obj! { "before" => "one\n", "after" => "two\n" });
        go("unstage", obj! { "paths" => vec!["ünï *.txt"] }).unwrap();
        go("discard", obj! { "paths" => vec!["ünï *.txt"] }).unwrap();
        assert_eq!(fs::read_to_string(dir.join("ünï *.txt")).unwrap(), "one\n");
        for bad in ["", ".", "../x", "/etc/passwd"] {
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
        fs::remove_dir_all(&dir).unwrap();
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
        fs::remove_dir_all(&dir).unwrap();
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
        fs::remove_dir_all(&dir).unwrap();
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
        fs::remove_dir_all(&dir).unwrap();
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
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reading_a_repository_runs_nothing_from_its_config() {
        let dir = temp("hostile");
        let root = dir.to_str().unwrap();
        let mark = dir.join("ran");
        run(root, &["init", "-q"], QUICK).unwrap();
        identity(root);
        fs::write(dir.join("f"), "1\n").unwrap();
        handle("stage", &obj! { "root" => root, "paths" => vec!["f"] }).unwrap();
        handle("commit", &obj! { "root" => root, "message" => "m" }).unwrap();
        fs::write(dir.join("f"), "2\n").unwrap();
        fs::write(dir.join(".gitattributes"), "* diff=x\n").unwrap();
        let touch = format!("touch '{}'; cat", mark.display());
        for key in ["core.fsmonitor", "diff.external", "diff.x.command", "diff.x.textconv", "gpg.program", "core.pager"] {
            run(root, &["config", key, &touch], QUICK).unwrap();
        }
        run(root, &["config", "log.showSignature", "true"], QUICK).unwrap();
        let head = text(&run(root, &["rev-parse", "HEAD"], QUICK).unwrap());
        for cmd in ["status", "log", "branches", "diff_texts", "show_commit", "stashes", "remotes"] {
            handle(cmd, &obj! { "root" => root, "path" => "f", "hash" => head.trim() }).unwrap();
            assert!(!mark.exists(), "{cmd} ran a program");
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
