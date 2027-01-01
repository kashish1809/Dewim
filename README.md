# Dewim

One open-source editor for code, LaTeX, notebooks and office documents. Built with Tauri 2 and Rust.

![Dewim with code, a language server's hints and a terminal](docs/images/editor.png)

## Download

Get the newest version from the [releases page](https://github.com/kashish1809/Dewim/releases/latest), for 64-bit Linux and Windows:

| System | File | Install |
|---|---|---|
| CachyOS, Arch, Manjaro | `dewim-<version>-1-x86_64.pkg.tar.zst` | `sudo pacman -U dewim-*.pkg.tar.zst` |
| Debian, Ubuntu | `Dewim_<version>_amd64.deb` | `sudo apt install ./Dewim_*_amd64.deb` |
| Any Linux | `Dewim_<version>_amd64.AppImage` | `chmod +x Dewim_*.AppImage && ./Dewim_*.AppImage` |
| Windows 10 (1809 or newer), Windows 11 | `Dewim_<version>_x64-setup.exe` | Open it. It installs for you alone and needs no administrator |

Windows warns about the installer, because it isn't signed with a paid certificate and Windows doesn't know who made it. When it says **Windows protected your PC**, press **More info**, then **Run anyway**. Only do this with a file from the releases page above. [Dewim on Windows](#dewim-on-windows) says what is different there.

[CHANGELOG.md](CHANGELOG.md) says what changed in each version.

Dewim updates itself from the releases page. With Settings > Update automatically on, as it is at first, it looks soon after it starts and once a day, downloads a new version and offers it in the status bar. Installing the Arch or Debian package asks for your password; the AppImage replaces itself. The new version starts when you press Restart. On Windows, Dewim asks about unsaved files, closes, and opens again as the new version; other Dewim windows are closed too. Settings > Version has Check now.

## What it does

| Area | Features |
|------|----------|
| Code | Monaco (the editor inside VS Code), tabs, split view, language servers, diagnostics, rename, formatting |
| Neovim | Real Neovim in a tab, with your own `~/.config/nvim` and plugins |
| LaTeX | Build with `latexmk`, problem list, PDF beside the source, jump between PDF and source, templates, word count |
| Documents | `.docx`, `.xlsx`, `.pptx` and more: view them in Dewim, and edit them in ONLYOFFICE with its button |
| Notebooks | Open, edit and run `.ipynb` files with plain Python, no Jupyter needed. Interactive widgets (`ipywidgets`, `interact`, `tqdm.notebook`), and a table of your variables that opens lists, arrays and DataFrames |
| Markdown | Live preview with tables, highlighted code, maths and Mermaid diagrams |
| Notes | Links between Markdown notes with `[[double brackets]]`, backlinks, tags, properties, bookmarks, search, daily notes, templates, a graph of your notes and canvases. Coding agents can read and write them through `dewim mcp` |
| Export | Markdown files and notebooks as PDF, Word or one HTML file, with formulas, tables, code, images and references |
| References | Find a paper at Crossref or arXiv by title, author, DOI or arXiv number, add it to your `.bib` file and cite it |
| Results | Numbers, tables and figures from your code show in LaTeX and Markdown reports, which update when the code runs again |
| Over SSH | Open a folder on another computer: edit, run, search and use Git and terminals there |
| Files | PDF viewer with search, images, CSV tables, move to trash, duplicate, rename |
| Code colours | For most programming languages, LaTeX and markup, in the dark and the light theme. The palette button above the code turns them off and on |
| Spelling | Checks LaTeX, Markdown, BibTeX titles, text files and notebooks with the hunspell dictionaries you have installed, and suggests fixes with Ctrl+. |
| Snippets | Your own and the project's, in VS Code's format |
| Running | F5 runs the open file (Python, JavaScript, TypeScript, C, C++, Rust, Go, Java, shell and more) and shows its time, CPU time and peak memory. Notebook cells show their time too |
| Tests | A tree of the project's tests: run one, a file, all or the failed ones, see why and where they failed, and debug Python tests. For pytest, unittest, `cargo test`, Node's test runner, Vitest, Jest and `go test` |
| Commands | Run named commands such as "build" or "start server" with one click: your own, and those in `package.json`, Makefiles, Cargo and VS Code tasks |
| Debugging | Breakpoints (also with a condition, a hit count or a message instead of stopping), stepping, the call stack, variables, values on hover and a debug console, for Python (no extra packages needed), C, C++ and Rust (with GDB) |
| Safety | Unsaved text comes back after a crash or a power cut. Auto save, if you want it: after a pause, or when you leave a file or the window |
| Tools | Terminal, Git panel (stage single lines, resolve conflicts, stash, amend, blame), problems list, outline, search and replace in files with a preview, quick open, command palette, settings, live CPU and memory use in the status bar |
| Agents | A T3 Code button: runs Claude Code, Codex and others on your folder, and their edits show up live. Ask an agent about selected code, a problem or a program's output |
| Commit graph | All branches as lanes in a tab, with diffs, search and the history of a file. Check out, branch, tag, cherry-pick, revert, merge, reset and compare from there |
| GitPilot | The whole of [GitPilot](https://github.com/vinayakkam/gitpilot), a Git manager, in a tab on the open folder: changes down to single hunks, history, branches, remotes, pull requests and its assistant |
| GitHub | Pull requests and issues: read, comment, review, merge and create them, with checks and changed files |
| Plugins | Small JavaScript programs of your own or from others, which add commands, panels, completions or formatters. They run apart from Dewim and can only do what you allow |

## Build it yourself on CachyOS / Arch

```bash
git clone --recurse-submodules https://github.com/kashish1809/Dewim.git && cd Dewim/packaging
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
git submodule update --init   # GitPilot, if you cloned without --recurse-submodules
npm install
npm run tauri dev
```

The first build compiles every Rust package, so it takes a few minutes. [Building on Windows](#build-it-yourself-on-windows) is further down.

Install only what you need for the rest (Neovim must be 0.8 or newer):

```bash
sudo pacman -S --needed neovim ttf-jetbrains-mono-nerd       # Neovim, plugin icons
sudo pacman -S --needed texlive-basic texlive-latexextra texlive-binextra texlive-fontsrecommended   # LaTeX
sudo pacman -S --needed libreoffice-fresh                    # view office documents in Dewim
paru -S onlyoffice-bin                                       # edit them in ONLYOFFICE, with its button
sudo pacman -S --needed ripgrep                              # faster search, and regular expressions in it
sudo pacman -S --needed pandoc-cli                           # export Markdown and notebooks
sudo pacman -S --needed texlive-xetex texlive-latexrecommended texlive-fontsrecommended   # better PDFs from exports
sudo pacman -S --needed rust-analyzer texlab clang gopls     # language servers
sudo pacman -S --needed gdb                                  # debug C, C++ and Rust
sudo pacman -S --needed hunspell-en_us                       # spell check (or hunspell-en_gb, hunspell-de, hunspell-fr…)
sudo pacman -S --needed openssh sshfs                         # folders on another computer
sudo pacman -S --needed github-cli                           # pull requests and issues, then: gh auth login
```

## Build it yourself on Windows

Install Git, Node.js, Rust and Microsoft's C++ build tools, then open a new terminal:

```powershell
winget install Git.Git OpenJS.NodeJS Rustlang.Rustup
winget install Microsoft.VisualStudio.2022.BuildTools --override "--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```

```powershell
git clone --recurse-submodules https://github.com/kashish1809/Dewim.git
cd Dewim
npm install
npm run tauri dev              # work on Dewim itself
npm run tauri build            # or make the installer, in src-tauri\target\release\bundle\nsis
```

## Dewim on Windows

The installer puts Dewim in `%LOCALAPPDATA%\Dewim`, in the Start menu and in your PATH, so the `dewim` command works in terminals you open after that. Dewim draws its window with Microsoft's WebView2, which Windows 11 has; if it is missing, the installer downloads it. To remove Dewim, use Windows' Settings > Apps. Your settings stay.

Install only what you need for the rest:

```powershell
winget install Git.Git                            # Git panel, commit graph
winget install Neovim.Neovim                      # Neovim
winget install BurntSushi.ripgrep.MSVC            # faster search, and regular expressions in it
winget install Python.Python.3.13                 # notebooks, Python
winget install MiKTeX.MiKTeX                      # LaTeX
winget install JohnMacFarlane.Pandoc              # export Markdown and notebooks
winget install TheDocumentFoundation.LibreOffice  # view office documents in Dewim
winget install ONLYOFFICE.DesktopEditors          # edit them in ONLYOFFICE, with its button
winget install GitHub.cli                         # pull requests and issues, then: gh auth login
```

Where this page names a folder, Windows has another one:

| On Linux | On Windows |
|---|---|
| `~/.config/dewim` | `%APPDATA%\dewim` |
| `~/.local/state/dewim`, `~/.local/share/dewim`, `~/.cache/dewim` | `%LOCALAPPDATA%\dewim-data` |
| `~/.config/nvim` | `%LOCALAPPDATA%\nvim` |

What doesn't work there, or not as well:

- Folders on another computer can't be opened, because that needs `sshfs`.
- Debugging C, C++ and Rust needs GDB and a program that GCC built, as MinGW does. GDB can't read the debug information of Microsoft's compiler, which Rust uses too unless you choose its `gnu` toolchain. Python needs nothing extra.
- Spelling: Windows has no packages of hunspell dictionaries. Put the `.aff` and `.dic` files of your language in a folder, and name that folder in the `DICPATH` environment variable.
- LaTeX: `latexmk` from MiKTeX also needs Perl, such as `winget install StrawberryPerl.StrawberryPerl`.
- To open a file from the Explorer in Dewim, use **Open with** and choose `dewim.exe` once. The installer changes none of your file types.

Dewim on Windows is new and has been used far less than on Linux. Please report what goes wrong.

## Using Dewim

### Spelling

Dewim underlines words that aren't in the dictionary and leaves out commands, maths, code, links, citations, acronyms, and words with digits or capitals inside. With the cursor on the word, Ctrl+. offers what could be meant, adds the word to your dictionary or ignores it in this file.

- Settings has a switch, the language, and a switch for comments in code, which is off at first.
- Your own words are in `~/.config/dewim/dictionary.txt`, one on each line. "Edit your spelling dictionary" in the command palette opens it.
- In Neovim, use Neovim's own spell check.

### Snippets

Dewim reads snippets in [VS Code's format](https://code.visualstudio.com/docs/editing/userdefinedsnippets), comments and trailing commas included. They are offered while you type, in notebook cells too. The command palette has:

- **Edit snippets for this language**: yours, in `~/.config/dewim/snippets/`
- **Edit snippets for this project**: in the folder's `.vscode/`, where VS Code finds them too
- **Save selection as snippet…** and **Insert snippet…**

Changes count as soon as you save. If a file has a mistake, Dewim says in which line.

### Notes

![A note with its links, its preview with a diagram, and the Notes panel](docs/images/notes.png)

Any folder of Markdown files works as notes:

- **Links**: `[[Note]]`, `[[Note|shown text]]`, `[[Note#Heading]]` and `[[Note#^block]]` link notes by name. Typing `[[` offers your notes, Ctrl+click follows a link, and a link to a note that isn't there offers to make it. `![[Note]]` shows a note, a section or an image inside another. Renaming a note with **Rename note…** changes the links to it.
- **Preview**: links, embeds, `==highlights==`, callouts (`> [!tip] Title`), footnotes, task lists you can tick, and Mermaid diagrams.
- **The Notes panel**: the backlinks of the open note, mentions that aren't links yet (with **Link it**), its properties (the YAML at the top), all tags as a tree, and bookmarks.
- **Search notes…** understands `"a phrase"`, `tag:#idea`, `path:folder`, `file:name` and `-word`.
- **Daily notes**: **Open today's note** (Ctrl+Alt+D), with yesterday's and tomorrow's beside it. **New note from a template…** fills `{{title}}`, `{{date}}` and `{{time}}`. Settings > Notes says where daily notes, templates and pasted images go.
- **Graph**: **Show the graph of notes** draws every note and link; **Show this note's graph** shows the open note's neighbours.
- **Canvas**: `.canvas` files hold cards, notes and links on a board you can arrange, with undo. **New canvas** makes one.

### Notes for coding agents

`dewim mcp [folder]` serves a folder's notes over the Model Context Protocol, so a coding agent can search them, read them with their backlinks and tags, and add to them. For Claude Code:

```bash
claude mcp add dewim -- dewim mcp ~/notes
```

Settings > Agents shows this line for the open folder. The agent can only write Markdown files inside that folder, and only once you trust the folder in Dewim.

### Office documents

Dewim shows office documents read-only, as LibreOffice renders them. To edit one, press **Open in ONLYOFFICE** (Ctrl+Alt+O). It opens in the ONLYOFFICE desktop app, and Dewim's view updates when you save there.

### Unsaved work

About a second after you type, Dewim keeps a copy of the unsaved text, so it comes back if Dewim or the computer stops. If the file changed on disk meanwhile, Dewim asks what to keep, and can keep both. A copy goes when you save the file or close it without saving. Work from another folder waits until you open that folder. Files of several MB are copied less often, and files over 10 million characters not at all. Text in Neovim has Neovim's own swap files.

Settings > Auto save is off at first, so nothing on disk changes until you save. It never overwrites a file that another program changed, and LaTeX's "Build on save" waits for a save of your own.

### Replace in files

The search panel shows the old and the new text of every match. Untick what should stay, then replace all, one file, or one match. With the `.*` button on, `$1`, `$2` and so on stand for the groups, `$&` for the whole match and `$$` for a dollar sign.

- A file that changed after the search is left alone, and the panel says so. So are read-only and UTF-16 files. Binary files, links, files over 5 MB and what `.gitignore` leaves out aren't searched.
- Files with unsaved changes are changed in their tab, and stay unsaved.
- Undo in the panel takes back the last replace, until you close Dewim or open another folder.

### Notebooks

Cells run in the `.venv` or `venv` next to the notebook or in a folder above it, otherwise in the system's Python.

**Variables** in the notebook's bar shows what your cells have set. Click a name to open it: lists, dicts and objects as a tree, numpy arrays and pandas or polars DataFrames as a grid with 100 rows at a time, which you can sort and filter (`> 5`, `= Oslo`, or part of a text). Looking never changes your data, and never runs a class's own `__repr__` or properties. Sorting and filtering stop at 5 million rows or 5 seconds.

**Widgets** need the `ipywidgets` package, version 8, in the same Python:

```bash
sudo pacman -S --needed python-ipywidgets    # the system's Python
%pip install ipywidgets                      # in a cell, for a virtual environment
```

Dewim draws the standard controls itself, so widgets that bring their own JavaScript (anywidget, Plotly's FigureWidget, ipympl) show a note instead, and so do the audio, video, tags and game controller widgets. A saved notebook keeps a line of text for each widget; run the cell to use it again. Callbacks run between cells: while a cell runs, what you do with a widget waits.

### Tests

The flask button in the side rail lists the tests. The triangles left of the line numbers run a test too, and a right-click there offers more, such as debugging it. Finding and running tests needs a trusted folder.

- Python uses pytest if the project's `.venv` or `venv` (or else the system's Python) has it, and unittest if not.
- Vitest and Jest show their results when they are done; the others show each test as it ends. Stable Rust doesn't say how long a single test took.
- Tests that only exist when they run, such as those a Rust macro or a loop makes, show up after the first run.

### Commands

The commands you add for a project are kept in its `.dewim/commands.json`, which you can share through Git; those for all projects are in your settings. They run in your own shell (`$SHELL`, or `cmd.exe` on Windows), in a terminal tab. VS Code tasks are only read, and those that need VS Code itself, such as `${input:...}`, are left out.

### Breakpoints

Right-click left of a line number to give a breakpoint a condition, a hit count or a message. A message can show values, as in `total is {total}`. If the debugger refuses a condition, the breakpoint turns hollow and the list says why. A condition that fails while the program runs stops there.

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

### Ask an agent

Select some code and choose **Ask an agent…** from the right-click menu (Ctrl+Alt+Q), or press the small robot button beside a problem in the problems list or above a terminal. Dewim adds the file, the lines, the code and the error to your question, and shows you exactly what it sends. It saves your open files first, because agents read them from disk.

- **T3 Code**, with its command line installed: starts a new thread in the folder at once, with the access you set in T3 Code (full access, unless you changed it). If it can't take the question, Dewim offers to copy it, for you to paste with Ctrl+V.
- **Claude Code, Codex or opencode** in a terminal tab. Dewim never tells them to skip their own questions.

### Folders on another computer

Only on Linux.

**Open folder over SSH…**, on the start page and in the command palette, offers the computers in `~/.ssh/config` and takes addresses such as `me@example.com:2222`. Then choose a folder. The status bar shows the computer, with a menu to open a terminal, reconnect and disconnect.

- Dewim uses your own `ssh`, with its keys, agent and settings. If ssh asks something, such as a password or whether you know the computer, it does so in a terminal tab. Dewim doesn't store or read the answer.
- Files are mounted with `sshfs`. Terminals, Run (F5), commands and Git run on the other computer, with the programs installed there. So does search, if `ripgrep` is installed there; without it, searching is slow.
- Language servers, debugging, the test panel, notebook cells, checking out pull requests, coding agents and the programs of plugins need a folder on this computer. LaTeX, exports, office previews and Neovim run on this computer and work on the mounted files.
- Changes made on the other computer show up after 3 to 10 seconds, and later in very big folders.
- If the connection is lost, Dewim says so within about half a minute. With keys it reconnects by itself. Unsaved text stays open.
- Run shows the time, but not the memory, and `import dewim` for reports isn't available there.
- Only connect to computers you trust: links on them can point to files on yours.

### GitPilot

[GitPilot](https://github.com/vinayakkam/gitpilot) is a Git manager by Vinayak Kamath and Kashish R Shetty, and it runs inside Dewim. Run **GitPilot: open** from the command palette, or press **Open in GitPilot** above the commit graph, and it opens in a tab on the open folder's repository, in Dewim's theme. Shortcuts it doesn't use, such as Ctrl+P and Ctrl+W, go to Dewim.

- It keeps its own repositories, settings and sign-ins, the same ones the GitPilot app uses, if you have it.
- It runs Git without the precautions Dewim takes in folders you haven't trusted, so it opens only once you trust the folder.
- Remote control from a phone, other computers and GitPilot's updates stay with the GitPilot app. Dewim's updates bring GitPilot's.

![GitPilot's history in a Dewim tab](docs/images/gitpilot.png)

### GitHub

The GitHub panel (Ctrl+Alt+H) uses GitHub's own command line, `gh`, and the account you signed in to there, on github.com and on GitHub Enterprise servers. Dewim never sees your token. Comments, reviews, merges and everything else that others can see are only sent when you press their button. Pictures in comments are shown as links, as Dewim loads nothing from the web, and comments on single lines can be read but not written.

### Plugins

"Plugins" in the command palette, or Settings > Plugins, installs them from a folder or a public Git address, after showing what they want to do. A plugin whose files change is off until you allow it again. "Create a plugin…" makes a working example that starts again when you save it. [docs/plugins.md](docs/plugins.md) has the whole API, and `examples/plugins` has a word count, a TODO list and one that sorts lines.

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
| Ctrl+Shift+H | Replace in files |
| F5, Shift+F5 | Run the open file, stop it |
| F6 | Debug the open file, or pause it while it runs |
| F9 | Add or remove a breakpoint on the current line (or click left of the line number) |
| Ctrl+Alt+R | Run the test at the cursor |
| F5, F10, F11, Shift+F11 | While debugging: continue, step over, step into, step out |
| Ctrl+` | Terminal |
| Ctrl+Alt+B | Build LaTeX |
| Ctrl+Alt+J | Show the cursor's place in the PDF |
| Ctrl+Shift+V | Markdown preview |
| Ctrl+Alt+O | Open the document in ONLYOFFICE |
| Ctrl+Alt+A | Open the folder in T3 Code |
| Ctrl+Alt+Q | Ask an agent about the selected code |
| Ctrl+Alt+G | Commit graph |
| Ctrl+Alt+H | GitHub pull requests and issues |
| Ctrl+T | Find a function or type in the whole project |
| Ctrl+Shift+M | Problems |
| Ctrl+. | Fix the problem or the misspelled word at the cursor |
| Ctrl+F, Alt+Left | In a PDF: find, go back after a link |
| F2, Delete | In the file list: rename, move to trash |
| Shift+Enter | Run notebook cell |
| Ctrl+, | Settings |

In Neovim and the terminal, plain Ctrl keys go to them, so Ctrl+W and Ctrl+P work as usual there. The same goes for F5 in Neovim; use the Run button.

### Coming from VS Code

Settings > Import… (or "Import settings, shortcuts and snippets from VS Code" in the command palette) reads them from VS Code, VS Code Insiders, Code - OSS or VSCodium, Flatpak builds included. It shows what it would change before it changes anything:

- Font, font size, tab size, word wrap, minimap, auto save, and the theme as Dark or Light
- Code editor options that Monaco shares with VS Code, such as rulers, relative line numbers or how whitespace shows
- Your shortcuts, for Dewim's own commands and for the code editor; a shortcut that VS Code gives to the editor wins while the editor has the keyboard
- Your snippets. A snippet whose name Dewim's file already has stays as it is in Dewim
- Start in Neovim, if you use the Neovim extension

It lists what it leaves out and why: settings for one language, colour changes, terminal and file settings, extension settings, and shortcuts that are two keys in a row for Dewim's own commands. Remove, next to Import…, takes the imported editor options and shortcuts off again, but not the snippets.

## How it's built

```
core/            the backend: standard library only, no dependencies
src-tauri/       the window: one command in, events out
src/             the interface: TypeScript, one file per feature
vendor/gitpilot  GitPilot, as a Git submodule: its backend is a plugin of the window, its page a frame in a tab
```

GitHub runs these tests on Linux and the backend's also on Windows, and starts the real desktop window on both.

Every feature is a module in `core/src` (`handle("command", args)`) and a file in `src/` (`init(app)`). `src/types.ts` lists what a feature can use.

```bash
cd core && cargo test                                       # backend tests
npm run build && npm test                                   # the app in Chrome, with the real backend
node tests/widgets.mjs                                      # the same for widgets, with ipywidgets from pip
node tests/ssh.mjs far@localhost                            # folders over SSH; .github/workflows/ssh.yml sets up the user
cargo run --example devserver -- ../dist 1421               # after `npm run build`: Dewim in a browser
```

The dev server listens only on your own computer. It can run programs, so stop it when you're done.

## Security

- Some language servers (rust-analyzer, for one) run build scripts from the project. Dewim asks before it starts them in a new folder. Your answer is kept in `~/.config/dewim/trusted.json`.
- Copies of unsaved text are in `~/.local/state/dewim/backups`, readable only by you.
- In a folder you haven't trusted, Git runs no hooks and none of the programs that the repository's own `.git/config` names (filters, diff and merge drivers, ssh and signing programs, credential helpers). The same goes for the Git that `gh` starts. Staging a submodule there waits for your trust, because a submodule has a config of its own.
- Tests, and commands that come with a folder, run only after you trust it. Your own commands for all projects always run.
- In a folder you haven't trusted, exporting reads no images or references outside it, and never runs LaTeX. Scripts in the document don't reach the exported file.
- Plugins run in workers without access to the network, your files or Dewim's backend. What you allow them goes through Dewim, which checks each request; [docs/plugins.md](docs/plugins.md) says how, and what it doesn't stop.
- A folder on another computer is trusted by the computer's address and the folder's path. Its files are mounted in `$XDG_RUNTIME_DIR/dewim/ssh`, which only you can read, and unmounted when you quit.
- Notebooks never run by themselves. Their output and Markdown files are cleaned before they are shown.
- An update is installed only if its signature matches the key built into Dewim, and only for the version it was signed for, so an older release can't be passed off as a new one.

## License

AGPL-3.0-or-later, the same as ONLYOFFICE. The text is in [LICENSE](LICENSE). GitPilot, in `vendor/gitpilot`, is under the MIT License, in [its own LICENSE](vendor/gitpilot/LICENSE).
