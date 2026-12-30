# Dewim

One open-source editor for code, LaTeX, notebooks and office documents. Built with Tauri 2 and Rust.

## What it does

| Area | Features |
|------|----------|
| Code | Monaco (the editor inside VS Code), tabs, split view, language servers, diagnostics, rename, formatting |
| Neovim | Real Neovim in a tab, with your own `~/.config/nvim` and plugins |
| LaTeX | Build with `latexmk`, problem list, PDF beside the source, jump between PDF and source, templates, word count |
| Documents | `.docx`, `.xlsx`, `.pptx` and more: view them in Dewim, and edit them in ONLYOFFICE with its button |
| Notebooks | Open, edit and run `.ipynb` files with plain Python, no Jupyter needed |
| Markdown | Live preview with tables, highlighted code and maths |
| Export | Markdown files and notebooks as PDF, Word or one HTML file, with formulas, tables, code, images and references |
| References | Find a paper at Crossref or arXiv by title, author, DOI or arXiv number, add it to your `.bib` file and cite it |
| Results | Numbers, tables and figures from your code show in LaTeX and Markdown reports, which update when the code runs again |
| Files | PDF viewer with search, images, CSV tables, move to trash, duplicate, rename |
| Code colours | For most programming languages, LaTeX and markup, in the dark and the light theme. The palette button above the code turns them off and on |
| Running | F5 runs the open file (Python, JavaScript, TypeScript, C, C++, Rust, Go, Java, shell and more) and shows its time, CPU time and peak memory. Notebook cells show their time too |
| Debugging | Breakpoints, stepping, the call stack, variables, values on hover and a debug console, for Python (no extra packages needed), C, C++ and Rust (with GDB) |
| Agents | A T3 Code button: runs Claude Code, Codex and others on your folder, and their edits show up live |
| Tools | Terminal, Git panel (stage single lines, resolve conflicts, stash, amend, blame), problems list, outline, search in files, quick open, command palette, settings, live CPU and memory use in the status bar |

## Install on CachyOS / Arch

```bash
git clone https://github.com/kashish1809/Dewim.git && cd Dewim/packaging
makepkg -si
```

That builds Dewim and installs it like any other app, with a menu entry and the `dewim` command:

```bash
dewim ~/my-project          # open a folder
dewim notes.md main.rs:40   # open files, at a line
```

To work on Dewim itself:

```bash
sudo pacman -S --needed webkit2gtk-4.1 base-devel librsvg libappindicator-gtk3 rustup nodejs npm
rustup default stable
npm install
npm run tauri dev
```

The first build compiles every Rust package, so it takes a few minutes.

Install only what you need for the rest (Neovim must be 0.8 or newer):

```bash
sudo pacman -S --needed neovim ttf-jetbrains-mono-nerd       # Neovim, plugin icons
sudo pacman -S --needed texlive-basic texlive-latexextra texlive-binextra texlive-fontsrecommended   # LaTeX
sudo pacman -S --needed libreoffice-fresh                    # view office documents in Dewim
paru -S onlyoffice-bin                                       # edit them in ONLYOFFICE, with its button
sudo pacman -S --needed pandoc-cli                           # export Markdown and notebooks
sudo pacman -S --needed texlive-xetex texlive-latexrecommended texlive-fontsrecommended   # better PDFs from exports
sudo pacman -S --needed ripgrep                              # faster search
sudo pacman -S --needed rust-analyzer texlab clang gopls     # language servers
sudo pacman -S --needed gdb                                  # debug C, C++ and Rust
```

### Office documents

Dewim shows office documents read-only, as LibreOffice renders them. To edit one, press **Open in ONLYOFFICE** (Ctrl+Alt+O). It opens in the ONLYOFFICE desktop app, and Dewim's view updates when you save there.

### Export

Press the export button above a Markdown file or a notebook, or use "Export as PDF, Word or HTML" in the command palette. What is on screen is exported, saved or not.

- PDFs are made by LaTeX if XeLaTeX is installed, and by LibreOffice otherwise. In a folder you don't trust it is always LibreOffice, because a formula can make LaTeX read other files.
- Text in Arabic, Hebrew, Hindi, Thai and similar scripts also goes through LibreOffice, which sets it correctly.
- Images on the web are not downloaded; the document links to them.
- Citations such as `[@key]` are filled in when the front matter names a `bibliography`.
- SVG images need `librsvg`, PDF images need `poppler`, and WebP and AVIF images need `imagemagick`.

### References

"Find a paper and cite it" searches your own `.bib` file, Crossref and arXiv. The one you choose is added to the document's `.bib` file with a key like `lecun2015deep`, and cited at the cursor. A paper that is there already is cited with the key it has. Dewim sends only the words you type, with `curl`.

### Reports that update themselves

In a Python file or a notebook cell that Dewim runs:

```python
import dewim
dewim.value("accuracy", 0.93, "{:.1%}")
dewim.table("scores", rows)      # a DataFrame, a list of dicts, or rows with columns=[...]
dewim.figure("loss", plt)        # matplotlib, a Pillow image, or the path of an image
```

"Insert result" puts one of them at the cursor: `\result{accuracy}` in LaTeX, `{{accuracy}}` in Markdown. When the code runs again, the Markdown preview refreshes and an open LaTeX document is built again (the "Build on new results" switch in the LaTeX panel turns that off). The Results panel lists every result with its value, which file made it, and where it is used. It marks those that are missing, or whose code has changed since.

