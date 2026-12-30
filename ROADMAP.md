# Roadmap

## Done

- Code editor with tabs, language servers, search, quick open and command palette
- Neovim in a tab, with your own config
- LaTeX: build, problem list, PDF beside the source, jumps both ways
- Office documents: a read-only LibreOffice view, and a button that opens them in the ONLYOFFICE app
- Notebooks, Markdown preview, terminal, Git panel, settings
- Split editors, and a trust question before language servers start in a new folder
- Live file watching, staging of single lines, merge conflicts and blame
- Inlay hints, semantic colours, project symbols and a problems list
- An Arch package, and opening files with the `dewim` command
- T3 Code for coding agents
- Running a file with its time and memory, and CPU and memory use in the status bar
- Auto save, and unsaved text that comes back after a crash
- Replace in files, with a preview and undo
- Spell check with the hunspell dictionaries, for LaTeX, Markdown, BibTeX, text and notebooks
- Snippets of your own and of a project, in VS Code's format
- Interactive widgets (`ipywidgets`) in notebooks, and a table of the notebook's variables
- A commit graph with search, file history and actions
- GitHub pull requests and issues
- Asking an agent about code, problems and program output
- A debugger for Python, C, C++ and Rust, with conditions, hit counts and messages on breakpoints
- A test panel for Python, Rust, JavaScript, TypeScript and Go
- Saved commands, and those found in the project's files
- Export of Markdown and notebooks to PDF, Word and HTML
- Paper search at Crossref and arXiv, with clean BibTeX entries
- Reports in LaTeX and Markdown that update when the code behind them runs
- Plugins in plain JavaScript, kept apart from Dewim, with permissions
- Folders on another computer over SSH, with terminals, Run, commands, Git and search there

## To check on a real desktop

These parts are written and tested with stand-ins, but have not run against the real thing yet:

- The office view updating after a save in ONLYOFFICE
- Language servers other than rust-analyzer, clangd, Pyright and TypeScript, which are tested on GitHub
- Pull and push over SSH and HTTPS
- Terminal copy and paste
- Folders over SSH on servers other than Linux, and over slow connections
- Spell check with dictionaries other than en_US; their rules are tested with small examples
- GitHub pull requests and issues with the real `gh`
- Starting a T3 Code thread, and asking Claude Code, Codex and opencode, with the real programs
- Tests with Vitest and Jest: their reports are read as documented, but neither has been run
- Conditions on breakpoints with GDB versions other than 15
- Formulas in PDFs that LibreOffice makes from an export
- Exporting with Arch's own Pandoc and LaTeX packages
- The clipboard, programs and the network for plugins in the desktop window, and installing a plugin from a real Git server

## Next

- Notebook output that brings its own JavaScript, such as Plotly charts
- Windows and macOS (the terminal is Linux only for now)
