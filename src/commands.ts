// Named commands, such as "build" or "start server", that run with one click in a
// terminal tab: the user's own, for this project or for all, and those found in the
// project's files (core/src/commands.rs).

import "./commands.css";
import { call } from "./api";
import { ask, askForm, field } from "./dialog";
import { icon, iconButton } from "./icons";
import { canBeShortcut, combo, normal } from "./keys";
import { slashes } from "./paths";
import type { Job, Plan } from "./run";
import { getSetting, onSetting, setSetting } from "./settings";
import { isRunning, onJobs, runJob, showJob, stopJob } from "./terminal";
import { h, type App, type Command } from "./types";
import type { Changes } from "./watch";

interface Saved {
  name: string;
  command: string;
  /** Relative to the open folder; empty for the folder itself. */
  folder: string;
  env: Record<string, string>;
  keys: string;
}
interface Item extends Saved {
  /** The file it comes from, or EVERYWHERE for the user's own for all projects. */
  from: string;
  root: string | null;
}

const PROJECT = ".dewim/commands.json";
const EVERYWHERE = "All projects";
/** Files that hold commands. */
const SOURCES = /(^|\/)(package\.json|Cargo\.toml|GNUmakefile|[Mm]akefile|\.dewim\/commands\.json|\.vscode\/tasks\.json)$/;

/** A saved command with every field of the right type, or null. The file may be edited by hand. */
function valid(c: any): Saved | null {
  const text = (v: unknown) => (typeof v === "string" ? v : "");
  if (!text(c?.name).trim() || !text(c.command).trim()) return null;
  const env = c.env && typeof c.env === "object" ? Object.entries(c.env).filter((e): e is [string, string] => typeof e[1] === "string") : [];
  return { name: c.name, command: c.command, folder: text(c.folder), env: Object.fromEntries(env), keys: text(c.keys) };
}

/** What is saved: only the fields that say something. */
const compact = (c: Saved) => Object.fromEntries(Object.entries(c).filter(([, v]) => (typeof v === "string" ? v : Object.keys(v).length)));

