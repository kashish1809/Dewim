//! The commit graph: commits in pages, each with its place among the lanes, and
//! what can be done with a commit. Git runs as in git.rs, with its safeguards.

use crate::{
    git::{changed_files, commit_graph, hash, operation, remotes, run, run_in, status, text, top, QUICK, SLOW},
    Json, Res,
};
use std::{
    collections::{BTreeSet, HashSet},
    hash::{DefaultHasher, Hasher},
};

const FOUND: usize = 1000;
/// Commits named in a warning.
const NAMED: usize = 5;
const FIELDS: &str = "--format=%H%x00%P%x00%an%x00%at%x00%s";

pub fn handle(cmd: &str, a: &Json) -> Res {
    let top = top(a.str_arg("root")?)?.ok_or("This folder is not a Git repository.")?;
    let top = top.as_str();
    match cmd {
        "refs" => refs(top),
        "page" => page(top, a),
        "search" => search(top, a),
        "history" => history(top, a.str_arg("path")?),
        "compare" => Ok(changed_files(top, Some(hash(a, "from")?), hash(a, "to")?)?.into()),
        "checkout" => checkout(top, a),
        "create_branch" => done(run(top, &["branch", "--no-track", new_name(a)?, hash(a, "hash")?], QUICK)),
        // Unsigned, whatever tag.gpgSign says: a signed tag needs a message.
        "create_tag" => done(run(top, &["tag", "--no-sign", new_name(a)?, hash(a, "hash")?], QUICK)),
        "cherry_pick" | "revert" => pick(top, a, cmd),
        "merge" => merge(top, a),
        "branch_loss" => branch_loss(top, a),
        "delete_branch" => delete_branch(top, a),
        "reset_loss" => reset_loss(top, hash(a, "hash")?),
        "reset" => reset(top, a),
        _ => Err(format!("unknown command graph.{cmd}")),
    }
}

fn done(r: Result<Vec<u8>, String>) -> Res {
    r.map(|_| Json::Null)
}

fn lines(top: &str, args: &[&str]) -> Result<Vec<String>, String> {
    Ok(text(&run(top, args, QUICK)?).lines().map(str::to_owned).collect())
}

/// The commit a name stands for.
pub(crate) fn commit_of(top: &str, name: &str) -> Option<String> {
    let out = run(top, &["rev-parse", "-q", "--verify", &format!("{name}^{{commit}}")], QUICK).ok()?;
    Some(text(&out).trim().to_owned())
}

fn new_name(a: &Json) -> Result<&str, String> {
    Some(a.str_arg("name")?).filter(|n| !n.is_empty() && !n.starts_with('-')).ok_or_else(|| "That is not a valid name.".into())
}

/// A branch or tag by its full name, still at the commit the user saw.
fn shown_ref<'a>(top: &str, a: &'a Json) -> Result<&'a str, String> {
    let name = a.str_arg("ref")?;
    if !["refs/heads/", "refs/remotes/", "refs/tags/"].iter().any(|p| name.starts_with(p)) {
        return Err("That is not a branch or a tag.".into());
    }
    if commit_of(top, name).as_deref() != Some(hash(a, "hash")?) {
        return Err(MOVED.into());
    }
    Ok(name)
}

const MOVED: &str = "The repository has changed since this was shown. Look at it again first.";

// ---------- Reading ----------

/// Branches, tags and HEAD, and a key that changes when any of them moves.
fn refs(top: &str) -> Res {
    commit_graph(top);
    let format = "--format=%(refname)%00%(objecttype)%00%(objectname)%00%(*objecttype)%00%(*objectname)%00%(symref)";
    let out = lines(top, &["for-each-ref", format, "refs/heads", "refs/remotes", "refs/tags"])?;
    let head = commit_of(top, "HEAD");
    let branch = run(top, &["symbolic-ref", "-q", "--short", "HEAD"], QUICK).ok().map(|b| text(&b).trim().to_owned());
    let mut key = DefaultHasher::new();
    key.write(format!("{out:?} {head:?} {branch:?}").as_bytes());
    let mut list = Vec::new();
    for line in &out {
        let f: Vec<&str> = line.split('\0').collect();
        let [name, kind, id, inner_kind, inner, symref] = f[..] else { continue };
        // A tag may stand for something else than a commit; origin/HEAD only repeats a branch.
        let id = if kind == "commit" { id } else if inner_kind == "commit" { inner } else { continue };
        if symref.is_empty() {
            list.push(obj! { "name" => name, "hash" => id });
        }
    }
    Ok(obj! { "refs" => list, "head" => head, "branch" => branch, "key" => format!("{:016x}", key.finish()) })
}

fn commit(f: &[&str]) -> Json {
    obj! {
        "hash" => f[0], "parents" => f[1].split_whitespace().map(Json::from).collect::<Vec<_>>(),
        "author" => f[2], "time" => f[3].parse::<i64>().unwrap_or(0), "subject" => f[4],
    }
}

/// `git log` from the commits in "tips". They go in as input, as there can be thousands.
fn log(top: &str, a: &Json, args: &[&str]) -> Result<String, String> {
    let mut tips = String::new();
    for tip in a.get("tips").as_arr().unwrap_or(&[]) {
        tips += hash(&obj! { "tip" => tip.as_str() }, "tip")?;
        tips.push('\n');
    }
    if tips.is_empty() {
        return Ok(String::new());
    }
    let all: Vec<&str> = ["log", "--stdin", "-z", "--no-show-signature", "--encoding=UTF-8", FIELDS].iter().chain(args).copied().collect();
    run_in(top, &all, tips.as_bytes(), QUICK).map(|out| text(&out))
}

/// "limit" commits after the first "skip", newest first, never a parent before its child.
/// "lanes" is what the page before returned.
fn page(top: &str, a: &Json) -> Res {
    let limit = a.int_arg("limit")?.clamp(1, 10_000);
    let (n, skip) = (format!("-n{}", limit + 1), format!("--skip={}", a.int_arg("skip")?.max(0)));
    let out = log(top, a, &["--date-order", &n, &skip])?;
    let fields: Vec<&str> = out.split('\0').collect();
    let mut lanes = Lanes::load(a.get("lanes"));
    let mut commits: Vec<Json> = fields.chunks_exact(5).map(commit).collect();
    let more = commits.len() > limit as usize;
    commits.truncate(limit as usize);
    for (c, f) in commits.iter_mut().zip(fields.chunks_exact(5)) {
        let row = lanes.place(f[0], &f[1].split_whitespace().collect::<Vec<_>>());
        if let Json::Obj(c) = c {
            c.insert("row".into(), row.json());
        }
    }
    Ok(obj! { "commits" => commits, "lanes" => lanes.save(), "more" => more })
}

