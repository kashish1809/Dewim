// The Agents group in Settings: the command that gives a coding agent the open folder's
// notes, served by `dewim mcp` (core/src/mcp.rs).

import { onWindows } from "./paths";
import { settingsSections } from "./settings";
import { h, type App } from "./types";

/** A word for a shell, quoted only when it needs to be: for a POSIX one, and on Windows for PowerShell and cmd. */
function quote(word: string): string {
  return /^[\w@%+=:,./-]+$/.test(word) ? word : onWindows ? `"${word}"` : `'${word.replace(/'/g, `'\\''`)}'`;
}

export function init(app: App): void {
  settingsSections.push(({ group, row }) => {
    const command = `claude mcp add dewim -- dewim mcp ${quote(app.root() ?? ".")}`;
    const copy = () => navigator.clipboard.writeText(command)
      .then(() => app.toast("Command copied."), () => app.toast("Couldn't copy.", "error"));
    return [group("Agents",
      row("Notes for agents", h("div", { class: "settings-buttons" },
        h("code", {}, command),
        h("button", { type: "button", title: "Copy the command", onclick: copy }, "Copy")),
        "Run this in a terminal to let a coding agent search, read and add to this folder's notes. It changes notes only in a trusted folder."))];
  });
}
