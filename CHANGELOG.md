# Changes

## Unreleased

- **Notes**: links between Markdown notes in double brackets, with completion, Ctrl+click and previews on hover; embedded notes, callouts, highlights, footnotes, task boxes and Mermaid diagrams in the preview; a Notes panel with backlinks, unlinked mentions, properties, tags and bookmarks; search of the notes; renaming that keeps links; daily notes and templates; a graph of the notes; and `.canvas` boards
- **Notes for coding agents**: `dewim mcp [folder]` serves a folder's notes over the Model Context Protocol. Agents can search and read them, and write Markdown notes inside the folder once it is trusted
- A Restart for an update that was cancelled no longer restarts Dewim at the next quit

## 0.3.1

Dewim now updates itself from its GitHub releases.

### Download

| System | File | Install |
|---|---|---|
| CachyOS, Arch, Manjaro | `dewim-0.3.1-1-x86_64.pkg.tar.zst` | `sudo pacman -U dewim-0.3.1-1-x86_64.pkg.tar.zst` |
| Debian, Ubuntu | `Dewim_0.3.1_amd64.deb` | `sudo apt install ./Dewim_0.3.1_amd64.deb` |
| Any Linux | `Dewim_0.3.1_amd64.AppImage` | `chmod +x Dewim_0.3.1_amd64.AppImage && ./Dewim_0.3.1_amd64.AppImage` |

Install this version by hand once, from this page. Later versions update themselves.

### What's new

- **Updates**: Dewim looks for a new version soon after it starts and once a day, downloads it, and offers it in the status bar. Installing the Arch or Debian package asks for your password; the AppImage replaces itself. **Restart** starts the new version. An update is used only if it is signed with Dewim's key and names its version. Turn it off with **Settings > Update automatically**, which is on at first
- **Settings** is three groups, General, Editor and More, without the hint lines under each setting
- **Less memory**: with a large file open, the editor page uses about 40 to 60 MB less. Its JavaScript heap now grows by a quarter instead of doubling before it collects garbage

## 0.3.0

The first release of Dewim: one editor for code, LaTeX, notebooks and office documents, for Linux.

![Code with a language server's hints and colours, and a terminal below](docs/images/editor.png)

### Download

| System | File | Install |
|---|---|---|
| CachyOS, Arch, Manjaro | `dewim-0.3.0-1-x86_64.pkg.tar.zst` | `sudo pacman -U dewim-0.3.0-1-x86_64.pkg.tar.zst` |
| Debian, Ubuntu | `Dewim_0.3.0_amd64.deb` | `sudo apt install ./Dewim_0.3.0_amd64.deb` |
| Any Linux | `Dewim_0.3.0_amd64.AppImage` | `chmod +x Dewim_0.3.0_amd64.AppImage && ./Dewim_0.3.0_amd64.AppImage` |

All three are for 64-bit Intel and AMD processors. Install Git too, for the Git panel and the commit graph. Everything else is optional: Neovim, LaTeX, Pandoc, ripgrep, language servers and the rest are listed in the [README](https://github.com/kashish1809/Dewim#build-it-yourself-on-cachyos--arch), and Dewim says what is missing when you need it.

### What's in it

- **Code**: Monaco, the editor inside VS Code, with tabs, split view and language servers for diagnostics, hints, rename, formatting and go to definition. Real Neovim in a tab, with your own config and plugins
- **Notebooks**: open, edit and run `.ipynb` files with plain Python, no Jupyter needed, with widgets and a table of your variables
- **LaTeX and Markdown**: build with `latexmk`, the PDF beside the source, and a live Markdown preview with maths, tables and code
- **Documents**: view `.docx`, `.xlsx` and `.pptx`, and edit them in ONLYOFFICE
- **Git**: a Git panel that stages single lines and resolves conflicts, and a commit graph with all branches, diffs, search and file history. GitHub pull requests and issues through `gh`
- **GitPilot in a tab**: the whole of [GitPilot](https://github.com/vinayakkam/gitpilot), a Git manager, runs inside Dewim on the open folder. Open it from the command palette or with **Open in GitPilot** above the commit graph. It uses the GitPilot app's repositories, settings and sign-ins, and starts only in folders you trust
- **Running and debugging**: F5 runs the open file and measures it; breakpoints and stepping for Python, C, C++ and Rust; a test tree for pytest, `cargo test`, Vitest, Jest, `go test` and more
- **Folders over SSH**, a terminal, search and replace in files, snippets, plugins, crash recovery, and an import of your VS Code settings, shortcuts and snippets

![Markdown with its live preview](docs/images/markdown.png)

![A notebook](docs/images/notebook.png)

![The commit graph, with a commit's changes](docs/images/graph.png)

![GitPilot's history, branches and a commit's changes in a Dewim tab](docs/images/gitpilot.png)

### Fixed just before the release

- The last line of every notebook code cell was cut off. Cells now show all their lines, in the editor's font
- After a rename across files, a language server that doesn't watch files, such as bash-language-server, gets the new text of the files that weren't open
- Choosing one test runs it with Vitest 4 and later, and Vitest's tests show where they are
- Faster in big repositories: Git's status after a clone or a checkout (120 ms to 21 ms in a clone of Neovim), the commit graph (506 ms to 66 ms for its first page), file history, blame and search

### Known limits

- Linux only for now. Windows and macOS need a terminal of their own first
- Over SSH there are no language servers, debugging, tests or notebook cells yet
