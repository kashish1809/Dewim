# Dewim roadmap

## 1. Code editor core ✅
Folder tree, tabs, Monaco editor, open/save via Rust commands.

## 2. Neovim mode ✅ (first version)
Embedded `nvim --embed` with your own config and plugins.
- [ ] Mouse clicks and drag (`nvim_input_mouse`)
- [ ] Font and size settings, ligatures
- [ ] Faster drawing: only redraw changed rows
- [ ] Optional: `ext_cmdline` / `ext_popupmenu` so the command line and completion menu use Dewim's own UI

## 3. LaTeX
- Build with `latexmk` from a Rust command; show errors in a panel
- PDF preview pane with pdf.js, auto-reload on build
- SyncTeX: click in the PDF to jump to the source line and back
- Monaco mode: LaTeX syntax + `texlab` language server
- Neovim mode: already covered by `vimtex` if you use it

## 4. Office documents (.docx, .xlsx, .pptx)
- Run ONLYOFFICE Document Server locally (Docker)
- Rust side serves the file to it and handles its save callback
- Open office files in a pane through ONLYOFFICE's JavaScript API
- Lighter fallback for viewing only: render .docx to HTML

## 5. Everything else
- Markdown with live preview
- Built-in terminal (`portable-pty` in Rust + xterm.js)
- Language servers for Monaco mode (rust-analyzer, basedpyright…)
- Jupyter notebooks
- Git panel (status, diff, commit)
- Settings file and command palette
