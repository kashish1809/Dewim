//! Works out how to run a file, and compiles it first when it has to be.
//! The program itself runs in a terminal (see pty.rs), which measures it.

use crate::{desktop_app, jupyter, results, ssh, Json, Res};
use std::{
    collections::HashMap,
    env, fs,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::Instant,
};

/// Compilers at work, by the file they compile, so they can be stopped.
static COMPILING: Mutex<Option<HashMap<PathBuf, i32>>> = Mutex::new(None);

/// Programs, and the Arch package that has them.
const PACKAGES: &[(&str, &str)] = &[
    ("cc", "gcc"), ("c++", "gcc"), ("rustc", "rustup"), ("cargo", "rustup"), ("go", "go"), ("node", "nodejs"), ("java", "jdk-openjdk"),
    ("ruby", "ruby"), ("php", "php"), ("lua", "lua"), ("perl", "perl"), ("Rscript", "r"), ("julia", "julia"), ("zig", "zig"), ("runghc", "ghc"),
    ("fish", "fish"), ("zsh", "zsh"), ("bash", "bash"), ("gdb", "gdb"),
];

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "prepare" => prepare(&fs::canonicalize(a.str_arg("path")?).map_err(|e| e.to_string())?),
        "cancel" => {
            if let Ok(path) = fs::canonicalize(a.str_arg("path")?) {
                stop(|p| *p == path);
            }
            Ok(Json::Null)
        }
        _ => Err(format!("unknown command run.{cmd}")),
    }
}

pub fn shutdown() {
    stop(|_| true);
}

fn stop(which: impl Fn(&PathBuf) -> bool) {
    extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    let list = COMPILING.lock().unwrap_or_else(|e| e.into_inner());
    for (_, pid) in list.iter().flatten().filter(|(p, _)| which(p)) {
        // Safe: only signals the group made for that compiler, which is still in the list and so not yet reaped.
        unsafe { kill(-pid, 15) };
    }
}

pub(crate) fn program(names: &[&str]) -> Result<String, String> {
    let found = desktop_app::find(names).map(|p| p.to_string_lossy().into_owned());
    found.ok_or_else(|| {
        let name = names[names.len() - 1];
        match PACKAGES.iter().find(|(p, _)| *p == name) {
            Some((_, package)) => format!("{name} isn't installed. Install it with: sudo pacman -S {package}"),
            None => format!("{name} isn't installed."),
        }
    })
}

/// {cmd, cwd, compiled_ms, log}. `cmd` is null when it doesn't compile; `log` says why.
fn prepare(path: &Path) -> Res {
    let file = path.to_string_lossy().into_owned();
    let dir = path.parent().unwrap_or(Path::new("/"));
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if let Some(place) = ssh::locate(&file) {
        let cmd = ["sh", "-c", &far(&ext, &place.host)?, "sh", &file].map(String::from).to_vec();
        return Ok(ready(cmd, dir, None, String::new()));
    }
    let with = |names: &[&str], options: &[&str]| -> Res {
        let mut cmd = vec![program(names)?];
        cmd.extend(options.iter().map(|o| o.to_string()));
        cmd.push(file.clone());
        Ok(ready(cmd, dir, None, String::new()))
    };
    match ext.as_str() {
        "py" => {
            let mut plan = ready(vec![jupyter::find_python(path).to_string_lossy().into_owned(), file.clone()], dir, None, String::new());
            if let (Json::Obj(plan), Some((name, value))) = (&mut plan, results::python_path()) {
                plan.insert("env".into(), obj! { name => value });
            }
            Ok(plan)
        }
        "js" | "mjs" | "cjs" => with(&["node"], &[]),
        "ts" | "mts" => match program(&["bun", "tsx"]) {
            Ok(p) if p.ends_with("bun") => with(&["bun"], &["run"]),
            Ok(_) => with(&["tsx"], &[]),
            Err(_) => with(&["node"], &[]), // since version 23.6 it runs TypeScript itself
        },
        "sh" | "bash" => with(&["bash"], &[]),
        "zsh" => with(&["zsh"], &[]),
        "fish" => with(&["fish"], &[]),
        "rb" => with(&["ruby"], &[]),
        "php" => with(&["php"], &[]),
        "lua" => with(&["lua"], &[]),
        "pl" => with(&["perl"], &[]),
        "r" => with(&["Rscript"], &[]),
        "jl" => with(&["julia"], &[]),
        "hs" => with(&["runghc"], &[]),
        "java" => with(&["java"], &[]),
        "c" => compile(path, &program(&["gcc", "clang", "cc"])?, |out| vec!["-O2", "-Wall", "-fdiagnostics-color=always", &file, "-o", out, "-lm", "-pthread"].into_iter().map(String::from).collect()),
        "cc" | "cpp" | "cxx" => compile(path, &program(&["g++", "clang++", "c++"])?, |out| vec!["-O2", "-Wall", "-std=c++20", "-fdiagnostics-color=always", &file, "-o", out, "-pthread"].into_iter().map(String::from).collect()),
        "go" => compile(path, &program(&["go"])?, |out| {
            // In a module, all files of the package belong together.
            let what = if dir.ancestors().any(|d| d.join("go.mod").is_file()) { "." } else { &file };
            ["build", "-o", out, what].map(String::from).to_vec()
        }),
        "zig" => compile(path, &program(&["zig"])?, |out| vec!["build-exe".into(), "-OReleaseFast".into(), format!("-femit-bin={out}"), file.clone()]),
        "rs" => match dir.ancestors().find(|d| d.join("Cargo.toml").is_file()) {
            Some(project) => cargo(path, project, true),
            None => compile(path, &program(&["rustc"])?, |out| ["--edition=2021", "-O", "--color=always", "-o", out, &file].map(String::from).to_vec()),
        },
        _ => Err("Dewim doesn't know how to run this kind of file.".into()),
    }
}

