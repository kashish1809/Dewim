//! Embedded Neovim: runs `nvim --embed`, attaches as a UI, and forwards
//! redraw events to the frontend, which draws the grid on a canvas.
//! Because it's real Neovim, the user's own config and plugins load.

use async_trait::async_trait;
use nvim_rs::{compat::tokio::Compat, create::tokio as create, Handler, Neovim, UiAttachOptions};
use rmpv::Value;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::{
    process::{ChildStdin, Command},
    sync::Mutex,
};

type Writer = Compat<ChildStdin>;

#[derive(Default)]
pub struct NvimState(pub Mutex<Option<Neovim<Writer>>>);

#[derive(Clone)]
struct RedrawHandler {
    app: AppHandle,
}

#[async_trait]
impl Handler for RedrawHandler {
    type Writer = Writer;

    async fn handle_notify(&self, name: String, args: Vec<Value>, _nvim: Neovim<Writer>) {
        if name == "redraw" {
            let events: Vec<serde_json::Value> = args.iter().map(to_json).collect();
            let _ = self.app.emit("nvim-redraw", events);
        }
    }
}

async fn running(state: &NvimState) -> Result<Neovim<Writer>, String> {
    state
        .0
        .lock()
        .await
        .clone()
        .ok_or_else(|| "Neovim isn't running".to_string())
}

#[tauri::command]
pub async fn nvim_start(
    app: AppHandle,
    state: State<'_, NvimState>,
    cols: i64,
    rows: i64,
) -> Result<(), String> {
    let mut guard = state.0.lock().await;
    if guard.is_some() {
        return Ok(());
    }

    let mut cmd = Command::new("nvim");
    cmd.arg("--embed");
    let handler = RedrawHandler { app: app.clone() };
    let (nvim, io, _child) = create::new_child_cmd(&mut cmd, handler)
        .await
        .map_err(|e| format!("Couldn't start nvim (is Neovim installed?): {e}"))?;

    // When Neovim quits (:qa), clear the state and tell the frontend.
    let exit_app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = io.await;
        exit_app.state::<NvimState>().0.lock().await.take();
        let _ = exit_app.emit("nvim-exit", ());
    });

    let mut opts = UiAttachOptions::new();
    opts.set_rgb(true).set_linegrid_external(true);
    nvim.ui_attach(cols, rows, &opts)
        .await
        .map_err(|e| e.to_string())?;

    *guard = Some(nvim);
    Ok(())
}

/// Send keys in Neovim's notation, e.g. "i", "<Esc>", "<C-w>".
#[tauri::command]
pub async fn nvim_input(state: State<'_, NvimState>, keys: String) -> Result<(), String> {
    running(&state)
        .await?
        .input(&keys)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn nvim_resize(state: State<'_, NvimState>, cols: i64, rows: i64) -> Result<(), String> {
    running(&state)
        .await?
        .ui_try_resize(cols, rows)
        .await
        .map_err(|e| e.to_string())
}

/// Run an Ex command, e.g. "edit foo.rs" or "cd ~/project".
#[tauri::command]
pub async fn nvim_command(state: State<'_, NvimState>, command: String) -> Result<(), String> {
    running(&state)
        .await?
        .command(&command)
        .await
        .map_err(|e| e.to_string())
}

/// MessagePack value -> JSON, so the event can be sent to the webview.
fn to_json(v: &Value) -> serde_json::Value {
    use serde_json::Value as J;
    match v {
        Value::Nil => J::Null,
        Value::Boolean(b) => J::Bool(*b),
        Value::Integer(i) => i
            .as_i64()
            .map(J::from)
            .or_else(|| i.as_u64().map(J::from))
            .unwrap_or(J::Null),
        Value::F32(f) => J::from(*f as f64),
        Value::F64(f) => J::from(*f),
        Value::String(s) => J::String(match s.as_str() {
            Some(s) => s.to_owned(),
            None => String::from_utf8_lossy(s.as_bytes()).into_owned(),
        }),
        Value::Binary(b) => J::String(String::from_utf8_lossy(b).into_owned()),
        Value::Array(a) => J::Array(a.iter().map(to_json).collect()),
        Value::Map(m) => J::Object(
            m.iter()
                .map(|(k, v)| {
                    let key = match k {
                        Value::String(s) => s.as_str().unwrap_or_default().to_owned(),
                        other => other.to_string(),
                    };
                    (key, to_json(v))
                })
                .collect(),
        ),
        Value::Ext(_, _) => J::Null,
    }
}