/// Commits whose message, author or hash has the text, newest first.
fn search(top: &str, a: &Json) -> Res {
    let query = a.str_arg("text")?.trim();
    if query.is_empty() {
        return Err("Type something to search for.".into());
    }
    let n = format!("-n{}", FOUND + 1);
    // Each goes through all of history, so both at once.
    let walk = |what: &str| log(top, a, &["-i", "--fixed-strings", &n, &format!("--{what}={query}")]);
    let (messages, authors) = std::thread::scope(|s| {
        let authors = s.spawn(|| walk("author"));
        (walk("grep"), authors.join().unwrap_or_else(|_| Err("git log stopped.".into())))
    });
    let mut found = vec![messages?, authors?];
    if let Ok(id) = hash(&obj! { "id" => query }, "id") {
        if let Some(id) = commit_of(top, id) {
            found.push(log(top, &obj! { "tips" => vec![id] }, &["-n1"])?);
        }
    }
    let mut seen = HashSet::new();
    let mut commits: Vec<Json> = Vec::new();
    for out in &found {
        let fields: Vec<&str> = out.split('\0').collect();
        commits.extend(fields.chunks_exact(5).filter(|f| seen.insert(f[0].to_owned())).map(commit));
    }
    commits.sort_by_key(|c| -c.get("time").as_i64().unwrap_or(0));
    let more = commits.len() > FOUND;
    commits.truncate(FOUND);
    Ok(obj! { "commits" => commits, "more" => more })
}

