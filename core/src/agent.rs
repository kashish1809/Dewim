//! Coding agents with a command line, started with a question. They run in a
//! terminal tab (see pty.rs), where they ask the user what they may do.

use crate::{desktop_app, trust, Json, Res};

/// Id and program, name, and the option before the question if it needs one.
const AGENTS: &[(&str, &str, &str)] = &[("claude", "Claude Code", ""), ("codex", "Codex", ""), ("opencode", "opencode", "--prompt")];
/// Linux takes no more than 128 KB in one argument.
const MAX_PROMPT: usize = 120_000;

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
            Ok(command(&program.to_string_lossy(), option, a.str_arg("prompt")?)?.into())
        }
        _ => Err(format!("unknown command agent.{cmd}")),
    }
}

/// No option that lets the agent do anything without asking is ever added.
fn command(program: &str, option: &str, prompt: &str) -> Result<Vec<String>, String> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err("Write a question first.".into());
    }
    if prompt.len() > MAX_PROMPT {
        return Err("That is too much text to pass to an agent. Select less code.".into());
    }
    let prompt = prompt.replace('\0', "");
    Ok(if !option.is_empty() {
        vec![program.into(), format!("{option}={prompt}")]
    } else if prompt.starts_with('-') || !prompt.contains(char::is_whitespace) {
        // So that it isn't taken for an option, or for a command such as "update".
        vec![program.into(), format!("Question: {prompt}")]
    } else {
        vec![program.into(), prompt]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_only_ever_a_question() {
        let c = |option, prompt: &str| command("/bin/x", option, prompt).unwrap()[1..].to_vec();
        assert_eq!(c("", " why is\nthis slow? "), ["why is\nthis slow?"]);
        assert_eq!(c("", "--dangerously-skip-permissions now"), ["Question: --dangerously-skip-permissions now"]);
        assert_eq!(c("", "update"), ["Question: update"]);
        assert_eq!(c("--prompt", "-x y\0"), ["--prompt=-x y"]);
        assert!(command("x", "", " \n").is_err());
        assert!(command("x", "", &"é".repeat(MAX_PROMPT)).unwrap_err().contains("too much"));
    }

    #[test]
    fn needs_a_trusted_folder() {
        let a = obj! { "root" => std::env::temp_dir().to_str(), "id" => "claude", "prompt" => "hi there" };
        assert!(handle("command", &a).unwrap_err().contains("isn't trusted"));
        assert!(crate::t3code::handle("ask", &a).unwrap_err().contains("isn't trusted"));
    }
}
