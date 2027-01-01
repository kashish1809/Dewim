// The Plugins page: install, allow, turn off and make plugins, and see what they print.

import "./plugins.css";
import { call, pickFolder } from "./api";
import { ask, askForm, askText, field } from "./dialog";
import { TRASH } from "./files";
import { icon, iconButton } from "./icons";
import { dirname, inside, join, relative } from "./paths";
import * as host from "./plugin-host";
import type { Info, Plugin } from "./plugin-host";
import { list, type Entry } from "./plugins";
import { settingsSections } from "./settings";
import { h, type App, type View } from "./types";

/** A plugin's files as the backend read them, for the user to judge and then to allow as they are. */
interface Shown {
  info: Info;
  manifest: string;
  code: string;
  /** What was installed or allowed before. */
  before: Info | null;
}

let app: App;
let page: { el: HTMLElement; draw: () => void } | null = null;
const fail = (err: unknown) => app.toast((err as Error).message, "error");

// ---------- What a plugin may do, in words ----------

function rights(info: Info): { text: string; strong: boolean }[] {
  const has = (p: string) => info.permissions.includes(p as Info["permissions"][number]);
  const [read, write] = [has("files:read"), has("files:write")];
  return [
    ...(read || write ? [{ text: `${read && write ? "Read, change and create" : read ? "Read" : "Change and create"} files in the folder you have open`, strong: write }] : []),
    ...(has("run") ? [{ text: `Run ${info.programs.join(", ")} in folders you trust. A program can do anything you can, also outside the folder`, strong: true }] : []),
    ...(has("network") ? [{ text: `Send data to and get data from ${info.hosts.join(", ")}`, strong: true }] : []),
    ...(has("clipboard") ? [{ text: "Read and change the clipboard", strong: true }] : []),
  ];
}

function asks({ info, before }: Shown): HTMLElement {
  const known = new Set(before ? rights(before).map((r) => r.text) : []);
  const always = "See and change the text in the editor, and show messages and a panel";
  return h("div", { class: "plugin-asks" },
    info.description ? h("small", {}, info.description) : null,
    h("span", {}, "It will be able to:"),
    h("ul", {},
      h("li", {}, icon("edit", 15), h("span", {}, always)),
      ...rights(info).map((r) => h("li", { class: r.strong ? "strong" : "" }, icon(r.strong ? "shield" : "check", 15), h("span", {}, r.text),
        before?.permissions && !known.has(r.text) ? h("span", { class: "pill", style: "flex: none" }, "New") : null))),
    h("small", {}, "Allow it only if you trust who made it. If its files change, Dewim asks again."));
}

/** Show what a plugin asks for. True when the user allows it. */
const allowed = (shown: Shown, message: string, ok: string) => askForm(message, asks(shown), ok, () => true);

async function review(id: string) {
  const shown = await call<Shown>("plugins.review", { id });
  const { name, version } = shown.info;
  if (!(await allowed(shown, shown.before ? `${name} ${version} changed since you allowed it. Allow it again?` : `Allow ${name} ${version}?`, "Allow"))) return;
  await call("plugins.allow", { id, manifest: shown.manifest, code: shown.code });
  await host.enable(shown.info);
}

// ---------- Installing and making ----------

async function install(from: { folder: string } | { url: string }) {
  const shown = await call<Shown>("plugins.take", from);
  const { id, name, version } = shown.info;
  const message = shown.before ? `Replace ${name} ${shown.before.version} with ${version}?` : `Install ${name} ${version}?`;
  if (!(await allowed(shown, message, shown.before ? "Replace" : "Install and turn on"))) return;
  host.disable(id);
  await call("plugins.install", { manifest: shown.manifest, code: shown.code });
  await host.enable(shown.info);
  app.toast(`${name} is installed.`);
}

export async function installFolder(a: App) {
  await show(a);
  const folder = await pickFolder();
  if (folder) await install({ folder }).finally(refresh);
}

export async function installGit(a: App) {
  await show(a);
  const url = await askText("The plugin's Git address:", "https://", "Next");
  if (!url || url === "https://") return;
  app.status("Fetching the plugin…");
  await install({ url }).finally(() => (app.status(""), refresh()));
}

const slug = (name: string) => name.normalize("NFKD").toLowerCase().replace(/[^a-z\d]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 50).replace(/-$/, "");

