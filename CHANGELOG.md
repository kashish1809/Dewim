# Changes

## 0.4.0

Dewim now takes notes: Markdown files that link to each other by name, with a graph, canvases and daily notes. Coding agents can use them too.

![A note with its links, its preview with a diagram, and the Notes panel](docs/images/notes.png)

### Download

Dewim 0.3.1 finds this version by itself and offers it in the status bar. Everyone else installs it by hand:

| System | File | Install |
|---|---|---|
| CachyOS, Arch, Manjaro | `dewim-0.4.0-1-x86_64.pkg.tar.zst` | `sudo pacman -U dewim-0.4.0-1-x86_64.pkg.tar.zst` |
| Debian, Ubuntu | `Dewim_0.4.0_amd64.deb` | `sudo apt install ./Dewim_0.4.0_amd64.deb` |
| Any Linux | `Dewim_0.4.0_amd64.AppImage` | `chmod +x Dewim_0.4.0_amd64.AppImage && ./Dewim_0.4.0_amd64.AppImage` |

### What's new

- **Links between notes**: type `[[` and pick a note, a heading or a block. Ctrl+click follows a link, hovering shows the note, and a link to a note that isn't there offers to make it. **Rename note…** changes every link to the note, and its cards in canvases, or nothing at all when something goes wrong
- **Notes panel**: what links to the open note, mentions that aren't links yet, its properties, all tags as a tree, bookmarks, and a search that understands `tag:`, `path:`, `file:`, phrases and `-word`
- **Preview**: links, embedded notes and images, callouts, highlights, footnotes, task boxes you can tick, and Mermaid diagrams
- **Graph**: all notes and their links, or only those around the open note
- **Canvas**: `.canvas` files as a board of cards, notes and arrows, with undo
- **Daily notes and templates**: Ctrl+Alt+D opens today's note. Settings > Notes says where these notes, templates and pasted images go
- **Notes for coding agents**: `dewim mcp ~/notes` lets an agent search and read your notes over the Model Context Protocol. It can write only Markdown files inside that folder, and only once you trust the folder in Dewim. Settings > Agents has the line to copy

![The graph of a folder of notes](docs/images/notes-graph.png)

![A canvas with cards and notes](docs/images/canvas.png)

### Fixed

- When you cancelled a Restart for an update, the next ordinary quit could start Dewim again
- A plugin that asked two questions at once could have both of them shown, and one that used the clipboard could wait for ever

### Known limits

- Renaming a note in the Files panel or outside Dewim doesn't change the links to it. Use **Rename note…** for that
- Notes larger than 2 MB, and those after the first 20,000 in a folder, aren't read
- Notes in folders over SSH haven't been tried yet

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
