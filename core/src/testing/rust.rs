//! Rust: tests are read from the source, following each target's modules, so that
//! listing them builds nothing. They run with `cargo test`, whose output is parsed as
//! text, because its machine-readable form only exists in nightly Rust.

use crate::os;
use super::source::{is_word, mask, Language, Lines};
use super::*;
use crate::run::program as installed;

/// Attributes that make a function a test. Those in MANY make several of it.
const ONE: [&str; 2] = ["test", "quickcheck"];
const MANY: [&str; 4] = ["rstest", "test_case", "case", "test_matrix"];
/// The group for examples in documentation, which are tests too.
const DOCS: &str = "Documentation examples";

#[derive(Clone)]
struct Target {
    /// Cargo.toml of its package.
    manifest: PathBuf,
    /// "--lib", or "--bin" and a name.
    select: Vec<String>,
    name: String,
    source: PathBuf,
}

/// A test with the path the test program knows it by, such as net::tests::works.
struct Known {
    test: Test,
    target: usize,
    path: String,
    many: bool,
}

#[derive(Default)]
struct Project {
    targets: Vec<Target>,
    known: Vec<Known>,
    /// Module files: target, path of the module, file.
    modules: Vec<(usize, String, PathBuf)>,
}

pub fn find(root: &Path, files: &[PathBuf], only: Option<&Path>) -> Vec<Suite> {
    let mut manifests: Vec<PathBuf> = files.iter().filter(|f| f.ends_with("Cargo.toml")).cloned().collect();
    if let Some(only) = only.filter(|_| files.iter().any(|f| f.extension().is_some_and(|e| e == "rs"))) {
        manifests.extend(above(root, only, |d| d.join("Cargo.toml").is_file()).map(|d| d.join("Cargo.toml")));
    }
    // Outer folders first, as a workspace covers what is in it.
    manifests.sort_by_key(|m| m.components().count());
    let mut covered = HashSet::new();
    let mut out = Vec::new();
    for manifest in manifests {
        if covered.contains(&manifest) {
            continue;
        }
        let dir = manifest.parent().unwrap_or(root).to_owned();
        let mut suite = Suite { runner: "cargo", dir: dir.clone(), ..Suite::default() };
        match project(&dir) {
            Ok(p) => {
                covered.extend(p.targets.iter().map(|t| t.manifest.clone()));
                // One file can be part of two programs; it is shown once.
                let mut seen = HashSet::new();
                suite.tests = p.known.into_iter().map(|k| k.test).filter(|t| only.is_none_or(|o| t.file.starts_with(o))).filter(|t| seen.insert((t.file.clone(), t.names.clone()))).collect();
            }
            Err(e) => suite.problem = Some(e),
        }
        if !suite.tests.is_empty() || suite.problem.is_some() {
            // A file is asked about on its own, but belongs to its workspace.
            if let (Some(_), Some(outer)) = (only, workspace(root, &dir)) {
                suite.dir = outer;
            }
            out.push(suite);
        }
    }
    out
}

/// The workspace folder that `dir` is a member of, if it isn't that itself.
fn workspace(root: &Path, dir: &Path) -> Option<PathBuf> {
    let outer = dir.ancestors().skip(1).take_while(|d| d.starts_with(root)).filter(|d| d.join("Cargo.toml").is_file());
    outer.filter(|d| metadata(d).is_ok_and(|m| packages(&m).any(|p| Path::new(p.get("manifest_path").as_str().unwrap_or("")) == dir.join("Cargo.toml")))).last().map(Path::to_owned)
}

