// Updates from Dewim's GitHub releases (src-tauri/src/updates.rs). With "Update
// automatically" on, Dewim looks soon after it starts and then once a day, downloads a newer
// version in the background, and offers it in the status bar. Installing the Arch or Debian
// package asks for the password; a new AppImage replaces the old one. Either takes effect
// when Dewim starts again. On Windows, Dewim has to close before its installer can work, so
// "Install" first asks what quitting asks; the installer then starts the new version.

import "./updates.css";
import { invoke } from "@tauri-apps/api/core";
import { getVersion } from "@tauri-apps/api/app";
import { inTauri, on } from "./api";
import { keepAgain } from "./recovery";
import { generalRows, getSetting, onSetting } from "./settings";
import { h, type App } from "./types";

interface Support { kind: "pacman" | "deb" | "appimage" | "nsis" | "other"; canInstall: boolean; asksPassword: boolean }
interface Found { version: string; notes: string | null; ready: boolean }

type State =
  | { is: "idle" }
  | { is: "checking" }
  | { is: "downloading"; share: number }
  | { is: "current" }
  /** Newer, but this copy can't install it: it was built by hand or installed some other way. */
  | { is: "available"; version: string }
  | { is: "ready"; version: string }
  | { is: "installing"; version: string }
  | { is: "installed"; version: string }
  | { is: "failed"; message: string };

const RELEASES = "https://github.com/kashish1809/Dewim/releases";
const FIRST_LOOK = 20_000;
const EVERY = 24 * 60 * 60_000;
const SETTING = "autoUpdate";

let app: App;
let state: State = { is: "idle" };
let running = "";
let support: Promise<Support>;
/** Installing ends Dewim, as on Windows. */
let closes = false;
/** The check that is running, which a check asked for meanwhile waits for. */
let pending: Promise<void> | null = null;
const shown = new Set<() => void>();
const button = h("button", { id: "status-update", hidden: true, onclick: () => (state.is === "installed" ? restart() : install()) });

const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

function set(next: State) {
  state = next;
  button.hidden = state.is !== "ready" && state.is !== "installed";
  button.textContent = state.is === "ready" ? `Update to ${state.version}` : state.is === "installed" ? "Restart to update" : "";
  button.title = state.is === "ready" ? `Install the new version of Dewim${closes ? ". Dewim closes for it and opens again" : ""}` : "Start Dewim again to use the new version";
  for (const draw of shown) draw();
}

/** Looks for a newer version and downloads it. Only a check that was asked for says what went wrong. */
async function check(asked: boolean): Promise<void> {
  if (pending) {
    await pending;
    // A background check keeps its errors to itself: one that was asked for looks again.
    if (asked) return check(true);
    return;
  }
  if (["installing", "installed"].includes(state.is)) return;
  pending = look(asked).finally(() => (pending = null));
  return pending;
}

async function look(asked: boolean): Promise<void> {
  const before = state;
  set({ is: "checking" });
  try {
    const found = await invoke<Found | null>("update_fetch");
    if (!found) set({ is: "current" });
    else if (!found.ready) set({ is: "available", version: found.version });
    else {
      const fresh = before.is !== "ready" || before.version !== found.version;
      set({ is: "ready", version: found.version });
      if (fresh && !asked) app.toast(`Dewim ${found.version} is ready. Install it from the status bar.`);
    }
    if (asked && !isVisible()) app.toast(summary());
  } catch (err) {
    if (!asked) {
      console.warn(`Looking for updates: ${message(err)}`);
      // A download that is ready stays offered; a message from an earlier check stays too.
      return set(before);
    }
    set({ is: "failed", message: message(err) });
    if (!isVisible()) app.toast(message(err), "error");
  }
}

async function install(): Promise<void> {
  if (state.is !== "ready") return;
  const { version } = state;
  // Two clicks would ask twice.
  if (closes && (asking || !(await quitFirst()) || state.is !== "ready")) return;
  set({ is: "installing", version });
  try {
    await invoke("update_install"); // on Windows it doesn't come back
    set({ is: "installed", version });
    app.toast(`Dewim ${version} is installed. Restart to use it.`);
  } catch (err) {
    set({ is: "ready", version });
    app.toast(message(err), "error");
    if (closes) keepAgain();
  }
}

let asking = false;
const quitFirst = () => {
  asking = true;
  return app.mayQuit(install).finally(() => (asking = false));
};

