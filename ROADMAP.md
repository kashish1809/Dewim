# Roadmap

## Done

- Code editor with tabs, language servers, search, quick open and command palette
- Neovim in a tab, with your own config
- LaTeX: build, problem list, PDF beside the source, jumps both ways
- Office documents: ONLYOFFICE editing and a read-only LibreOffice view
- Notebooks, Markdown preview, terminal, Git panel, settings

## To check on a real desktop

These parts are written and tested with stand-ins, but have not run against the real thing yet:

- ONLYOFFICE editing: the download, the container, and saving back to the file
- Language servers other than Pyright
- Pull and push over SSH and HTTPS
- Terminal copy and paste

## Next

- Workspace trust: ask before starting language servers in a new folder
- Split editors
- Watch files for changes instead of checking when the window gets focus
- Stage part of a file
- Inlay hints and semantic colours from language servers
- `ipywidgets` and other interactive notebook output
- Windows and macOS (the terminal is Linux only for now)