fn metadata(dir: &Path) -> Result<Json, String> {
    let mut cmd = os::command(installed(&["cargo"])?);
    cmd.args(["metadata", "--no-deps", "--format-version", "1"]).current_dir(dir).env("CARGO_TERM_COLOR", "never");
    let (code, out, _) = look(&mut cmd, "")?;
    let json = out.lines().find(|l| l.starts_with('{'));
    match (code, json) {
        (Some(0), Some(json)) => {
            // cargo resolves links; Dewim's paths are those the user opened.
            let real = os::canonicalize(dir).map_err(|e| e.to_string())?;
            let native = |p: &Path| Json::from(p.to_string_lossy().replace('/', std::path::MAIN_SEPARATOR_STR)).to_string(); // as cargo writes them
            let (real, shown) = (native(&real), native(dir));
            let inner = |s: &str| s[1..s.len() - 1].to_owned();
            Json::parse(&if real == shown { json.to_owned() } else { json.replace(&inner(&real), &inner(&shown)) })
        }
        _ => Err(format!("cargo couldn't read this project:\n{}", tail(&out))),
    }
}

fn packages(metadata: &Json) -> impl Iterator<Item = &Json> {
    metadata.get("packages").as_arr().unwrap_or(&[]).iter()
}

fn project(dir: &Path) -> Result<Project, String> {
    let mut p = Project::default();
    for package in packages(&metadata(dir)?) {
        let manifest = PathBuf::from(package.get("manifest_path").as_str().unwrap_or(""));
        for t in package.get("targets").as_arr().unwrap_or(&[]) {
            let (Some(name), Some(source)) = (t.get("name").as_str(), t.get("src_path").as_str()) else { continue };
            let kind = t.get("kind").as_arr().and_then(|k| k.first()).and_then(Json::as_str).unwrap_or("");
            let select = match kind {
                _ if t.get("test").as_bool() != Some(true) => continue,
                "bin" | "test" | "example" | "bench" => vec![format!("--{kind}"), name.into()],
                "custom-build" => continue,
                _ => vec!["--lib".into()], // lib, rlib, proc-macro and so on
            };
            let source = PathBuf::from(source);
            p.targets.push(Target { manifest: manifest.clone(), select, name: name.replace('-', "_"), source: source.clone() });
            let folder = source.parent().unwrap_or(dir).to_owned();
            p.module(p.targets.len() - 1, &source, "", &folder, &mut HashSet::new());
        }
    }
    Ok(p)
}

impl Project {
    /// Read a module's file and those of its modules. `folder` is where they are.
    fn module(&mut self, target: usize, file: &Path, path: &str, folder: &Path, seen: &mut HashSet<PathBuf>) {
        if !seen.insert(file.to_owned()) {
            return;
        }
        let Some(text) = read(file) else { return };
        self.modules.push((target, path.to_owned(), file.to_owned()));
        for item in items(&text) {
            let inner = item.names.join("::");
            let path = [path, &inner].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("::");
            match item.kind {
                Kind::Module { at } => {
                    let name = item.names.last().cloned().unwrap_or_default();
                    let inside = item.names[..item.names.len() - 1].iter().fold(folder.to_owned(), |f, n| f.join(n));
                    let (file, below) = match at {
                        // Relative to the folder of this file, unless inside another module.
                        Some(at) => {
                            let from = if item.names.len() == 1 { file.parent().unwrap_or(folder).to_owned() } else { inside };
                            let file = tidy(&from.join(at));
                            let below = file.parent().unwrap_or(folder).to_owned();
                            (file, below)
                        }
                        None => {
                            let flat = inside.join(format!("{name}.rs"));
                            (if flat.is_file() { flat } else { inside.join(&name).join("mod.rs") }, inside.join(&name))
                        }
                    };
                    self.module(target, &file, &path, &below, seen);
                }
                Kind::Group => self.known.push(Known { test: Test { file: file.to_owned(), names: item.names, line: Some(item.line), group: true }, target, path, many: false }),
                Kind::Test { many } => self.known.push(Known { test: Test { file: file.to_owned(), names: item.names, line: Some(item.line), group: many }, target, path, many }),
            }
        }
        // Only groups with a test in them.
        let known = std::mem::take(&mut self.known);
        let holds = |k: &Known| k.many || !k.test.group || known.iter().any(|o| (o.many || !o.test.group) && o.target == k.target && o.test.file == k.test.file && o.test.names.starts_with(&k.test.names));
        let keep: Vec<bool> = known.iter().map(|k| k.target != target || k.test.file != file || holds(k)).collect();
        self.known = known.into_iter().zip(keep).filter(|(_, keep)| *keep).map(|(k, _)| k).collect();
    }

