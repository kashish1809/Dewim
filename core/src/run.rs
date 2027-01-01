//! Works out how to run a file, and compiles it first when it has to be.
//! The program itself runs in a terminal (see pty.rs), which measures it.

use crate::{commands, desktop_app, jupyter, os::{self, Start}, results, ssh, Json, Res};
#[cfg(windows)]
use crate::tool;
use std::{
    collections::HashMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::Instant,
};

/// Compilers at work, by the file they compile, so they can be stopped.
static COMPILING: Mutex<Option<HashMap<PathBuf, i32>>> = Mutex::new(None);

/// Programs, the Arch package that has them, and winget's.
const PACKAGES: &[(&str, &str, &str)] = &[
    // Clang from LLVM.LLVM would need Visual Studio's libraries too. This one is GCC with all it needs.
    ("cc", "gcc", "BrechtSanders.WinLibs.POSIX.UCRT"), ("c++", "gcc", "BrechtSanders.WinLibs.POSIX.UCRT"), ("gdb", "gdb", "BrechtSanders.WinLibs.POSIX.UCRT"),
    ("rustc", "rustup", "Rustlang.Rustup"), ("cargo", "rustup", "Rustlang.Rustup"), ("go", "go", "GoLang.Go"), ("node", "nodejs", "OpenJS.NodeJS"),
    ("java", "jdk-openjdk", "EclipseAdoptium.Temurin.25.JDK"), ("ruby", "ruby", "RubyInstallerTeam.Ruby.3.4"), ("php", "php", "PHP.PHP.8.4"), ("lua", "lua", "DEVCOM.Lua"),
    ("perl", "perl", "StrawberryPerl.StrawberryPerl"), ("Rscript", "r", "RProject.R"), ("julia", "julia", "Julialang.Julia"), ("zig", "zig", "zig.zig"),
    ("runghc", "ghc", ""), ("fish", "fish", ""), ("zsh", "zsh", ""), ("bash", "bash", "Git.Git"),
];

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "prepare" => prepare(&os::canonicalize(a.str_arg("path")?).map_err(|e| e.to_string())?),
        "cancel" => {
            if let Ok(path) = os::canonicalize(a.str_arg("path")?) {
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
    let list = COMPILING.lock().unwrap_or_else(|e| e.into_inner());
    for (_, pid) in list.iter().flatten().filter(|(p, _)| which(p)) {
        os::end_tree(*pid as u32); // still in the list, and so not yet waited for
    }
}

pub(crate) fn program(names: &[&str]) -> Result<String, String> {
    let found = desktop_app::find(names);
    #[cfg(windows)]
    let found = match names {
        ["bash"] => bash(),
        ["Rscript"] => found.or_else(rscript),
        _ => found,
    };
    found.map(|p| os::path_text(&p)).ok_or_else(|| {
        let name = names[names.len() - 1];
        match PACKAGES.iter().find(|(p, _, id)| *p == name && !(cfg!(windows) && id.is_empty())) {
            Some((_, package, id)) => format!("{name} isn't installed. Install it with: {}", os::install(package, id)),
            None => format!("{name} isn't installed."),
        }
    })
}

/// The bash that comes with Git. Windows has one too, but that runs Linux, where the paths here mean nothing.
#[cfg(windows)]
fn bash() -> Option<PathBuf> {
    let windows_own = |dir: &Path| dir.iter().any(|d| ["System32", "Sysnative", "WindowsApps"].iter().any(|w| d.eq_ignore_ascii_case(w)));
    let mut dirs = os::search_path();
    dirs.retain(|d| !windows_own(d));
    // Git\cmd is in PATH, and bash in Git\bin.
    dirs.extend(os::find("git").iter().flat_map(|git| git.ancestors().skip(2).take(2)).map(|d| d.join("bin")));
    os::find_in("bash", &dirs)
}

/// R's installer doesn't put it into PATH.
#[cfg(windows)]
fn rscript() -> Option<PathBuf> {
    let all = fs::read_dir(Path::new(&std::env::var_os("ProgramFiles")?).join("R")).ok()?.flatten();
    all.map(|v| v.path().join("bin/Rscript.exe")).filter(|p| p.is_file()).max_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
}

/// The Python for a file: that of its project, or else the one that is installed.
pub(crate) fn python(file: &Path) -> PathBuf {
    let found = jupyter::find_python(file);
    #[cfg(windows)]
    if !(found.is_absolute() && found.is_file()) {
        return installed_python().unwrap_or(found);
    }
    found
}

/// `python`, or the launcher `py`. Where Python isn't installed, Windows has a python.exe that
/// only says so, or opens its shop, in the same folder where a Python from there would be. So
/// one from that folder has to answer first, and so has a script that stands in for Python,
/// which can't be given the long arguments that Dewim's helpers are.
#[cfg(windows)]
pub(crate) fn installed_python() -> Option<PathBuf> {
    let dirs = os::search_path();
    let files = ["python.exe", "python.bat", "python.cmd", "py.exe", "python3.exe"];
    files.iter().flat_map(|name| dirs.iter().map(move |d| d.join(name))).find_map(|path| {
        // Not is_file: what the shop puts there is no file to most of Windows, but it starts.
        fs::symlink_metadata(&path).ok().filter(|m| !m.is_dir())?;
        let exe = path.extension().is_some_and(|e| e == "exe");
        let from_shop = path.iter().any(|d| d.eq_ignore_ascii_case("WindowsApps"));
        if exe && !from_shop {
            return Some(path);
        }
        let says = |args: &[&str]| tool::run(os::command(&path).args(args), "python", 10).ok().and_then(|out| String::from_utf8(out).ok());
        says(&["--version"])?.starts_with("Python 3").then_some(())?;
        if exe { Some(path) } else { says(&["-c", "import sys; print(sys.executable)"]).map(|p| PathBuf::from(p.trim())).filter(|p| p.is_file()) }
    })
}

/// {cmd, cwd, compiled_ms, log}. `cmd` is null when it doesn't compile; `log` says why.
fn prepare(path: &Path) -> Res {
    let file = os::path_text(path);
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
            let mut plan = ready(vec![os::path_text(&python(path)), file.clone()], dir, None, String::new());
            if let (Json::Obj(plan), Some((name, value))) = (&mut plan, results::python_path()) {
                plan.insert("env".into(), obj! { name => value });
            }
            Ok(plan)
        }
        "js" | "mjs" | "cjs" => with(&["node"], &[]),
        "ts" | "mts" => match program(&["bun", "tsx"]) {
            Ok(p) if Path::new(&p).file_stem().is_some_and(|n| n == "bun") => with(&["bun"], &["run"]),
            Ok(_) => with(&["tsx"], &[]),
            Err(_) => with(&["node"], &[]), // since version 23.6 it runs TypeScript itself
        },
        "sh" | "bash" => with(&["bash"], &[]),
        // Windows refuses every script of PowerShell until the user changes that, or a program asks like this.
        "ps1" if cfg!(windows) => with(&["pwsh", "powershell"], &["-ExecutionPolicy", "Bypass", "-File"]),
        "bat" | "cmd" if cfg!(windows) => Ok(ready(commands::for_cmd(&format!("\"{}\"", file.replace('/', "\\"))), dir, None, String::new())),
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
        "c" => {
            let cc = program(&["gcc", "clang", "cc"])?;
            compile(path, &cc, |out| with_libraries(&cc, &["-O2", "-Wall", "-fdiagnostics-color=always", &file, "-o", out], &["-lm", "-pthread"]))
        }
        "cc" | "cpp" | "cxx" => {
            let cc = program(&["g++", "clang++", "c++"])?;
            compile(path, &cc, |out| with_libraries(&cc, &["-O2", "-Wall", "-std=c++20", "-fdiagnostics-color=always", &file, "-o", out], &["-pthread"]))
        }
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

/// On Windows, Clang uses Visual Studio's libraries, which have these parts built in and not by these names.
fn with_libraries(compiler: &str, args: &[&str], libraries: &[&str]) -> Vec<String> {
    let own = cfg!(windows) && Path::new(compiler).file_stem().is_some_and(|n| n.to_string_lossy().starts_with("clang"));
    args.iter().chain(libraries.iter().filter(|_| !own)).map(|a| a.to_string()).collect()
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
    let file = os::path_text(path);
    let dir = path.parent().unwrap_or(Path::new("/"));
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let out = || output(path, "-debug"); // never in place of the optimised program
    match ext.as_str() {
        "c" => {
            let cc = program(&["gcc", "clang", "cc"])?;
            compile_to(path, out()?, &cc, |o| with_libraries(&cc, &["-g", "-O0", "-Wall", &file, "-o", o], &["-lm", "-pthread"]))
        }
        "cc" | "cpp" | "cxx" => {
            let cc = program(&["g++", "clang++", "c++"])?;
            compile_to(path, out()?, &cc, |o| with_libraries(&cc, &["-g", "-O0", "-Wall", "-std=c++20", &file, "-o", o], &["-pthread"]))
        }
        "rs" => match dir.ancestors().find(|d| d.join("Cargo.toml").is_file()) {
            Some(project) => cargo(path, project, false),
            None => compile_to(path, out()?, &program(&["rustc"])?, |o| ["--edition=2021", "-g", "-C", "opt-level=0", "-o", o, &file].map(String::from).to_vec()),
        },
        _ => Err("Dewim can debug Python, C, C++ and Rust files.".into()),
    }
}

fn ready(cmd: Vec<String>, cwd: &Path, ms: Option<i64>, log: String) -> Json {
    obj! { "cmd" => cmd, "cwd" => os::path_text(cwd), "compiled_ms" => ms, "log" => log }
}

fn failed(cwd: &Path, ms: i64, log: String) -> Json {
    obj! { "cmd" => Json::Null, "cwd" => os::path_text(cwd), "compiled_ms" => ms, "log" => log }
}

/// Where the compiled program goes: one folder for each source file. `more` ends its name.
fn output(path: &Path, more: &str) -> Result<PathBuf, String> {
    let cache = os::own_folder("XDG_CACHE_HOME", ".cache").ok_or("HOME is not set.")?;
    let hash = path.as_os_str().as_encoded_bytes().iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
    let dir = cache.join(format!("run/{hash:016x}"));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut name = path.file_stem().unwrap_or("program".as_ref()).to_owned();
    name.push(more);
    name.push(std::env::consts::EXE_SUFFIX);
    Ok(dir.join(name))
}

/// Take away an older program, so that it never runs in place of one that didn't compile.
fn clear(out: &Path) -> Result<(), String> {
    match fs::remove_file(out) {
        Err(e) if e.kind() != ErrorKind::NotFound && cfg!(windows) => {
            // Windows doesn't remove a program that runs, but lets it have another name.
            for n in 0..50 {
                let old = out.with_extension(format!("old{n}"));
                let _ = fs::remove_file(&old); // from an earlier time, if it has ended since
                if fs::rename(out, &old).is_ok() {
                    return Ok(());
                }
            }
            Err(format!("The program from the last time can't be replaced: {e}"))
        }
        _ => Ok(()),
    }
}

fn compile(path: &Path, compiler: &str, args: impl Fn(&str) -> Vec<String>) -> Res {
    compile_to(path, output(path, "")?, compiler, args)
}

fn compile_to(path: &Path, out: PathBuf, compiler: &str, args: impl Fn(&str) -> Vec<String>) -> Res {
    let dir = path.parent().unwrap_or(Path::new("/"));
    clear(&out)?;
    let out = os::path_text(&out);
    let (ok, ms, _, log) = work(path, os::command(compiler).args(args(&out)).current_dir(dir))?;
    Ok(if ok { ready(vec![out], dir, Some(ms), log) } else { failed(dir, ms, log) })
}

/// Build the whole project, then run the program this file belongs to. The
/// debugger asks for the unoptimised build, which has debug information.
fn cargo(path: &Path, project: &Path, release: bool) -> Res {
    let mut cmd = os::command(program(&["cargo"])?);
    cmd.args(["build", "--message-format=json-render-diagnostics"]).env("CARGO_TERM_COLOR", "always").current_dir(project);
    if release {
        cmd.arg("--release");
    }
    let (ok, ms, out, log) = work(path, &mut cmd)?;
    if !ok {
        return Ok(failed(project, ms, log));
    }
    let made: Vec<(String, bool)> = out.lines().filter_map(|l| Json::parse(l).ok()).filter_map(|m| {
        let exe = os::path_text(Path::new(m.get("executable").as_str()?));
        Some((exe, m.get("target").get("src_path").as_str().is_some_and(|s| Path::new(s) == path)))
    }).collect();
    let exe = made.iter().find(|(_, mine)| *mine).or(made.first());
    let exe = exe.ok_or("This project has no program to run, only a library.")?;
    Ok(ready(vec![exe.0.clone()], project, Some(ms), log))
}

/// Runs a compiler: (success, milliseconds, its output, its messages).
fn work(path: &Path, cmd: &mut Command) -> Result<(bool, i64, String, String), String> {
    let start = Instant::now();
    let child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).own_group().spawn().map_err(|e| e.to_string())?;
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

    #[cfg(unix)]
    #[test]
    fn runs_files_on_another_computer() {
        let dir = std::env::temp_dir().join(format!("dewim run far {}", std::process::id()));
        fs::create_dir_all(dir.join("proj/src/bin")).unwrap();
        let go = |name: &str, text: &str| {
            let p = dir.join(name);
            fs::write(&p, text).unwrap();
            let script = far(p.extension().unwrap().to_str().unwrap(), "box").unwrap();
            let out = os::command("sh").args(["-c", &script, "sh"]).arg(&p).current_dir(p.parent().unwrap())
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
        let dir = std::env::temp_dir().join(format!("dewim-run-{}", std::process::id()));
        fs::create_dir_all(dir.join("proj/src")).unwrap();
        let dir = os::canonicalize(&dir).unwrap();
        let go = |name: &str, text: &str| {
            let p = dir.join(name);
            fs::write(&p, text).unwrap();
            handle("prepare", &obj! { "path" => os::path_text(&p) })
        };
        let says = |plan: &Json| {
            let cmd: Vec<&str> = plan.get("cmd").as_arr().unwrap().iter().map(|c| c.as_str().unwrap()).collect();
            assert!(!cmd.iter().any(|c| cfg!(windows) && c.contains('\\')), "{cmd:?}");
            let out = os::command(cmd[0]).args(&cmd[1..]).output().unwrap();
            String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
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
            // While it still runs, as in another window, it can be compiled again. A mistake never runs the old one.
            let slow = go("r.rs", "fn main(){ std::thread::sleep(std::time::Duration::from_secs(60)) }").unwrap();
            let mut child = os::command(slow.get("cmd").as_arr().unwrap()[0].as_str().unwrap()).spawn().unwrap();
            assert!(go("r.rs", "fn main(){ x }").unwrap().get("cmd").is_null());
            assert_eq!(says(&go("r.rs", "fn main(){println!(\"new\")}").unwrap()), "new\n");
            assert!(child.try_wait().unwrap().is_none());
            child.kill().unwrap();
            child.wait().unwrap();
        }
        if has("cargo") {
            fs::write(dir.join("proj/Cargo.toml"), "[package]\nname=\"p\"\nversion=\"0.1.0\"\nedition=\"2021\"\n").unwrap();
            assert_eq!(says(&go("proj/src/main.rs", "fn main(){println!(\"cargo\")}").unwrap()), "cargo\n");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn runs_the_scripts_of_windows() {
        let dir = std::env::temp_dir().join(format!("dewim run & scripts-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let plan = |name: &str, text: &str| {
            fs::write(dir.join(name), text).unwrap();
            let plan = handle("prepare", &obj! { "path" => os::path_text(&dir.join(name)) }).unwrap();
            plan.get("cmd").as_arr().unwrap().iter().map(|c| c.as_str().unwrap().to_owned()).collect::<Vec<_>>()
        };
        let text = |out: std::process::Output| String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n");
        let bat = plan("a b.BAT", "@echo bat\r\n");
        let out = std::os::windows::process::CommandExt::raw_arg(os::command(&bat[0]).args(&bat[1..4]), format!("\"{}\"", bat[4])).output().unwrap();
        assert_eq!(text(out), "bat\n");
        for (name, code, said) in [("it's.ps1", "Write-Output 'ps'\r\n", "ps\n"), ("a.sh", "echo \"$((40 + 2))\" \"${0##*/}\"\n", "42 a.sh\n")] {
            let cmd = plan(name, code);
            assert_eq!(text(os::command(&cmd[0]).args(&cmd[1..]).output().unwrap()), said, "{cmd:?}");
        }
        // Windows has a bash of its own, which doesn't know these files.
        assert!(!bash().unwrap().iter().any(|d| d.eq_ignore_ascii_case("System32")));
        let python = installed_python().unwrap();
        assert!(tool::run(os::command(&python).arg("--version"), "test", 30).unwrap().starts_with(b"Python 3"), "{}", python.display());
        fs::remove_dir_all(&dir).unwrap();
    }
}
