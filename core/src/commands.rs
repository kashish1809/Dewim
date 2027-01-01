//! Named commands to run with one click: the project's own, kept in
//! .dewim/commands.json, and those found in package.json, Makefiles, Cargo.toml
//! and VS Code's tasks.json. They run in a terminal (src/commands.ts, pty.rs).

use crate::{files, os, ssh, trust, Json, Res};
use std::{collections::BTreeMap, env, fs, io::ErrorKind, path::{Path, PathBuf}, sync::Mutex};

/// Two saves at once must not overwrite each other's change.
static LOCK: Mutex<()> = Mutex::new(());

/// Files like these are small; anything bigger is not one.
const MAX: u64 = 2 * 1024 * 1024;
const OWN: &str = ".dewim/commands.json";
/// How deep below the folder to look for build files, and how many to list at most.
const DEPTH: usize = 2;
const MAX_FILES: usize = 30;

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "list" => Ok(list(&root(a)?)),
        "save" => {
            let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            save(&root(a)?, a.get("old").as_str(), a.get("command"))?;
            Ok(Json::Null)
        }
        "prepare" => prepare(a),
        _ => Err(format!("unknown command commands.{cmd}")),
    }
}

fn root(a: &Json) -> Result<PathBuf, String> {
    os::canonicalize(a.str_arg("root")?).map_err(|e| e.to_string())
}

/// A command line for Windows' own shell, as a program and its arguments. The last one has to
/// reach it between one pair of quotes and otherwise as it is, without a \ before the quotes in
/// it: /S takes that pair off again, and the rest is read as if it had been typed.
pub(crate) fn for_cmd(line: &str) -> Vec<String> {
    let system = env::var("SystemRoot").ok().filter(|s| Path::new(s).is_absolute()).unwrap_or_else(|| r"C:\Windows".into());
    // With \, as cmd looks for its options behind a /.
    [&*format!(r"{system}\System32\cmd.exe"), "/D", "/S", "/C", line].map(String::from).to_vec()
}

/// {cmd, cwd, env, compiled_ms, log}, as run.prepare gives it. The command line is
/// the user's own, so the user's shell reads it.
fn prepare(a: &Json) -> Res {
    let base = match a.get("root").as_str() {
        Some(root) => {
            // Commands that came with the folder need trust; the user's own don't.
            if a.get("own").as_bool() != Some(true) {
                trust::require(root)?;
            }
            PathBuf::from(root)
        }
        None => os::home().ok_or("HOME is not set.")?,
    };
    let line = a.str_arg("command")?;
    let folder = a.get("folder").as_str().unwrap_or("");
    let cwd = base.join(folder);
    if !cwd.is_dir() {
        return Err(format!("The folder {} doesn't exist. Edit the command to choose another.", os::path_text(&cwd)));
    }
    let mut env = BTreeMap::new();
    if let Json::Obj(vars) = a.get("env") {
        for (name, value) in vars {
            let value = value.as_str().unwrap_or("");
            if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
                return Err(format!("\"{name}\" can't be the name of an environment variable."));
            }
            env.insert(name.clone(), Json::from(value));
        }
    }
    let cmd = if cwd.to_str().and_then(ssh::locate).is_some() {
        ["sh", "-c", "exec \"${SHELL:-/bin/sh}\" -c \"$1\"", "sh", line].map(String::from).to_vec()
    } else if cfg!(windows) {
        for_cmd(line)
    } else {
        let shell = env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
        vec![shell, "-c".into(), line.to_owned()]
    };
    Ok(obj! {
        "cmd" => cmd, "cwd" => os::path_text(&cwd), "env" => Json::Obj(env),
        "compiled_ms" => Json::Null, "log" => "",
    })
}

// ---------- The project's own ----------

fn read(path: &Path) -> Result<Option<String>, String> {
    match fs::metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Couldn't read {}: {e}", os::path_text(path))),
        Ok(m) if !m.is_file() || m.len() > MAX => return Err(format!("{} is too big, or not a file.", os::path_text(path))),
        Ok(_) => {}
    }
    fs::read_to_string(path).map(Some).map_err(|e| format!("Couldn't read {}: {e}", os::path_text(path)))
}

