# Dewim as an Arch package

```bash
cd packaging
makepkg -sif
```

This builds the last commit of your checkout and installs it, with a menu entry. Commit your changes first, or they are left out. Later builds are faster, because `src/` is kept.

To build the tagged release from GitHub instead, run `DEWIM_SOURCE=tag makepkg -sif`. To remove Dewim, run `sudo pacman -R dewim`.

## Start it

```bash
dewim                      # the last session
dewim ~/project            # a folder
dewim main.rs:12:5         # a file, at line 12 and column 5
dewim --new-window notes.md
```

Files open in the Dewim window that is already open. If your terminal gives no activation token, Wayland only highlights that window in the task bar.

To open a file type in Dewim by default, right-click a file in Dolphin and choose **Properties**, then **Change** beside the type. Office documents are not on Dewim's list, so they stay with ONLYOFFICE.

The window's size is kept in `~/.config/dewim/window.json`. Delete it to start over.

## The installer for Windows

`npm run tauri build` makes it on Windows, from `src-tauri/tauri.windows.conf.json`. `src-tauri/windows/hooks.nsh` has Dewim's own steps in it: they put its folder in the user's PATH and take it out again. `test-windows.mjs` installs it, uses it and removes it, which changes the PATH of the computer for a while, so run that only on a test machine. The installer isn't signed with a certificate, so Windows warns about it; its signature for updates is separate.

## A new version

Change the version in `package.json`, `core/Cargo.toml`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, `PKGBUILD` and the metainfo file, add a section for it to `CHANGELOG.md`, then push a tag such as `v0.3.0`. The Package workflow on GitHub builds and tests the Arch package and the installer for Windows, builds the .deb and the AppImage, and publishes all four as a release, with that section as its notes.

The icons come from `icons/dewim.svg`: `rsvg-convert -w 48 -h 48 icons/dewim.svg -o icons/48.png`.
