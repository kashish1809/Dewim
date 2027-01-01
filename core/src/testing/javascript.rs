//! JavaScript and TypeScript: Node's own test runner, Vitest or Jest, as the project
//! uses. Tests are read from the source, so that listing them runs nothing.

use crate::os;
use super::source::{is_word, mask, Language, Lines};
use super::*;
use crate::run::program as installed;
use std::collections::HashMap;

const REPORTER: &str = include_str!("node_reporter.mjs");
const EXTENSIONS: [&str; 8] = ["js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx"];

/// A test in the source.
#[derive(Clone, Debug, PartialEq)]
struct Found {
    /// Different from those of every other test in the file.
    names: Vec<String>,
    /// Its own name as written.
    title: String,
    line: i64,
    group: bool,
    /// The name has a value in it that is only known when it runs, as in `adds ${n}`.
    many: bool,
}

/// Which tool runs a file, if it is a test at all.
fn runner(root: &Path, file: &Path, text: &str) -> Option<&'static str> {
    let has = |module: &str| ["\"", "'"].iter().any(|q| text.contains(&format!("{q}{module}{q}")));
    if has("node:test") {
        return Some("node");
    }
    if has("vitest") {
        return Some("vitest");
    }
    let name = file.file_name()?.to_string_lossy();
    let folder = |name: &str| file.strip_prefix(root).is_ok_and(|p| p.iter().any(|d| d == name));
    if has("@jest/globals") {
        return Some("jest");
    }
    if !name.contains(".test.") && !name.contains(".spec.") && !folder("__tests__") {
        return None;
    }
    // Neither has to be imported: the project says which one it uses.
    file.ancestors().skip(1).take_while(|d| d.starts_with(root)).find_map(|d| {
        let package = Json::parse(&read(&d.join("package.json"))?).ok()?;
        let uses = |tool: &str| ["devDependencies", "dependencies"].iter().any(|k| !package.get(k).get(tool).is_null()) || package.get("scripts").get("test").as_str().is_some_and(|s| s.split_whitespace().any(|w| w == tool));
        ["vitest", "jest"].into_iter().find(|t| uses(t))
    })
}

fn is_script(file: &Path) -> bool {
    file.extension().is_some_and(|e| EXTENSIONS.iter().any(|x| e == *x)) && !file.to_string_lossy().ends_with(".d.ts")
}

/// The folder a tool runs in: that of the nearest package.json.
fn project(root: &Path, file: &Path) -> PathBuf {
    above(root, file, |d| d.join("package.json").is_file()).unwrap_or(root.to_owned())
}

/// Files that can hold tests, by project and runner.
fn suites(root: &Path, files: &[PathBuf]) -> BTreeMap<(PathBuf, &'static str), Vec<(PathBuf, Vec<Found>)>> {
    let mut out: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for file in files.iter().filter(|f| is_script(f)) {
        let Some(text) = read(file).filter(|t| t.contains("test") || t.contains("it") || t.contains("describe")) else { continue };
        let Some(runner) = runner(root, file, &text) else { continue };
        let found = tests(&text);
        if !found.is_empty() {
            out.entry((project(root, file), runner)).or_default().push((file.clone(), found));
        }
    }
    out
}

pub fn find(root: &Path, files: &[PathBuf], _: Option<&Path>) -> Vec<Suite> {
    suites(root, files).into_iter().map(|((dir, runner), files)| Suite {
        runner,
        dir,
        tests: files.into_iter().flat_map(|(file, found)| found.into_iter().map(move |t| Test { file: file.clone(), names: t.names, line: Some(t.line), group: t.group || t.many })).collect(),
        ..Suite::default()
    }).collect()
}