Everything is in plain files in the project's `results` folder, so LaTeX reports build without Dewim too. "Copy dewim.py into the project" does the same for the programs. Programs in other languages can write `results/dewim.json` themselves, and Dewim makes the LaTeX files from it in trusted folders (`python dewim.py results` does so without Dewim):

```json
{
  "accuracy": {"type": "value", "text": "93.0%", "from": "model.R", "time": 1798628249},
  "scores": {"type": "table", "columns": ["model", "f1"], "rows": [["A", "0.91"]], "right": [false, true]},
  "loss": {"type": "figure", "files": ["loss.pdf", "loss.png"]}
}
```

`from` (from the folder that holds `results`) and `time` (in seconds since 1970) are optional. Names are letters, digits and `_`, with single dots or dashes between them.

### T3 Code

[T3 Code](https://github.com/pingdotgg/t3code) is a separate open-source program that runs coding agents such as Claude Code and Codex. Press its button in the side rail (Ctrl+Alt+A) to open the current folder in it.

- With its command line installed (`npm install -g t3`), it opens in a Dewim window, already signed in.
- With only its app installed (`paru -S t3code-bin`), that app opens instead.

You also need at least one agent, signed in: run `claude auth login` or `codex login`. If Dewim started T3 Code, quitting Dewim stops it, and Dewim asks first. Dewim is not affiliated with T3 Tools.

**Blank window on Wayland?** Dewim works around the usual NVIDIA problem by itself. If the window still stays blank, start it like this:

```bash
WEBKIT_DISABLE_DMABUF_RENDERER=1 dewim
```

## Shortcuts

| Keys | Action |
|------|--------|
| Ctrl+Shift+P | All commands |
| Ctrl+P | Open a file by name |
| Ctrl+O | Open folder |
| Ctrl+S, Ctrl+Alt+S | Save, save all |
| Ctrl+W | Close tab |
| Ctrl+\ | Split the editor (tabs can also be dragged across) |
| Ctrl+1, Ctrl+2 | Go to the left or right side |
| Ctrl+Shift+N | Switch between Monaco and Neovim |
| Ctrl+Shift+F | Search in files |
| F5, Shift+F5 | Run the open file, stop it |
| F6 | Debug the open file, or pause it while it runs |
| F9 | Add or remove a breakpoint on the current line (or click left of the line number) |
| F5, F10, F11, Shift+F11 | While debugging: continue, step over, step into, step out |
| Ctrl+` | Terminal |
| Ctrl+Alt+B | Build LaTeX |
| Ctrl+Alt+J | Show the cursor's place in the PDF |
| Ctrl+Shift+V | Markdown preview |
| Ctrl+Alt+O | Open the document in ONLYOFFICE |
| Ctrl+Alt+A | Open the folder in T3 Code |
| Ctrl+T | Find a function or type in the whole project |
| Ctrl+Shift+M | Problems |
| Ctrl+F, Alt+Left | In a PDF: find, go back after a link |
| F2, Delete | In the file list: rename, move to trash |
| Shift+Enter | Run notebook cell |
| Ctrl+, | Settings |

In Neovim and the terminal, plain Ctrl keys go to them, so Ctrl+W and Ctrl+P work as usual there. The same goes for F5 in Neovim; use the Run button.

### Coming from VS Code

Settings > Import… (or "Import settings and shortcuts from VS Code" in the command palette) reads your settings and keybindings from VS Code, VS Code Insiders, Code - OSS or VSCodium, Flatpak builds included. It shows what it would change before it changes anything:

- Font, font size, tab size, word wrap, minimap, and the theme as Dark or Light
- Code editor options that Monaco shares with VS Code, such as rulers, relative line numbers or how whitespace shows
- Your shortcuts, for Dewim's own commands and for the code editor; a shortcut that VS Code gives to the editor wins while the editor has the keyboard
- Start in Neovim, if you use the Neovim extension

It lists what it leaves out and why: settings for one language, colour changes, terminal and file settings, extension settings, and shortcuts that are two keys in a row for Dewim's own commands. Remove, next to Import…, takes the imported editor options and shortcuts off again.

## How it's built

```
core/         the backend: standard library only, no dependencies
src-tauri/    the window: one command in, events out
src/          the interface: TypeScript, one file per feature
```

GitHub runs these tests on every push, and also starts the real desktop window.

Every feature is a module in `core/src` (`handle("command", args)`) and a file in `src/` (`init(app)`). `src/types.ts` lists what a feature can use.

```bash
cd core && cargo test                                       # backend tests
npm run build && npm test                                   # the app in Chrome, with the real backend
cargo run --example devserver -- ../dist 1421               # after `npm run build`: Dewim in a browser
```

The dev server listens only on your own computer. It can run programs, so stop it when you're done.

## Security

- Some language servers (rust-analyzer, for one) run build scripts from the project. Dewim asks before it starts them in a new folder. Your answer is kept in `~/.config/dewim/trusted.json`.
- In a folder you haven't trusted, Git runs no hooks and none of the programs that the repository's own `.git/config` names (filters, diff and merge drivers, ssh and signing programs, credential helpers).
- In a folder you haven't trusted, exporting reads no images or references outside it, and never runs LaTeX. Scripts in the document don't reach the exported file.
- Notebooks never run by themselves. Their output and Markdown files are cleaned before they are shown.

## License

AGPL-3.0-or-later, the same as ONLYOFFICE.