/// A script that runs the file `$1` in its folder on another computer. It does there what `prepare`
/// does here, so it finds that computer's programs, and compilers say what they have to say in the terminal.
fn far(ext: &str, host: &str) -> Result<String, String> {
    let with = |names: &str, line: &str| {
        format!(
            "for p in {names}; do command -v \"$p\" >/dev/null 2>&1 && break; p=; done\n\
             [ -n \"$p\" ] || {{ echo \"This needs one of these on {host}: {names}\" >&2; exit 127; }}\n{line}"
        )
    };
    // One folder for each source file, as `output` has here.
    let compile = |names: &str, options: &str| {
        let line = format!(
            "n=$(printf %s \"$1\" | cksum | tr ' ' -); o=${{XDG_CACHE_HOME:-$HOME/.cache}}/dewim/run/$n\n\
             mkdir -p \"$o\" || exit; o=$o/program; rm -f \"$o\"\n\"$p\" {options} || exit\nexec \"$o\""
        );
        with(names, &line)
    };
    let plain = "exec \"$p\" \"$1\"";
    Ok(match ext {
        "py" => "d=$PWD\nwhile [ -n \"$d\" ]; do\n  for v in .venv venv; do [ -x \"$d/$v/bin/python\" ] && exec \"$d/$v/bin/python\" \"$1\"; done\n  d=${d%/*}\ndone\n".to_owned()
            + &with("python3 python", plain),
        "js" | "mjs" | "cjs" => with("node", plain),
        "ts" | "mts" => with("bun tsx node", plain),
        "sh" | "bash" => with("bash", plain),
        "zsh" | "fish" => with(ext, plain),
        "rb" => with("ruby", plain),
        "php" => with("php", plain),
        "lua" => with("lua", plain),
        "pl" => with("perl", plain),
        "r" => with("Rscript", plain),
        "jl" => with("julia", plain),
        "hs" => with("runghc", plain),
        "java" => with("java", plain),
        "c" => compile("gcc clang cc", "-O2 -Wall -fdiagnostics-color=always \"$1\" -o \"$o\" -lm -pthread"),
        "cc" | "cpp" | "cxx" => compile("g++ clang++ c++", "-O2 -Wall -std=c++20 -fdiagnostics-color=always \"$1\" -o \"$o\" -pthread"),
        "zig" => compile("zig", "build-exe -OReleaseFast \"-femit-bin=$o\" \"$1\""),
        "go" => with("go", "go env GOMOD | grep -q /go.mod && exec go run .\nexec go run \"$1\""),
        "rs" => {
            // In a Cargo project the file's own program, as far as its place tells.
            "n=${1##*/}; n=${n%.rs}\nif cargo locate-project >/dev/null 2>&1; then\n  case $1 in\n    */src/bin/*) exec cargo run --release --bin \"$n\";;\n    \
             */examples/*) exec cargo run --release --example \"$n\";;\n    *) exec cargo run --release;;\n  esac\nfi\n".to_owned()
                + &compile("rustc", "--edition=2021 -O --color=always -o \"$o\" \"$1\"")
        }
        _ => return Err("Dewim doesn't know how to run this kind of file.".into()),
    })
}