/// Calls of test(), it(), describe() and their kind, with the groups around them.
fn tests(text: &str) -> Vec<Found> {
    let code = mask(text, Language::JavaScript);
    let lines = Lines::new(text);
    let mut out: Vec<Found> = Vec::new();
    // Open brackets, with the names of the test whose arguments are inside.
    let mut open: Vec<Option<Vec<String>>> = Vec::new();
    let mut i = 0;
    let space = |mut i: usize| {
        while i < code.len() && code[i].is_ascii_whitespace() {
            i += 1;
        }
        i
    };
    let word = |i: usize| i + code[i.min(code.len())..].iter().take_while(|c| is_word(**c)).count();
    // Past a bracket and what is in it, or a template.
    let past = |start: usize| {
        if code.get(start) == Some(&b'`') {
            return (start + 1..code.len()).find(|i| code[*i] == b'`').map_or(code.len(), |i| i + 1);
        }
        let mut depth = 0;
        for (i, c) in code.iter().enumerate().skip(start) {
            match c {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                _ => {}
            }
            if depth <= 0 {
                return i + 1;
            }
        }
        code.len()
    };
    while i < code.len() {
        match code[i] {
            b'(' | b'[' | b'{' => {
                open.push(None);
                i += 1;
            }
            b')' | b']' | b'}' => {
                open.pop();
                i += 1;
            }
            c if is_word(c) => {
                let start = i;
                i = word(i);
                let name = &text[start..i];
                let before = code[..start].trim_ascii_end();
                let inside = open.iter().flatten().last().cloned();
                if before.last() == Some(&b'.') {
                    // Only a test inside a test, as in t.test("part", ...).
                    let from = before[..before.len() - 1].iter().rposition(|c| !is_word(*c)).map_or(0, |p| p + 1);
                    if name != "test" || inside.is_none() || !["t", "ctx", "context"].contains(&&text[from..before.len() - 1]) {
                        continue;
                    }
                }
                let group = matches!(name, "describe" | "suite" | "fdescribe" | "xdescribe");
                if !group && !matches!(name, "test" | "it" | "fit" | "xit" | "xtest") {
                    continue;
                }
                // .only, .skip, .each([...]), .each`...`, .skipIf(x) and so on.
                let mut many = false;
                let mut at = space(i);
                while code.get(at) == Some(&b'.') {
                    let from = space(at + 1);
                    let to = word(from);
                    at = space(to);
                    let option = &text[from..to];
                    let table = matches!(option, "each" | "for");
                    many |= table;
                    if (table || option.ends_with("If")) && matches!(code.get(at), Some(b'(' | b'`')) {
                        at = space(past(at));
                    }
                }
                if code.get(at) != Some(&b'(') {
                    continue;
                }
                let first = space(at + 1);
                let Some((title, open_name)) = title(text, &code, first) else { continue };
                many |= open_name;
                let above = inside.unwrap_or_default();
                let mut names = above.clone();
                names.push(title.clone());
                // Two groups with one name are shown as one; two tests are not.
                let mut n = 1;
                while !group && out.iter().any(|t| t.names == names) {
                    n += 1;
                    *names.last_mut().unwrap() = format!("{title} ({n})");
                }
                if !out.iter().any(|t| t.names == names) {
                    out.push(Found { names: names.clone(), title, line: lines.of(start), group, many });
                }
                open.push(Some(names));
                i = at + 1;
            }
            _ => i += 1,
        }
    }
    // A test with parts is a group too.
    let above: Vec<Vec<String>> = out.iter().map(|t| t.names[..t.names.len() - 1].to_vec()).collect();
    for t in &mut out {
        t.group |= above.contains(&t.names);
    }
    // A describe() without a test in it isn't one of a test tool.
    let holds = |t: &Found| !matches!(t.group, true) || t.many || out.iter().any(|o| !o.group && o.names.starts_with(&t.names));
    let keep: Vec<bool> = out.iter().map(holds).collect();
    out.into_iter().zip(keep).filter(|(_, k)| *k).map(|(t, _)| t).collect()
}

/// The first argument of test(), and whether it depends on values. None when there is none.
fn title(text: &str, code: &[u8], start: usize) -> Option<(String, bool)> {
    let quote = *code.get(start)?;
    if quote == b'"' || quote == b'\'' || quote == b'`' {
        // The mask blanked what is inside, so this is the end.
        let end = (start + 1..code.len()).find(|i| code[*i] == quote)?;
        let raw = &text[start + 1..end];
        let mut out = String::new();
        let mut chars = raw.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('\n') | None => {}
                    Some(c) => out.push(c),
                },
                c => out.push(c),
            }
        }
        return Some((out, quote == b'`' && raw.contains("${")));
    }
    // describe(Button, ...) or test(name, ...): shown as written.
    let end = start + code[start..].iter().take_while(|c| is_word(**c) || **c == b'.').count();
    (end > start && code.get(end) == Some(&b',')).then(|| (format!("${{{}}}", &text[start..end]), true))
}

// ---------- Names with values ----------

/// A regular expression for one part of a name. `many` leaves room for values.
fn pattern(title: &str, many: bool) -> String {
    let mut out = String::new();
    let chars: Vec<char> = title.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied().unwrap_or(' ');
        if many && c == '$' && next == '{' {
            i = chars[i..].iter().position(|c| *c == '}').map_or(chars.len(), |e| i + e + 1);
            out += "[^]*";
        } else if many && c == '%' && next == '%' {
            i += 2;
            out.push('%');
        } else if many && ((c == '%' && next.is_ascii_alphabetic() || c == '%' && next == '#') || (c == '$' && (next.is_alphanumeric() || next == '_' || next == '#'))) {
            i += 2;
            while c == '$' && chars.get(i).is_some_and(|c| c.is_alphanumeric() || "_.".contains(*c)) {
                i += 1;
            }
            out += "[^]*";
        } else {
            if r"\^$.*+?()[]{}|/".contains(c) {
                out.push('\\');
            }
            out.push(c);
            i += 1;
        }
    }
    out
}