/// The whole of commands.json, with a list under "commands".
fn load(root: &Path) -> Result<BTreeMap<String, Json>, String> {
    let text = read(&root.join(OWN))?.unwrap_or_default();
    if text.trim().is_empty() {
        return Ok(BTreeMap::from([("commands".into(), Json::Arr(vec![]))]));
    }
    match Json::parse(&text) {
        Ok(Json::Obj(map)) if map.get("commands").is_some_and(|c| c.as_arr().is_some()) => Ok(map),
        Ok(_) => Err(format!("{OWN} must be an object with a list named \"commands\". Fix it to use your commands.")),
        Err(e) => Err(format!("{OWN} is not valid JSON ({e}). Fix it to use your commands.")),
    }
}

/// Add a command, replace the one named `old`, or remove it when `new` is null.
/// A file that doesn't parse stops here, so it is never overwritten.
fn save(root: &Path, old: Option<&str>, new: &Json) -> Result<(), String> {
    let mut file = load(root)?;
    let Some(Json::Arr(list)) = file.get_mut("commands") else { return Err("no commands".into()) };
    let at = old.and_then(|old| list.iter().position(|c| c.get("name").as_str() == Some(old)));
    match (new, at) {
        (Json::Obj(new), at) => {
            let name = new.get("name").and_then(Json::as_str).unwrap_or("");
            if list.iter().enumerate().any(|(i, c)| Some(i) != at && c.get("name").as_str() == Some(name)) {
                return Err(format!("There is already a command named {name}."));
            }
            match at.map(|i| &mut list[i]) {
                Some(Json::Obj(entry)) => {
                    // What Dewim doesn't know stays in the entry.
                    entry.retain(|k, _| !FIELDS.contains(&k.as_str()));
                    entry.extend(new.clone());
                }
                _ => list.push(Json::Obj(new.clone())),
            }
        }
        (_, Some(i)) => {
            list.remove(i);
        }
        _ => return Ok(()),
    }
    let path = root.join(OWN);
    fs::create_dir_all(root.join(".dewim")).map_err(|e| format!("Couldn't create the .dewim folder: {e}"))?;
    files::write_atomic(&path, text(&file).as_bytes())
}

const FIELDS: [&str; 5] = ["name", "command", "folder", "env", "keys"];

/// One field per line, so that the file reads well by hand and in Git.
fn text(file: &BTreeMap<String, Json>) -> String {
    let entry = |c: &Json| {
        let Json::Obj(map) = c else { return format!("    {c}") };
        let known = FIELDS.iter().filter_map(|f| map.get_key_value(*f));
        let rest = map.iter().filter(|(k, _)| !FIELDS.contains(&k.as_str()));
        let lines: Vec<_> = known.chain(rest).map(|(k, v)| format!("      {}: {v}", Json::from(k))).collect();
        format!("    {{\n{}\n    }}", lines.join(",\n"))
    };
    let lines: Vec<_> = file.iter().map(|(k, v)| match v {
        Json::Arr(list) if k == "commands" && !list.is_empty() => format!("  \"commands\": [\n{}\n  ]", list.iter().map(entry).collect::<Vec<_>>().join(",\n")),
        _ => format!("  {}: {v}", Json::from(k)),
    }).collect();
    format!("{{\n{}\n}}\n", lines.join(",\n"))
}

// ---------- Found ones ----------