export async function create(a: App) {
  await show(a);
  const [name, id] = [h("input", { value: "", placeholder: "My plugin" }), h("input", { spellcheck: false, class: "mono" })];
  let own = false;
  name.oninput = () => own || (id.value = slug(name.value));
  id.oninput = () => (own = id.value !== "");
  const form = h("div", {}, field("Name", name), field("Id", id, "Its folder's name: small letters, digits and dashes"));
  const made = await askForm("Create a plugin", form, "Create", () => ({ name: name.value.trim() || "My plugin", id: id.value.trim() || "my-plugin" }));
  if (!made) return;
  const files = await call<string[]>("plugins.create", made);
  await host.enable((await call<Shown>("plugins.review", { id: made.id })).info);
  void refresh();
  for (const file of files) await app.openFile(file);
  app.toast(`Try it: run "${made.name}: Say hello" from the command palette. Saving its files starts it again.`);
}

// ---------- The page ----------

const logs = new Set<string>();

function row(entry: Entry): HTMLElement {
  const { id, info, state, on } = entry;
  const name = info?.name ?? id;
  const live = host.running.get(id);
  const failed = host.failed.get(id);
  const plugin: Plugin | undefined = live ?? failed;
  const act = (title: string, run: () => unknown, flat = true) => h("button", { type: "button", class: flat ? "flat" : "", onclick: async () => {
    await Promise.resolve(run()).catch(fail);
    await refresh();
  } }, title);
  const waits = state === "new" || state === "changed";
  const [kind, status] = !info ? ["error", "Can't be used"] : state === "new" ? ["warn", "New"] : on && state === "changed" ? ["warn", "Changed"] : !on ? ["", "Off"]
    : failed ? ["error", "Stopped"] : live ? ["ok", live.ready ? "Running" : "Starting"] : ["", "Starts when used"];
  const may = info ? rights(info).map((r) => r.text) : [];
  const dev = h("input", { type: "checkbox", checked: entry.dev === true, onchange: () => call("plugins.set", { id, dev: dev.checked }).then(refresh, fail) });
  const toggle = !info ? null
    : waits ? act(state === "new" ? "Look at it…" : "Look at the change…", () => review(id), false)
    : on ? act("Turn off", () => host.turnOff(id), false)
    : act("Turn on", async () => {
      await call("plugins.set", { id, on: true });
      await host.enable(info);
    }, false);
  const el = h("article", { class: "plugin", "data-id": id },
    h("header", {}, h("h3", { title: id }, name), h("small", {}, info?.version ?? ""), h("span", { class: `pill ${kind}` }, status), toggle),
    info?.description ? h("p", {}, info.description) : null,
    info ? h("p", { class: "can" }, may.length ? `May: ${may.join("; ")}.` : "Needs no permissions.") : null,
    entry.error ? h("p", { class: "problem" }, entry.error) : failed ? h("p", { class: "problem" }, failed.error) : null,
    h("footer", {},
      on && state === "ok" ? act(plugin ? "Restart" : "Start now", () => host.restart(id)) : null,
      plugin ? act(`Log${plugin.errors ? ` (${plugin.errors} ${plugin.errors === 1 ? "error" : "errors"})` : ""}`, () => void (logs.delete(id) || logs.add(id))) : null,
      info ? act("Edit", () => edit(id, info)) : null,
      act("Open its folder", () => call("plugins.open_folder", { id })),
      act("Remove…", () => remove(id, name)),
      info ? h("label", { title: "For plugins you work on yourself. Dewim still asks when it wants more permissions." }, dev, "Start again when I save it") : null));
  if (plugin && logs.has(id)) {
    const lines = plugin.log.map((l) => h("div", { class: l.level }, h("time", {}, l.time.toLocaleTimeString("en-GB")), l.text));
    const log = h("div", { class: "plugin-log", role: "log", tabIndex: 0, "aria-label": `Log of ${name}` }, ...(lines.length ? lines : ["Nothing printed yet."]));
    el.append(log);
    requestAnimationFrame(() => (log.scrollTop = log.scrollHeight));
  }
  return el;
}

async function edit(id: string, info: Info) {
  const { dir } = await list();
  for (const file of ["plugin.json", info.main]) await app.openFile(`${dir}/${id}/${file}`);
}

