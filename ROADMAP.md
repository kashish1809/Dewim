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
- A debugger for Python, C, C++ and Rust
- A commit graph with search, file history and actions
- GitHub pull requests and issues
- Asking an agent about code, problems and program output

## To check on a real desktop

These parts are written and tested with stand-ins, but have not run against the real thing yet:

- The office view updating after a save in ONLYOFFICE
- Language servers other than rust-analyzer, clangd, Pyright and TypeScript, which are tested on GitHub
- Pull and push over SSH and HTTPS
- Terminal copy and paste
- GitHub pull requests and issues with the real `gh`
- Starting a T3 Code thread, and asking Claude Code, Codex and opencode, with the real programs

## Next

- `ipywidgets` and other interactive notebook output
- Windows and macOS (the terminal is Linux only for now)
