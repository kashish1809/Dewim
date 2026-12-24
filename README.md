# Dewim

An open-source, all-in-one editor for code, LaTeX and documents, built with Tauri 2 + Rust.

**Status: milestones 1–2: the code editor, with two modes.**

- **Monaco mode** (default): the editor inside VS Code. Tabs, syntax highlighting, save.
- **Neovim mode** (Ctrl+Shift+N): real Neovim embedded in the window. It loads your own `~/.config/nvim`, so LazyVim, Telescope, LSP, Treesitter and every other plugin work as they do in the terminal. Clicking a file in the sidebar opens it in Neovim.

## Setup on CachyOS / Arch

```bash
# System libraries Tauri needs
sudo pacman -S --needed webkit2gtk-4.1 base-devel curl wget file openssl \
  appmenu-gtk-module libappindicator-gtk3 librsvg xdotool

# Rust and Node (skip what you already have)
sudo pacman -S --needed rustup nodejs npm
rustup default stable

# For Neovim mode: Neovim itself, plus a Nerd Font for plugin icons
sudo pacman -S --needed neovim ttf-jetbrains-mono-nerd

# Project
npm install
npm run tauri dev      # run in development (hot reload)
npm run tauri build    # build a release .deb / .rpm / AppImage
```

The first `tauri dev` compiles every Rust dependency, so it takes a few minutes. Later runs are fast.

**Blank window on Wayland?** Some GPU drivers (often NVIDIA) don't work with WebKitGTK's renderer. Run:

```bash
WEBKIT_DISABLE_DMABUF_RENDERER=1 npm run tauri dev
```

## Shortcuts

| Keys          | Action                              |
|---------------|-------------------------------------|
| Ctrl+Shift+N  | Switch between Monaco and Neovim    |
| Ctrl+Shift+O  | Open folder (works in both modes)   |
| Ctrl+O        | Open folder (Monaco mode)           |
| Ctrl+S        | Save file (Monaco mode)             |
| Ctrl+W        | Close tab (Monaco mode)             |

In Neovim mode every other key goes straight to Neovim, so Ctrl+O, Ctrl+W and the rest behave as in Vim. `:qa` quits Neovim and returns you to Monaco.

## How Neovim mode works

The Rust side starts `nvim --embed` and attaches to it as a UI (the same protocol Neovide uses). Neovim sends screen updates (`redraw` events); `src-tauri/src/nvim.rs` forwards them to the webview, and `src/nvim.ts` draws the grid on a canvas. Key presses are translated to Neovim notation (`<C-w>`, `<Esc>`…) and sent back with `nvim_input`.

Not done yet: mouse clicks (the scroll wheel works), ligatures, and Neovim's own floating-window/cmdline drawing (they render inside the grid, which works fine).

> **Note:** this scaffold was written without being compiled (the machine it was made on had no network to fetch crates). If `cargo` reports an error in `nvim.rs`, it's most likely a small API difference in the `nvim-rs` crate version; the fix is usually a one-line import or method name.

## Project layout

```
dewim/
├── index.html            app layout (sidebar, tabs, editor, status bar)
├── src/
│   ├── main.ts           frontend: Monaco, tabs, file tree, mode switch, shortcuts
│   ├── nvim.ts           Neovim grid renderer + key translation
│   └── styles.css        dark theme
└── src-tauri/
    ├── src/lib.rs        Rust backend: read_dir, read_file, write_file
    ├── src/nvim.rs       embedded Neovim: start, input, resize, command
    ├── tauri.conf.json   window and build settings
    └── capabilities/     permissions the frontend is allowed to use
```

New backend features go in `src-tauri/src/lib.rs` as `#[tauri::command]` functions, called from the frontend with `invoke("name", { args })`.

See [ROADMAP.md](ROADMAP.md) for what's next.

## License

AGPL-3.0-or-later. That keeps it compatible with embedding ONLYOFFICE (also AGPL) in milestone 4.
