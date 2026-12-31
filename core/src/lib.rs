//! Dewim's backend. The window (src-tauri) and the browser dev server
//! (examples/devserver.rs) both call `dispatch` and forward events from `emit`.

#[macro_use]
pub mod json;
pub mod agent;
pub mod cli;
pub mod commands;
pub mod debug;
pub mod desktop_app;
pub mod export;
pub mod files;
pub mod git;
pub mod github;
pub mod graph;
pub mod jupyter;
pub mod latex;
pub mod lsp;
pub mod mcp;
pub mod notes;
pub mod nvim;
pub mod office;
pub mod os;
pub mod onlyoffice;
pub mod papers;
pub mod plugins;
pub mod pty;
pub mod recovery;
mod replace;
pub mod results;
pub mod run;
pub mod search;
pub mod settings;
pub mod snippets;
pub mod spell;
pub mod ssh;
pub mod system;
pub mod t3code;
pub mod testing;
mod tool;
pub mod trust;
pub mod vscode;
pub mod watch;

pub use json::Json;
use std::sync::OnceLock;

pub type Res = Result<Json, String>;
type Emitter = Box<dyn Fn(&str, &Json) + Send + Sync>;

static EMITTER: OnceLock<Emitter> = OnceLock::new();

/// Set once at start-up: how events reach the frontend.
pub fn set_emitter(f: impl Fn(&str, &Json) + Send + Sync + 'static) {
    let _ = EMITTER.set(Box::new(f));
}

/// Send an event to the frontend. Safe to call from any thread.
pub fn emit(event: &str, payload: &Json) {
    if let Some(f) = EMITTER.get() {
        f(event, payload);
    }
}

/// Run a command such as "git.status". May block, so call it off the UI thread.
pub fn dispatch(cmd: &str, args: &Json) -> Res {
    let (module, name) = cmd.split_once('.').ok_or("bad command name")?;
    let _busy = ssh::enter(cmd, args)?;
    match module {
        "agent" => agent::handle(name, args),
        "cli" => cli::handle(name, args),
        "commands" => commands::handle(name, args),
        "debug" => debug::handle(name, args),
        "export" => export::handle(name, args),
        "files" => files::handle(name, args),
        "git" => git::handle(name, args),
        "github" => github::handle(name, args),
        "graph" => graph::handle(name, args),
        "jupyter" => jupyter::handle(name, args),
        "latex" => latex::handle(name, args),
        "lsp" => {
            if name == "start" {
                trust::require(args.str_arg("root")?)?;
            }
            lsp::handle(name, args)
        }
        "notes" => notes::handle(name, args),
        "nvim" => nvim::handle(name, args),
        "office" => office::handle(name, args),
        "onlyoffice" => onlyoffice::handle(name, args),
        "papers" => papers::handle(name, args),
        "plugins" => plugins::handle(name, args),
        "pty" => pty::handle(name, args),
        "recovery" => recovery::handle(name, args),
        "results" => results::handle(name, args),
        "run" => run::handle(name, args),
        "search" => search::handle(name, args),
        "settings" => settings::handle(name, args),
        "snippets" => snippets::handle(name, args),
        "spell" => spell::handle(name, args),
        "ssh" => ssh::handle(name, args),
        "system" => system::handle(name, args),
        "t3code" => t3code::handle(name, args),
        "testing" => testing::handle(name, args),
        "trust" => trust::handle(name, args),
        "watch" => watch::handle(name, args),
        _ => Err(format!("unknown command {cmd}")),
    }
}

/// Stop child processes. Called when the window closes.
pub fn shutdown() {
    cli::shutdown(); // first, so that no later start hands its files to a closing window
    debug::shutdown();
    github::shutdown();
    jupyter::shutdown();
    latex::shutdown();
    lsp::shutdown();
    nvim::shutdown();
    pty::shutdown();
    recovery::shutdown();
    run::shutdown();
    t3code::shutdown();
    testing::shutdown();
    tool::shutdown();
    watch::shutdown();
    ssh::shutdown(); // last, when nothing uses the files there any more
}

/// Events for unit tests. The emitter can be set only once, so every test
/// that watches events subscribes here.
#[cfg(test)]
pub(crate) fn test_events() -> std::sync::mpsc::Receiver<(String, Json)> {
    use std::sync::{mpsc, Mutex, Once};
    static LISTENERS: Mutex<Vec<mpsc::Sender<(String, Json)>>> = Mutex::new(Vec::new());
    static SET: Once = Once::new();
    SET.call_once(|| {
        set_emitter(|name, payload| {
            let mut all = LISTENERS.lock().unwrap_or_else(|e| e.into_inner());
            all.retain(|tx| tx.send((name.to_owned(), payload.clone())).is_ok());
        })
    });
    let (tx, rx) = mpsc::channel();
    LISTENERS.lock().unwrap_or_else(|e| e.into_inner()).push(tx);
    rx
}
