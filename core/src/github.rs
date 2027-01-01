//! Pull requests and issues, through GitHub's own command line, gh. Signing in
//! is left to gh too: Dewim never sees a token.

use crate::os::{self, Start};
use crate::{
    desktop_app,
    git::{self, hash, run, run_program, text, top, QUICK, SLOW},
    graph::commit_of,
    ssh, trust, Json, Res,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    thread,
    time::Duration,
};

const LIMIT: Duration = Duration::from_secs(60);
const MAX_PATCH: usize = 10 * 1024 * 1024;
const LISTED: &str = "number,title,author,state,createdAt,updatedAt,labels";
const SHOWN: &str = "number,title,body,author,state,createdAt,updatedAt,labels,url,comments";

/// gh at work, by process group, so quitting doesn't leave one behind that hangs.
static RUNNING: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());

pub fn handle(cmd: &str, a: &Json) -> Res {
    let root = a.str_arg("root")?;
    match desktop_app::find(&["gh"]) {
        Some(program) => Gh { program }.handle(cmd, root, a),
        None if cmd == "setup" => Ok(obj! { "state" => "missing" }),
        None => Err(format!("GitHub's command line isn't installed. Install it with: {}", os::install("github-cli", "GitHub.cli"))),
    }
}

pub fn shutdown() {
    for pid in RUNNING.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        os::kill_tree(*pid);
    }
}

struct Gh {
    program: PathBuf,
}

/// A folder that no opened one is in or above. On Windows "/" is the top of the drive Dewim was
/// started from, which can be a USB stick, so there it is the system's own folder.
fn elsewhere() -> PathBuf {
    let system = std::env::var_os("SystemRoot").map(PathBuf::from).filter(|p| cfg!(windows) && p.is_absolute());
    system.unwrap_or_else(|| if cfg!(windows) { "C:/Windows" } else { "/" }.into())
}

impl Gh {
    fn handle(&self, cmd: &str, root: &str, a: &Json) -> Res {
        if cmd == "setup" {
            return self.setup(root);
        }
        let repo = repo_arg(a, "repo")?;
        let number = || a.int_arg("number").map(|n| n.max(0).to_string());
        let kind = || match a.str_arg("kind")? {
            k @ ("pr" | "issue") => Ok(k),
            _ => Err("Choose pr or issue.".to_owned()),
        };
        match cmd {
            "repo" => self.json(&[
                "repo", "view", repo, "--json",
                "nameWithOwner,isFork,parent,defaultBranchRef,mergeCommitAllowed,squashMergeAllowed,rebaseMergeAllowed,viewerDefaultMergeMethod,viewerPermission",
            ]),
            "list" => self.list(kind()?, repo, a),
            "issue" => self.json(&["issue", "view", &number()?, "--repo", repo, "--json", SHOWN]),
            "pr" => {
                let fields = format!(
                    "{SHOWN},isDraft,baseRefName,headRefName,headRefOid,headRepositoryOwner,isCrossRepository,mergeable,mergeStateStatus,\
                     reviewDecision,reviews,statusCheckRollup,additions,deletions,changedFiles"
                );
                self.json(&["pr", "view", &number()?, "--repo", repo, "--json", &fields])
            }
            "line_comments" => {
                let (host, name) = repo.split_once('/').unwrap_or_default();
                self.json(&["api", "--hostname", host, &format!("repos/{name}/pulls/{}/comments?per_page=100", number()?)])
            }
            "diff" => {
                let patch = self.run(&["pr", "diff", &number()?, "--repo", repo, "--color", "never"], "")?;
                if patch.len() > MAX_PATCH {
                    return Err("These changes are too large to show here.".into());
                }
                Ok(parse_patch(&patch).into_iter().map(|f| f.json()).collect::<Vec<_>>().into())
            }
            "comment" => self.write(&[kind()?, "comment", &number()?, "--repo", repo, "--body-file", "-"], body(a)?),
            "review" => self.review(repo, &number()?, a),
            "merge" => {
                let how = match a.str_arg("method")? {
                    "merge" => "--merge",
                    "squash" => "--squash",
                    "rebase" => "--rebase",
                    _ => return Err("Choose merge, squash or rebase.".into()),
                };
                // Only what the user has looked at.
                self.write(&["pr", "merge", &number()?, "--repo", repo, how, "--match-head-commit", hash(a, "head")?], "")
            }
            "close" | "reopen" => self.write(&[kind()?, cmd, &number()?, "--repo", repo], ""),
            "create_issue" => {
                let title = format!("--title={}", title(a)?);
                self.write(&["issue", "create", "--repo", repo, &title, "--body-file", "-"], a.str_arg("body")?)
            }
            "checkout" => {
                let top = top(root)?.ok_or(NO_REPO)?;
                self.run_in(&top, &["pr", "checkout", &number()?, "--repo", repo], "").map(|_| Json::Null)
            }
            "branch" => branch(&top(root)?.ok_or(NO_REPO)?),
            "create_pr" => self.create_pr(&top(root)?.ok_or(NO_REPO)?, repo, a),
            "browse" => self.browse(&[kind()?, "view", &number()?, "--repo", repo, "--web"]),
            _ => Err(format!("unknown command github.{cmd}")),
        }
    }

    /// Away from the opened folder, so gh and the git it runs read nothing from it.
    fn run(&self, args: &[&str], input: &str) -> Result<String, String> {
        self.start(&elsewhere(), &[], args, input)
    }

    /// In the repository. If it isn't trusted, its hooks and programs stay off, as in git.rs. So do
    /// those of a repository on another computer, since gh and its git run on this one.
    fn run_in(&self, top: &str, args: &[&str], input: &str) -> Result<String, String> {
        let config = if trust::is_trusted(top) && ssh::locate(top).is_none() { vec![] } else { git::untrusted(top)? };
        self.start(Path::new(top), &config, args, input)
    }

