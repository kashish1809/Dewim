// The T3 Code button: opens the folder in T3 Code, which runs coding agents
// such as Claude Code and Codex. Their edits show up in Dewim as they are made.

import { call, openT3Window } from "./api";
import { railApp } from "./app-button";
import { ask } from "./dialog";
import type { App } from "./types";

export function init(app: App) {
  let opening = false;

  async function open() {
    const root = app.root();
    if (!root) return app.toast("Open a folder first.");
    if (!app.trusted()) {
      if (!(await ask("Agents in T3 Code can run commands in this folder. Do you trust it?", "Trust folder"))) return;
      await app.runCommand("folder.trust");
      if (!app.trusted()) return;
    }
    if (opening) return;
    opening = true;
    app.status("Starting T3 Code…");
    try {
      const { url } = await call<{ url: string | null }>("t3code.open", { root });
      if (url) await openT3Window(url);
      app.status(url ? "" : "Opening the T3 Code app…");
    } catch (err) {
      app.status("");
      app.toast((err as Error).message, "error");
    } finally {
      opening = false;
      findLogo(); // Its first start downloads it.
    }
  }

  const findLogo = railApp("t3code", "Open this folder in T3 Code", "agent", open);
  app.addCommand({ id: "t3code.open", title: "Open this folder in T3 Code", keys: "Ctrl+Alt+A", run: open });
}

/** Whether quitting Dewim would stop agents. */
export const isRunning = () => call<boolean>("t3code.running").catch(() => false);