    /// The file and names of a test that ran as `path`, also for one that a macro made.
    fn place(&self, target: usize, path: &str) -> (PathBuf, Vec<String>) {
        let split = |rest: &str| rest.split("::").filter(|n| !n.is_empty()).map(str::to_owned).collect::<Vec<_>>();
        let under = |p: &str| if p.is_empty() { Some(path) } else { path.strip_prefix(p).filter(|r| r.is_empty() || r.starts_with("::")) };
        let mine = self.known.iter().filter(|k| k.target == target);
        if let Some((k, rest)) = mine.filter_map(|k| Some((k, under(&k.path)?))).max_by_key(|(k, _)| k.path.len()) {
            let mut names = k.test.names.clone();
            names.extend(split(rest));
            return (k.test.file.clone(), names);
        }
        let modules = self.modules.iter().filter(|m| m.0 == target);
        let best = modules.filter_map(|m| Some((m, under(&m.1)?))).max_by_key(|(m, _)| m.1.len());
        best.map_or((self.targets[target].source.clone(), split(path)), |(m, rest)| (m.2.clone(), split(rest)))
    }
}

enum Kind {
    /// `mod name;`, with the file from #[path].
    Module { at: Option<String> },
    /// `mod name { ... }`
    Group,
    Test { many: bool },
}

struct Item {
    names: Vec<String>,
    line: i64,
    kind: Kind,
}

/// The modules and tests of one source file, with the names of the modules around them.
fn items(text: &str) -> Vec<Item> {
    let code = mask(text, Language::Rust);
    let lines = Lines::new(text);
    let mut out = Vec::new();
    // What each open brace belongs to: a module's name, or something else.
    let mut open: Vec<Option<String>> = Vec::new();
    let mut attributes: Vec<Range> = Vec::new();
    let mut i = 0;
    let word_at = |i: usize| {
        let len = code[i..].iter().take_while(|c| is_word(**c)).count();
        &text[i..i + len]
    };
    let next = |mut i: usize| {
        while i < code.len() && code[i].is_ascii_whitespace() {
            i += 1;
        }
        i
    };
    while i < code.len() {
        match code[i] {
            b'#' if code.get(next(i + 1)) == Some(&b'[') => {
                let from = next(i + 1);
                let mut depth = 0;
                i = from;
                while i < code.len() {
                    match code[i] {
                        b'[' => depth += 1,
                        b']' => depth -= 1,
                        _ => {}
                    }
                    i += 1;
                    if depth == 0 {
                        break;
                    }
                }
                attributes.push((from + 1, i.saturating_sub(1).max(from + 1)));
            }
            b'{' => {
                open.push(None);
                attributes.clear();
                i += 1;
            }
            b'}' => {
                open.pop();
                attributes.clear();
                i += 1;
            }
            b';' => {
                attributes.clear();
                i += 1;
            }
            c if is_word(c) => {
                let word = word_at(i);
                let start = i;
                i += word.len();
                let outside = open.iter().all(Option::is_some);
                if !outside || (word != "mod" && word != "fn") {
                    continue;
                }
                let at = next(i);
                let raw = if code[at..].starts_with(b"r#") { 2 } else { 0 }; // r#type
                let name = format!("{}{}", &text[at..at + raw], word_at(at + raw));
                if name.len() == raw {
                    continue;
                }
                i = at + name.len();
                let mut names: Vec<String> = open.iter().flatten().cloned().collect();
                names.push(name.clone());
                let line = lines.of(start);
                if word == "fn" {
                    // The last part of its path: test for #[tokio::test(flavor = "x")].
                    let named: Vec<&str> = attributes.iter().map(|(from, to)| {
                        let head = text[*from..*to].split(['(', '=', '{']).next().unwrap_or("").trim();
                        head.rsplit("::").next().unwrap_or("").trim()
                    }).collect();
                    let many = named.iter().any(|n| MANY.contains(n));
                    if many || named.iter().any(|n| ONE.contains(n)) {
                        out.push(Item { names, line, kind: Kind::Test { many } });
                    }
                } else {
                    let end = next(i);
                    match code.get(end) {
                        Some(b'{') => {
                            out.push(Item { names, line, kind: Kind::Group });
                            open.push(Some(name));
                            i = end + 1;
                        }
                        Some(b';') => {
                            let at = attributes.iter().find_map(|(from, to)| {
                                let (key, value) = text[*from..*to].split_once('=')?;
                                (key.trim() == "path").then(|| value.trim().trim_matches('"').to_owned())
                            });
                            out.push(Item { names, line, kind: Kind::Module { at } });
                        }
                        _ => {}
                    }
                }
                attributes.clear();
            }
            _ => i += 1,
        }
    }
    out
}

