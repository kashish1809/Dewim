//! Coding agents with a command line, started with a question. They run in a
//! terminal tab (see pty.rs), where they ask the user what they may do.

use crate::{desktop_app, os, trust, Json, Res};
use std::{fs, path::Path};

/// Id and program, name, and the option before the question if it needs one.
const AGENTS: &[(&str, &str, &str)] = &[("claude", "Claude Code", ""), ("codex", "Codex", ""), ("opencode", "opencode", "--prompt")];
/// Linux takes no more than 128 KB in one argument.
const MAX_PROMPT: usize = 120_000;
/// Windows takes 32,766 UTF-16 units for the program and all its arguments, with quotes and a
/// backslash before each quote inside. See pty.rs, which writes that line.
const MAX_LINE: usize = 32_000;

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "list" => {
            let t3 = desktop_app::find(&["t3", "t3code", "t3code-nightly"]).map(|_| obj! { "id" => "t3code", "name" => "T3 Code" });
            let others = AGENTS.iter().filter(|(id, ..)| desktop_app::find(&[id]).is_some()).map(|(id, name, _)| obj! { "id" => *id, "name" => *name });
            Ok(t3.into_iter().chain(others).collect::<Vec<_>>().into())
        }
        "command" => {
            trust::require(a.str_arg("root")?)?;
            let id = a.str_arg("id")?;
            let (_, name, option) = AGENTS.iter().find(|(i, ..)| *i == id).ok_or("Choose an agent.")?;
            let program = desktop_app::find(&[id]).ok_or_else(|| format!("{name} isn't installed any more."))?;
            let start = if cfg!(windows) { without_script(&program, name)? } else { vec![os::path_text(&program)] };
            Ok(command(start, option, a.str_arg("prompt")?)?.into())
        }
        _ => Err(format!("unknown command agent.{cmd}")),
    }
}

/// How to start a program on Windows without cmd.exe, which would cut a question off after its
/// first line. npm makes a script for each program, which only starts Node or an .exe.
fn without_script(program: &Path, name: &str) -> Result<Vec<String>, String> {
    if !program.extension().is_some_and(|e| ["cmd", "bat"].iter().any(|s| e.eq_ignore_ascii_case(s))) {
        return Ok(vec![os::path_text(program)]);
    }
    let dir = program.parent().unwrap_or(Path::new(""));
    let words = fs::read_to_string(program).ok().and_then(|text| behind_script(&text, dir));
    let mut words = words.ok_or_else(|| {
        format!("Dewim can't pass a question to {name}, because {} isn't a script of npm. Install {name} again with npm or its own installer.", os::path_text(program))
    })?;
    if words[0] == "node" {
        // As in the script: the one beside it comes first.
        let node = Some(dir.join("node.exe")).filter(|n| n.is_file()).or_else(|| desktop_app::find(&["node"]));
        let node = node.ok_or_else(|| format!("{name} needs Node.js, which isn't installed. Install it with: {}", os::install("nodejs", "OpenJS.NodeJS")))?;
        words[0] = os::path_text(&node);
    }
    Ok(words)
}

/// What a script of npm, pnpm or Yarn starts with all its arguments, `%*`: "node", its options and
/// a file, or an .exe alone. Such a line ends like this, where %dp0% is the script's folder:
/// "%_prog%" --no-warnings "%dp0%\node_modules\a\bin\a.js" %*
fn behind_script(text: &str, dir: &Path) -> Option<Vec<String>> {
    let line = text.lines().rev().find_map(|l| l.trim_end().trim_end_matches(')').trim_end().strip_suffix("%*"))?;
    // Every second part was between quotes, and is one word.
    let parts = line.split('"').enumerate();
    let mut words: Vec<&str> = parts.flat_map(|(i, p)| if i % 2 == 1 { vec![p] } else { p.split_whitespace().collect() }).collect();
    let file = words.pop()?;
    let inside = ["%dp0%", "%~dp0"].iter().find_map(|d| file.strip_prefix(d))?;
    let file = dir.join(inside.trim_start_matches('\\').replace('\\', "/"));
    if inside.contains('%') || !file.is_file() {
        return None;
    }
    let file = os::path_text(&file);
    if file.to_ascii_lowercase().ends_with(".exe") {
        return Some(vec![file]);
    }
    let options: Vec<&str> = words.iter().rev().take_while(|w| w.starts_with('-')).copied().collect();
    let node = words.iter().rev().nth(options.len())?.trim_start_matches('@');
    let node = if node == "%_prog%" { text.split_once("SET \"_prog=node").map(|_| "node")? } else { node };
    let plain = |path: &str| path.rsplit(['/', '\\']).next().is_some_and(|n| ["node", "node.exe"].iter().any(|x| n.eq_ignore_ascii_case(x)));
    if !plain(node) || options.iter().any(|o| o.contains('%')) {
        return None;
    }
    // A whole path is meant as it is. The one beside the script is looked for anyway.
    let node = if Path::new(node).is_absolute() { os::path_text(Path::new(node)) } else { "node".into() };
    Some([node].into_iter().chain(options.iter().rev().map(|o| o.to_string())).chain([file]).collect())
}

/// Whether all this fits into a command line of Windows.
fn fits(words: &[String]) -> bool {
    let size = |w: &String| w.encode_utf16().count() + w.matches(['"', '\\']).count() + 3;
    words.iter().map(size).sum::<usize>() <= MAX_LINE
}