/// The commits that changed a file, under the names it had. The path may be absolute.
fn history(top: &str, path: &str) -> Res {
    commit_graph(top);
    if commit_of(top, "HEAD").is_none() {
        return Ok(obj! { "commits" => Json::Arr(vec![]), "more" => false });
    }
    let n = format!("-n{}", FOUND + 1);
    let format = FIELDS.replace("%H", "%x01%H");
    let args = ["log", "--follow", "-z", "--name-status", "--no-show-signature", "--no-ext-diff", "--no-textconv", "--encoding=UTF-8", &n, &format, "--", path];
    let out = text(&run(top, &args, SLOW)?);
    let mut parts = out.split('\0').peekable();
    let is_start = |p: &&str| p.strip_prefix('\x01').is_some_and(|h| h.len() >= 40 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    let mut commits = Vec::new();
    while let Some(p) = parts.next() {
        if !is_start(&p) {
            continue;
        }
        let mut f = vec![&p[1..]];
        f.extend(parts.by_ref().take(4));
        if f.len() < 5 {
            break;
        }
        let mut c = commit(&f);
        // Then "\nM", name, or "\nR100", old name, new name.
        while let Some(kind) = parts.next_if(|p| !is_start(p)) {
            let kind = kind.trim_start_matches('\n');
            let (Some(letter), Json::Obj(c)) = (kind.get(..1), &mut c) else { continue };
            let first = parts.next().unwrap_or("");
            if matches!(letter, "R" | "C") {
                c.insert("from".into(), first.into());
                c.insert("path".into(), parts.next().unwrap_or("").into());
            } else {
                c.insert("path".into(), first.into());
            }
            c.insert("status".into(), letter.into());
        }
        commits.push(c);
    }
    let more = commits.len() > FOUND;
    commits.truncate(FOUND);
    Ok(obj! { "commits" => commits, "more" => more })
}

// ---------- Lanes ----------

/// A line down the graph: the commit it leads to, and its colour.
type Lane = (String, usize);

/// The lines that go on below the commits placed so far. A lane keeps its column, so lines only bend at commits.
#[derive(Default)]
struct Lanes {
    open: Vec<Option<Lane>>,
    colours: usize,
}

/// What to draw for one commit. Pairs are a column and a colour.
#[derive(Debug, PartialEq, Default)]
struct Row {
    col: usize,
    colour: usize,
    /// Lines that go past it.
    pass: Vec<(usize, usize)>,
    /// Lines from above that end at it, and lines that start at it, down to its parents.
    up: Vec<(usize, usize)>,
    down: Vec<(usize, usize)>,
}

impl Row {
    fn json(&self) -> Json {
        let pairs = |v: &[(usize, usize)]| v.iter().map(|(c, k)| Json::from(vec![*c, *k])).collect::<Vec<_>>();
        obj! { "col" => self.col, "colour" => self.colour, "pass" => pairs(&self.pass), "up" => pairs(&self.up), "down" => pairs(&self.down) }
    }
}

impl Lanes {
    fn load(j: &Json) -> Lanes {
        let lane = |l: &Json| {
            let [id, colour] = l.as_arr()? else { return None };
            Some((id.as_str()?.to_owned(), colour.as_i64()? as usize))
        };
        Lanes {
            open: j.get("open").as_arr().unwrap_or(&[]).iter().map(lane).collect(),
            colours: j.get("colours").as_i64().unwrap_or(0) as usize,
        }
    }

    fn save(&self) -> Json {
        let lane = |l: &Option<Lane>| l.as_ref().map(|(id, colour)| vec![Json::from(id), Json::from(*colour)]);
        obj! { "open" => self.open.iter().map(lane).collect::<Vec<_>>(), "colours" => self.colours }
    }

    /// Put a lane in the first free column.
    fn add(&mut self, id: &str) -> (usize, usize) {
        let col = self.open.iter().position(Option::is_none).unwrap_or(self.open.len());
        if col == self.open.len() {
            self.open.push(None);
        }
        let colour = self.colours;
        self.colours += 1;
        self.open[col] = Some((id.to_owned(), colour));
        (col, colour)
    }

    /// Place the next commit. Children must come before their parents.
    fn place(&mut self, id: &str, parents: &[&str]) -> Row {
        let mut row = Row::default();
        for (col, lane) in self.open.iter().enumerate() {
            let Some((to, colour)) = lane else { continue };
            if to == id { row.up.push((col, *colour)) } else { row.pass.push((col, *colour)) }
        }
        // Its leftmost child's lane, or a new one for the tip of a branch.
        (row.col, row.colour) = row.up.first().copied().unwrap_or_else(|| self.add(id));
        for (col, _) in &row.up {
            self.open[*col] = None;
        }
        self.open[row.col] = None;
        for (i, parent) in parents.iter().enumerate() {
            if parents[..i].contains(parent) {
                continue;
            }
            if i == 0 {
                self.open[row.col] = Some(((*parent).to_owned(), row.colour));
                row.down.push((row.col, row.colour));
                continue;
            }
            // Join a lane that leads there already.
            let there = self.open.iter().enumerate().find_map(|(col, l)| l.as_ref().filter(|l| l.0 == *parent).map(|l| (col, l.1)));
            row.down.push(there.unwrap_or_else(|| self.add(parent)));
        }
        while self.open.last().is_some_and(Option::is_none) {
            self.open.pop();
        }
        row
    }
}

// ---------- Changing ----------

/// Go to a branch. One that is only on a remote gets a local branch that tracks it.
fn checkout(top: &str, a: &Json) -> Res {
    let name = shown_ref(top, a)?;
    if let Some(branch) = name.strip_prefix("refs/heads/") {
        // Such a name would be read as an option.
        if branch.starts_with('-') {
            return Err(format!("Git can't check out a branch called {branch}. Give it another name in a terminal first."));
        }
        run(top, &["switch", "-q", "--no-overwrite-ignore", branch], SLOW)?;
        return Ok(branch.into());
    }
    let short = name.strip_prefix("refs/remotes/").ok_or("That is not a branch.")?;
    // A remote's name may have a slash in it too.
    let of = remotes(top)?.into_iter().filter(|r| short.strip_prefix(&**r).is_some_and(|b| b.starts_with('/'))).max_by_key(String::len);
    let branch = &short[of.ok_or("The remote of this branch is no longer set up here.")?.len() + 1..];
    if commit_of(top, &format!("refs/heads/{branch}")).is_some() {
        return Err(format!("There is already a branch {branch} here. Check that one out, then pull."));
    }
    run(top, &["switch", "-q", "--no-overwrite-ignore", "-c", branch, "--track", name], SLOW)?;
    Ok(branch.into())
}

/// Run a command that may stop at conflicts. Those are left for the Git panel to resolve.
/// It brings in what `changes` names, two commits for git diff.
fn may_conflict(top: &str, args: &[&str], changes: &str) -> Res {
    if let Some(op) = operation(top)? {
        return Err(format!("A {op} is still in progress. Finish or abort it in the Git panel first."));
    }
    // Git would replace ignored files, such as one with passwords, without a word.
    let new = run(top, &["diff", "--no-ext-diff", "--no-renames", "--name-only", "--diff-filter=A", "-z", changes, "--"], QUICK).unwrap_or_default();
    let new = text(&new);
    let new: HashSet<&str> = new.split_terminator('\0').collect();
    if !new.is_empty() {
        let ignored = run(top, &["ls-files", "-z", "--others", "--ignored", "--exclude-standard"], QUICK)?;
        if let Some(name) = text(&ignored).split_terminator('\0').find(|f| new.contains(f)) {
            return Err(format!("This brings in a file {name}, but there is one here already that Git ignores. Move or rename yours first."));
        }
    }
    match run(top, args, SLOW) {
        Ok(_) => Ok(obj! { "stopped" => false }),
        Err(_) if operation(top)?.is_some() => Ok(obj! { "stopped" => true }),
        Err(e) => Err(e),
    }
}

/// Apply or undo a commit on the current branch. A merge counts as what it brought to its first parent.
fn pick(top: &str, a: &Json, cmd: &str) -> Res {
    let id = hash(a, "hash")?;
    let merge = commit_of(top, &format!("{id}^2")).is_some();
    let mut args = if cmd == "revert" { vec!["revert", "--no-edit"] } else { vec!["cherry-pick"] };
    args.extend(merge.then_some("--mainline=1"));
    args.push(id);
    let (before, after) = (format!("{id}^"), id);
    may_conflict(top, &args, &if cmd == "revert" { format!("{after}..{before}") } else { format!("{before}..{after}") })
}

fn merge(top: &str, a: &Json) -> Res {
    let id = hash(a, "hash")?;
    let into = run(top, &["symbolic-ref", "-q", "--short", "HEAD"], QUICK).map(|b| text(&b).trim().to_owned()).unwrap_or_default();
    // Git would name the branch by its full name, which it needs when a tag has the same name.
    let (what, message) = if a.get("ref").is_null() {
        (id, format!("Merge commit '{id}'"))
    } else {
        let name = shown_ref(top, a)?;
        let short = |p| name.strip_prefix(p);
        let kind = short("refs/heads/").map(|n| ("branch", n)).or_else(|| short("refs/remotes/").map(|n| ("remote-tracking branch", n)));
        let (kind, short) = kind.or_else(|| short("refs/tags/").map(|n| ("tag", n))).unwrap_or(("branch", name));
        (name, format!("Merge {kind} '{short}'"))
    };
    let message = if ["", "main", "master"].contains(&&*into) { message } else { format!("{message} into {into}") };
    may_conflict(top, &["merge", "-q", "-m", &message, what], &format!("HEAD...{id}"))
}

/// Commits that only `from` leads to, once the branch `without` is gone: how many, and the newest.
fn only_in(top: &str, from: &str, keep: Option<&str>, without: Option<&str>) -> Res {
    let exclude = without.map(|b| format!("--exclude={b}"));
    let mut rest: Vec<&str> = vec![from, "--not"];
    rest.extend(keep);
    rest.extend(exclude.as_deref());
    rest.extend(["--branches", "--remotes", "--tags", "--"]);
    let n = format!("-n{NAMED}");
    let count = text(&run(top, &[&["rev-list", "--count"], &rest[..]].concat(), QUICK)?).trim().parse::<i64>().unwrap_or(0);
    let named = lines(top, &[&["log", &n, "--no-show-signature", "--encoding=UTF-8", "--format=%h %s"], &rest[..]].concat())?;
    Ok(obj! { "count" => count, "commits" => named })
}

/// What deleting a branch would lose: commits that no other branch or tag has.
fn branch_loss(top: &str, a: &Json) -> Res {
    let name = shown_ref(top, a)?;
    let branch = name.strip_prefix("refs/heads/").ok_or("Only a branch on this computer can be deleted here.")?;
    let head = commit_of(top, "HEAD");
    only_in(top, name, head.as_deref(), Some(branch))
}

fn delete_branch(top: &str, a: &Json) -> Res {
    let lost = branch_loss(top, a)?;
    if lost.get("count") != a.get("count") {
        return Err(MOVED.into());
    }
    let name = shown_ref(top, a)?;
    let branch = name.strip_prefix("refs/heads/").unwrap_or(name);
    done(run(top, &["branch", "-q", "-D", "--", branch], QUICK))
}

/// What a reset to a commit would lose. "key" stands for exactly this answer.
fn reset_loss(top: &str, id: &str) -> Res {
    let s = status(top)?;
    let head = commit_of(top, "HEAD").ok_or("There are no commits yet.")?;
    let branch = s.get("branch").as_str().filter(|b| *b != "(detached)");
    let commits = only_in(top, &head, Some(id), branch)?;
    let changed = s.get("files").as_arr().unwrap_or(&[]).iter().filter(|f| f.get("index").as_str() != Some("?"));
    let mut files: BTreeSet<String> = changed.filter_map(|f| f.get("path").as_str()).map(str::to_owned).collect();
    files.extend(in_the_way(top, id)?);
    let mut key = DefaultHasher::new();
    key.write(format!("{head} {branch:?} {commits} {files:?}").as_bytes());
    Ok(obj! {
        "branch" => branch, "commits" => commits, "files" => files.into_iter().map(Json::from).collect::<Vec<_>>(),
        "key" => format!("{:016x}", key.finish()),
    })
}

/// Files Git doesn't track, ignored ones too, that a hard reset would replace without a word.
fn in_the_way(top: &str, id: &str) -> Result<Vec<String>, String> {
    let list = |args: &[&str]| run(top, args, QUICK).map(|o| text(&o).split_terminator('\0').map(|p| p.trim_end_matches('/').to_owned()).collect::<Vec<_>>());
    // A folder that is a repository of its own is listed as one name with a slash.
    let others = list(&["ls-files", "-z", "--others"])?;
    if others.is_empty() {
        return Ok(vec![]);
    }
    let parents = |p: &str| p.match_indices('/').map(|(i, _)| p[..i].to_owned()).collect::<Vec<_>>();
    let files: HashSet<String> = list(&["ls-tree", "-r", "-z", "--name-only", "--full-tree", id])?.into_iter().collect();
    let dirs: HashSet<String> = files.iter().flat_map(|f| parents(f)).collect();
    Ok(others.into_iter().filter(|o| files.contains(o) || dirs.contains(o) || parents(o).iter().any(|p| files.contains(p))).collect())
}

fn reset(top: &str, a: &Json) -> Res {
    let id = hash(a, "hash")?;
    let mode = match a.str_arg("mode")? {
        "soft" => "--soft",
        "mixed" => "--mixed",
        "hard" => "--hard",
        _ => return Err("Choose soft, mixed or hard.".into()),
    };
    // The user agreed to lose what was named, and nothing else.
    if reset_loss(top, id)?.get("key") != a.get("key") {
        return Err(MOVED.into());
    }
    done(run(top, &["reset", "-q", "--no-recurse-submodules", mode, id, "--"], SLOW))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{files::remove, os};
    use std::{fs, path::PathBuf};

    /// Places commits given as "c: p q", and checks what holds for every graph.
    fn place(graph: &str) -> Vec<Row> {
        let commits: Vec<(&str, Vec<&str>)> = graph.lines().map(str::trim).filter(|l| !l.is_empty())
            .map(|l| l.split_once(':').unwrap()).map(|(c, p)| (c, p.split_whitespace().collect())).collect();
        // One commit at a time through JSON, as if every page had one row.
        let mut state = Json::Null;
        let mut rows = Vec::new();
        for (c, parents) in &commits {
            let mut lanes = Lanes::load(&state);
            rows.push(lanes.place(c, parents));
            state = Json::parse(&lanes.save().to_string()).unwrap();
        }
        let mut whole = Lanes::default();
        assert_eq!(rows, commits.iter().map(|(c, p)| whole.place(c, p)).collect::<Vec<_>>());

        // Follow the lines from row to row: each must go on, and end at a parent of where it started.
        let mut open: Vec<(usize, usize, Vec<&str>)> = vec![]; // column, colour, the commits it may lead to
        for ((c, parents), row) in commits.iter().zip(&rows) {
            let sorted = |v: Vec<(usize, usize)>| { let mut v = v; v.sort(); v };
            assert_eq!(sorted(open.iter().map(|o| (o.0, o.1)).collect()), sorted([&row.up[..], &row.pass[..]].concat()), "{c}: no line may start or end in the air");
            assert!(row.pass.iter().all(|p| p.0 != row.col), "{c}: a line runs through it");
            assert!(row.up.iter().all(|u| open.iter().any(|o| o.0 == u.0 && o.2.contains(c))), "{c}: a wrong line ends here");
            assert!(row.pass.iter().all(|u| open.iter().any(|o| o.0 == u.0 && !o.2.contains(c))), "{c}: a line misses it");
            open.retain(|o| row.pass.iter().any(|p| p.0 == o.0));
            let unique: BTreeSet<_> = parents.iter().collect();
            assert_eq!(row.down.len(), unique.len(), "{c}: one line for each parent");
            let mut wanted: Vec<&str> = Vec::new();
            for p in parents { if !wanted.contains(p) { wanted.push(p) } }
            for (d, p) in row.down.iter().zip(wanted) {
                match open.iter().find(|o| o.0 == d.0) {
                    Some(o) => assert_eq!((o.1, &o.2), (d.1, &vec![p]), "{c}: joins a line to another commit"),
                    None => open.push((d.0, d.1, vec![p])),
                }
            }
        }
        rows
    }
    fn cols(graph: &str) -> Vec<usize> {
        place(graph).iter().map(|r| r.col).collect()
    }

    #[test]
    fn lanes_of_simple_graphs() {
        assert_eq!(cols("c: b\n b: a\n a:"), [0, 0, 0]);
        // A branch that was merged: it bends out at the merge and in at the fork.
        let rows = place("m: a b\n b: r\n a: r\n r:");
        assert_eq!(rows.iter().map(|r| r.col).collect::<Vec<_>>(), [0, 1, 0, 0]);
        assert_eq!((rows[0].down.clone(), rows[3].up.clone()), (vec![(0, 0), (1, 1)], vec![(0, 0), (1, 1)]));
        assert!(rows[0].up.is_empty() && rows[3].down.is_empty());
        // Two branches that go on: the second gets a lane of its own.
        assert_eq!(cols("x: r\n y: r\n x2: \n r:"), [0, 1, 2, 0]);
        // A free lane is used again, in a new colour.
        let rows = place("m: a b\n b: a\n a: c\n n: c\n c:");
        assert_eq!((rows[3].col, rows[3].colour), (1, 2));
    }

    #[test]
    fn lanes_of_hard_graphs() {
        // Octopus
        let rows = place("o: a b c d\n d: r\n c: r\n b: r\n a: r\n r:");
        assert_eq!(rows[0].down, [(0, 0), (1, 1), (2, 2), (3, 3)]);
        assert_eq!((rows[5].col, rows[5].up.len()), (0, 4));
        // An octopus onto lanes that exist already
        place("x: b\n y: c\n o: a b c\n a: r\n b: r\n c: r\n r:");
        // Criss-cross: two branches that merged each other
        let rows = place("m1: a b\n m2: b a\n a: r\n b: r\n r:");
        assert_eq!(rows[1].col, 2);
        assert_eq!(rows[1].down, [(2, 2), (0, 0)]);
        // Several roots, one of them merged in
        assert_eq!(cols("m: a z\n z:\n a:\n other:"), [0, 1, 0, 0]);
        // The same parent twice, and a parent that never comes (a shallow clone)
        assert_eq!(place("m: a a\n a: gone")[0].down, [(0, 0)]);
        // A merge with an ancestor of its first parent
        place("m: a r\n a: r\n r:");
    }

    #[test]
    fn lanes_of_random_graphs() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut below = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) as usize % n
        };
        for _ in 0..200 {
            let n = 2 + below(60);
            let graph: Vec<String> = (0..n).map(|i| {
                let parents = [1, 1, 1, 2, 2, 3, 0][below(7)];
                let list: Vec<String> = (0..parents).filter(|_| i + 1 < n).map(|_| format!("c{}", i + 1 + below((n - i - 1).min(9)))).collect();
                format!("c{i}: {}", list.join(" "))
            }).collect();
            place(&graph.join("\n"));
        }
    }

    // ---------- With a real repository ----------

    struct Repo {
        dir: PathBuf,
        clock: std::cell::Cell<u32>,
    }
    impl Repo {
        fn new(name: &str) -> Repo {
            let dir = std::env::temp_dir().join(format!("dewim-graph-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let r = Repo { dir, clock: 0.into() };
            r.git(&["init", "-q", "-b", "main"]);
            for (k, v) in [("user.name", "Test"), ("user.email", "test@example.com"), ("commit.gpgsign", "false"), ("tag.gpgsign", "false"), ("core.autocrlf", "false")] {
                r.git(&["config", k, v]);
            }
            r
        }
        fn root(&self) -> &str {
            self.dir.to_str().unwrap()
        }
        fn git(&self, args: &[&str]) -> String {
            text(&run(self.root(), args, QUICK).unwrap()).trim().to_owned()
        }
        fn put(&self, name: &str, text: &str) {
            let path = self.dir.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fn get(&self, name: &str) -> Option<String> {
            fs::read_to_string(self.dir.join(name)).ok()
        }
        /// Every commit a minute after the one before.
        fn commit(&self, message: &str) -> String {
            self.clock.set(self.clock.get() + 60);
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "--allow-empty", "-m", message, &format!("--date={} +0000", 1_700_000_000 + self.clock.get())]);
            self.id("HEAD")
        }
        fn id(&self, name: &str) -> String {
            self.git(&["rev-parse", name])
        }
        fn go(&self, cmd: &str, a: Json) -> Res {
            let Json::Obj(mut a) = a else { panic!() };
            a.insert("root".into(), self.root().into());
            handle(cmd, &Json::Obj(a))
        }
        fn tips(&self) -> Vec<String> {
            let refs = self.go("refs", obj! {}).unwrap();
            let list = refs.get("refs").as_arr().unwrap().iter().map(|r| r.get("hash"));
            list.chain([refs.get("head")]).filter_map(|h| h.as_str()).map(str::to_owned).collect()
        }
    }
    impl Drop for Repo {
        fn drop(&mut self) {
            remove(&self.dir);
        }
    }
    fn subjects(r: &Json) -> Vec<&str> {
        r.get("commits").as_arr().unwrap().iter().map(|c| c.get("subject").as_str().unwrap()).collect()
    }

    #[test]
    fn writes_a_commit_graph_where_there_is_none() {
        let r = Repo::new("commit-graph");
        r.commit("one");
        r.commit("two");
        r.go("refs", obj! {}).unwrap();
        let file = r.dir.join(".git/objects/info/commit-graph");
        for _ in 0..100 {
            if file.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("no commit-graph after 10 seconds");
    }

    #[test]
    fn pages_join_up() {
        let r = Repo::new("pages");
        assert_eq!(r.go("refs", obj! {}).unwrap().get("head"), &Json::Null);
        assert_eq!(r.go("page", obj! { "tips" => r.tips(), "skip" => 0, "limit" => 5 }).unwrap().get("commits"), &Json::Arr(vec![]));
        assert_eq!(r.go("history", obj! { "path" => "f" }).unwrap().get("commits"), &Json::Arr(vec![]));
        r.commit("first \"é\" \x01 日本");
        r.git(&["switch", "-q", "-c", "side"]);
        r.commit("on side");
        r.git(&["switch", "-q", "main"]);
        r.commit("on main");
        r.git(&["merge", "-q", "--no-edit", "side"]);
        r.git(&["tag", "-a", "v1", "-m", "note"]);
        r.git(&["tag", "of-a-file", &r.git(&["hash-object", "-w", ".git/HEAD"])]);
        let refs = r.go("refs", obj! {}).unwrap();
        let names: Vec<_> = refs.get("refs").as_arr().unwrap().iter().map(|r| r.get("name").as_str().unwrap()).collect();
        assert_eq!(names, ["refs/heads/main", "refs/heads/side", "refs/tags/v1"]);
        assert_eq!(refs.get("refs").as_arr().unwrap()[2].get("hash").as_str(), Some(&*r.id("HEAD")), "the commit, not the tag");
        assert_eq!(refs.get("branch").as_str(), Some("main"));

        let all = r.go("page", obj! { "tips" => r.tips(), "skip" => 0, "limit" => 50 }).unwrap();
        assert_eq!(all.get("commits").as_arr().unwrap().len(), 4);
        assert_eq!((subjects(&all)[0], subjects(&all)[3]), ("Merge branch 'side'", "first \"é\" \x01 日本"));
        assert_eq!(all.get("more"), &Json::Bool(false));
        let (mut lanes, mut joined) = (Json::Null, vec![]);
        for skip in 0..4 {
            let p = r.go("page", obj! { "tips" => r.tips(), "skip" => skip, "limit" => 1, "lanes" => lanes }).unwrap();
            assert_eq!(p.get("more"), &Json::Bool(skip < 3));
            joined.extend_from_slice(p.get("commits").as_arr().unwrap());
            lanes = p.get("lanes").clone();
        }
        assert_eq!(&joined, all.get("commits").as_arr().unwrap());

        // The key changes when something moves, and only then.
        let key = || r.go("refs", obj! {}).unwrap().get("key").clone();
        let before = key();
        assert_eq!(key(), before);
        r.git(&["switch", "-q", "--detach", "HEAD"]);
        assert_ne!(key(), before);
        assert_eq!(r.go("refs", obj! {}).unwrap().get("branch"), &Json::Null);
        for bad in ["--all", "HEAD", "abcd\n--all"] {
            assert!(r.go("page", obj! { "tips" => vec![bad], "skip" => 0, "limit" => 5 }).is_err(), "{bad}");
        }
    }

    #[test]
    fn finds_text_author_and_hash() {
        let r = Repo::new("search");
        let first = r.commit("Größe [x] fixed\n\nbody: needle");
        r.commit("other");
        r.git(&["config", "user.name", "Zoë Needle-Smith"]);
        r.commit("third");
        let find = |text: &str| {
            let found = r.go("search", obj! { "tips" => r.tips(), "text" => text }).unwrap();
            subjects(&found).into_iter().map(str::to_owned).collect::<Vec<_>>()
        };
        assert_eq!(find("NEEDLE"), ["third", "Größe [x] fixed"]);
        assert_eq!(find("größe ["), ["Größe [x] fixed"]);
        assert_eq!(find(&first[..8]), ["Größe [x] fixed"]);
        assert!(find("--all").is_empty() && find(".*").is_empty());
        assert!(r.go("search", obj! { "tips" => r.tips(), "text" => " " }).is_err());
    }

    #[test]
    fn history_follows_renames() {
        let r = Repo::new("history");
        let (now, other) = if cfg!(windows) { ("sub/ü+", "sub/üx") } else { ("sub/ü*", "sub/üx") };
        r.put("-a b", "1\n2\n3\n4\n5\n");
        r.commit("one");
        r.put("other", "");
        r.commit("not this file");
        fs::create_dir(r.dir.join("sub")).unwrap();
        fs::rename(r.dir.join("-a b"), r.dir.join(now)).unwrap();
        r.commit("moved");
        r.put(now, "1\n2\n3\n4\n5\n6\n");
        r.put(other, "");
        r.commit("edit");
        for path in [now.to_owned(), os::path_text(&r.dir.join(now))] {
            let h = r.go("history", obj! { "path" => path }).unwrap();
            assert_eq!(subjects(&h), ["edit", "moved", "one"]);
            let names: Vec<_> = h.get("commits").as_arr().unwrap().iter().map(|c| (c.get("status").as_str().unwrap(), c.get("from").as_str(), c.get("path").as_str().unwrap())).collect();
            assert_eq!(names, [("M", None, now), ("R", Some("-a b"), now), ("A", None, "-a b")]);
        }
        assert_eq!(subjects(&r.go("history", obj! { "path" => "none" }).unwrap()).len(), 0);
        assert!(r.go("history", obj! { "path" => "/etc/passwd" }).is_err());
    }

    #[test]
    fn compares_two_commits() {
        let r = Repo::new("compare");
        r.put("f", "1\n");
        r.put("gone", "");
        let one = r.commit("one");
        r.put("f", "2\n");
        r.commit("two");
        fs::remove_file(r.dir.join("gone")).unwrap();
        r.put("f", "3\n");
        let three = r.commit("three");
        let files = r.go("compare", obj! { "from" => &one, "to" => &three }).unwrap();
        assert_eq!(files.as_arr().unwrap().iter().map(|f| f.get("status").as_str().unwrap()).collect::<Vec<_>>(), ["M", "D"]);
        let texts = crate::git::handle("diff_texts", &obj! { "root" => r.root(), "path" => "f", "commit" => &three, "base" => &one }).unwrap();
        assert_eq!(texts, obj! { "before" => "1\n", "after" => "3\n" });
    }

    #[test]
    fn branches_and_tags() {
        let r = Repo::new("branches");
        let one = r.commit("one");
        let two = r.commit("two");
        r.go("create_branch", obj! { "name" => "at/one", "hash" => &one }).unwrap();
        r.git(&["config", "tag.gpgSign", "true"]);
        r.go("create_tag", obj! { "name" => "at/one", "hash" => &one }).unwrap();
        assert_eq!((r.id("refs/heads/at/one"), r.id("refs/tags/at/one"), r.git(&["branch", "--show-current"])), (one.clone(), one.clone(), "main".into()));
        for bad in ["", "-D", "a b", "a..b"] {
            assert!(r.go("create_branch", obj! { "name" => bad, "hash" => &one }).is_err(), "{bad}");
            assert!(r.go("create_tag", obj! { "name" => bad, "hash" => &one }).is_err(), "{bad}");
        }
        assert!(r.go("create_branch", obj! { "name" => "at/one", "hash" => &two }).is_err());

        // A branch and a tag with the same name
        let at = |name: &str, hash: &str| obj! { "ref" => name, "hash" => hash };
        assert_eq!(r.go("checkout", at("refs/heads/at/one", &one)).unwrap().as_str(), Some("at/one"));
        assert_eq!(r.git(&["branch", "--show-current"]), "at/one");
        assert!(r.go("checkout", at("refs/heads/main", &one)).unwrap_err().contains("changed since"));
        assert!(r.go("checkout", at("refs/tags/at/one", &one)).is_err());
        assert!(r.go("checkout", at("-f", &one)).is_err());

        // From a remote whose name has a slash
        let far = Repo::new("branches-far");
        far.commit("far");
        far.git(&["branch", "feat/x"]);
        r.git(&["remote", "add", "my/fork", far.root()]);
        r.git(&["fetch", "-q", "my/fork"]);
        let id = far.id("feat/x");
        assert_eq!(r.go("checkout", at("refs/remotes/my/fork/feat/x", &id)).unwrap().as_str(), Some("feat/x"));
        assert_eq!(r.git(&["rev-parse", "--abbrev-ref", "@{u}"]), "my/fork/feat/x");
        assert!(r.go("checkout", at("refs/remotes/my/fork/feat/x", &id)).unwrap_err().contains("already a branch"));

        // Deleting says what goes with it.
        r.commit("only here");
        let id = r.id("HEAD");
        r.git(&["switch", "-q", "main"]);
        let loss = r.go("branch_loss", at("refs/heads/feat/x", &id)).unwrap();
        assert_eq!(loss.get("count").as_i64(), Some(1));
        assert!(loss.get("commits").as_arr().unwrap()[0].as_str().unwrap().ends_with(" only here"));
        let delete = |hash: &str, count: i32| r.go("delete_branch", obj! { "ref" => "refs/heads/feat/x", "hash" => hash, "count" => count });
        assert!(delete(&id, 0).is_err() && delete(&one, 1).is_err());
        delete(&id, 1).unwrap();
        assert_eq!(r.git(&["branch", "--list", "feat/x"]), "");
        // Its commits are on the remote and in main, so nothing is lost here.
        assert_eq!(r.go("branch_loss", at("refs/heads/at/one", &one)).unwrap().get("count").as_i64(), Some(0));
        assert!(r.go("delete_branch", obj! { "ref" => "refs/heads/main", "hash" => &two, "count" => 0 }).is_err(), "the current branch");
    }

    #[test]
    fn picks_reverts_and_merges() {
        let r = Repo::new("pick");
        r.put("f", "1\n");
        let base = r.commit("one");
        r.git(&["switch", "-q", "-c", "side"]);
        r.put("side", "s\n");
        let side = r.commit("add side");
        r.put("f", "side\n");
        let clash = r.commit("clash");
        r.git(&["switch", "-q", "main"]);
        r.put("f", "main\n");
        r.commit("main");
        let ok = Ok(obj! { "stopped" => false });
        let stopped = Ok(obj! { "stopped" => true });

        assert_eq!(r.go("cherry_pick", obj! { "hash" => &side }), ok);
        assert_eq!(r.get("side").as_deref(), Some("s\n"));
        assert_eq!(r.go("revert", obj! { "hash" => r.id("HEAD") }), ok);
        assert_eq!(r.get("side"), None);
        assert_eq!(r.go("cherry_pick", obj! { "hash" => &clash }), stopped);
        assert!(r.go("merge", obj! { "hash" => &side }).unwrap_err().contains("cherry-pick is still in progress"));
        r.git(&["cherry-pick", "--abort"]);
        // Local changes in the way: nothing starts.
        r.put("f", "mine\n");
        assert!(r.go("cherry_pick", obj! { "hash" => &clash }).is_err());
        assert_eq!(r.get("f").as_deref(), Some("mine\n"));
        r.git(&["checkout", "-q", "f"]);

        // A tag with the branch's name must not be merged instead.
        r.git(&["tag", "side", &base]);
        r.git(&["branch", "early", &side]);
        assert_eq!(r.go("merge", obj! { "ref" => "refs/heads/early", "hash" => &side }), ok);
        assert_eq!(r.git(&["log", "-1", "--format=%s"]), "Merge branch 'early'");
        // Undoing a merge takes away what it brought.
        r.go("revert", obj! { "hash" => r.id("HEAD") }).unwrap();
        assert_eq!(r.get("side"), None);
        assert_eq!(r.go("merge", obj! { "ref" => "refs/heads/side", "hash" => &clash }), stopped);
        r.git(&["merge", "--abort"]);
        assert!(r.go("merge", obj! { "ref" => "refs/heads/side", "hash" => &side }).is_err());
        r.git(&["switch", "-q", "-c", "topic", &base]);
        r.commit("t");
        r.go("merge", obj! { "hash" => &side }).unwrap();
        assert_eq!(r.git(&["log", "-1", "--format=%s"]), format!("Merge commit '{side}' into topic"));
    }

    #[test]
    fn reset_names_what_is_lost() {
        let r = Repo::new("reset");
        r.put("f", "1\n");
        r.put("kept/x", "tracked\n");
        let one = r.commit("one");
        r.git(&["rm", "-q", "-r", "kept"]);
        r.commit("two");
        r.git(&["branch", "other"]);
        r.put("f", "3\n");
        r.put(".gitignore", "kept\n");
        r.commit("three");
        let loss = || r.go("reset_loss", obj! { "hash" => &one }).unwrap();
        let key = |l: &Json| l.get("key").as_str().unwrap().to_owned();
        let l = loss();
        // "two" is still on another branch.
        assert_eq!((l.get("branch").as_str(), l.get("commits").get("count").as_i64(), l.get("files")), (Some("main"), Some(1), &Json::Arr(vec![])));

        r.put("f", "changed\n");
        r.put("new", "untracked, and not in the way\n");
        r.put("kept/x", "ignored, and in the way\n");
        let files = |l: &Json| l.get("files").as_arr().unwrap().iter().map(|f| f.as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(files(&loss()), ["f", "kept/x"]);
        let reset = |mode: &str, key: &str| r.go("reset", obj! { "hash" => &one, "mode" => mode, "key" => key });
        assert!(reset("hard", &key(&l)).unwrap_err().contains("changed since"));
        assert!(reset("--hard", &key(&loss())).is_err());
        assert_eq!(r.get("f").as_deref(), Some("changed\n"));

        let three = r.id("HEAD");
        reset("soft", &key(&loss())).unwrap();
        assert_eq!((r.id("main"), r.get("f").as_deref()), (one.clone(), Some("changed\n")));
        r.git(&["reset", "-q", "--soft", &three]);
        reset("mixed", &key(&loss())).unwrap();
        assert_eq!(r.get("f").as_deref(), Some("changed\n"));
        r.git(&["reset", "-q", &three]);
        reset("hard", &key(&loss())).unwrap();
        assert_eq!((r.get("f").as_deref(), r.get("kept/x").as_deref(), r.get("new").is_some()), (Some("1\n"), Some("tracked\n"), true));
        assert_eq!(r.id("main"), one);

        // A folder in place of a file, and the other way round
        r.put("a", "");
        r.put("b/c", "");
        let target = r.commit("a file and a folder");
        r.git(&["rm", "-q", "-r", "a", "b"]);
        r.commit("gone");
        r.put("a/in", "x");
        r.put("b", "x");
        assert_eq!(files(&r.go("reset_loss", obj! { "hash" => &target }).unwrap()), ["a/in", "b"]);
    }

    #[test]
    fn odd_branch_names_mean_only_themselves() {
        let r = Repo::new("odd-names");
        let base = r.commit("base");
        r.git(&["branch", "keep"]);
        let id = r.commit("next");
        // "refs/heads/keep" is a name too, as is one that looks like an option.
        r.git(&["update-ref", "refs/heads/refs/heads/keep", &id]);
        r.git(&["update-ref", "refs/heads/-Ckeep", &id]);
        assert!(r.go("checkout", obj! { "ref" => "refs/heads/-Ckeep", "hash" => &*id }).is_err());
        assert_eq!(r.id("refs/heads/keep"), base);
        r.go("delete_branch", obj! { "ref" => "refs/heads/refs/heads/keep", "hash" => &*id, "count" => 0 }).unwrap();
        assert_eq!(r.id("refs/heads/keep"), base);
        assert_eq!(commit_of(r.root(), "refs/heads/refs/heads/keep"), None);
    }

    #[test]
    fn ignored_files_are_never_replaced() {
        let r = Repo::new("ignored");
        r.commit("base");
        r.git(&["switch", "-q", "-c", "other"]);
        r.put("env", "from the branch");
        let id = r.commit("env");
        r.git(&["switch", "-q", "main"]);
        r.put(".git/info/exclude", "env\n");
        r.put("env", "mine");
        assert!(r.go("checkout", obj! { "ref" => "refs/heads/other", "hash" => &*id }).unwrap_err().contains("env"));
        r.git(&["commit", "-q", "--allow-empty", "-m", "so that it isn't a fast-forward"]);
        assert!(r.go("merge", obj! { "hash" => &*id }).unwrap_err().contains("env"));
        assert!(r.go("cherry_pick", obj! { "hash" => &*id }).unwrap_err().contains("env"));
        assert_eq!(r.get("env").as_deref(), Some("mine"));
        fs::remove_file(r.dir.join("env")).unwrap();
        r.go("merge", obj! { "hash" => &*id }).unwrap();
        r.git(&["rm", "-q", "env"]);
        let gone = r.commit("gone");
        r.put("env", "mine");
        assert!(r.go("revert", obj! { "hash" => &*gone }).unwrap_err().contains("env"));
        assert_eq!(r.get("env").as_deref(), Some("mine"));
    }

    #[test]
    fn a_hard_reset_names_files_of_a_repository_in_the_way() {
        let r = Repo::new("nested");
        r.put("lib/a", "1");
        let first = r.commit("one");
        r.git(&["rm", "-q", "-r", "lib"]);
        r.commit("two");
        r.put("lib/a", "mine");
        run(r.dir.join("lib").to_str().unwrap(), &["init", "-q"], QUICK).unwrap();
        let loss = r.go("reset_loss", obj! { "hash" => &*first }).unwrap();
        assert_eq!(loss.get("files"), &Json::Arr(vec!["lib".into()]));
    }

    #[test]
    fn untrusted_repositories_run_nothing() {
        let r = Repo::new("hostile");
        r.put("f", "1\n");
        let one = r.commit("one");
        r.put("f", "2\n");
        r.commit("two");
        let mark = r.dir.join("../ran-graph");
        let _ = fs::remove_file(&mark);
        for hook in ["post-checkout", "post-merge", "pre-commit", "post-commit", "prepare-commit-msg", "commit-msg", "reference-transaction"] {
            let path = r.dir.join(".git/hooks").join(hook);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, format!("#!/bin/sh\ntouch '{}'\n", os::path_text(&mark))).unwrap();
            #[cfg(unix)]
            fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        r.go("create_branch", obj! { "name" => "b", "hash" => &one }).unwrap();
        r.go("checkout", obj! { "ref" => "refs/heads/b", "hash" => &one }).unwrap();
        r.go("cherry_pick", obj! { "hash" => r.id("main") }).unwrap();
        r.go("revert", obj! { "hash" => r.id("HEAD") }).unwrap();
        r.go("merge", obj! { "ref" => "refs/heads/main", "hash" => r.id("main") }).unwrap();
        let key = r.go("reset_loss", obj! { "hash" => &one }).unwrap().get("key").clone();
        r.go("reset", obj! { "hash" => &one, "mode" => "hard", "key" => key }).unwrap();
        assert!(!mark.exists());
        // A git without the safeguards runs them, so this test would see it.
        assert!(os::command("git").args(["-C", r.root(), "commit", "-q", "--allow-empty", "-m", "m"]).status().unwrap().success());
        assert!(mark.exists());
        fs::remove_file(&mark).unwrap();
    }

    #[test]
    #[ignore = "takes a while; run it to see how long a big repository takes"]
    fn big_repository() {
        let r = Repo::new("big");
        let mut import = String::new();
        for i in 1..=50_000 {
            import += &format!("commit refs/heads/main\nmark :{i}\ncommitter A <a@b> {} +0000\ndata 2\nm\n", 1_600_000_000 + i);
            if i > 1 { import += &format!("from :{}\n", i - 1); }
            if i > 9 && i % 7 == 0 { import += &format!("merge :{}\n", i - 5); }
            import.push('\n');
        }
        run_in(r.root(), &["fast-import", "--quiet"], import.as_bytes(), SLOW).unwrap();
        let (mut lanes, mut skip) = (Json::Null, 0);
        let start = std::time::Instant::now();
        while skip < 50_000 {
            let p = r.go("page", obj! { "tips" => r.tips(), "skip" => skip, "limit" => 2000, "lanes" => lanes }).unwrap();
            skip += p.get("commits").as_arr().unwrap().len() as i32;
            lanes = p.get("lanes").clone();
        }
        println!("25 pages: {:?}", start.elapsed());
    }
}