type Range = (usize, usize);

// ---------- Running ----------

pub fn run(run: &Run, dir: &Path, wanted: Items) -> Result<(), String> {
    let cargo = installed(&["cargo"])?;
    let p = project(dir)?;
    let mut commands: Vec<Vec<String>> = Vec::new();
    let words = |list: &[&str]| list.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    match &wanted {
        None => commands.push(words(&["test", "--workspace", "--no-fail-fast"])),
        Some(items) => {
            let files = by_file(items);
            for (i, target) in p.targets.iter().enumerate() {
                let known: Vec<&Known> = p.known.iter().filter(|k| k.target == i && (k.many || !k.test.group)).collect();
                let mut paths: Vec<String> = Vec::new();
                let mut exact = true;
                for (file, names) in &files {
                    for k in known.iter().filter(|k| k.test.file == **file && chosen(names, &k.test.names)) {
                        paths.push(k.path.clone());
                        exact &= !k.many;
                    }
                    // Those that only showed up when they ran, below a test or a module.
                    for n in names.iter().filter(|n| !n.is_empty() && n[0] != DOCS && !known.iter().any(|k| k.test.file == **file && k.test.names.starts_with(n))) {
                        let modules = p.modules.iter().filter(|m| m.0 == i && m.2 == **file);
                        paths.extend(modules.map(|m| [m.1.clone(), n.join("::")].iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join("::")));
                        exact = false; // it may be a group
                    }
                }
                if paths.is_empty() {
                    continue;
                }
                let mut c = words(&["test", "--no-fail-fast", "--manifest-path"]);
                c.push(os::path_text(&target.manifest));
                c.extend(target.select.iter().cloned());
                // The system limits how long a command line may be.
                if paths.iter().map(|p| p.len() + 1).sum::<usize>() < if cfg!(windows) { 30_000 } else { 100_000 } {
                    c.push("--".into());
                    c.extend(exact.then(|| "--exact".into()));
                    c.extend(paths);
                }
                commands.push(c);
            }
            // cargo can't pick one of them, so all of the package run.
            let docs: HashSet<&PathBuf> = files.iter().filter(|(_, n)| n.iter().any(|n| n.first().is_some_and(|n| n == DOCS)))
                .filter_map(|(f, _)| p.modules.iter().find(|m| m.2 == **f)).map(|m| &p.targets[m.0].manifest).collect();
            for manifest in docs {
                let mut c = words(&["test", "--doc", "--manifest-path"]);
                c.push(os::path_text(manifest));
                commands.push(c);
            }
        }
    }
    for args in commands {
        let mut cmd = os::command(&cargo);
        cmd.args(&args).current_dir(dir).env("CARGO_TERM_COLOR", "never").env("CARGO_TERM_PROGRESS_WHEN", "never");
        run.show(&format!("$ cargo {}\n", args.join(" ")));
        let mut reader = Reader::new(&p, dir);
        let code = run.program(&mut cmd, "", true, |s| {
            if let Said::Line(line) = s {
                reader.line(line.trim_end_matches(['\n', '\r']), &mut |o| run.outcome(o));
            }
        })?;
        reader.end(&mut |o| run.outcome(o));
        if run.stopped.load(SeqCst) {
            break;
        }
        if let Some(crash) = reader.crash {
            return Err(crash);
        }
        if code != Some(0) && !reader.any {
            return Err(format!("cargo couldn't build or run the tests:\n{}", reader.why()));
        }
    }
    Ok(())
}