/// {commands: [{from, name, command, folder, env, keys}], problems}. `from` is the
/// file it comes from, relative to the folder.
fn list(root: &Path) -> Json {
    let mut out = Vec::new();
    let mut problems = Vec::new();
    match load(root) {
        Ok(file) => out.extend(file.get("commands").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(|c| {
            let Json::Obj(mut map) = c.clone() else { return None };
            map.insert("from".into(), OWN.into());
            Some(Json::Obj(map))
        })),
        Err(e) => problems.push(e),
    }
    let mut folders = vec![(root.to_path_buf(), 0)];
    let mut files = Vec::new();
    let mut at = 0;
    while at < folders.len() && files.len() < MAX_FILES {
        let (dir, depth) = folders[at].clone();
        at += 1;
        // As make itself looks for them.
        // By the names in the folder: on Windows "makefile" would also find Makefile.
        let names: Vec<_> = fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.file_name()).collect();
        let makefile = ["GNUmakefile", "makefile", "Makefile"].iter().filter(|n| names.iter().any(|m| m == *n)).map(|n| dir.join(n)).find(|p| p.is_file());
        files.extend([dir.join("package.json"), dir.join("Cargo.toml")].into_iter().filter(|p| p.is_file()).chain(makefile));
        if depth < DEPTH {
            let mut below: Vec<_> = fs::read_dir(&dir).into_iter().flatten().flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .filter(|e| {
                    let name = e.file_name();
                    let name = name.to_string_lossy();
                    !name.starts_with('.') && !files::HIDDEN.contains(&&*name) && !["vendor", "dist", "build", "venv"].contains(&&*name)
                })
                .map(|e| (e.path(), depth + 1)).collect();
            below.sort();
            folders.extend(below);
        }
    }
    files.truncate(MAX_FILES);
    let crates: Vec<PathBuf> = files.iter().filter(|p| p.ends_with("Cargo.toml")).cloned().collect();
    for path in &files {
        let dir = path.parent().unwrap_or(root);
        let relative = |p: &Path| os::path_text(p.strip_prefix(root).unwrap_or(p));
        // A crate inside another one's workspace is built from there.
        if path.ends_with("Cargo.toml") && crates.iter().any(|c| c != path && dir.starts_with(c.parent().unwrap_or(root))) {
            continue;
        }
        let text = match read(path) {
            Ok(text) => text.unwrap_or_default(),
            Err(e) => {
                problems.push(e);
                continue;
            }
        };
        let found = match path.file_name().and_then(|n| n.to_str()) {
            Some("package.json") => scripts(root, dir, &text),
            Some("Cargo.toml") => Ok(cargo(dir, &text)),
            _ => Ok(targets(&text)),
        };
        match found {
            Ok(found) => out.extend(found.into_iter().map(|(name, command)| {
                obj! { "from" => relative(path), "name" => name, "command" => command, "folder" => relative(dir) }
            })),
            Err(e) => problems.push(format!("{}: {e}", relative(path))),
        }
    }
    match read(&root.join(".vscode/tasks.json")) {
        Ok(Some(text)) => match tasks(root, &text) {
            Ok((found, left)) => {
                out.extend(found);
                if left > 0 {
                    problems.push(match left {
                        1 => "A task in .vscode/tasks.json needs something only VS Code has, so it isn't listed.".into(),
                        _ => format!("{left} tasks in .vscode/tasks.json need something only VS Code has, so they aren't listed."),
                    });
                }
            }
            Err(e) => problems.push(format!(".vscode/tasks.json is not valid ({e}).")),
        },
        Ok(None) => {}
        Err(e) => problems.push(e),
    }
    obj! { "commands" => out, "problems" => problems }
}

/// A word that any shell takes as it is, quoted if needed.
fn quote(word: &str) -> String {
    if cfg!(windows) {
        return quote_for_cmd(word);
    }
    let plain = |c: char| c.is_alphanumeric() || "-_./:@%+,".contains(c);
    if !word.is_empty() && word.chars().all(plain) { word.to_owned() } else { format!("'{}'", word.replace('\'', "'\\''")) }
}