    fn start(&self, dir: &Path, config: &[String], args: &[&str], input: &str) -> Result<String, String> {
        let mut cmd = os::command(&self.program);
        cmd.current_dir(dir).args(args);
        for (k, v) in [
            ("GH_PROMPT_DISABLED", "1"), ("GH_NO_UPDATE_NOTIFIER", "1"), ("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1"), ("GH_PAGER", "cat"),
            ("NO_COLOR", "1"), ("GIT_TERMINAL_PROMPT", "0"), ("GIT_EDITOR", "true"), ("LC_ALL", "C.UTF-8"),
        ] {
            cmd.env(k, v);
        }
        git::never_ask(&mut cmd);
        // These would add to its output, or choose another repository.
        for k in ["GH_DEBUG", "DEBUG", "GH_FORCE_TTY", "CLICOLOR_FORCE", "GH_REPO"] {
            cmd.env_remove(k);
        }
        // The same as -c for the git that gh runs.
        cmd.env("GIT_CONFIG_COUNT", (config.len() + 1).to_string()).env("GIT_CONFIG_KEY_0", "core.fsmonitor").env("GIT_CONFIG_VALUE_0", "false");
        for (i, c) in config.iter().enumerate() {
            let (k, v) = c.split_once('=').unwrap_or((c, ""));
            cmd.env(format!("GIT_CONFIG_KEY_{}", i + 1), k).env(format!("GIT_CONFIG_VALUE_{}", i + 1), v);
        }
        let group = std::cell::Cell::new(0);
        let running = || RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        let out = run_program(cmd, input.as_bytes(), LIMIT, |pid| {
            group.set(pid);
            running().insert(pid);
        });
        running().remove(&group.get());
        let out = out.map_err(|e| format!("Couldn't start gh: {e}"))?.ok_or("GitHub didn't answer within a minute. If you were sending something, check whether it arrived before you send it again.")?;
        if out.status.success() {
            return Ok(text(&out.stdout));
        }
        let said = text(if out.stderr.trim_ascii().is_empty() { &out.stdout } else { &out.stderr });
        Err(explain(out.status.code(), said.trim()))
    }

    fn json(&self, args: &[&str]) -> Res {
        Json::parse(self.run(args, "")?.trim()).map_err(|e| format!("Couldn't read the answer from gh ({e})."))
    }

    /// Something that others see. What gh prints is mostly the address of what it made.
    fn write(&self, args: &[&str], input: &str) -> Res {
        self.run(args, input).map(|out| out.trim().into())
    }

    fn browse(&self, args: &[&str]) -> Res {
        let mut cmd = os::command(&self.program);
        cmd.current_dir(elsewhere()).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        cmd.own_group();
        let mut child = cmd.spawn().map_err(|e| format!("Couldn't start gh: {e}"))?;
        // The browser may stay open for days.
        thread::spawn(move || child.wait());
        Ok(Json::Null)
    }

    /// Which GitHub repositories the folder belongs to, or what is missing to find out.
    fn setup(&self, root: &str) -> Res {
        let Some(top) = top(root)? else { return Ok(obj! { "state" => "no_repo" }) };
        let all = remotes(&top)?;
        if all.is_empty() {
            return Ok(obj! { "state" => "no_remote", "hosts" => Json::Arr(vec![]) });
        }
        let hosts = self.hosts()?;
        // A server of a company's own is only known as GitHub once the user has signed in there.
        let on_github: Vec<&Remote> = all.iter().filter(|r| is_github(&r.host) || hosts.contains_key(&r.host)).collect();
        if on_github.is_empty() {
            let others: BTreeSet<&String> = all.iter().map(|r| &r.host).collect();
            return Ok(obj! { "state" => "no_remote", "hosts" => others.into_iter().map(Json::from).collect::<Vec<_>>() });
        }
        let mut usable: Vec<&Remote> = on_github.iter().copied().filter(|r| hosts.get(&r.host) == Some(&true)).collect();
        if usable.is_empty() {
            return Ok(obj! { "state" => "signed_out", "host" => &on_github[0].host });
        }
        // The first one is shown first. Someone working in a fork has the original as "upstream".
        usable.sort_by_key(|r| ["upstream", "origin"].iter().position(|n| *n == r.name).unwrap_or(2));
        let list = usable.iter().map(|r| obj! { "remote" => &r.name, "repo" => r.repo() }).collect::<Vec<_>>();
        Ok(obj! { "state" => "ready", "repos" => list })
    }

    /// The hosts gh knows, and whether the user is signed in there.
    fn hosts(&self) -> Result<BTreeMap<String, bool>, String> {
        let status = match self.json(&["auth", "status", "--json", "hosts"]) {
            Err(e) if e == SIGNED_OUT => return Ok(BTreeMap::new()),
            other => other?,
        };
        let Json::Obj(hosts) = status.get("hosts") else { return Ok(BTreeMap::new()) };
        // Offline is no reason to sign in again; only "error" means that GitHub refused.
        let fine = |v: &Json| v.as_arr().unwrap_or(&[]).iter().any(|e| e.get("active").as_bool() != Some(false) && e.get("state").as_str() != Some("error"));
        Ok(hosts.iter().map(|(k, v)| (k.to_lowercase(), fine(v))).collect())
    }

    fn list(&self, kind: &str, repo: &str, a: &Json) -> Res {
        let limit = a.int_arg("limit")?.clamp(1, 1000);
        let n = (limit + 1).to_string();
        let state = if a.get("state").as_str() == Some("closed") { "closed" } else { "open" };
        let fields = if kind == "pr" { format!("{LISTED},isDraft,reviewDecision,headRefName") } else { LISTED.to_owned() };
        let mut args = vec![kind, "list", "--repo", repo, "--state", state, "--limit", &n, "--json", &fields];
        let mut search = a.get("text").as_str().unwrap_or("").trim().to_owned();
        match a.get("filter").as_str().unwrap_or("all") {
            "mine" => args.extend(["--author", "@me"]),
            "assigned" => args.extend(["--assignee", "@me"]),
            "review" => search += " review-requested:@me",
            _ => {}
        }
        if !search.is_empty() && !search.contains("sort:") {
            search += " sort:updated-desc"; // else GitHub puts the best match first
        }
        let search = format!("--search={}", search.trim());
        if search != "--search=" {
            args.push(&search);
        }
        let Json::Arr(mut items) = self.json(&args)? else { return Err("Couldn't read the answer from gh.".into()) };
        let more = items.len() as i64 > limit;
        items.truncate(limit as usize);
        Ok(obj! { "items" => items, "more" => more })
    }

