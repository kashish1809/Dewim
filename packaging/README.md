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

## A new version

Change the version in `package.json`, `core/Cargo.toml`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, `PKGBUILD` and the metainfo file, add a section for it to `CHANGELOG.md`, then push a tag such as `v0.3.0`. The Package workflow on GitHub builds and tests the Arch package, builds the .deb and the AppImage, and publishes all three as a release, with that section as its notes.

The icons come from `icons/dewim.svg`: `rsvg-convert -w 48 -h 48 icons/dewim.svg -o icons/48.png`.