/// The same for Windows, where the shell knows only double quotes, and programs take \" for one
/// inside them. Nothing keeps the shell from filling in a %variable%.
fn quote_for_cmd(word: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || r"-_./\:@%+".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        return word.to_owned();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in word.chars() {
        if c == '"' {
            // Each \ before a quote is one of a pair, or it would take the quote's meaning away.
            out += &r"\".repeat(slashes + 1);
        }
        slashes = if c == '\\' { slashes + 1 } else { 0 };
        out.push(c);
    }
    out += &r"\".repeat(slashes);
    out.push('"');
    // The shell takes \" for an end of the quotes, and would read & and | behind it. With a ^ before
    // each character that means something to it, it sees no quotes at all.
    if word.contains('"') { out.chars().flat_map(|c| r#"()^"<>&|"#.contains(c).then_some('^').into_iter().chain([c])).collect() } else { out }
}

type Found = Vec<(String, String)>;

fn scripts(root: &Path, dir: &Path, text: &str) -> Result<Found, String> {
    let package = Json::parse(text)?;
    let Json::Obj(scripts) = package.get("scripts") else { return Ok(vec![]) };
    let named = package.get("packageManager").as_str().and_then(|p| p.split('@').next()).filter(|p| ["npm", "pnpm", "yarn", "bun"].contains(p));
    let locks = [("pnpm-lock.yaml", "pnpm"), ("yarn.lock", "yarn"), ("bun.lock", "bun"), ("bun.lockb", "bun"), ("package-lock.json", "npm")];
    let locked = || dir.ancestors().take_while(|d| d.starts_with(root)).find_map(|d| locks.iter().find(|(f, _)| d.join(f).is_file()).map(|(_, m)| *m));
    let manager = named.or_else(locked).unwrap_or("npm");
    // npm runs prebuild and postbuild around build by itself.
    let hook = |name: &str| ["pre", "post"].iter().any(|p| name.strip_prefix(p).is_some_and(|rest| scripts.contains_key(rest)));
    Ok(scripts.keys().filter(|name| !hook(name)).map(|name| (name.clone(), format!("{manager} run {}", quote(name)))).collect())
}

fn cargo(dir: &Path, text: &str) -> Found {
    let runs = text.contains("[[bin]]") || dir.join("src/main.rs").is_file() || dir.join("src/bin").is_dir();
    ["build", "run", "test"].iter().filter(|c| **c != "run" || runs).map(|c| (c.to_string(), format!("cargo {c}"))).collect()
}

/// The targets one would ask for by name: not files, patterns or variables.
fn targets(text: &str) -> Found {
    let mut out: Found = Vec::new();
    for line in text.lines() {
        let Some((names, rest)) = line.split_once(':') else { continue };
        if line.starts_with(['\t', ' ', '#', '.']) || rest.starts_with('=') || rest.starts_with(":=") || names.contains('=') {
            continue;
        }
        for name in names.split_whitespace() {
            let simple = name.chars().all(|c| c.is_alphanumeric() || "-_+".contains(c)) && !name.starts_with('-');
            if simple && !out.iter().any(|(n, _)| n == name) {
                out.push((name.to_owned(), format!("make {name}")));
            }
        }
    }
    out
}

/// Shell and process tasks, and how many others there are.
fn tasks(root: &Path, text: &str) -> Result<(Vec<Json>, usize), String> {
    let file = Json::parse(&plain_json(text))?;
    let mut out = Vec::new();
    let mut left = 0;
    for task in file.get("tasks").as_arr().unwrap_or(&[]) {
        let hidden = task.get("hide").as_bool() == Some(true);
        match one_task(root, &file, task) {
            Some(found) => out.push(found),
            None if hidden => {}
            None => left += 1,
        }
    }
    Ok((out, left))
}

fn one_task(root: &Path, file: &Json, task: &Json) -> Option<Json> {
    let kind = task.get("type").as_str().unwrap_or("shell");
    let name = task.get("label").as_str().or(task.get("taskName").as_str())?;
    // What is set for this system wins over the task, and the task over the whole file.
    let system = if cfg!(windows) { "windows" } else { "linux" };
    let pick = |key: &str| [task.get(system), task, file.get(system), file].into_iter().map(|j| j.get(key)).find(|v| !v.is_null());
    let option = |key: &str| [task.get(system), task, file.get(system), file].into_iter().map(|j| j.get("options").get(key)).find(|v| !v.is_null());
    if kind != "shell" && kind != "process" {
        return None;
    }
    let word = |j: &Json, first: bool| -> Option<String> {
        let (value, quoting) = (j.as_str().or(j.get("value").as_str())?, j.get("quoting").as_str());
        let value = fill(root, value)?;
        Some(match quoting {
            Some("weak") if !cfg!(windows) => format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\"")),
            Some(_) => quote(&value),
            None if kind == "process" => quote(&value),
            // The shell reads these, but a space inside an argument is part of it.
            None if first || !value.contains(' ') || value.starts_with(['"', '\'']) => value,
            None => quote(&value),
        })
    };
    let mut line = word(pick("command")?, true)?;
    for arg in pick("args").and_then(Json::as_arr).unwrap_or(&[]) {
        line += " ";
        line += &word(arg, false)?;
    }
    let folder = match option("cwd") {
        Some(cwd) => fill(root, cwd.as_str()?)?,
        None => String::new(),
    };
    let mut env = BTreeMap::new();
    if let Some(Json::Obj(vars)) = option("env") {
        for (k, v) in vars {
            env.insert(k.clone(), Json::from(fill(root, v.as_str()?)?));
        }
    }
    let folder = Path::new(&folder).strip_prefix(root).map_or_else(|_| os::path_text(Path::new(&folder)), os::path_text);
    Some(obj! { "from" => ".vscode/tasks.json", "name" => name, "command" => line, "folder" => folder, "env" => Json::Obj(env) })
}