    fn review(&self, repo: &str, number: &str, a: &Json) -> Res {
        let text = a.str_arg("body")?;
        let what = match a.str_arg("verdict")? {
            "approve" => "--approve",
            "request_changes" => "--request-changes",
            "comment" => "--comment",
            _ => return Err("Choose what the review says.".into()),
        };
        if what != "--approve" && text.trim().is_empty() {
            return Err("Write what the review is about first.".into());
        }
        // GitHub counts a review for the newest commit, so that must be the one the user saw.
        let now = self.json(&["pr", "view", number, "--repo", repo, "--json", "headRefOid"])?;
        if now.get("headRefOid").as_str() != Some(hash(a, "head")?) {
            return Err("New commits were pushed to this pull request. Look at them before you review it.".into());
        }
        let mut args = vec!["pr", "review", number, "--repo", repo, what];
        if !text.trim().is_empty() {
            args.extend(["--body-file", "-"]);
        }
        self.write(&args, text)
    }

    /// Asks for a push first, unless "push" says to go ahead.
    fn create_pr(&self, top: &str, repo: &str, a: &Json) -> Res {
        let title = format!("--title={}", title(a)?);
        let base = format!("--base={}", Some(a.str_arg("base")?.trim()).filter(|b| !b.is_empty()).ok_or("Name the branch to merge into.")?);
        let branch = current_branch(top)?;
        if a.str_arg("branch")? != branch {
            return Err(format!("You are on the branch {branch} now, not the one this was written for."));
        }
        let remotes = remotes(top)?;
        let remote = remotes.iter().find(|r| Some(&*r.name) == a.get("remote").as_str()).ok_or("Choose where the branch is pushed to.")?;
        let same_repo = remote.repo().eq_ignore_ascii_case(repo);
        if same_repo && base[7..] == branch {
            return Err(format!("{branch} is the branch to merge into. Make a branch of your own for the changes first."));
        }
        if commit_of(top, &format!("refs/remotes/{}/{branch}", remote.name)) != commit_of(top, "HEAD") {
            if a.get("push").as_bool() != Some(true) {
                return Ok(obj! { "push" => &branch, "to" => remote.repo() });
            }
            let full = format!("refs/heads/{branch}");
            run(top, &["push", "-q", "-u", "--", &remote.name, &format!("{full}:{full}")], SLOW)?;
        }
        let head = if same_repo { branch } else { format!("{}:{branch}", remote.owner) };
        let head = format!("--head={head}");
        let mut args = vec!["pr", "create", "--repo", repo, &base, &head, &title, "--body-file", "-"];
        args.extend(a.get("draft").as_bool().unwrap_or(false).then_some("--draft"));
        let out = self.run_in(top, &args, a.str_arg("body")?)?;
        Ok(obj! { "url" => out.lines().rev().find(|l| l.starts_with("https://")).unwrap_or("") })
    }
}

const SIGNED_OUT: &str = "GitHub doesn't accept the sign-in, or there is none. Sign in with: gh auth login";
const NO_REPO: &str = "This folder is not a Git repository.";

fn body(a: &Json) -> Result<&str, String> {
    Some(a.str_arg("body")?).filter(|b| !b.trim().is_empty()).ok_or_else(|| "Write something first.".into())
}

fn title(a: &Json) -> Result<&str, String> {
    Some(a.str_arg("title")?.trim()).filter(|t| !t.is_empty()).ok_or_else(|| "Give it a title first.".into())
}

/// "host/owner/name", which can't be read as an option.
fn repo_arg<'a>(a: &'a Json, key: &str) -> Result<&'a str, String> {
    let repo = a.str_arg(key)?;
    let ok = repo.split('/').count() == 3 && repo.split('/').all(is_name);
    if ok { Ok(repo) } else { Err("That is not a GitHub repository.".into()) }
}

fn is_name(part: &str) -> bool {
    !part.is_empty() && !part.starts_with(['-', '.']) && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
        || part == ".github"
}

/// What went wrong, in words that help. The rest of gh's messages are clear by themselves.
fn explain(code: Option<i32>, said: &str) -> String {
    let has = |list: &[&str]| list.iter().any(|t| said.contains(t));
    if code == Some(4) || has(&["gh auth login", "HTTP 401", "Bad credentials"]) {
        return SIGNED_OUT.into();
    }
    if has(&["error connecting to", "no such host", "dial tcp", "Could not resolve host", "network is unreachable", "i/o timeout"]) {
        return "GitHub can't be reached. Check the internet connection, then try again.".into();
    }
    if has(&["rate limit"]) {
        return "GitHub has had too many requests from your account and wants a break. Try again in a few minutes; the hourly limit can take up to an hour.".into();
    }
    if has(&["unknown JSON field", "Unknown JSON field", "unknown flag"]) {
        let update = if cfg!(windows) { "Update it with: winget upgrade GitHub.cli" } else { "Update your system with: sudo pacman -Syu" };
        return format!("This version of gh is too old for Dewim. {update}");
    }
    if has(&["Could not resolve to a Repository"]) {
        return "GitHub finds no such repository, or your account may not see it.".into();
    }
    if said.is_empty() { "gh failed without saying why.".into() } else { said.trim_start_matches("X ").to_owned() }
}

// ---------- The repository in the folder ----------