/// No option that lets the agent do anything without asking is ever added. `start` is the program,
/// and what comes before the question.
fn command(mut start: Vec<String>, option: &str, prompt: &str) -> Result<Vec<String>, String> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err("Write a question first.".into());
    }
    let prompt = prompt.replace('\0', "");
    let long = prompt.len() > MAX_PROMPT;
    start.push(if !option.is_empty() {
        format!("{option}={prompt}")
    } else if prompt.starts_with('-') || !prompt.contains(char::is_whitespace) {
        // So that it isn't taken for an option, or for a command such as "update".
        format!("Question: {prompt}")
    } else {
        prompt
    });
    if long || cfg!(windows) && !fits(&start) {
        return Err("That is too much text to pass to an agent. Select less code.".into());
    }
    Ok(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_only_ever_a_question() {
        let c = |option, prompt: &str| command(vec!["/bin/x".into()], option, prompt).unwrap()[1..].to_vec();
        assert_eq!(c("", " why is\nthis slow? "), ["why is\nthis slow?"]);
        assert_eq!(c("", "--dangerously-skip-permissions now"), ["Question: --dangerously-skip-permissions now"]);
        assert_eq!(c("", "update"), ["Question: update"]);
        assert_eq!(c("--prompt", "-x y\0"), ["--prompt=-x y"]);
        assert!(command(vec![], "", " \n").is_err());
        assert!(command(vec![], "", &"é".repeat(MAX_PROMPT)).unwrap_err().contains("too much"));
    }

    #[test]
    fn a_line_of_windows_has_room_for_most_questions() {
        let words = |code: String| vec!["C:/Program Files/nodejs/node.exe".to_owned(), "C:/Users/me/AppData/Roaming/npm/node_modules/a/cli.js".to_owned(), code];
        assert!(fits(&words("x = 1\n".repeat(5_000))));
        assert!(!fits(&words("x = 1\n".repeat(5_500))));
        // Each of these takes two units there.
        assert!(!fits(&words("\"".repeat(16_000))) && !fits(&words("😀".repeat(16_000))) && fits(&words("é".repeat(16_000))));
    }

    /// A folder with a program of npm's, and the script that starts it, as npm writes it.
    fn installed(name: &str, file: &str, start: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("dewim agent & {name} {}", std::process::id()));
        fs::create_dir_all(dir.join("node_modules/a/bin")).unwrap();
        fs::write(dir.join("node_modules/a/bin").join(file), "console.log(JSON.stringify(process.argv.slice(2)))").unwrap();
        let head = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n";
        fs::write(dir.join("a.cmd"), format!("{head}{start}\r\n")).unwrap();
        dir
    }

    const NODE: &str = "\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n)\r\n\r\n\
        endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & set PATHEXT=%PATHEXT:;.JS;=;% & \"%_prog%\"  \"%dp0%\\node_modules\\a\\bin\\a.js\" %*";

    #[test]
    fn finds_the_program_behind_a_script() {
        let dir = installed("shim", "a.js", "");
        fs::write(dir.join("b.exe"), "MZ").unwrap();
        let js = os::path_text(&dir.join("node_modules/a/bin/a.js"));
        let found = |text: &str| behind_script(text, &dir).unwrap_or_default();
        assert_eq!(found(NODE), ["node", &js]);
        assert_eq!(found(&NODE.replace("%_prog%\" ", "%_prog%\" --no-warnings --x=1")), ["node", "--no-warnings", "--x=1", &js]);
        assert_eq!(found("@ECHO off\r\n\"%dp0%\\b.exe\"   %*\r\n"), [os::path_text(&dir.join("b.exe"))]);
        // pnpm's, an older one of npm's, and one written by hand.
        assert_eq!(found("@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\"  \"%~dp0\\node_modules\\a\\bin\\a.js\" %*\r\n) ELSE (\r\n  node  \"%~dp0\\node_modules\\a\\bin\\a.js\" %*\r\n)"), ["node", &js]);
        assert_eq!(found("@node \"%~dp0node_modules\\a\\bin\\a.js\" %*"), ["node", &js]);
        let whole = if cfg!(windows) { "C:/Program Files/nodejs/node.exe" } else { "/usr/bin/node" };
        assert_eq!(found(&format!("@\"{whole}\" \"%~dp0node_modules\\a\\bin\\a.js\" %*\r\n")), [whole, &js]);
        for other in [
            "", "@echo hi %*", "@python \"%~dp0node_modules\\a\\bin\\a.js\" %*", "@node \"%~dp0gone.js\" %*", "@node \"%~dp0%X%.js\" %*", "@node a.js %*",
            "\"%_prog%\" \"%dp0%\\node_modules\\a\\bin\\a.js\" %*", "@node %OPTS% \"%~dp0node_modules\\a\\bin\\a.js\" %*",
        ] {
            assert!(found(other).is_empty(), "{other}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// The whole way, with a question that cmd.exe would change or cut off.
    #[cfg(windows)]
    #[test]
    fn a_question_arrives_whole_on_windows() {
        let dir = installed("run", "a.js", NODE);
        let question = "What is \"this\" & %PATH%?\n\nFile: a.txt, line 1\n\n```\nC:\\x\\ | ^ é 日本\n```";
        let words = command(without_script(&dir.join("a.cmd"), "A").unwrap(), "", question).unwrap();
        let out = os::command(&words[0]).args(&words[1..]).output().unwrap();
        let got = Json::parse(&String::from_utf8(out.stdout).unwrap()).unwrap();
        assert_eq!(got.as_arr().unwrap()[0].as_str(), Some(question));
        fs::write(dir.join("a.cmd"), "@python x.py %*").unwrap();
        assert!(without_script(&dir.join("a.cmd"), "A").unwrap_err().contains("npm"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn needs_a_trusted_folder() {
        let a = obj! { "root" => std::env::temp_dir().to_str(), "id" => "claude", "prompt" => "hi there" };
        assert!(handle("command", &a).unwrap_err().contains("isn't trusted"));
        assert!(crate::t3code::handle("ask", &a).unwrap_err().contains("isn't trusted"));
    }
}