/** Quits as closing the window does, which asks about unsaved files, then starts again. */
async function restart(): Promise<void> {
  await invoke("update_restart").catch((err) => app.toast(message(err), "error"));
}

/** Forgets a restart, for when the user cancels the quit that "Restart" began. */
export async function restartCancelled(): Promise<void> {
  await invoke("update_restart_cancelled").catch(() => {});
}

/** Whether the settings page shows the state, so that a toast would say it twice. */
const isVisible = () => document.querySelector("#preview .settings-updates") !== null;

function summary(): string {
  switch (state.is) {
    case "current": return `Dewim ${running} is the newest version.`;
    case "available": return `Dewim ${state.version} is out. Install it the way you installed Dewim.`;
    case "ready": return `Dewim ${state.version} is ready to install.`;
    case "failed": return state.message;
    default: return "";
  }
}

/** The row for the settings page: what is going on, and the one thing to do next. */
function row(): HTMLElement {
  const status = h("small", {});
  const action = h("button", { type: "button" });
  const el = h("div", { class: "settings-row settings-updates" }, h("span", { class: "settings-label" }, "Version", status), action);
  let asksPassword = false;
  const draw = () => {
    const text: Record<State["is"], string> = {
      idle: running,
      checking: `${running} · Looking for updates…`,
      downloading: state.is === "downloading" ? `${running} · Downloading ${state.share}%` : "",
      current: `${running} · Up to date`,
      available: state.is === "available" ? `${running} · ${state.version} is out` : "",
      ready: state.is === "ready" ? `${running} · ${state.version} is ready` : "",
      installing: state.is === "installing" ? `${running} · Installing ${state.version}…` : "",
      installed: state.is === "installed" ? `${state.version} is installed · Restart to use it` : "",
      failed: state.is === "failed" ? `${running} · ${state.message}` : "",
    };
    status.textContent = text[state.is];
    status.classList.toggle("settings-error", state.is === "failed");
    const releases = () => invoke("plugin:opener|open_url", { url: RELEASES }).catch((err) => app.toast(message(err), "error"));
    const [title, run, busy]: [string, () => unknown, boolean] =
      state.is === "ready" ? ["Install", install, false]
      : state.is === "installed" ? ["Restart", restart, false]
      : state.is === "available" ? ["Releases", releases, false]
      : ["Check now", () => check(true), ["checking", "downloading", "installing"].includes(state.is)];
    action.textContent = title;
    action.title = state.is !== "ready" ? "" : asksPassword ? "Installing asks for your password" : closes ? "Dewim closes for this and opens again" : "";
    action.disabled = busy;
    action.onclick = () => void run();
  };
  // The page is made again each time it opens, so a row that is gone stops listening.
  const follow = () => (el.isConnected ? draw() : shown.delete(follow));
  // Rows of pages closed since the last change of state stop listening now.
  for (const other of [...shown]) other();
  shown.add(follow);
  support.then((s) => {
    asksPassword = s.asksPassword;
    draw();
  }, () => {});
  draw();
  return el;
}

let timers: number[] = [];
function schedule() {
  timers.forEach(clearTimeout);
  timers.forEach(clearInterval);
  timers = [];
  if (!getSetting(SETTING, true)) return;
  timers = [window.setTimeout(() => void check(false), FIRST_LOOK), window.setInterval(() => void check(false), EVERY)];
}

export function init(a: App): void {
  if (!inTauri) return;
  app = a;
  support = invoke<Support>("update_support");
  support.then((s) => {
    closes = s.kind === "nsis";
    set(state);
  }, () => {});
  getVersion().then((v) => {
    running = v;
    set(state);
  }, () => {});
  document.getElementById("status")!.append(button);
  on<{ done: number; total: number }>("update-progress", ({ done, total }) => {
    if (state.is === "checking" || state.is === "downloading") set({ is: "downloading", share: total ? Math.min(100, Math.floor((done * 100) / total)) : 0 });
  });
  generalRows.push(({ row: settingsRow, check: toggle }) => [settingsRow("Update automatically", toggle(SETTING, true)), row()]);
  schedule();
  onSetting((key) => key === SETTING && schedule());
  a.addCommand({ id: "updates.check", title: "Check for updates", run: () => check(true) });
  a.addCommand({ id: "updates.install", title: "Install the downloaded update", run: async () => {
    if (state.is === "ready") return install();
    if (state.is === "installed") return restart();
    app.toast("There's no downloaded update. Check for updates first.");
  } });
}