#[derive(Debug, PartialEq)]
struct Remote {
    name: String,
    host: String,
    owner: String,
    repo: String,
}

impl Remote {
    fn repo(&self) -> String {
        format!("{}/{}/{}", self.host, self.owner, self.repo)
    }
}

fn is_github(host: &str) -> bool {
    host == "github.com" || host.ends_with(".ghe.com")
}

/// The remotes whose address looks like host/owner/name.
fn remotes(top: &str) -> Result<Vec<Remote>, String> {
    let out = text(&run(top, &["remote", "-v"], QUICK)?);
    let line = |l: &str| {
        let (name, rest) = l.split_once('\t')?;
        let (host, owner, repo) = parse_url(rest.strip_suffix(" (fetch)").or_else(|| Some(rest.rsplit_once(" (fetch) ")?.0))?)?;
        Some(Remote { name: name.into(), host, owner, repo })
    };
    Ok(out.lines().filter_map(line).collect())
}

/// Host, owner and name in https://host/owner/name.git, ssh://git@host:22/owner/name or git@host:owner/name.
fn parse_url(url: &str) -> Option<(String, String, String)> {
    let (host, path) = match url.split_once("://") {
        Some(("https" | "http" | "ssh" | "git" | "git+ssh", rest)) => {
            let (host, path) = rest.split_once('/')?;
            let host = host.rsplit('@').next()?;
            (host.split_once(':').map_or(host, |(h, _)| h), path)
        }
        Some(_) => return None,
        None => {
            let (host, path) = url.split_once(':')?;
            (host.rsplit('@').next()?, path.trim_start_matches('/'))
        }
    };
    let host = host.to_lowercase();
    let host = if ["www.github.com", "ssh.github.com"].contains(&&*host) { "github.com".into() } else { host };
    let path = path.trim_end_matches('/');
    let (owner, repo) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
    if [&host, owner, repo].into_iter().all(is_name) { Some((host.clone(), owner.into(), repo.into())) } else { None }
}

fn current_branch(top: &str) -> Result<String, String> {
    let out = run(top, &["symbolic-ref", "-q", "--short", "HEAD"], QUICK).map_err(|_| "Switch to a branch first; you are on a single commit.")?;
    Ok(text(&out).trim().to_owned())
}

/// What a new pull request starts with: the branch, where it can go, and the last commit's message.
fn branch(top: &str) -> Res {
    let name = current_branch(top)?;
    let message = run(top, &["log", "-1", "--no-show-signature", "--encoding=UTF-8", "--format=%B"], QUICK).map_err(|_| "There are no commits yet.")?;
    let message = text(&message);
    let (title, body) = message.trim().split_once('\n').unwrap_or((message.trim(), ""));
    let upstream = run(top, &["config", "--get", &format!("branch.{name}.remote")], QUICK).map(|b| text(&b).trim().to_owned()).unwrap_or_default();
    let list = remotes(top)?.iter().map(|r| obj! { "remote" => &r.name, "repo" => r.repo() }).collect::<Vec<_>>();
    Ok(obj! { "name" => name, "title" => title.trim(), "body" => body.trim(), "remotes" => list, "remote" => upstream })
}

// ---------- Patches ----------

#[derive(Default, Debug, PartialEq)]
struct FilePatch {
    status: String,
    path: String,
    from: Option<String>,
    binary: bool,
    added: usize,
    removed: usize,
    /// First line on each side, the text after the line numbers, and the lines with their sign.
    hunks: Vec<(usize, usize, String, Vec<String>)>,
}

impl FilePatch {
    fn json(&self) -> Json {
        let hunk = |(old, new, section, lines): &(usize, usize, String, Vec<String>)| {
            obj! { "old" => *old, "new" => *new, "section" => section, "lines" => lines.clone() }
        };
        obj! {
            "status" => &self.status, "path" => &self.path, "from" => self.from.as_ref().map(String::as_str), "binary" => self.binary,
            "added" => self.added, "removed" => self.removed, "hunks" => self.hunks.iter().map(hunk).collect::<Vec<_>>(),
        }
    }
}

/// The files in what `gh pr diff` prints.
fn parse_patch(patch: &str) -> Vec<FilePatch> {
    let mut files: Vec<FilePatch> = Vec::new();
    // Lines left in the hunk on each side. Inside a hunk, a line that looks like a heading is text.
    let (mut old, mut new) = (0usize, 0usize);
    for line in patch.split('\n') {
        if old > 0 || new > 0 || line.starts_with('\\') {
            let Some(f) = files.last_mut() else { continue };
            let Some((_, _, _, lines)) = f.hunks.last_mut() else { continue };
            match line.as_bytes().first() {
                Some(b'+') => (new, f.added) = (new.saturating_sub(1), f.added + 1),
                Some(b'-') => (old, f.removed) = (old.saturating_sub(1), f.removed + 1),
                Some(b'\\') => {}
                _ => (old, new) = (old.saturating_sub(1), new.saturating_sub(1)),
            }
            lines.push(if line.is_empty() { " ".into() } else { line.to_owned() });
            continue;
        }
        if let Some(names) = line.strip_prefix("diff --git ") {
            files.push(FilePatch { status: "M".into(), path: same_name(names), ..Default::default() });
            continue;
        }
        let Some(f) = files.last_mut() else { continue };
        if let Some(rest) = line.strip_prefix("@@ -") {
            let mut parts = rest.splitn(3, ' ');
            let mut range = || {
                let r = parts.next()?.trim_start_matches('+');
                let (start, n) = r.split_once(',').unwrap_or((r, "1"));
                Some((start.parse::<usize>().ok()?, n.parse::<usize>().ok()?))
            };
            let (Some(a), Some(b)) = (range(), range()) else { continue };
            (old, new) = (a.1, b.1);
            let section = parts.next().and_then(|s| s.strip_prefix("@@")).unwrap_or("").trim();
            f.hunks.push((a.0, b.0, section.into(), vec![]));
        } else if line.starts_with("new file mode") {
            f.status = "A".into();
        } else if line.starts_with("deleted file mode") {
            f.status = "D".into();
        } else if let Some(name) = line.strip_prefix("rename from ").or_else(|| line.strip_prefix("copy from ")) {
            f.status = if line.starts_with('r') { "R" } else { "C" }.into();
            f.from = Some(unquote(name));
        } else if let Some(name) = line.strip_prefix("rename to ").or_else(|| line.strip_prefix("copy to ")) {
            f.path = unquote(name);
        } else if let Some(name) = line.strip_prefix("+++ ").or_else(|| line.strip_prefix("--- ")).filter(|n| *n != "/dev/null") {
            let name = unquote(name.trim_end_matches('\t'));
            f.path = name.split_once('/').map_or(name.clone(), |(_, n)| n.into());
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            f.binary = true;
        }
    }
    files
}