/// Like `prepare`, for the debugger: builds a C, C++ or Rust file with debug
/// information and without optimisation, so that every line can be stopped on.
pub fn prepare_debug(path: &Path) -> Res {
    let file = path.to_string_lossy().into_owned();
    let dir = path.parent().unwrap_or(Path::new("/"));
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let out = || -> Result<PathBuf, String> {
        let mut out = output(path)?.into_os_string();
        out.push("-debug"); // never in place of the optimised program
        Ok(out.into())
    };
    let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    match ext.as_str() {
        "c" => compile_to(path, out()?, &program(&["gcc", "clang", "cc"])?, |o| args(&["-g", "-O0", "-Wall", &file, "-o", o, "-lm", "-pthread"])),
        "cc" | "cpp" | "cxx" => compile_to(path, out()?, &program(&["g++", "clang++", "c++"])?, |o| args(&["-g", "-O0", "-Wall", "-std=c++20", &file, "-o", o, "-pthread"])),
        "rs" => match dir.ancestors().find(|d| d.join("Cargo.toml").is_file()) {
            Some(project) => cargo(path, project, false),
            None => compile_to(path, out()?, &program(&["rustc"])?, |o| args(&["--edition=2021", "-g", "-C", "opt-level=0", "-o", o, &file])),
        },
        _ => Err("Dewim can debug Python, C, C++ and Rust files.".into()),
    }
}

fn ready(cmd: Vec<String>, cwd: &Path, ms: Option<i64>, log: String) -> Json {
    obj! { "cmd" => cmd, "cwd" => cwd.to_string_lossy().into_owned(), "compiled_ms" => ms, "log" => log }
}

fn failed(cwd: &Path, ms: i64, log: String) -> Json {
    obj! { "cmd" => Json::Null, "cwd" => cwd.to_string_lossy().into_owned(), "compiled_ms" => ms, "log" => log }
}

/// Where the compiled program goes: one folder for each source file.
fn output(path: &Path) -> Result<PathBuf, String> {
    let absolute = |name| env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let cache = absolute("XDG_CACHE_HOME").or_else(|| absolute("HOME").map(|h| h.join(".cache"))).ok_or("HOME is not set.")?;
    let hash = path.as_os_str().as_encoded_bytes().iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
    let dir = cache.join(format!("dewim/run/{hash:016x}"));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join(path.file_stem().unwrap_or("program".as_ref())))
}

fn compile(path: &Path, compiler: &str, args: impl Fn(&str) -> Vec<String>) -> Res {
    compile_to(path, output(path)?, compiler, args)
}

fn compile_to(path: &Path, out: PathBuf, compiler: &str, args: impl Fn(&str) -> Vec<String>) -> Res {
    let dir = path.parent().unwrap_or(Path::new("/"));
    // So that an old program never runs in place of one that didn't compile.
    let _ = fs::remove_file(&out);
    let out = out.to_string_lossy().into_owned();
    let (ok, ms, _, log) = work(path, Command::new(compiler).args(args(&out)).current_dir(dir))?;
    Ok(if ok { ready(vec![out], dir, Some(ms), log) } else { failed(dir, ms, log) })
}

/// Build the whole project, then run the program this file belongs to. The
/// debugger asks for the unoptimised build, which has debug information.
fn cargo(path: &Path, project: &Path, release: bool) -> Res {
    let mut cmd = Command::new(program(&["cargo"])?);
    cmd.args(["build", "--message-format=json-render-diagnostics"]).env("CARGO_TERM_COLOR", "always").current_dir(project);
    if release {
        cmd.arg("--release");
    }
    let (ok, ms, out, log) = work(path, &mut cmd)?;
    if !ok {
        return Ok(failed(project, ms, log));
    }
    let made: Vec<(String, bool)> = out.lines().filter_map(|l| Json::parse(l).ok()).filter_map(|m| {
        let exe = m.get("executable").as_str()?.to_owned();
        Some((exe, m.get("target").get("src_path").as_str().is_some_and(|s| Path::new(s) == path)))
    }).collect();
    let exe = made.iter().find(|(_, mine)| *mine).or(made.first());
    let exe = exe.ok_or("This project has no program to run, only a library.")?;
    Ok(ready(vec![exe.0.clone()], project, Some(ms), log))
}