/// Reads what `cargo test` writes, line by line.
struct Reader<'a> {
    project: &'a Project,
    dir: &'a Path,
    /// The target whose tests run now, or None for documentation examples.
    target: Option<usize>,
    /// The package of the documentation examples.
    docs: Option<usize>,
    /// A test whose result is on a later line, because it wrote something itself.
    open: Option<String>,
    failed: HashSet<String>,
    /// The failed test whose own output is being read, and that output.
    detail: Option<(String, String)>,
    errors: Vec<String>,
    crash: Option<String>,
    any: bool,
}

impl<'a> Reader<'a> {
    fn new(project: &'a Project, dir: &'a Path) -> Self {
        Reader { project, dir, target: None, docs: None, open: None, failed: HashSet::new(), detail: None, errors: vec![], crash: None, any: false }
    }

    fn line(&mut self, line: &str, say: &mut dyn FnMut(Outcome)) {
        if let Some(rest) = line.strip_prefix("---- ").and_then(|l| l.strip_suffix(" ----")) {
            self.end(say);
            let name = rest.strip_suffix(" stdout").or(rest.strip_suffix(" stderr")).unwrap_or(rest);
            if self.failed.contains(name) {
                self.detail = Some((name.to_owned(), String::new()));
                return;
            }
        }
        if self.detail.is_some() {
            // The list of failed tests, or the sum of them, ends the last one's output.
            if line == "failures:" || line.starts_with("test result: ") {
                self.end(say);
            } else if let Some((_, text)) = &mut self.detail {
                if text.len() < 64 * 1024 {
                    *text += line;
                    text.push('\n');
                }
            }
            return;
        }
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("Running ").filter(|r| line.starts_with(' ') && r.ends_with(')')) {
            self.start(rest);
        } else if let Some(name) = trimmed.strip_prefix("Doc-tests ").filter(|_| line.starts_with(' ')) {
            let name = name.trim().replace('-', "_");
            self.target = None;
            self.docs = self.project.targets.iter().position(|t| t.name == name && t.select[0] == "--lib");
            self.failed.clear();
        } else if let Some(rest) = line.strip_prefix("test ").filter(|r| !r.starts_with("result: ")) {
            self.test(rest, say);
        } else if let Some(state) = result(line) {
            if let Some(name) = self.open.take() {
                self.done(&name, state, say);
            }
        } else if self.errors.len() < 200 && !line.starts_with("For more information about ") && (line.starts_with("error") || !self.errors.is_empty()) {
            self.errors.push(line.to_owned());
            if let Some(how) = trimmed.strip_prefix("process didn't exit successfully: ").and_then(|l| l.rsplit_once("` ")).map(|(_, how)| how) {
                // Windows has an error's number in place of a signal, as in "exit code: 0xc0000005, STATUS_ACCESS_VIOLATION".
                if how.contains("signal: ") || how.contains("exit code: 0xc") {
                    self.crash = Some(format!("The test program crashed {how}. Tests without a result didn't finish."));
                }
            }
        }
    }

