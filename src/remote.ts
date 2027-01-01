// Folders on another computer, over SSH. Its files are mounted here (core/src/ssh.rs),
// so a path like <private folder>/dewim/ssh/box/fs/home/me is /home/me on box.

import "./remote.css";
import { call, on } from "./api";
import { ask, askForm, field } from "./dialog";
import { icon } from "./icons";
import { showMenu, type MenuItem } from "./menu";
import { basename, onWindows } from "./paths";
import { runProgram } from "./terminal";
import { h, type App } from "./types";

interface Connection {
  mount: string;
  home: string;
}
type State = "up" | "lost" | "off";

const MOUNT = /^\/.*?\/dewim\/ssh\/([^/]+)\/fs(\/.*)?$/;

/** The computer a path is on and its path there; null for files of this computer. */
export function remoteOf(path: string | null): { host: string; path: string } | null {
  const m = path === null || onWindows ? null : MOUNT.exec(path);
  return m && { host: m[1], path: m[2] || "/" };
}

/** A path as people write it: box:/home/me/notes.md, or as it is for this computer. */
export function shownPath(path: string): string {
  const there = remoteOf(path);
  return there ? `${there.host}:${there.path}` : path;
}

/** The last part of a folder's path. */
export const folderName = (path: string) => remoteOf(path)?.path === "/" ? remoteOf(path)!.host : basename(path);

let app: App;
const states = new Map<string, State>();
const connections = new Map<string, Promise<Connection | null>>();
const homes = new Map<string, Connection>();

/** True, with a message, when the open folder is on another computer: `what` runs programs, and would do so here. */
export function localOnly(app: App, what: string): boolean {
  const there = remoteOf(app.root());
  if (there) app.toast(`${what} only in folders on this computer. A terminal here opens on ${there.host}.`);
  return !!there;
}

/** Connect to a computer, unless it is connected already. ssh asks its questions in a terminal tab; null when they weren't answered. */
export function connect(host: string, mayAsk = true): Promise<Connection | null> {
  let job = connections.get(host);
  if (!job) {
    job = open(host, mayAsk).finally(() => connections.delete(host));
    connections.set(host, job);
  }
  return job;
}

async function open(host: string, mayAsk: boolean): Promise<Connection | null> {
  const note = `Connecting to ${host}…`;
  app.status(note);
  try {
    let answer = await call<Connection & { signin?: string[]; why?: string }>("ssh.connect", { host });
    if (answer.signin) {
      if (!mayAsk) throw new Error(`${host} asks you to sign in.`);
      app.toast(`${host} asks something before it lets you in. Answer in the terminal.`);
      const code = await runProgram(`Sign in to ${host}`, answer.signin, null, true);
      if (code === null) return null;
      if (code !== 0) throw new Error(`Couldn't sign in to ${host}. The terminal says why.`);
      answer = await call("ssh.connect", { host });
      if (answer.signin) throw new Error(`You signed in to ${host}, but ssh doesn't keep the connection: ${answer.why}`);
    }
    states.set(host, "up");
    homes.set(host, answer);
    show();
    return answer;
  } finally {
    if (document.getElementById("status-text")!.textContent === note) app.status("");
  }
}

// ---------- The status bar ----------

const button = () => document.getElementById("status-remote")!;

function show() {
  const there = remoteOf(app.root());
  const el = button();
  el.hidden = !there;
  if (!there) return;
  const state = states.get(there.host) ?? "off";
  el.classList.toggle("lost", state !== "up");
  el.replaceChildren(icon("server", 13), { up: there.host, lost: `${there.host}: connection lost`, off: `${there.host}: not connected` }[state]);
  el.title = state === "up" ? `This folder is on ${there.host}` : `Click to connect to ${there.host} again`;
}

function menu() {
  const there = remoteOf(app.root());
  if (!there) return;
  const { host } = there;
  const run = (what: () => unknown) => () => Promise.resolve(what()).catch(fail);
  const reconnect: MenuItem = ["Reconnect", "", run(() => again(host))];
  const items: MenuItem[] = states.get(host) === "up"
    ? [["Open terminal", "", () => app.runCommand("terminal.new")], ["Open another folder…", "", run(() => chooseFolder(host))], reconnect, ["Disconnect", "", run(() => disconnect(host))]]
    : [reconnect, ...(states.get(host) === "lost" ? [["Disconnect", "", run(() => disconnect(host))] as MenuItem] : [])];
  const box = button().getBoundingClientRect();
  showMenu(items, box.left, box.top - 12 - 30 * items.length, host, () => button().focus());
}

const fail = (err: unknown) => app.toast(err instanceof Error ? err.message : String(err), "error");

async function again(host: string) {
  if (states.get(host) === "up") await call("ssh.disconnect", { host });
  await connect(host);
}

async function disconnect(host: string) {
  const unsaved = app.openFiles().filter((f) => f.dirty && remoteOf(f.path)?.host === host).map((f) => basename(f.path));
  if (unsaved.length && !(await ask(`These files have unsaved changes: ${unsaved.join(", ")}. They stay open, but can only be saved after you reconnect.`, "Disconnect"))) return;
  await call("ssh.disconnect", { host });
}

