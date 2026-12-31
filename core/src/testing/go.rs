//! Go: tests are read from the *_test.go files, and run with `go test -json`.

use crate::os;
use super::source::{mask, Language, Lines};
use super::*;
use crate::run::program as installed;

fn module(root: &Path, file: &Path) -> Option<PathBuf> {
    above(root, file, |d| d.join("go.mod").is_file())
}

/// Functions that `go test` runs. gofmt puts them at the start of a line.
fn tests(file: &Path) -> Vec<Test> {
    let Some(text) = read(file) else { return vec![] };
    let code = mask(&text, Language::Go);
    let lines = Lines::new(&text);
    let mut out = Vec::new();
    let mut at = 0;
    for line in code.split_inclusive(|b| *b == b'\n') {
        let start = at;
        at += line.len();
        // The mask keeps every byte's place, so the name can come from the text.
        let Some(rest) = line.starts_with(b"func ").then(|| &text[start + 5..at]) else { continue };
        let Some((name, _)) = rest.split_once('(') else { continue };
        let name = name.trim();
        let kind = ["Test", "Fuzz", "Example"].iter().find(|k| name.strip_prefix(**k).is_some_and(|n| !n.starts_with(char::is_lowercase)));
        let runs = match kind {
            None => false,
            // An example without this comment is only compiled.
            Some(&"Example") => {
                let end = code[at..].windows(2).position(|w| w == b"\n}").map_or(text.len(), |e| at + e);
                let body = text[start..end].to_lowercase();
                body.contains("// output:") || body.contains("// unordered output:")
            }
            Some(_) => name != "TestMain",
        };
        if runs {
            out.push(Test { file: file.to_owned(), names: vec![name.to_owned()], line: Some(lines.of(start)), group: false });
        }
    }
    out
}

pub fn find(root: &Path, files: &[PathBuf], _: Option<&Path>) -> Vec<Suite> {
    let mut modules: BTreeMap<PathBuf, Vec<Test>> = BTreeMap::new();
    for file in files.iter().filter(|f| f.to_string_lossy().ends_with("_test.go")) {
        if let Some(dir) = module(root, file) {
            modules.entry(dir).or_default().extend(tests(file));
        }
    }
    modules.into_iter().map(|(dir, tests)| Suite { runner: "go", dir, tests, ..Suite::default() }).collect()
}

/// A name for -run, which takes a regular expression for each level.
fn pattern(names: &[String]) -> String {
    names.iter().map(|n| {
        let mut out = String::from("^");
        for c in n.chars() {
            if r"\.+*?()|[]{}^$".contains(c) {
                out.push('\\');
            }
            out.push(c);
        }
        out + "$"
    }).collect::<Vec<_>>().join("/")
}

pub fn run(run: &Run, dir: &Path, items: Items) -> Result<(), String> {
    let go = installed(&["go"])?;
    let name = read(&dir.join("go.mod")).unwrap_or_default().lines().find_map(|l| Some(l.trim().strip_prefix("module ")?.split("//").next()?.trim().trim_matches('"').to_owned()));
    let all: Vec<Test> = walk(dir).iter().filter(|f| f.to_string_lossy().ends_with("_test.go") && module(dir, f).is_some_and(|m| m == dir)).flat_map(|f| tests(f)).collect();
    let mut packages: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (file, names) in items.iter().flatten() {
        let folder = file.parent().and_then(|d| d.strip_prefix(dir).ok()).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
        let list = packages.entry(if folder.is_empty() { ".".into() } else { format!("./{folder}") }).or_default();
        if names.is_empty() {
            list.extend(all.iter().filter(|t| t.file == *file).map(|t| pattern(&t.names)));
        } else {
            list.push(pattern(names));
        }
    }
    let commands: Vec<Vec<String>> = match &items {
        None => vec![vec!["./...".into()]],
        Some(_) => packages.into_iter().map(|(package, names)| vec!["-run".into(), names.join("|"), package]).collect(),
    };
    let mut reader = Reader { dir, module: name.unwrap_or_default(), all: &all, output: BTreeMap::new(), errors: BTreeMap::new() };
    for args in commands {
        if run.stopped.load(SeqCst) {
            break;
        }
        let mut any = false;
        let mut loose = String::new();
        run.show(&format!("$ go test -json {}\n", args.join(" ")));
        let mut cmd = os::command(&go);
        // -count=1: run them now, instead of showing what an earlier run found.
        cmd.args(["test", "-json", "-count=1"]).args(&args).current_dir(dir);
        let code = run.program(&mut cmd, "", false, |s| {
            let Said::Line(line) = s else { return };
            match Json::parse(&line).ok().filter(|e| e.get("Action").as_str().is_some()) {
                Some(event) => {
                    run.show(event.get("Output").as_str().unwrap_or(""));
                    any |= reader.event(&event, &mut |o| run.outcome(o));
                }
                None => {
                    run.show(&line);
                    loose += &line;
                }
            }
        })?;
        if code != Some(0) && !any && !run.stopped.load(SeqCst) {
            return Err(format!("go couldn't build or run the tests:\n{}", if loose.is_empty() { "The output says why.".into() } else { tail(&loose) }));
        }
    }
    Ok(())
}