/// Runs a compiler: (success, milliseconds, its output, its messages).
fn work(path: &Path, cmd: &mut Command) -> Result<(bool, i64, String, String), String> {
    let start = Instant::now();
    let child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).spawn().map_err(|e| e.to_string())?;
    let list = || COMPILING.lock().unwrap_or_else(|e| e.into_inner());
    list().get_or_insert_with(HashMap::new).insert(path.to_owned(), child.id() as i32);
    let out = child.wait_with_output();
    if let Some(l) = list().as_mut() {
        l.remove(path);
    }
    let out = out.map_err(|e| e.to_string())?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    Ok((out.status.success(), start.elapsed().as_millis() as i64, text(&out.stdout), text(&out.stderr)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(name: &str) -> bool {
        program(&[name]).is_ok()
    }

    #[test]
    fn runs_files_on_another_computer() {
        let dir = env::temp_dir().join(format!("dewim run far {}", std::process::id()));
        fs::create_dir_all(dir.join("proj/src/bin")).unwrap();
        let go = |name: &str, text: &str| {
            let p = dir.join(name);
            fs::write(&p, text).unwrap();
            let script = far(p.extension().unwrap().to_str().unwrap(), "box").unwrap();
            let out = Command::new("sh").args(["-c", &script, "sh"]).arg(&p).current_dir(p.parent().unwrap())
                .env("XDG_CACHE_HOME", dir.join("cache")).output().unwrap();
            (String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap(), out.status.code())
        };
        assert_eq!(go("it's $me.py", "print('py')").0, "py\n");
        assert_eq!(go("-x.sh", "echo ${0##*/}; exit 3"), ("-x.sh\n".into(), "".into(), Some(3)));
        if has("gcc") {
            assert_eq!(go("a b.c", "#include <stdio.h>\nint main(){puts(\"c\");}").0, "c\n");
            let bad = go("a b.c", "int main(){ return x; }");
            assert!(bad.0.is_empty() && bad.1.contains("undeclared") && bad.2 == Some(1));
        }
        if has("cargo") {
            fs::write(dir.join("proj/Cargo.toml"), "[package]\nname=\"p\"\nversion=\"0.1.0\"\nedition=\"2021\"\n").unwrap();
            assert_eq!(go("proj/src/bin/two.rs", "fn main(){println!(\"two\")}").0, "two\n");
        }
        // The project's own Python, from a folder below.
        fs::create_dir_all(dir.join(".venv/bin")).unwrap();
        std::os::unix::fs::symlink("/bin/echo", dir.join(".venv/bin/python")).unwrap();
        assert!(go("proj/x.py", "").0.ends_with("proj/x.py\n"));
        assert!(far("txt", "box").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn compiles_and_finds_programs() {
        let dir = env::temp_dir().join(format!("dewim-run-{}", std::process::id()));
        fs::create_dir_all(dir.join("proj/src")).unwrap();
        let dir = fs::canonicalize(&dir).unwrap();
        let go = |name: &str, text: &str| {
            let p = dir.join(name);
            fs::write(&p, text).unwrap();
            handle("prepare", &obj! { "path" => p.to_string_lossy().into_owned() })
        };
        let says = |plan: &Json| {
            let cmd: Vec<&str> = plan.get("cmd").as_arr().unwrap().iter().map(|c| c.as_str().unwrap()).collect();
            let out = Command::new(cmd[0]).args(&cmd[1..]).output().unwrap();
            String::from_utf8(out.stdout).unwrap()
        };
        assert_eq!(says(&go("it's me.py", "print('py')").unwrap()), "py\n");
        assert!(go("x.txt", "").unwrap_err().contains("kind of file"));
        if has("gcc") {
            let plan = go("a b.c", "#include <stdio.h>\nint main(){puts(\"c\");}").unwrap();
            assert_eq!(says(&plan), "c\n");
            assert!(plan.get("compiled_ms").as_i64().is_some());
            let bad = go("a b.c", "int main(){ return x; }").unwrap();
            assert!(bad.get("cmd").is_null() && bad.get("log").as_str().unwrap().contains("undeclared"));
        }
        if has("rustc") {
            assert_eq!(says(&go("r.rs", "fn main(){println!(\"rs\")}").unwrap()), "rs\n");
        }
        if has("cargo") {
            fs::write(dir.join("proj/Cargo.toml"), "[package]\nname=\"p\"\nversion=\"0.1.0\"\nedition=\"2021\"\n").unwrap();
            assert_eq!(says(&go("proj/src/main.rs", "fn main(){println!(\"cargo\")}").unwrap()), "cargo\n");
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