/// Whether a name can have come from `title` with its values filled in.
fn fits(title: &str, name: &str) -> bool {
    let pattern = pattern(title, true);
    let mut parts = pattern.split("[^]*").map(|p| p.replace('\\', ""));
    let Some(mut rest) = name.strip_prefix(&*parts.next().unwrap_or_default()) else { return false };
    let parts: Vec<String> = parts.collect();
    let Some((last, middle)) = parts.split_last() else { return rest.is_empty() };
    for part in middle {
        match rest.find(&**part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(&**last)
}

/// Where a test that ran belongs in the list: below the entry its name was made from,
/// or as itself. `count` says how often this name came up before in this file.
fn place(found: &[Found], names: &[String], line: Option<i64>, count: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // The same without the names that values were filled in to, as in the source.
    let mut source: Vec<String> = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let last = i + 1 == names.len();
        let here: Vec<&Found> = found.iter().filter(|t| t.names.len() == source.len() + 1 && t.names.starts_with(&source)).collect();
        let on_line = |t: &&&Found| last && line == Some(t.line);
        let same: Vec<&Found> = here.iter().filter(|t| !t.many && t.title == *name).copied().collect();
        let known = same.iter().find(on_line).or(same.get(if last { count } else { 0 })).or(same.last());
        let made: Vec<&Found> = here.iter().filter(|t| t.many && fits(&t.title, name)).copied().collect();
        let from = made.iter().find(on_line).or(made.iter().find(|t| t.group != last));
        if let Some(t) = known.or(from) {
            source = t.names.clone();
            out.extend(t.names.last().cloned());
        } else {
            source.push(name.clone());
        }
        if known.is_none() {
            out.push(name.clone());
        }
    }
    out
}

/// The regular expression that picks a test, or a group of them, by its full name. Jest, and
/// Vitest before 4, join the names in it with a space; Vitest since 4 with " > ".
fn full_pattern(found: &[Found], names: &[String], runner: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut source: Vec<String> = Vec::new();
    let mut group = false;
    let mut names = names.iter().peekable();
    while let Some(name) = names.next() {
        source.push(name.clone());
        let known = |names: &[String]| found.iter().find(|t| t.names == names);
        let t = known(&source);
        group = t.is_none_or(|t| t.group);
        parts.push(match t {
            // The next name says which one of them, unless it is of the source too.
            Some(t) if t.many => match names.next_if(|next| known(&[&source[..], &[next.to_string()]].concat()).is_none()) {
                Some(next) => pattern(next, false),
                None => pattern(&t.title, true),
            },
            Some(t) => pattern(&t.title, false),
            None => pattern(name, false),
        });
    }
    let between = if runner == "vitest" { "( > | )" } else { " " };
    format!("^{}{}", parts.join(between), if group { "( |$)" } else { "$" })
}

// ---------- Running ----------

pub fn run(run: &Run, root: &Path, runner: &str, dir: &Path, items: Items) -> Result<(), String> {
    let found: BTreeMap<PathBuf, Vec<Found>> = match &items {
        None => suites(root, &walk(dir)).remove(&(dir.to_owned(), kind(runner))).unwrap_or_default().into_iter().collect(),
        Some(items) => by_file(items).keys().filter_map(|f| Some((f.to_path_buf(), tests(&read(f)?)))).collect(),
    };
    if found.is_empty() {
        return Ok(());
    }
    // One pattern goes for all files of a command, so files with a choice of tests run alone.
    let mut whole: Vec<PathBuf> = Vec::new();
    let mut commands: Vec<(Vec<PathBuf>, Vec<&[String]>)> = Vec::new();
    match &items {
        None => whole.extend(found.keys().cloned()),
        Some(items) => for (file, names) in by_file(items).into_iter().filter(|(f, _)| found.contains_key(*f)) {
            if names.iter().any(|n| n.is_empty()) {
                whole.push(file.to_owned());
            } else {
                commands.push((vec![file.to_owned()], names));
            }
        }
    }
    for files in runs(whole, runner).into_iter().rev() {
        commands.insert(0, (files, vec![]));
    }
    for (files, names) in commands {
        if run.stopped.load(SeqCst) {
            break;
        }
        let patterns: Vec<String> = names.iter().map(|n| full_pattern(&found[&files[0]], n, runner)).collect();
        let only = (!names.is_empty()).then(|| patterns.join("|"));
        match runner {
            "node" => node(run, dir, &files, only.as_deref(), &found)?,
            _ => other(run, root, runner, dir, &files, only.as_deref(), &names, &found)?,
        }
    }
    Ok(())
}

/// Files that fit in one command line together. On Windows many files take more than one run:
/// a command line has 32,767 characters there, and 8,191 for a script such as vitest.cmd.
fn runs(files: Vec<PathBuf>, runner: &str) -> Vec<Vec<PathBuf>> {
    let room = if !cfg!(windows) { usize::MAX } else if runner == "node" { 24_000 } else { 6_000 };
    let mut out: Vec<Vec<PathBuf>> = Vec::new();
    let mut left = 0;
    for file in files {
        let size = file.as_os_str().len() + 3; // a space and quotes
        if out.is_empty() || left < size {
            out.push(vec![]);
            left = room;
        }
        left = left.saturating_sub(size);
        out.last_mut().unwrap().push(file);
    }
    out
}

fn kind(runner: &str) -> &'static str {
    ["node", "vitest", "jest"].into_iter().find(|k| *k == runner).unwrap_or("node")
}