/// The name in "a/name b/name", for files without lines, where nothing else tells it.
fn same_name(names: &str) -> String {
    // Both halves are the same but for the letter in front, also when quoted.
    let half = names.get(names.len() / 2 + 1..).unwrap_or(names);
    let name = unquote(half);
    name.split_once('/').map_or(name.clone(), |(_, n)| n.into())
}

/// Git puts names with special characters in quotes, with bytes such as \303 in octal.
fn unquote(name: &str) -> String {
    let Some(inner) = name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) else { return name.to_owned() };
    let mut out = Vec::new();
    let mut bytes = inner.bytes().peekable();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        out.push(match bytes.next() {
            Some(d @ b'0'..=b'7') => {
                let mut n = u32::from(d - b'0');
                for _ in 0..2 {
                    if let Some(d) = bytes.next_if(|d| (b'0'..=b'7').contains(d)) { n = n * 8 + u32::from(d - b'0') }
                }
                n as u8
            }
            Some(b'n') => b'\n',
            Some(b't') => b'\t',
            Some(b'r') => b'\r',
            Some(b'a') => 7,
            Some(b'b') => 8,
            Some(b'v') => 11,
            Some(b'f') => 12,
            Some(other) => other,
            None => b'\\',
        });
    }
    text(&out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::remove;
    use std::fs;

    /// A folder with a repository in "ws", and a stand-in for gh that notes how it is called and
    /// answers with the file "answer" (or fails with "error" and the code in "code").
    struct Place {
        dir: PathBuf,
        gh: Gh,
    }
    impl Place {
        fn new(name: &str) -> Place {
            let dir = std::env::temp_dir().join(format!("dewim-github-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("ws")).unwrap();
            let dir = os::canonicalize(dir).unwrap();
            let program = stand_in(&dir);
            fs::write(dir.join("answer"), "{}").unwrap();
            let p = Place { dir, gh: Gh { program } };
            p.git(&["init", "-q", "-b", "main"]);
            for (k, v) in [("user.name", "Test"), ("user.email", "t@example.com"), ("commit.gpgsign", "false"), ("core.autocrlf", "false")] {
                p.git(&["config", k, v]);
            }
            p
        }
        fn root(&self) -> String {
            os::path_text(&self.dir.join("ws"))
        }
        fn git(&self, args: &[&str]) -> String {
            text(&run(&self.root(), args, QUICK).unwrap()).trim().to_owned()
        }
        fn put(&self, name: &str, text: &str) {
            fs::write(self.dir.join(name), text).unwrap();
        }
        fn go(&self, cmd: &str, a: Json) -> Res {
            let mut all = obj! { "repo" => "github.com/me/app", "number" => 7, "kind" => "pr", "body" => "Hi\n-x", "head" => "abcdef12" };
            if let (Json::Obj(all), Json::Obj(a)) = (&mut all, a) { all.extend(a) }
            self.gh.handle(cmd, &self.root(), &all)
        }
        /// The calls since the last time, without the folder.
        fn calls(&self) -> Vec<String> {
            let text = fs::read_to_string(self.dir.join("calls")).unwrap_or_default();
            let _ = fs::remove_file(self.dir.join("calls"));
            text.lines().map(|l| l.split_once('|').unwrap().1.to_owned()).collect()
        }
        fn input(&self) -> String {
            fs::read_to_string(self.dir.join("input")).unwrap()
        }
    }
    impl Drop for Place {
        fn drop(&mut self) {
            remove(&self.dir);
        }
    }

    #[cfg(unix)]
    fn stand_in(dir: &Path) -> PathBuf {
        let program = dir.join("gh");
        let script = r#"#!/bin/sh
D="$(dirname "$0")"
{ printf '%s' "$PWD"; for a in "$@"; do printf '|%s' "$a"; done; echo; } >> "$D/calls"
echo "$GH_REPO$GH_DEBUG $GH_PROMPT_DISABLED $(git config core.hooksPath)" > "$D/env"
cat > "$D/input"
if [ -f "$D/error" ]; then cat "$D/error" >&2; exit "$(cat "$D/code")"; fi
if [ -f "$D/$1-$2" ]; then cat "$D/$1-$2"; else cat "$D/answer"; fi
"#;
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        program
    }

    /// The same as a real program, since a .cmd file gets its arguments in another way than gh.exe does.
    #[cfg(windows)]
    fn stand_in(dir: &Path) -> PathBuf {
        static MADE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        let program = dir.join("gh.exe");
        let made = MADE.get_or_init(|| {
            let source = r#"
                use std::{env, fs, io::{self, Read, Write}, process::{self, Command}};
                fn main() {
                    let dir = env::current_exe().unwrap().parent().unwrap().to_owned();
                    let args: Vec<String> = env::args().skip(1).collect();
                    let call = format!("{}|{}\n", env::current_dir().unwrap().display(), args.join("|"));
                    fs::File::options().create(true).append(true).open(dir.join("calls")).unwrap().write_all(call.as_bytes()).unwrap();
                    let var = |name: &str| env::var(name).unwrap_or_default();
                    let hooks = Command::new("git").args(["config", "core.hooksPath"]).output().unwrap().stdout;
                    let seen = format!("{}{} {} {}", var("GH_REPO"), var("GH_DEBUG"), var("GH_PROMPT_DISABLED"), String::from_utf8_lossy(&hooks));
                    fs::write(dir.join("env"), if hooks.is_empty() { seen + "\n" } else { seen }).unwrap();
                    let mut input = vec![];
                    io::stdin().read_to_end(&mut input).unwrap();
                    fs::write(dir.join("input"), input).unwrap();
                    if let Ok(error) = fs::read(dir.join("error")) {
                        io::stderr().write_all(&error).unwrap();
                        process::exit(fs::read_to_string(dir.join("code")).unwrap().trim().parse().unwrap());
                    }
                    let own = fs::read(dir.join(format!("{}-{}", args[0], args[1])));
                    io::stdout().write_all(&own.or_else(|_| fs::read(dir.join("answer"))).unwrap()).unwrap();
                }
            "#;
            fs::write(dir.join("gh.rs"), source).unwrap();
            let out = os::command("rustc").arg(dir.join("gh.rs")).arg("-o").arg(&program).output().unwrap();
            assert!(out.status.success(), "{}", text(&out.stderr));
            fs::read(&program).unwrap()
        });
        fs::write(&program, made).unwrap();
        program
    }

    #[test]
    fn addresses() {
        let at = |u: &str| parse_url(u).map(|(h, o, r)| format!("{h}/{o}/{r}"));
        for ok in [
            "https://github.com/me/app.git", "https://github.com/me/app/", "https://me@github.com/me/app", "git@github.com:me/app.git", "GitHub.com:/me/app",
            "ssh://git@github.com:22/me/app.git", "ssh://git@ssh.github.com:443/me/app.git", "git://github.com/me/app", "https://www.github.com/me/app",
        ] {
            assert_eq!(at(ok).as_deref(), Some("github.com/me/app"), "{ok}");
        }
        assert_eq!(at("git@git.corp.example:team/x.y").as_deref(), Some("git.corp.example/team/x.y"));
        assert_eq!(at("https://github.com/me/.github").as_deref(), Some("github.com/me/.github"));
        for bad in ["", "../hub", "/tmp/hub", "file:///tmp/me/app", "ext::sh -c x", "https://github.com/me", "https://github.com/a/b/c", "git@github.com:-o/x", "git@-h:a/b", "https://github.com/me/a b"] {
            assert_eq!(at(bad), None, "{bad}");
        }
        for bad in ["me/app", "github.com/me/app/x", "-h/me/app", "github.com/../app", "github.com//app"] {
            assert!(repo_arg(&obj! { "repo" => bad }, "repo").is_err(), "{bad}");
        }
    }

    #[test]
    fn finds_the_repository_and_the_sign_in() {
        let p = Place::new("setup");
        let setup = || p.gh.handle("setup", &p.root(), &Json::Null).unwrap();
        let state = |s: &Json| s.get("state").as_str().unwrap().to_owned();
        assert_eq!(state(&p.gh.handle("setup", p.dir.to_str().unwrap(), &Json::Null).unwrap()), "no_repo");
        assert_eq!(state(&setup()), "no_remote");
        assert!(p.calls().is_empty(), "no need to ask gh yet");

        p.put("auth-status", r#"{"hosts":{}}"#);
        p.git(&["remote", "add", "origin", "git@gitlab.com:me/app.git"]);
        p.git(&["remote", "add", "disk", "../hub"]);
        assert_eq!(setup(), obj! { "state" => "no_remote", "hosts" => vec!["gitlab.com"] });
        p.git(&["remote", "set-url", "origin", "git@github.com:me/app.git"]);
        assert_eq!(setup(), obj! { "state" => "signed_out", "host" => "github.com" });
        p.put("auth-status", r#"{"hosts":{"github.com":[{"state":"error","active":true,"host":"github.com","login":"me"}]}}"#);
        assert_eq!(state(&setup()), "signed_out");
        // Offline
        p.put("auth-status", r#"{"hosts":{"github.com":[{"state":"timeout","active":true,"login":"me"}]}}"#);
        assert_eq!(setup(), obj! { "state" => "ready", "repos" => vec![obj! { "remote" => "origin", "repo" => "github.com/me/app" }] });
        // A fork, and a company's own server
        p.git(&["remote", "add", "a-friend", "https://github.com/friend/app"]);
        p.git(&["remote", "add", "work", "https://git.corp.example/team/app"]);
        p.git(&["remote", "add", "upstream", "https://github.com/them/app"]);
        let names = |s: &Json| s.get("repos").as_arr().unwrap().iter().map(|r| r.get("remote").as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(names(&setup()), ["upstream", "origin", "a-friend"]);
        p.put("auth-status", r#"{"hosts":{"git.corp.example":[{"state":"success","active":true}]}}"#);
        assert_eq!(names(&setup()), ["work"]);
        assert!(p.calls().iter().all(|c| c == "auth|status|--json|hosts"), "never asks for a token");

        p.put("error", "You are not logged into any GitHub hosts. To log in, run: gh auth login");
        p.put("code", "1");
        assert_eq!(state(&setup()), "signed_out");
        p.put("error", "unknown flag: --json");
        assert!(p.gh.handle("setup", &p.root(), &Json::Null).unwrap_err().contains("too old"));
    }

    #[test]
    fn lists() {
        let p = Place::new("list");
        p.put("answer", r#"[{"number":3},{"number":2},{"number":1}]"#);
        let l = p.go("list", obj! { "limit" => 2 }).unwrap();
        assert_eq!((l.get("items").as_arr().unwrap().len(), l.get("more")), (2, &Json::Bool(true)));
        p.go("list", obj! { "limit" => 3, "kind" => "issue", "filter" => "assigned", "state" => "closed", "text" => "--web \"a b\"" }).unwrap();
        p.go("list", obj! { "limit" => 3, "filter" => "review" }).unwrap();
        p.go("list", obj! { "limit" => 3, "filter" => "mine", "text" => "x sort:created" }).unwrap();
        let pr = "pr|list|--repo|github.com/me/app|--state|open|--limit|";
        let fields = "--json|number,title,author,state,createdAt,updatedAt,labels";
        assert_eq!(p.calls(), [
            format!("{pr}3|{fields},isDraft,reviewDecision,headRefName"),
            format!("issue|list|--repo|github.com/me/app|--state|closed|--limit|4|{fields}|--assignee|@me|--search=--web \"a b\" sort:updated-desc"),
            format!("{pr}4|{fields},isDraft,reviewDecision,headRefName|--search=review-requested:@me sort:updated-desc"),
            format!("{pr}4|{fields},isDraft,reviewDecision,headRefName|--author|@me|--search=x sort:created"),
        ]);
        p.put("answer", "not json");
        assert!(p.go("list", obj! { "limit" => 2 }).is_err());
        assert!(p.go("list", obj! { "limit" => 2, "kind" => "repo" }).is_err());
    }

    #[test]
    fn sends_exactly_what_was_written() {
        let p = Place::new("send");
        p.put("answer", "https://github.com/me/app/issues/9\n");
        p.go("comment", obj! {}).unwrap();
        assert_eq!((p.calls(), p.input()), (vec!["pr|comment|7|--repo|github.com/me/app|--body-file|-".to_owned()], "Hi\n-x".into()));
        assert!(p.go("comment", obj! { "body" => " \n" }).is_err());
        assert_eq!(p.go("create_issue", obj! { "title" => "-t \"é\"" }).unwrap().as_str(), Some("https://github.com/me/app/issues/9"));
        assert!(p.go("create_issue", obj! { "title" => " " }).is_err());
        p.go("close", obj! { "kind" => "issue" }).unwrap();
        p.go("reopen", obj! {}).unwrap();
        p.go("merge", obj! { "method" => "squash" }).unwrap();
        assert!(p.go("merge", obj! { "method" => "--admin" }).is_err());
        assert!(p.go("merge", obj! { "method" => "merge", "head" => "--auto" }).is_err());
        assert_eq!(p.calls(), [
            "issue|create|--repo|github.com/me/app|--title=-t \"é\"|--body-file|-", "issue|close|7|--repo|github.com/me/app", "pr|reopen|7|--repo|github.com/me/app",
            "pr|merge|7|--repo|github.com/me/app|--squash|--match-head-commit|abcdef12",
        ]);

        p.put("pr-view", r#"{"headRefOid":"abcdef12"}"#);
        p.go("review", obj! { "verdict" => "approve", "body" => "" }).unwrap();
        p.go("review", obj! { "verdict" => "request_changes" }).unwrap();
        assert!(p.go("review", obj! { "verdict" => "comment", "body" => "" }).is_err());
        let look = "pr|view|7|--repo|github.com/me/app|--json|headRefOid";
        assert_eq!(p.calls(), [look, "pr|review|7|--repo|github.com/me/app|--approve", look, "pr|review|7|--repo|github.com/me/app|--request-changes|--body-file|-"]);
        // Somebody pushed in the meantime.
        p.put("pr-view", r#"{"headRefOid":"00000000"}"#);
        assert!(p.go("review", obj! { "verdict" => "approve" }).unwrap_err().contains("New commits"));
        assert_eq!(p.calls(), [look]);
        p.go("line_comments", obj! { "repo" => "git.corp.example/team/app" }).unwrap_err();
        assert_eq!(p.calls(), ["api|--hostname|git.corp.example|repos/team/app/pulls/7/comments?per_page=100"]);
    }

    #[test]
    fn stays_away_from_the_folder_unless_needed() {
        let p = Place::new("where");
        p.go("issue", obj! {}).unwrap();
        let called = || fs::read_to_string(p.dir.join("calls")).unwrap().replace('\\', "/");
        assert!(called().starts_with(&format!("{}|issue|view|7|", os::path_text(&elsewhere()))), "{}", called());
        p.calls();
        // This folder isn't trusted, so gh's git runs no hooks from it.
        p.go("checkout", obj! {}).unwrap();
        assert!(called().starts_with(&format!("{}|pr|checkout|7|--repo|github.com/me/app", p.root())), "{}", called());
        assert_eq!(fs::read_to_string(p.dir.join("env")).unwrap(), format!(" 1 {}\n", git::no_hooks()));
    }

    #[test]
    fn creates_a_pull_request_and_asks_before_pushing() {
        let p = Place::new("create");
        p.put("answer", "Warning: 1 uncommitted change\nhttps://github.com/me/app/pull/12\n");
        let new = |more: Json| {
            let mut a = obj! { "title" => "T", "base" => "main", "remote" => "origin", "branch" => current_branch(&p.root()).unwrap_or_default() };
            if let (Json::Obj(a), Json::Obj(more)) = (&mut a, more) { a.extend(more) }
            p.go("create_pr", a)
        };
        assert!(p.go("branch", obj! {}).unwrap_err().contains("no commits"));
        p.git(&["commit", "-q", "--allow-empty", "-m", "Add é\n\nWhy:\nso"]);
        // Pushes go to a folder here, while the address names a repository on GitHub.
        p.git(&["init", "-q", "--bare", "../hub"]);
        p.git(&["remote", "add", "origin", "https://github.com/me/app.git"]);
        p.git(&["remote", "set-url", "--push", "origin", "../hub"]);
        assert!(new(obj! {}).unwrap_err().contains("branch to merge into"));
        p.git(&["switch", "-q", "-c", "+topic/x"]);
        let b = p.go("branch", obj! {}).unwrap();
        assert_eq!((b.get("name").as_str(), b.get("title").as_str(), b.get("body").as_str()), (Some("+topic/x"), Some("Add é"), Some("Why:\nso")));

        assert_eq!(new(obj! {}).unwrap(), obj! { "push" => "+topic/x", "to" => "github.com/me/app" });
        assert!(p.calls().is_empty() && p.git(&["ls-remote", "../hub"]).is_empty(), "nothing is sent before the yes");
        assert!(new(obj! { "branch" => "topic", "push" => true }).unwrap_err().contains("not the one"));
        let made = new(obj! { "push" => true, "draft" => true }).unwrap();
        assert_eq!(made.get("url").as_str(), Some("https://github.com/me/app/pull/12"));
        assert!(p.git(&["ls-remote", "../hub"]).ends_with("refs/heads/+topic/x"));
        assert_eq!(p.calls(), ["pr|create|--repo|github.com/me/app|--base=main|--head=+topic/x|--title=T|--body-file|-|--draft"]);
        assert_eq!(p.go("branch", obj! {}).unwrap().get("remote").as_str(), Some("origin"));

        // Pushed already, and from a fork
        new(obj! { "repo" => "github.com/them/app", "body" => "" }).unwrap();
        assert_eq!(p.calls(), ["pr|create|--repo|github.com/them/app|--base=main|--head=me:+topic/x|--title=T|--body-file|-"]);
        // One more commit has to be pushed first.
        p.git(&["commit", "-q", "--allow-empty", "-m", "more"]);
        assert_eq!(new(obj! {}).unwrap().get("push").as_str(), Some("+topic/x"));
        assert!(new(obj! { "remote" => "none" }).is_err() && new(obj! { "base" => " " }).is_err());
        p.git(&["switch", "-q", "--detach"]);
        assert!(new(obj! {}).unwrap_err().contains("Switch to a branch"));
    }

    #[test]
    fn errors_say_what_to_do() {
        let p = Place::new("errors");
        for (code, said, want) in [
            ("4", "To get started with GitHub CLI, please run:  gh auth login", "gh auth login"),
            ("1", "HTTP 401: Bad credentials (https://api.github.com/graphql)", "Sign in with"),
            ("1", "error connecting to api.github.com\ncheck your internet connection or https://githubstatus.com", "can't be reached"),
            ("1", "GraphQL: API rate limit already exceeded for user ID 1.", "too many requests"),
            ("1", "HTTP 403: You have exceeded a secondary rate limit.", "too many requests"),
            ("1", "GraphQL: Could not resolve to a Repository with the name 'me/app'. (repository)", "may not see it"),
            ("1", "Unknown JSON field: \"mergeStateStatus\"", "too old"),
            ("1", "X Pull request #7 is not mergeable: the base branch policy prohibits the merge.", "Pull request #7 is not mergeable: the base branch policy"),
            ("1", "", "without saying why"),
        ] {
            p.put("code", code);
            p.put("error", said);
            p.put("answer", "");
            let e = p.go("pr", obj! {}).unwrap_err();
            assert!(e.contains(want) && !e.starts_with("X "), "{said}: {e}");
        }
    }

    #[test]
    fn patches() {
        // Made by git itself, with names that need care
        let p = Place::new("patch");
        let put = |n: &str, t: &[u8]| fs::write(p.dir.join("ws").join(n), t).unwrap();
        for (n, t) in [("a b", &b"1\n2\n3\n"[..]), ("gone", b"x\n"), ("old name", b"1\n2\n3\n4\n5\n6\n7\n8\n"), ("bin", b"\0"), ("run", b"1\n"), ("sql", b"-- one\n")] {
            put(n, t);
        }
        p.git(&["add", "-A"]);
        p.git(&["commit", "-q", "-m", "one"]);
        put("a b", b"1\ntwo\n\n3");
        put("sql", b"++ two\n");
        let odd = if cfg!(windows) { "ü'.txt" } else { "ü\"\t.txt" };
        put(odd, b"new\n@@ -1 +1 @@\ndiff --git a/x b/x\n");
        put("empty ü", b"");
        put("bin", b"\0\x01");
        fs::remove_file(p.dir.join("ws/gone")).unwrap();
        p.git(&["mv", "old name", "new name"]);
        put("new name", b"1\n2\n3\n4\n5\n6\n7\n8\n9\n");
        p.git(&["add", "-A"]);
        p.git(&["update-index", "--chmod=+x", "run"]);
        // Without colours, as gh gives it, whatever color.ui says here.
        let patch = p.git(&["diff", "--cached", "-M", "--no-color"]);
        let files = parse_patch(&patch);
        let find = |n: &str| files.iter().find(|f| f.path == n).unwrap_or_else(|| panic!("{n} in {:?}", files.iter().map(|f| &f.path).collect::<Vec<_>>()));
        let f = find("a b");
        assert_eq!((&*f.status, f.added, f.removed), ("M", 3, 2));
        assert_eq!(f.hunks, [(1, 1, String::new(), vec![" 1".into(), "-2".into(), "-3".into(), "+two".into(), "+".into(), "+3".into(), "\\ No newline at end of file".into()])]);
        assert_eq!(find("sql").hunks[0].3, ["--- one", "+++ two"]);
        let f = find(odd);
        assert_eq!((&*f.status, f.added, &*f.hunks[0].3[1]), ("A", 3, "+@@ -1 +1 @@"));
        assert_eq!((&*find("empty ü").status, find("empty ü").hunks.len()), ("A", 0));
        assert!(find("bin").binary);
        assert_eq!((&*find("gone").status, find("gone").removed), ("D", 1));
        assert_eq!((&*find("new name").status, find("new name").from.as_deref()), ("R", Some("old name")));
        assert_eq!((&*find("run").status, find("run").hunks.len()), ("M", 0));
        assert!(parse_patch("").is_empty() && parse_patch("no patch\n@@ -1 +1 @@\n+x").is_empty());
    }
}