/// Reads the events of `go test -json`.
struct Reader<'a> {
    dir: &'a Path,
    module: String,
    all: &'a [Test],
    /// What each running test wrote, by package and test.
    output: BTreeMap<(String, String), String>,
    /// What the compiler says about each package.
    errors: BTreeMap<String, String>,
}

impl Reader<'_> {
    fn folder(&self, package: &str) -> PathBuf {
        let rest = package.strip_prefix(&self.module).unwrap_or("").trim_start_matches('/');
        if rest.is_empty() { self.dir.to_owned() } else { self.dir.join(rest) }
    }

    /// True when it says something about a test.
    fn event(&mut self, e: &Json, say: &mut dyn FnMut(Outcome)) -> bool {
        let text = |k: &str| e.get(k).as_str().unwrap_or("").to_owned();
        let action = text("Action");
        // Compiling a package's tests: "example.com/a [example.com/a.test]"
        let built = text("ImportPath").split(' ').next().unwrap_or("").trim_end_matches(".test").trim_end_matches("_test").to_owned();
        if action == "build-output" {
            self.errors.entry(built).or_default().push_str(&text("Output"));
            return false;
        }
        let (package, test) = (text("Package"), text("Test"));
        let folder = self.folder(&package);
        if test.is_empty() {
            let mine = || self.all.iter().filter(|t| t.file.parent() == Some(&folder));
            if action == "output" {
                self.output.entry((package, test)).or_default().push_str(&text("Output"));
            } else if action == "fail" {
                // The package failed as a whole: it didn't compile, or it ended before its tests could.
                let own = self.output.remove(&(package.clone(), String::new())).unwrap_or_default();
                let whole = self.errors.remove(&text("FailedBuild").split(' ').next().unwrap_or("").trim_end_matches(".test").to_owned())
                    .or_else(|| self.errors.remove(&package)).or_else(|| (own.contains("panic: ") || own.contains("[build failed]") || own.contains("[setup failed]")).then_some(own));
                let left: Vec<String> = self.output.keys().filter(|(p, t)| *p == package && !t.is_empty()).map(|(_, t)| t.clone()).collect();
                if let Some(why) = whole {
                    let at = place(&why, &[&folder, self.dir]);
                    let lines: Vec<&str> = why.lines().filter(|l| !l.starts_with('#') && !l.starts_with("FAIL")).collect();
                    let files: std::collections::BTreeSet<&PathBuf> = mine().map(|t| &t.file).collect();
                    // The file with the mistake, or all of them when it is elsewhere.
                    let blamed: Vec<_> = files.iter().filter(|f| at.as_ref().is_none_or(|(p, _)| !files.contains(p) || p == **f)).collect();
                    for file in blamed {
                        say(Outcome { file: file.to_path_buf(), state: "failed", message: lines.join("\n"), at: at.clone(), ..Outcome::default() });
                    }
                    return true;
                }
                for t in left {
                    self.output.remove(&(package.clone(), t));
                }
            }
            return false;
        }
        let key = (package, test.clone());
        let state = match action.as_str() {
            "output" => {
                let own = self.output.entry(key).or_default();
                if own.len() < 64 * 1024 {
                    *own += &text("Output");
                }
                return true;
            }
            "run" => "running",
            "pass" => "passed",
            "fail" => "failed",
            "skip" => "skipped",
            _ => return true,
        };
        let names: Vec<String> = test.split('/').map(str::to_owned).collect();
        let known = self.all.iter().find(|t| t.names[0] == names[0] && t.file.parent() == Some(&folder));
        let Some(file) = known.map(|t| t.file.clone()) else { return true };
        let own = if matches!(state, "failed" | "skipped") { self.output.remove(&key).unwrap_or_default() } else { String::new() };
        if state == "passed" {
            self.output.remove(&key);
        }
        let noise = ["=== ", "--- ", "FAIL", "PASS", "exit status"];
        // A panic goes on with the stack of every goroutine.
        let message: Vec<&str> = own.lines().take_while(|l| !l.starts_with("goroutine ")).map(str::trim).filter(|l| !l.is_empty() && !noise.iter().any(|n| l.starts_with(n))).collect();
        let ms = e.get("Elapsed").as_f64().filter(|s| *s > 0.0).map(|s| s * 1000.0); // in steps of 10 ms
        say(Outcome { file, names, line: None, state, ms, message: message.join("\n"), at: place(&own, &[&folder]).filter(|_| state == "failed") });
        true
    }
}

/// The first place in the given folders that some output names: "a_test.go:12: ..."
/// from a test or the compiler, or "\t/path/a_test.go:12 +0x1d" from a panic.
fn place(output: &str, folders: &[&Path]) -> Option<(PathBuf, i64)> {
    output.lines().find_map(|line| {
        let (file, rest) = line.trim().split_once(".go:")?;
        let number: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let file = format!("{file}.go");
        // Links are resolved in what a panic says.
        let inside = |d: &&Path| match Path::new(&file).is_absolute() {
            true => Path::new(&file).strip_prefix(os::canonicalize(d).ok()?).ok().map(|rest| d.join(rest)),
            false => resolve(&file, &[d]),
        };
        Some((folders.iter().find_map(inside)?, number.parse().ok()?))
    })
}