/// The options that the project's own test script gives to Node, such as --import tsx.
fn node_options(dir: &Path) -> Vec<String> {
    let package = read(&dir.join("package.json")).and_then(|t| Json::parse(&t).ok()).unwrap_or(Json::Null);
    let words: Vec<&str> = package.get("scripts").get("test").as_str().unwrap_or("").split_whitespace().collect();
    let Some(at) = words.iter().position(|w| *w == "node").filter(|_| words.contains(&"--test")) else { return vec![] };
    let mut out = Vec::new();
    let mut rest = words[at + 1..].iter();
    while let Some(word) = rest.next() {
        let unquoted = word.trim_matches(['"', '\'']).to_owned();
        if ["--import", "--require", "-r", "--loader", "--conditions", "-C", "--env-file"].contains(word) {
            out.push(unquoted);
            out.extend(rest.next().map(|w| w.trim_matches(['"', '\'']).to_owned()));
        } else if ["--import=", "--require=", "--loader=", "--conditions=", "--env-file=", "--experimental-"].iter().any(|o| word.starts_with(o)) && !word.contains("coverage") {
            out.push(unquoted);
        }
    }
    out
}

/// Node takes file names as patterns, so that [id].test.js would match nothing.
fn literal(path: &Path) -> String {
    os::path_text(path).chars().map(|c| if "[]*?{}".contains(c) { format!("[{c}]") } else { c.to_string() }).collect()
}

fn node(run: &Run, dir: &Path, files: &[PathBuf], only: Option<&str>, found: &BTreeMap<PathBuf, Vec<Found>>) -> Result<(), String> {
    let mut cmd = os::command(installed(&["node"])?);
    let url = format!("data:text/javascript;base64,{}", files::base64(REPORTER.as_bytes()));
    cmd.args(node_options(dir)).arg("--test").current_dir(dir);
    cmd.args(["--test-reporter=spec", "--test-reporter-destination=stdout", &format!("--test-reporter={url}"), "--test-reporter-destination=stderr"]);
    if let Some(only) = only {
        // Between slashes, it is taken as it is.
        cmd.arg(format!("--test-name-pattern=/{only}/"));
    }
    cmd.args(files.iter().map(|f| literal(f)));
    let real = os::canonicalize(dir).unwrap_or(dir.to_owned());
    let mut counts = HashMap::new();
    let mut any = false;
    let mut last = String::new();
    let code = run.program(&mut cmd, "", true, |s| match s {
        Said::Line(l) => {
            if last.len() < 64 * 1024 {
                last += &l;
            }
        }
        Said::Note(n) => {
            let file = PathBuf::from(n.get("file").as_str().unwrap_or(""));
            let file = file.strip_prefix(&real).map(|r| dir.join(r)).unwrap_or(file);
            let names: Vec<String> = n.get("names").as_arr().unwrap_or(&[]).iter().filter_map(|n| n.as_str().map(str::to_owned)).collect();
            let Some(state) = state(n.get("state").as_str()) else { return };
            any = true;
            let line = n.get("line").as_i64();
            let list = found.get(&file).map_or(&[][..], |f| f);
            let count = seen(&mut counts, &file, &names, state);
            let stack = n.get("stack").as_str().unwrap_or("");
            let text = n.get("message").as_str().unwrap_or("");
            run.outcome(Outcome {
                names: place(list, &names, line, count), line, state, ms: n.get("ms").as_f64(),
                message: if names.is_empty() { load_error(text) } else { text.into() },
                at: stack_place(stack, &file, &real, dir), file,
            });
        }
    })?;
    if code != Some(0) && !any && !run.stopped.load(SeqCst) {
        return Err(format!("Node couldn't run the tests:\n{}", tail(&last)));
    }
    Ok(())
}