export function init(app: App): void {
  let found: Item[] = [];
  let problems: string[] = [];
  let registered: string[] = [];

  const list = h("div", { class: "commands-list" });
  app.addPanel("side", "commands", "Commands", h("section", {},
    h("header", { class: "side-head" }, h("h2", {}, "Commands"), iconButton("plus", "New command", () => edit())),
    list));

  const mine = (): unknown[] => {
    const all = getSetting<unknown>("commands", []);
    return Array.isArray(all) ? all : [];
  };
  const items = (): Item[] => [
    ...found.filter((c) => c.from === PROJECT),
    ...mine().map(valid).filter((c) => c !== null).map((c) => ({ ...c, from: EVERYWHERE, root: app.root() })),
    ...found.filter((c) => c.from !== PROJECT),
  ];

  const keyOf = (c: Item) => `command:${c.root ?? ""}:${c.from}:${c.name}`;
  const job = (c: Item): Job => ({
    key: keyOf(c),
    name: c.name,
    icon: () => icon("commands", 13),
    prepare: () => call<Plan>("commands.prepare", { root: c.root, own: c.from === EVERYWHERE, command: c.command, folder: c.folder, env: c.env }),
  });

  async function run(c: Item) {
    if (c.from !== EVERYWHERE && !(await app.askTrust(`"${c.name}" comes from this folder and can run any program.`))) return;
    await app.saveAll();
    await runJob(job(c));
  }

  // ---------- The list ----------

  function row(c: Item): HTMLElement {
    const key = keyOf(c);
    const running = isRunning(key);
    const own = c.from === PROJECT || c.from === EVERYWHERE;
    const where = c.folder ? `\nin ${c.folder}` : "";
    return h("div", { class: `commands-row${running ? " running" : ""}` },
      h("button", { class: "row", title: running ? `${c.command}${where}\nRunning. Click to see it.` : `${c.command}${where}`, onclick: () => (running ? showJob(key) : run(c)) },
        running ? h("span", { class: "commands-dot", role: "img", "aria-label": "Running" }) : icon("play", 13),
        h("span", { class: "commands-name" }, c.name),
        h("span", { class: "commands-line" }, c.command),
        c.keys ? h("kbd", {}, c.keys) : null),
      ...(running ? [iconButton("restart", `Start ${c.name} again`, () => run(c)), iconButton("stop", `Stop ${c.name}`, () => stopJob(key))] : []),
      ...(own ? [iconButton("edit", `Edit ${c.name}`, () => edit(c)), iconButton("trash", `Remove ${c.name}`, () => remove(c))] : []));
  }

  function render() {
    // Drawing again must not take the focus from someone who uses the keyboard.
    const at = [...list.querySelectorAll("button")].indexOf(document.activeElement as HTMLButtonElement);
    const all = items();
    const groups = [...new Set(all.map((c) => c.from))];
    list.replaceChildren(
      ...(all.length ? [] : [h("p", { class: "commands-note" }, "Save the commands you use often, such as a build or a server. Scripts in package.json, Makefile targets, Cargo and VS Code tasks show up here by themselves.")]),
      ...groups.map((from) => h("section", {},
        h("h3", {}, from === PROJECT ? "This project" : from),
        ...all.filter((c) => c.from === from).map(row))),
      ...problems.map((p) => h("p", { class: "commands-note" }, p)));
    if (at >= 0) [...list.querySelectorAll("button")].at(Math.min(at, list.querySelectorAll("button").length - 1))?.focus();
  }

  /** Put the commands into the palette, with their shortcuts. */
  function register() {
    registered.forEach(app.removeCommand);
    const all = items();
    registered = all.map((c) => {
      const id = keyOf(c);
      const source = c.from === PROJECT || c.from === EVERYWHERE ? "" : ` (${c.from})`;
      app.addCommand({ id, title: `Run: ${c.name}${source}`, keys: c.keys || undefined, run: () => run(c) });
      return id;
    });
  }

  function show() {
    register();
    render();
  }

  let asked = 0;
  async function refresh() {
    const root = app.root();
    const turn = ++asked;
    try {
      const answer = root ? await call<{ commands: any[]; problems: string[] }>("commands.list", { root }) : { commands: [], problems: [] };
      if (turn !== asked) return; // another folder, or a later look
      found = answer.commands.flatMap((c) => {
        const ok = valid(c);
        return ok ? [{ ...ok, from: String(c.from), root }] : [];
      });
      problems = answer.problems;
    } catch (err) {
      if (turn !== asked) return;
      found = [];
      problems = [(err as Error).message];
    }
    show();
  }

  // ---------- Adding and changing ----------

  async function edit(old?: Item) {
    const root = app.root();
    const input = (value: string, more = {}) => h("input", { value, spellcheck: false, ...more });
    const title = input(old?.name ?? "", { required: true });
    const command = input(old?.command ?? "", { required: true, class: "mono" });
    const folder = input(old?.folder ?? "", { placeholder: "The open folder" });
    const env = h("textarea", { class: "mono", rows: 2, spellcheck: false, value: Object.entries(old?.env ?? {}).map(([k, v]) => `${k}=${v}`).join("\n") });
    const keys = input(old?.keys ?? "", { placeholder: "Press the keys", onbeforeinput: (e: Event) => e.preventDefault() });
    const place = h("select", {},
      ...(root ? [h("option", { value: PROJECT }, "This project, in .dewim/commands.json")] : []),
      h("option", { value: EVERYWHERE }, "All projects, in your settings"));
    place.value = old?.from ?? (root ? PROJECT : EVERYWHERE);

    const check = () => {
      const twin = items().find((c) => c.from === place.value && c.name === title.value.trim() && !(old && keyOf(c) === keyOf(old)));
      title.setCustomValidity(twin ? "There is already a command with this name." : "");
      const wrong = env.value.split("\n").find((line) => line.trim() && !/^\s*[A-Za-z_]\w*=/.test(line));
      env.setCustomValidity(wrong ? `Write each variable as NAME=value: ${wrong.trim()}` : "");
    };
    for (const e of [title, env, place]) e.addEventListener("input", check);
    keys.onkeydown = (e) => {
      if (e.key === "Backspace" || e.key === "Delete") keys.value = "";
      else if (canBeShortcut(e) && !["Control", "Alt", "Shift", "Meta"].includes(e.key)) keys.value = combo(e);
      else return;
      e.preventDefault();
      const taken = app.commands().find((c: Command) => c.keys && normal(c.keys) === keys.value && c.id !== (old && keyOf(old)));
      keys.setCustomValidity(taken ? `${keys.value} is already used for: ${taken.title}` : "");
      keys.reportValidity();
    };

    const answer = await askForm(old ? `Edit ${old.name}` : "New command", h("div", { class: "commands-form" },
      field("Name", title),
      field("Command line", command, "Runs in your shell, so && and | work."),
      field("Folder", folder, "Relative to the open folder."),
      field("Environment", env, "One variable per line, as NAME=value."),
      field("Shortcut", keys, "Backspace removes it."),
      field("Keep it for", place)),
    old ? "Save" : "Add", () => ({
      place: place.value,
      command: {
        name: title.value.trim(), command: command.value.trim(), folder: slashes(folder.value.trim()), keys: keys.value,
        env: Object.fromEntries(env.value.split("\n").filter((l) => l.trim()).map((l) => [l.slice(0, l.indexOf("=")).trim(), l.slice(l.indexOf("=") + 1)])),
      },
    }));
    if (!answer) return;
    // The new one first, so that a failure loses nothing.
    const same = old?.from === answer.place;
    if (await store(root, answer.place, same ? old!.name : null, answer.command) && old && !same) await store(root, old.from, old.name, null);
    await refresh();
  }

  async function remove(c: Item) {
    if (!(await ask(`Remove the command ${c.name}?`, "Remove"))) return;
    await store(c.root, c.from, c.name, null);
    await refresh();
  }

  /** Add a command, replace the one named `old`, or remove it when `next` is null. False when that failed. */
  async function store(root: string | null, place: string, old: string | null, next: Saved | null): Promise<boolean> {
    if (place === EVERYWHERE) {
      const all = [...mine()];
      const at = old === null ? -1 : all.findIndex((c: any) => c?.name === old);
      if (at >= 0) all.splice(at, 1, ...(next ? [compact(next)] : []));
      else if (next) all.push(compact(next));
      await setSetting("commands", all);
      return true;
    }
    try {
      await call("commands.save", { root, old, command: next && compact(next) });
      return true;
    } catch (err) {
      app.toast((err as Error).message, "error");
      return false;
    }
  }

  // ---------- Keeping up ----------

  let timer = 0;
  const later = () => {
    clearTimeout(timer);
    timer = window.setTimeout(refresh, 200);
  };
  app.on("folder", () => {
    found = [];
    problems = [];
    show();
    void refresh();
  });
  app.on("save", (path) => path && SOURCES.test(path) && later());
  window.addEventListener("files-changed", (e) => {
    const c = (e as CustomEvent<Changes | undefined>).detail;
    if (!c || c.all || c.paths.some((p) => SOURCES.test(p) || /\/\.(dewim|vscode)$/.test(p))) later();
  });
  onSetting((key) => key === "commands" && show());
  let running = "";
  onJobs(() => {
    const now = items().filter((c) => isRunning(keyOf(c))).map(keyOf).join("\n");
    if (now !== running) render();
    running = now;
  });

  app.addCommand({ id: "commands.new", title: "New saved command", run: () => edit() });
  app.addCommand({ id: "view.commands", title: "Show commands", run: () => app.showPanel("commands") });
  render();
}
