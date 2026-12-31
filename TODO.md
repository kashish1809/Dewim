# To do

What is left before the first release, and after it. [ROADMAP.md](ROADMAP.md) lists what is done.

## Fix

- [ ] Two plugin checks sometimes fail in local runs with stand-ins, and the cause isn't known. Both passed in the last 14 full runs, and they have not failed on GitHub.
  - "Programs and clipboard": a command runs `sort`, then writes and reads the clipboard, but its last line never shows in the plugin's log.
  - "Questions and messages": when a plugin asks two questions at once, the second should be refused, but was answered once.
- [ ] Fix whatever the checks on a real desktop below turn up.

## Before the first release

- [ ] Add a `LICENSE` file with the text of the GNU AGPL v3. The README names the licence, but the text is missing.
- [ ] Use Dewim on a KDE Plasma (Wayland) laptop for a few days
- [ ] Go through the list below, at least GitHub, T3 Code and the clipboard
- [ ] Make the repository public. Until then, the `git clone` in the README works only for those with access.
- [ ] Set the version, tag it (`v…`), which builds and tests the Arch package, and publish the release
- [ ] Delete the merged branches: `next`, `lighter-start` and `vscode-import`

## Check on a real desktop

These parts are written and tested with stand-ins, but have not run against the real thing yet.

Accounts and agents:

- [ ] GitHub pull requests and issues with the real `gh`
- [ ] Starting a T3 Code thread. It starts at once, with full access unless T3 Code is set otherwise.
- [ ] Asking Claude Code, Codex and opencode, with the real programs
- [ ] Pull and push over SSH and HTTPS

Editing and documents:

- [ ] Terminal copy and paste
- [ ] The office view updating after a save in ONLYOFFICE
- [ ] Exporting with Arch's own Pandoc and LaTeX packages
- [ ] Formulas in PDFs that LibreOffice makes from an export
- [ ] Spell check with dictionaries other than en_US; their rules are tested with small examples

Code:

- [ ] Tests with Vitest and Jest: their reports are read as documented, but neither has been run
- [ ] Conditions on breakpoints with GDB versions other than 15
- [ ] Language servers other than rust-analyzer, clangd, Pyright and TypeScript, which are tested on GitHub

Plugins and SSH:

- [ ] The clipboard, programs and the network for plugins in the desktop window
- [ ] Installing a plugin from a real Git server
- [ ] Folders over SSH on servers other than Linux, and over slow connections

## Later

Not started:

- [ ] A menu bar
- [ ] Matching the themes of ONLYOFFICE and T3 Code to Dewim's
- [ ] Notebook output that brings its own JavaScript, such as Plotly charts
- [ ] Windows and macOS (the terminal is Linux only for now)

Limits of what is there:

- [ ] Over SSH: language servers, debugging, the test panel, notebook cells, checking out pull requests, coding agents and the programs of plugins. They need a folder on this computer for now.
- [ ] Over SSH: memory use in Run, and `import dewim` for reports
- [ ] GitHub: writing comments on single lines. They can only be read for now.