/// How often a name has ended before in its file, for tests that share one.
fn seen(counts: &mut HashMap<(PathBuf, Vec<String>), usize>, file: &Path, names: &[String], state: &str) -> usize {
    let count = counts.entry((file.to_owned(), names.to_owned())).or_default();
    let before = *count;
    if state != "running" {
        *count += 1;
    }
    before
}

/// The part of what Node wrote that says why a file didn't load.
fn load_error(text: &str) -> String {
    let line = text.lines().find(|l| l.split(':').next().is_some_and(|w| w.contains("Error") && !w.contains("throw") && !w.starts_with(' ')));
    line.map_or_else(|| tail(text), str::to_owned)
}

/// The first line of a stack trace that is in the test's own file, or else in the project.
fn stack_place(stack: &str, file: &Path, real: &Path, dir: &Path) -> Option<(PathBuf, i64)> {
    let places: Vec<(PathBuf, i64)> = stack.lines().filter_map(|l| {
        let l = l.trim().trim_end_matches(')');
        let l = l.rsplit_once('(').map_or(l, |(_, p)| p).trim_start_matches("at ").trim_start_matches("async ");
        let l = l.strip_prefix(if cfg!(windows) { "file:///" } else { "file://" }).unwrap_or(l);
        // path:line:column, or path:line above a syntax error
        let mut parts = l.rsplitn(3, ':');
        let (last, middle, first) = (parts.next()?, parts.next()?, parts.next());
        let (path, line) = match first {
            Some(path) if middle.parse::<i64>().is_ok() => (path.to_owned(), middle.parse().ok()?),
            _ => (l[..l.len() - last.len() - 1].to_owned(), last.parse().ok()?),
        };
        let path = PathBuf::from(percent(&path));
        let path = path.strip_prefix(real).map(|r| dir.join(r)).unwrap_or(path);
        (path.starts_with(dir) && !path.iter().any(|p| p == "node_modules")).then_some((path, line))
    }).collect();
    places.iter().find(|(p, _)| p == file).or(places.first()).cloned()
}