    /// "unittests src/lib.rs (target/debug/deps/name-1a2b3c)"
    fn start(&mut self, rest: &str) {
        let Some((source, program)) = rest.trim_end_matches(')').rsplit_once(" (") else { return };
        let source = source.strip_prefix("unittests ").unwrap_or(source);
        let stem = Path::new(program).file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let name = stem.rsplit_once('-').map_or(&*stem, |(name, _)| name);
        let targets = &self.project.targets;
        let named = |t: &Target| t.name == name;
        let placed = |t: &Target| [t.manifest.parent().unwrap_or(self.dir), self.dir].iter().any(|d| tidy(&d.join(source)) == t.source);
        self.target = targets.iter().position(|t| named(t) && placed(t)).or(targets.iter().position(named)).or(targets.iter().position(placed));
        self.docs = None;
        self.open = None;
        self.failed.clear();
    }

    /// "a::b ... ok", or only "a::b ... " with the result to come.
    fn test(&mut self, rest: &str, say: &mut dyn FnMut(Outcome)) {
        let Some((name, after)) = rest.rsplit_once(" ... ").or(rest.strip_suffix(" ...").map(|n| (n, ""))) else { return };
        let name = [" - should panic", " - compile fail", " - compile"].iter().find_map(|s| name.strip_suffix(s)).unwrap_or(name);
        match result(after) {
            Some(state) => self.done(name, state, say),
            None => {
                // The test's own output comes after its name.
                let name = rest.split_once(" ... ").map_or(name, |(n, _)| n);
                self.open = Some(name.to_owned());
                self.say(name, "running", say);
            }
        }
    }

    fn done(&mut self, name: &str, state: &'static str, say: &mut dyn FnMut(Outcome)) {
        if state == "failed" {
            self.failed.insert(name.to_owned());
        }
        self.say(name, state, say);
    }

    fn say(&mut self, name: &str, state: &'static str, say: &mut dyn FnMut(Outcome)) {
        if let Some((file, names, line)) = self.place(name) {
            self.any = true;
            say(Outcome { file, names, line, state, ..Outcome::default() });
        }
    }

    fn place(&self, name: &str) -> Option<(PathBuf, Vec<String>, Option<i64>)> {
        if let Some(target) = self.target {
            let (file, names) = self.project.place(target, name);
            return Some((file, names, None));
        }
        // "src/lib.rs - add (line 3)"
        let (path, rest) = name.split_once(" - ")?;
        let line = rest.rsplit_once("(line ").and_then(|(_, n)| n.trim_end_matches(')').parse().ok());
        let package = self.docs.and_then(|t| self.project.targets[t].manifest.parent())?;
        Some((resolve(path, &[package, self.dir])?, vec![DOCS.into(), rest.to_owned()], line))
    }

    /// The end of a failed test's output: now it is known why it failed.
    fn end(&mut self, say: &mut dyn FnMut(Outcome)) {
        let Some((name, text)) = self.detail.take() else { return };
        let Some((file, names, line)) = self.place(&name) else { return };
        let package = self.target.or(self.docs).and_then(|t| self.project.targets[t].manifest.parent()).unwrap_or(self.dir);
        let (message, at) = panic(&text);
        let at = at.and_then(|(path, line)| Some((resolve(&path, &[package, self.dir])?, line)));
        say(Outcome { file, names, line, state: "failed", message, at, ..Outcome::default() });
    }

    /// Why nothing ran.
    fn why(&self) -> String {
        if self.errors.is_empty() { "The output says why.".into() } else { self.errors[..self.errors.len().min(12)].join("\n") }
    }
}

/// "ok", "FAILED", "ignored" or "ignored, reason", perhaps with a time.
fn result(text: &str) -> Option<&'static str> {
    let word = text.trim().split([' ', ',']).next()?;
    let rest = &text.trim()[word.len()..];
    let timed = rest.is_empty() || rest.starts_with(" <") || (rest.starts_with(" (") && rest.ends_with(')'));
    match word {
        "ok" if timed => Some("passed"),
        "FAILED" if timed => Some("failed"),
        "ignored" if timed || rest.starts_with(", ") => Some("skipped"),
        _ => None,
    }
}