async function remove(id: string, name: string) {
  if (!(await ask(`Remove ${name}? Its folder goes to the ${TRASH}. What it has stored is deleted.`, "Remove"))) return;
  host.disable(id);
  await call("plugins.remove", { id });
}

let entries: Entry[] = [];

/** Read the plugins again and show them. */
async function refresh() {
  try {
    const found = await list();
    entries = found.plugins;
    host.ownFolder.path = dirname(found.dir);
  } catch (err) {
    return fail(err);
  }
  page?.draw();
}

function view(): View {
  const box = h("div", { class: "plugins-list" });
  const button = (title: string, run: () => unknown, name = "") => h("button", { type: "button", class: name, onclick: () => Promise.resolve(run()).catch(fail) }, title);
  const el = h("div", { class: "plugins" },
    h("header", { class: "bar" }, h("span", {}, "Small programs that add to Dewim"),
      iconButton("refresh", "Look again", refresh),
      button("Install from folder…", () => installFolder(app)), button("Install from Git…", () => installGit(app)), button("Create a plugin…", () => create(app))),
    box);
  let timer = 0;
  const draw = () => {
    timer = 0;
    // Drawing again must not take the focus from someone who uses the keyboard.
    const at = [...box.querySelectorAll("button, input")].indexOf(document.activeElement as HTMLElement);
    const top = box.scrollTop;
    box.replaceChildren(...(entries.length ? entries.map(row) : [h("div", { class: "plugins-empty" },
      h("h2", {}, "No plugins yet"),
      h("p", {}, "Install one from a folder or a Git address, or create your own: a plugin is one JavaScript file. Plugins run apart from Dewim and can only do what you allow."))]));
    box.scrollTop = top;
    if (at >= 0) box.querySelectorAll<HTMLElement>("button, input")[at]?.focus();
  };
  const stop = host.onPlugins((saved) => (saved ? void refresh() : (timer ||= window.setTimeout(draw, 100))));
  page = { el, draw };
  return {
    el, kind: "Plugins", icon: "plugin",
    focus: () => el.contains(document.activeElement) || el.querySelector<HTMLElement>(".bar button:last-child")!.focus(),
    dispose: () => (stop(), clearTimeout(timer), (page = null)),
  };
}

export async function show(a: App) {
  follow(a);
  app.openTab("Plugins", view);
  await refresh();
}

// ---------- While plugins are on ----------

const permissions = (i: Info) => JSON.stringify([i.permissions, i.programs, i.hosts]);

/** A saved file of a plugin that is being worked on: allow what the user just wrote, unless it asks for more. */
async function saved(path: string) {
  const { dir, plugins } = await list();
  const id = inside(dir, path) ? relative(dir, path).split("/")[0] : "";
  const entry = plugins.find((p) => p.id === id);
  if (!entry) return;
  if (entry.dev && entry.on && entry.state === "changed") {
    const shown = await call<Shown>("plugins.review", { id });
    if (shown.before && permissions(shown.before) === permissions(shown.info)) {
      await call("plugins.allow", { id, manifest: shown.manifest, code: shown.code });
      await host.enable(shown.info);
      if (!shown.info.start) await host.start(id); // so that its mistakes show now
    } else await review(id);
  } else if (entry.dev && entry.error) app.toast(entry.error, "error");
  await refresh();
}

let following = false;

/** Start plugins again when they are saved, and show their settings. */
export function follow(a: App) {
  app = a;
  if (following) return;
  following = true;
  app.on("save", (path) => path && host.ownFolder.path && inside(join(host.ownFolder.path, "plugins"), path) && void saved(path).catch(fail));
  settingsSections.push(({ group, row, text, number, check, choice }) =>
    host.enabledInfos().filter((i) => i.settings.length).map((info) => group(info.name, ...info.settings.map((s) => {
      const key = host.settingKey(info.id, s.key);
      const control = s.type === "switch" ? check(key, s.default as boolean)
        : s.type === "number" ? number(key, s.default as number, -1e9, 1e9)
        : s.type === "choice" ? choice(key, s.default as string, s.options.map((o) => [o, o]))
        : text(key, s.default as string, "");
      return row(s.title, control, s.hint);
    }))));
}