// ---------- Choosing a folder ----------

/** Buttons below a field; a click takes that one. */
const rows = () => h("div", { class: "remote-rows" });

/** Press the dialog's main button. */
const submit = (el: HTMLElement) => el.closest("dialog")!.querySelector<HTMLElement>("button.primary")!.click();

function recentHosts(): string[] {
  try {
    return (JSON.parse(localStorage.recent ?? "[]") as string[]).flatMap((p) => remoteOf(p)?.host ?? []);
  } catch {
    return [];
  }
}

async function openDialog() {
  const known = [...new Set([...recentHosts(), ...await call<string[]>("ssh.hosts").catch(() => [])])];
  const input = h("input", { class: "mono", placeholder: "me@example.com:22", spellcheck: false, required: true });
  const list = rows();
  const fill = () => {
    const text = input.value.trim().toLowerCase();
    list.replaceChildren(...known.filter((host) => host.toLowerCase().includes(text)).map((host) =>
      h("button", { type: "button", class: "row", onclick: () => ((input.value = host), submit(input)) }, icon("server", 15), host)));
  };
  input.oninput = fill;
  fill();
  const hint = `A name from ~/.ssh/config, or an address with your user name.`;
  const host = await askForm("Open a folder on another computer", h("div", {}, field("Computer", input, hint), list), "Connect", () => input.value.trim().replace(/^ssh:\/\//, ""));
  if (host) await chooseFolder(host);
}

/** An absolute path from what was typed. */
function absolute(typed: string, home: string): string {
  const text = typed.trim();
  const full = text.startsWith("/") ? text : `${home}/${text.replace(/^~(\/|$)/, "")}`;
  const parts: string[] = [];
  for (const part of full.split("/")) {
    if (part === "..") parts.pop();
    else if (part && part !== ".") parts.push(part);
  }
  return `/${parts.join("/")}`;
}

async function chooseFolder(host: string) {
  const there = await connect(host);
  if (!there) return;
  const { mount, home } = there;
  const input = h("input", { class: "mono", value: home, spellcheck: false, required: true });
  const list = rows();
  let turn = 0;
  let timer = 0;
  async function look() {
    const mine = ++turn;
    const path = absolute(input.value, home);
    try {
      const found = await call<{ name: string; is_dir: boolean }[]>("files.list", { path: mount + path });
      if (mine !== turn) return;
      const to = (name: string) => h("button", { type: "button", class: "row", onclick: () => ((input.value = absolute(name, path)), input.focus(), look()) }, icon("folder", 15), name);
      const folders = found.filter((e) => e.is_dir).map((e) => to(e.name));
      list.replaceChildren(...(path === "/" ? [] : [to("..")]), ...folders);
      list.scrollTop = 0;
    } catch (err) {
      if (mine === turn) list.replaceChildren(h("p", { class: "remote-note" }, `Can't open this folder: ${(err as Error).message}`));
    }
  }
  input.oninput = () => {
    clearTimeout(timer);
    timer = window.setTimeout(look, 250);
  };
  void look();
  const path = await askForm(`Open a folder on ${host}`, h("div", {}, field("Folder", input), list), "Open", () => absolute(input.value, home));
  clearTimeout(timer);
  turn++;
  if (!path) return;
  await call("files.list", { path: mount + path }).catch((err) => Promise.reject(new Error(`Couldn't open ${path} on ${host}: ${err.message}`)));
  await app.openFolder(mount + (path === "/" ? "" : path));
}

export function init(a: App): void {
  app = a;
  // The files are mounted with sshfs, which Windows doesn't have.
  if (onWindows) return;
  button().onclick = menu;
  void call("ssh.clean").catch(() => {});
  app.addCommand({ id: "ssh.open", title: "Open folder over SSH…", run: openDialog });
  const here = (what: (host: string) => unknown) => () => {
    const there = remoteOf(app.root());
    return there ? what(there.host) : app.toast("The open folder is on this computer.");
  };
  app.addCommand({ id: "ssh.reconnect", title: "Reconnect to the folder's computer", run: here(again) });
  app.addCommand({ id: "ssh.disconnect", title: "Disconnect from the folder's computer", run: here(disconnect) });
  const told = new Set<string>();
  app.on("folder", (root) => {
    show();
    const there = remoteOf(root);
    if (!there || told.has(there.host)) return;
    told.add(there.host);
    app.toast(`Terminals, Run, commands and Git work on ${there.host}. Language servers, debugging, the test panel, notebook cells and agents need a folder on this computer.`);
  });
  on<{ host: string; state: State; retrying: boolean }>("ssh-state", ({ host, state, retrying }) => {
    const before = states.get(host);
    states.set(host, state);
    show();
    if (state === "lost" && before !== "lost") {
      app.toast(`The connection to ${host} is lost. ${retrying ? "Dewim keeps trying to reconnect." : "Reconnect with the button at the bottom left."} Your unsaved text is safe.`, "error");
    } else if (state === "up" && before === "lost") app.toast(`Connected to ${host} again.`);
  });
}