/// The message and place of a panic, from the output of a test.
fn panic(text: &str) -> (String, Option<(String, i64)>) {
    let place = |p: &str| {
        let mut parts = p.trim_end_matches(':').rsplitn(3, ':');
        let (_, line, path) = (parts.next()?, parts.next()?.parse().ok()?, parts.next()?);
        Some((path.to_owned(), line))
    };
    let lines: Vec<&str> = text.lines().collect();
    let first = lines.iter().position(|l| l.starts_with("thread '") && l.contains("panicked at "));
    let Some((i, (_, after))) = first.and_then(|i| Some((i, lines[i].split_once("panicked at ")?))) else {
        return (text.trim().to_owned(), None); // it returned an error
    };
    let rest = lines[i + 1..].iter().take_while(|l| !l.starts_with("note: ") && !l.starts_with("stack backtrace:") && !l.starts_with("thread '"));
    let mut message = rest.copied().collect::<Vec<_>>().join("\n").trim().to_owned();
    // Before Rust 1.73: panicked at 'message', src/lib.rs:3:5
    let at = match after.strip_prefix('\'').and_then(|a| a.rsplit_once("', ")) {
        Some((old, at)) => {
            message = format!("{old}\n{message}").trim().to_owned();
            place(at)
        }
        None => place(after),
    };
    (message, at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<String> {
        items(text).iter().map(|i| format!("{}{}:{}", match &i.kind {
            Kind::Module { at } => format!("mod{} ", at.as_deref().map(|a| format!("<{a}>")).unwrap_or_default()),
            Kind::Group => "group ".into(),
            Kind::Test { many } => if *many { "many ".into() } else { String::new() },
        }, i.names.join("::"), i.line)).collect()
    }

    #[test]
    fn reads_tests_and_modules() {
        let text = r##"mod one; pub(crate) mod two;
#[path = "a b.rs"] mod three;
// #[test] fn no() {}
const S: &str = "#[test] fn no() {}"; const R: &str = r#" mod no { "# ;
#[test] fn first() { fn inner() {} let c = '{'; mod x { #[test] fn never_seen() {} } }
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[should_panic(expected = "a ] b")]
    fn quoted<'a>() {}
    #[tokio::test(flavor = "multi_thread")]
    async fn later() {}
    #[rstest]
    #[case(1)]
    fn cases(#[case] n: i32) {}
    #[derive(Debug)] struct A { b: i32 }
    impl A { #[test] fn method() {} }
    macro_rules! m { () => { #[test] fn no() {} } }
    mod r#in { #[test] fn é() {} }
    #[inline] fn helper() {}
}
#[test_log::test] fn last() {}"##;
        assert_eq!(found(text), ["mod one:1", "mod two:1", "mod<a b.rs> three:2", "first:5", "group tests:7", "tests::quoted:11", "tests::later:13",
            "many tests::cases:16", "group tests::r#in:20", "tests::r#in::é:20", "last:23"]);
        for broken in ["#[", "mod", "fn", "mod a", "#[test] fn", "}}}", "#[test]", "mod a {", "#", ""] {
            items(broken);
        }
    }

    #[test]
    fn reads_results() {
        assert_eq!(result("ok"), Some("passed"));
        assert_eq!(result("ok <0.001s>"), Some("passed"));
        assert_eq!(result("ignored, needs a network"), Some("skipped"));
        assert_eq!(result("ok then"), None);
        assert_eq!(panic("\nthread 'a' (12) panicked at src/a b.rs:10:9:\nassertion failed\n  left: 1\nnote: run with\n"), ("assertion failed\n  left: 1".into(), Some(("src/a b.rs".into(), 10))));
        assert_eq!(panic("thread 'a' panicked at 'it's, bad', src/lib.rs:3:5\nnote: x\n"), ("it's, bad".into(), Some(("src/lib.rs".into(), 3))));
        assert_eq!(panic("Error: ParseIntError { kind: Empty }\n"), ("Error: ParseIntError { kind: Empty }".into(), None));
    }
}