/// Fill in VS Code's ${variables}, with paths as this system writes them. None when one needs
/// VS Code itself, such as ${input:name}.
fn fill(root: &Path, text: &str) -> Option<String> {
    let native = |p: &Path| p.to_string_lossy().replace('/', std::path::MAIN_SEPARATOR_STR);
    let far = root.to_str().and_then(ssh::locate).is_some();
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        let end = at + rest[at..].find('}')?;
        out += &rest[..at];
        out += &match &rest[at + 2..end] {
            "workspaceFolder" | "workspaceRoot" | "cwd" => native(root),
            "workspaceFolderBasename" => root.file_name()?.to_string_lossy().into_owned(),
            "pathSeparator" | "/" => std::path::MAIN_SEPARATOR_STR.into(),
            // These would be this computer's.
            name if far && (name == "userHome" || name.starts_with("env:")) => return None,
            "userHome" => native(&os::home()?),
            name => env::var(name.strip_prefix("env:")?).unwrap_or_default(),
        };
        rest = &rest[end + 1..];
    }
    Some(out + rest)
}

/// JSON from the JSON that VS Code allows, with comments and trailing commas.
fn plain_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    let mut comma = None; // where the last comma went, if only spaces followed
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('"', _) => {
                comma = None;
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            ('/', Some('/')) => while chars.next_if(|c| *c != '\n').is_some() {},
            ('/', Some('*')) => {
                chars.next();
                let mut before = ' ';
                for c in chars.by_ref() {
                    if before == '*' && c == '/' {
                        break;
                    }
                    before = c;
                }
            }
            _ => {
                if let (']' | '}', Some(at)) = (c, comma) {
                    out.replace_range(at..at + 1, " ");
                }
                if c == ',' {
                    comma = Some(out.len());
                } else if !c.is_whitespace() {
                    comma = None;
                }
                out.push(c);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("dewim commands-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        os::canonicalize(dir).unwrap()
    }

    /// "from: name = command" of everything found.
    fn found(root: &Path) -> Vec<String> {
        let text = |c: &Json, k: &str| c.get(k).as_str().unwrap_or("?").to_owned();
        list(root).get("commands").as_arr().unwrap().iter().map(|c| format!("{}: {} = {}", text(c, "from"), text(c, "name"), text(c, "command"))).collect()
    }

    #[test]
    fn saves_and_never_overwrites_a_broken_file() {
        let root = folder("own");
        assert!(found(&root).is_empty());
        let build = obj! { "name" => "build é", "command" => "echo \"a b\" | cat", "env" => obj! { "A" => "1" } };
        save(&root, None, &build).unwrap();
        save(&root, None, &obj! { "name" => "serve", "command" => "x" }).unwrap();
        assert!(save(&root, None, &build).unwrap_err().contains("already"));
        assert!(save(&root, Some("serve"), &build).is_err());
        assert_eq!(found(&root), [".dewim/commands.json: build é = echo \"a b\" | cat", ".dewim/commands.json: serve = x"]);

        // What someone else wrote into the file stays there.
        let path = root.join(OWN);
        let by_hand = fs::read_to_string(&path).unwrap().replace("\"name\": \"serve\"", "\"name\": \"serve\", \"note\": \"mine\"").replacen('{', "{ \"version\": 1,", 1);
        fs::write(&path, by_hand).unwrap();
        save(&root, Some("serve"), &obj! { "name" => "server", "command" => "y" }).unwrap();
        save(&root, Some("build é"), &Json::Null).unwrap();
        save(&root, Some("never there"), &Json::Null).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(),
            "{\n  \"commands\": [\n    {\n      \"name\": \"server\",\n      \"command\": \"y\",\n      \"note\": \"mine\"\n    }\n  ],\n  \"version\": 1\n}\n");

        for broken in ["{ \"commands\": [", "[1]", "{\"commands\": 3}"] {
            fs::write(&path, broken).unwrap();
            assert!(save(&root, None, &build).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), broken);
            assert!(list(&root).get("problems").as_arr().unwrap()[0].as_str().unwrap().contains("Fix it"));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn finds_scripts_targets_and_crates() {
        let root = folder("found");
        for d in ["web", "web/node_modules/x", "crates/a", "crates/b/src", "crates/a/deep/deeper", "src"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let write = |name: &str, text: &str| fs::write(root.join(name), text).unwrap();
        write("Makefile", "CC = gcc\nX := 1\nY ::= 2\n.PHONY: all clean\nall: main.o other\n\tgcc: no\nmain.o: main.c\n\tcc\nclean another:\n\trm\nclean:: more\n%.x: y\n$(OUT): z\n# note: x\nurl = http://a\n  sp: x\n");
        write("package.json", r#"{ "scripts": { "build": "b", "prebuild": "p", "it's here": "x", "prepare": "y" } }"#);
        write("yarn.lock", "");
        write("web/package.json", r#"{ "packageManager": "pnpm@9.1.0", "scripts": { "dev": "vite" } }"#);
        write("web/node_modules/x/package.json", r#"{ "scripts": { "no": "x" } }"#);
        write("Cargo.toml", "[workspace]\n");
        write("crates/a/Cargo.toml", "[package]\n");
        write("crates/a/deep/deeper/Makefile", "far:\n");
        assert_eq!(found(&root), [
            "package.json: build = yarn run build",
            if cfg!(windows) { "package.json: it's here = yarn run \"it's here\"" } else { "package.json: it's here = yarn run 'it'\\''s here'" },
            "package.json: prepare = yarn run prepare",
            "Cargo.toml: build = cargo build", "Cargo.toml: test = cargo test",
            "Makefile: all = make all", "Makefile: clean = make clean", "Makefile: another = make another",
            "web/package.json: dev = pnpm run dev",
        ]);
        write("package.json", "{ broken");
        assert!(list(&root).get("problems").as_arr().unwrap()[0].as_str().unwrap().starts_with("package.json: "));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reads_vs_code_tasks() {
        let root = folder("tasks");
        fs::create_dir_all(root.join(".vscode")).unwrap();
        fs::write(root.join(".vscode/tasks.json"), r#"{
  // a comment with "quotes", and commas,
  "version": "2.0.0", /* and * another */
  "options": { "env": { "ALL": "1" } },
  "tasks": [
    { "label": "plain", "type": "shell", "command": "echo $HOME // no comment", },
    { "label": "args", "command": "echo", "args": ["*.c", "a b", { "value": "$X y", "quoting": "strong" }, { "value": "$X", "quoting": "weak" }] },
    { "label": "process", "type": "process", "command": "/bin/echo", "args": ["$HOME", "it's"], "options": { "cwd": "${workspaceFolder}/sub", "env": { "A": "${env:NOT_SET_HERE}b" } } },
    { "label": "system", "command": "dir", "linux": { "command": "ls" }, "windows": { "command": "ver ${workspaceFolderBasename}${/}x" } },
    { "label": "asks", "command": "echo ${input:name}" },
    { "label": "file", "command": "gcc ${file}" },
    { "type": "npm", "script": "build" },
    { "label": "both", "dependsOn": ["plain", "args"] },
  ],
}"#).unwrap();
        let all = list(&root);
        let here = |linux: &str, windows: String| format!(".vscode/tasks.json: {}", if cfg!(windows) { &windows } else { linux });
        assert_eq!(found(&root), [
            ".vscode/tasks.json: plain = echo $HOME // no comment".to_owned(),
            here("args = echo *.c 'a b' '$X y' \"$X\"", r#"args = echo *.c "a b" "$X y" "$X""#.into()),
            here("process = /bin/echo '$HOME' 'it'\\''s'", r#"process = /bin/echo "$HOME" "it's""#.into()),
            here("system = ls", format!(r"system = ver {}\x", root.file_name().unwrap().to_str().unwrap())),
        ]);
        let process = &all.get("commands").as_arr().unwrap()[2];
        assert_eq!((process.get("folder").as_str(), process.get("env").get("A").as_str()), (Some("sub"), Some("b")));
        assert_eq!(all.get("commands").as_arr().unwrap()[0].get("env").get("ALL").as_str(), Some("1"));
        assert!(all.get("problems").as_arr().unwrap()[0].as_str().unwrap().starts_with("4 tasks"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn needs_trust_unless_it_is_the_users_own() {
        let root = folder("trust");
        let at = os::path_text(&root);
        let args = |own: bool, folder: &str| obj! { "root" => at.clone(), "own" => own, "command" => "true && echo", "folder" => folder };
        assert!(prepare(&args(false, "")).unwrap_err().contains("trusted"));
        let plan = prepare(&args(true, "")).unwrap();
        let options: &[&str] = if cfg!(windows) { &["/D", "/S", "/C"] } else { &["-c"] };
        assert_eq!(plan.get("cmd").as_arr().unwrap()[1..], [options, &["true && echo"]].concat().into_iter().map(Json::from).collect::<Vec<_>>());
        assert_eq!(plan.get("cwd").as_str(), Some(&*format!("{at}/")));
        assert!(prepare(&args(true, "gone")).unwrap_err().contains("doesn't exist"));
        let bad = obj! { "root" => at.clone(), "own" => true, "command" => "x", "env" => obj! { "A=B" => "1" } };
        assert!(prepare(&bad).unwrap_err().contains("environment"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn quotes_words_for_windows() {
        for (word, quoted) in [("a-b.c", "a-b.c"), ("a b", r#""a b""#), ("", r#""""#), ("a&b", r#""a&b""#), (r"C:\a b\", r#""C:\a b\\""#), (r#"say "hi""#, r#"^"say \^"hi\^"^""#), (r#"a\"&b"#, r#"^"a\\\^"^&b^""#)] {
            assert_eq!(quote_for_cmd(word), quoted);
        }
    }

    /// How a program has to be given what `for_cmd` makes, as the terminal does too.
    #[cfg(windows)]
    #[test]
    fn a_line_reaches_the_shell_as_it_is() {
        use std::os::windows::process::CommandExt;
        let says = |line: &str| {
            let words = for_cmd(line);
            let out = os::command(&words[0]).args(&words[1..4]).raw_arg(format!("\"{}\"", words[4])).env("DEWIM_X", "a b").output().unwrap();
            (String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n"), out.status.code())
        };
        assert_eq!(says(r#"echo "a & b" & echo c^&d %DEWIM_X%"#), ("\"a & b\" \nc&d a b\n".into(), Some(0)));
        assert_eq!(says(r#""no such program" x || echo "none" && exit 7"#).1, Some(7));
        let python = crate::run::installed_python().unwrap();
        let line = format!(r#""{}" -c "import sys; print(sys.argv[1:])" {} {} && echo ok"#, python.display(), quote(r#"a "b & c" \"#), quote("d|e"));
        assert_eq!(says(&line).0, format!("{}\nok\n", r#"['a "b & c" \\', 'd|e']"#));
    }
}