/// Undoes the %20 of a file:// address.
fn percent(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let code = (b[i] == b'%').then(|| text.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(code.unwrap_or(b[i]));
        i += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Vitest and Jest write the same kind of report when they are done.
fn other(run: &Run, root: &Path, runner: &str, dir: &Path, files: &[PathBuf], only: Option<&str>, names: &[&[String]], found: &BTreeMap<PathBuf, Vec<Found>>) -> Result<(), String> {
    // On Windows the one without an ending is a script for sh.
    let installed = |bin: PathBuf| if cfg!(windows) { os::find_in(runner, &[bin]) } else { Some(bin.join(runner)).filter(|p| p.is_file()) };
    let program = dir.ancestors().take_while(|d| d.starts_with(root)).find_map(|d| installed(d.join("node_modules/.bin")));
    let program = program.ok_or_else(|| format!("{runner} isn't installed in {}. Install the project's packages first, for example with: npm install", os::path_text(dir)))?;
    let report = std::env::temp_dir().join(format!("dewim-tests-{}-{}.json", std::process::id(), run.id));
    let _ = fs::remove_file(&report);
    let mut cmd = os::command(program);
    cmd.current_dir(dir);
    match runner {
        "vitest" => cmd.args(["run", "--includeTaskLocation", "--reporter=default", "--reporter=json"]).arg(format!("--outputFile.json={}", report.display())),
        _ => cmd.args(["--json", "--testLocationInResults"]).arg(format!("--outputFile={}", report.display())).arg("--runTestsByPath"),
    };
    cmd.args(files.iter().map(|f| os::path_text(f)));
    if let Some(only) = only {
        cmd.arg(format!("--testNamePattern={only}"));
    }
    let mut last = String::new();
    let code = run.program(&mut cmd, "", true, |s| if let (Said::Line(l), true) = (s, last.len() < 64 * 1024) { last += &l });
    let text = fs::read_to_string(&report);
    let _ = fs::remove_file(&report);
    let code = code?;
    if run.stopped.load(SeqCst) {
        return Ok(());
    }
    let json = text.ok().and_then(|t| Json::parse(&t).ok()).ok_or_else(|| format!("{runner} ended without a report{}:\n{}", code.map(|c| format!(" (code {c})")).unwrap_or_default(), tail(&last)))?;
    let real = os::canonicalize(dir).unwrap_or(dir.to_owned());
    for o in report_outcomes(&json, &real, dir, found, names) {
        run.outcome(o);
    }
    Ok(())
}

fn report_outcomes(json: &Json, real: &Path, dir: &Path, found: &BTreeMap<PathBuf, Vec<Found>>, picked: &[&[String]]) -> Vec<Outcome> {
    let mut out = Vec::new();
    let mut counts = HashMap::new();
    for f in json.get("testResults").as_arr().unwrap_or(&[]) {
        let file = PathBuf::from(f.get("name").as_str().unwrap_or(""));
        let file = file.strip_prefix(real).map(|r| dir.join(r)).unwrap_or(file);
        let list = found.get(&file).map_or(&[][..], |f| f);
        let results = f.get("assertionResults").as_arr().unwrap_or(&[]);
        if results.is_empty() && f.get("status").as_str() == Some("failed") {
            let message = plain(f.get("message").as_str().unwrap_or(""));
            out.push(Outcome { at: stack_place(&message, &file, real, dir), file, state: "failed", message, ..Outcome::default() });
            continue;
        }
        for r in results {
            let state = match r.get("status").as_str() {
                Some("passed") => "passed",
                Some("failed") => "failed",
                _ => "skipped",
            };
            let mut names: Vec<String> = r.get("ancestorTitles").as_arr().unwrap_or(&[]).iter().filter_map(|n| n.as_str()).filter(|n| !n.is_empty()).map(str::to_owned).collect();
            names.push(r.get("title").as_str().unwrap_or("").to_owned());
            let messages: Vec<String> = r.get("failureMessages").as_arr().unwrap_or(&[]).iter().filter_map(|m| m.as_str()).map(plain).collect();
            let whole = messages.join("\n");
            // The stack comes after the message.
            let message: Vec<&str> = whole.lines().take_while(|l| !l.trim_start().starts_with("at ")).collect();
            let line = r.get("location").get("line").as_i64();
            let count = seen(&mut counts, &file, &names, state);
            let names = place(list, &names, line, count);
            // Those that weren't asked for are in the report too, as skipped.
            if state == "skipped" && !picked.is_empty() && !chosen(picked, &names) {
                continue;
            }
            out.push(Outcome {
                file: file.clone(), names, line, state, ms: r.get("duration").as_f64(),
                message: message.join("\n"), at: stack_place(&whole, &file, real, dir),
            });
        }
    }
    out
}


#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"import { helper } from "./x";
describe.each([["a", 1], ["b", 2]])("sum %s", (name, n) => {
  it("works", () => {});
  test.each`
    a | b
    ${1} | ${2}
  `("$a + $b", () => {});
});
describe(Button, () => { it.only('is "blue"', async () => { expect(/it\(/.test("x")).toBe(1); }); });
it.skipIf(process.env.CI)("maybe", () => {});
it.concurrent.skip("a\'b", () => {});
describe("empty", () => {});
audit("no", () => {}); my.it("no", () => {}); submit(test); it(); it(name + "x", f);
const x = <p>Don't</p>;
it("after the apostrophe", () => {});
xit(`plain ${"$"}`, () => {});
"#;

    #[test]
    fn reads_tests_from_source() {
        let found: Vec<String> = tests(SOURCE).iter().map(|t| format!("{}:{}{}{}", t.names.join(" > "), t.line, if t.group { " group" } else { "" }, if t.many { " many" } else { "" })).collect();
        assert_eq!(found, [
            "sum %s:2 group many", "sum %s > works:3", "sum %s > $a + $b:4 many", "${Button}:9 group many", "${Button} > is \"blue\":9",
            "maybe:10", "a'b:11", "after the apostrophe:15", "plain ${\"$\"}:16 many",
        ]);
        for broken in ["test(", "test.", "it.each(", "it.each`", "describe('a'", "test('", "`${", ")]}", "it.each([1])", "t.test('", ".test('x')", "é.test('x')"] {
            tests(broken);
        }
    }

    #[test]
    fn names_with_values() {
        assert!(fits("sum %s of $b.c!", "sum 1 of x!") && !fits("sum %s of $b!", "sum 1 or x!") && fits("${x}", "") && fits("100%% %i", "100% 5"));
        assert!(!fits("a ${x} a", "a a") && fits("a.b ${x}", "a.b 1") && !fits("a.b ${x}", "axb 1"));
        let found = tests(SOURCE);
        let full = |names: &[&str]| full_pattern(&found, &names.iter().map(|n| n.to_string()).collect::<Vec<_>>(), "jest");
        assert_eq!(full(&["sum %s"]), "^sum [^]*( |$)");
        assert_eq!(full(&["sum %s", "sum a", "works"]), "^sum a works$");
        assert_eq!(full(&["sum %s", "sum a", "$a + $b", "1 + 2"]), "^sum a 1 \\+ 2$");
        assert_eq!(full(&["maybe"]), "^maybe$");
        let names = ["sum %s", "sum a", "works"].map(String::from);
        assert_eq!(full_pattern(&found, &names, "vitest"), "^sum a( > | )works$");
    }

    /// The report of Jest and of Vitest's json reporter, with the fields their documentation gives.
    const REPORT: &str = r#"{"numFailedTests":2,"success":false,"testResults":[
{"assertionResults":[
 {"ancestorTitles":["sum a"],"fullName":"sum a works","status":"passed","title":"works","duration":3,"failureMessages":[],"location":{"column":3,"line":3}},
 {"ancestorTitles":["sum b"],"fullName":"sum b works","status":"failed","title":"works","duration":1.5,"failureMessages":["Error: \u001b[2mexpect(\u001b[22m\u001b[31mreceived\u001b[39m).toBe()\n\nExpected: 1\n    at Object.<anonymous> (REAL/node_modules/x/i.js:1:1)\n    at Object.<anonymous> (REAL/a.test.ts:3:20)"],"location":null},
 {"ancestorTitles":["sum a"],"fullName":"sum a 1 + 2","status":"pending","title":"1 + 2","duration":null,"failureMessages":[]},
 {"ancestorTitles":[],"fullName":"new","status":"todo","title":"new","failureMessages":[]}],
 "status":"failed","message":"","name":"REAL/a.test.ts"},
{"assertionResults":[],"status":"failed","name":"REAL/b.test.ts","message":"SyntaxError: REAL/b.test.ts: Unexpected token (4:2)\n    at x (REAL/b.test.ts:4:2)"}]}"#;

    #[test]
    fn reads_the_report_of_jest_and_vitest() {
        let (real, dir) = (Path::new("/real/p"), Path::new("/p"));
        let found = BTreeMap::from([(dir.join("a.test.ts"), tests(SOURCE))]);
        let json = Json::parse(&REPORT.replace("REAL", "/real/p")).unwrap();
        let all = report_outcomes(&json, real, dir, &found, &[]);
        let short: Vec<String> = all.iter().map(|o| format!("{} {} {:?} {:?}", o.names.join(" > "), o.state, o.message, o.at.as_ref().map(|a| a.1))).collect();
        assert_eq!(short, [
            "sum %s > sum a > works passed \"\" None",
            "sum %s > sum b > works failed \"Error: expect(received).toBe()\\n\\nExpected: 1\" Some(3)",
            "sum %s > sum a > $a + $b > 1 + 2 skipped \"\" None",
            "new skipped \"\" None",
            " failed \"SyntaxError: /real/p/b.test.ts: Unexpected token (4:2)\\n    at x (/real/p/b.test.ts:4:2)\" Some(4)",
        ]);
        assert_eq!(all[0].file, dir.join("a.test.ts"));
        let picked = [&["new".to_owned()][..]];
        assert_eq!(report_outcomes(&json, real, dir, &found, &picked).len(), 4); // without "1 + 2"
    }

    #[cfg(unix)]
    fn stand_in(bin: &Path, tool: &str) {
        let program = bin.join(tool);
        fs::write(&program, "#!/bin/sh\nprintf '%s\\n' \"$@\" > args\nfor a; do case $a in --outputFile*=*) out=${a#*=};; esac; done\n[ -e quiet ] || printf '{\"testResults\":[{\"name\":\"%s\",\"assertionResults\":[{\"ancestorTitles\":[],\"title\":\"two\",\"status\":\"passed\"}]}]}' \"$PWD/src/a.test.ts\" > \"$out\"\n[ ! -e quiet ] || echo 'Cannot find config'\nexit 1\n").unwrap();
        fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }

    /// As npm makes them: one script for sh, which Windows can't start, and one for cmd.
    #[cfg(windows)]
    fn stand_in(bin: &Path, tool: &str) {
        fs::write(bin.join(tool), "#!/bin/sh\nexit 9\n").unwrap();
        fs::write(bin.join(format!("{tool}.cmd")), format!("@ECHO off\r\nnode \"%~dp0\\{tool}.cjs\" %*\r\n")).unwrap();
        fs::write(bin.join(format!("{tool}.cjs")), r#"const fs = require("fs"), args = process.argv.slice(2);
fs.writeFileSync("args", args.join("\n") + "\n");
const out = args.find((a) => a.startsWith("--outputFile")).replace(/^.*?=/, "");
if (fs.existsSync("quiet")) console.log("Cannot find config");
else fs.writeFileSync(out, JSON.stringify({ testResults: [{ name: process.cwd() + "/src/a.test.ts", assertionResults: [{ ancestorTitles: [], title: "two", status: "passed" }] }] }));
process.exitCode = 1;
"#).unwrap();
    }

    /// Stand-ins for the programs, as neither is installed where this was written.
    #[test]
    fn asks_jest_and_vitest_for_a_report() {
        for tool in ["jest", "vitest"] {
            let dir = std::env::temp_dir().join(format!("dewim {tool}-{}", std::process::id()));
            fs::create_dir_all(dir.join("web/src")).unwrap();
            fs::create_dir_all(dir.join("node_modules/.bin")).unwrap();
            let dir = os::canonicalize(dir).unwrap();
            fs::write(dir.join("web/package.json"), format!("{{ \"devDependencies\": {{ \"{tool}\": \"1\" }} }}")).unwrap();
            fs::write(dir.join("web/src/a.test.ts"), "it('one', () => {}); it('two', () => {});").unwrap();
            let suites = find(&dir, &walk(&dir), None);
            assert_eq!((suites.len(), suites[0].runner, &suites[0].dir), (1, tool, &dir.join("web")));

            let events = crate::test_events();
            let go = |id| {
                let run = Run { id, group: Mutex::new(None), stopped: AtomicBool::new(false), shown: Mutex::new(0) };
                super::run(&run, &dir, tool, &dir.join("web"), Some(vec![(dir.join("web/src/a.test.ts"), vec!["two".into()])]))
            };
            assert!(go(77).unwrap_err().contains("npm install"));
            stand_in(&dir.join("node_modules/.bin"), tool);
            go(78).unwrap();
            let got = events.try_iter().find(|(n, e)| n == "test-result" && e.get("run").as_i64() == Some(78)).unwrap().1;
            assert_eq!((got.get("names").to_string().as_str(), got.get("state").as_str()), ("[\"two\"]", Some("passed")));
            let args = fs::read_to_string(dir.join("web/args")).unwrap();
            assert!(args.lines().any(|l| l == "--testNamePattern=^two$") && args.lines().any(|l| l.ends_with("web/src/a.test.ts")), "{args}");
            fs::write(dir.join("web/quiet"), "").unwrap();
            assert!(go(79).unwrap_err().contains("Cannot find config"));
            fs::remove_dir_all(dir).unwrap();
        }
    }

    /// The real programs, in projects made beforehand: DEWIM_REAL_JS names a folder with
    /// real-vitest and real-jest in it, each with its runner installed and the files of
    /// this test in src/. Skipped without it.
    #[test]
    fn runs_the_real_jest_and_vitest() {
        let Some(base) = std::env::var_os("DEWIM_REAL_JS") else { return eprintln!("skipped: DEWIM_REAL_JS isn't set") };
        for (tool, ext) in [("vitest", "ts"), ("jest", "js")] {
            let dir = os::canonicalize(Path::new(&base).join(format!("real-{tool}"))).unwrap();
            let suites = find(&dir, &walk(&dir), None);
            assert_eq!((suites.len(), suites[0].runner), (1, tool));
            let events = crate::test_events();
            let go = |id, items| {
                let run = Run { id, group: Mutex::new(None), stopped: AtomicBool::new(false), shown: Mutex::new(0) };
                super::run(&run, &dir, tool, &dir, items).unwrap();
                let mut got: Vec<String> = events.try_iter().filter(|(n, e)| n == "test-result" && e.get("run").as_i64() == Some(id))
                    .map(|(_, e)| format!("{} {} {}", e.get("names"), e.get("state").as_str().unwrap_or(""), e.get("line").as_i64().map_or("-".into(), |l| l.to_string())))
                    .collect();
                got.sort();
                got
            };
            let all = go(90, None);
            eprintln!("{tool} all:\n{}", all.join("\n"));
            let a = dir.join(format!("src/a.test.{ext}"));
            let picked = go(91, Some(vec![(a, vec!["sum %s".into(), "sum b".into(), "works".into()])]));
            eprintln!("{tool} picked:\n{}", picked.join("\n"));
            assert_eq!(picked.len(), 1, "{picked:?}");
            assert!(picked[0].contains("\"sum b\",\"works\"") && picked[0].contains("failed"), "{picked:?}");
            assert!(all.iter().any(|l| l.contains("\"sum a\",\"works\"") && l.ends_with("passed 3")), "{all:?}");
            assert!(all.iter().any(|l| l.contains("$a + $b") && l.contains("passed")), "{all:?}");
            assert!(all.iter().any(|l| l.contains("later") && l.contains("skipped")), "{all:?}");
            assert!(all.iter().any(|l| l.starts_with("[] failed") || l.starts_with("[\"\"] failed")), "the file that doesn't parse: {all:?}");
        }
    }
}
