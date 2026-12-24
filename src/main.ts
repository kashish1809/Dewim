// The app shell: tabs, panels, commands and shortcuts. Features live in their
// own modules and plug in through the App interface in types.ts.

import * as monaco from "monaco-editor";
import "./monaco-env";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { call, inTauri, pickFolder } from "./api";
import { ask } from "./dialog";
import { h, type App, type Command, type View } from "./types";
import { NvimView } from "./nvim";
import { getSetting, loadSettings, onSetting } from "./settings";
import { registerLatex } from "./latex-lang";
import * as files from "./files";
import * as search from "./search";
import * as git from "./git";
import * as terminal from "./terminal";
import * as pdf from "./pdf";
import * as latex from "./latex";
import * as office from "./office";
import * as onlyoffice from "./onlyoffice";
import * as notebook from "./notebook";
import * as markdown from "./markdown";
import * as media from "./viewers";
import * as outline from "./outline";
import * as templates from "./templates";
import * as lsp from "./lsp";
import * as palette from "./palette";
import * as settings from "./settings";

const { basename } = files;
const $ = (id: string) => document.getElementById(id)!;
const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

// ---------- Tabs ----------

interface Text {
  model: monaco.editor.ITextModel;
  savedVersion: number;
  mtime: number | null;
  scroll: monaco.editor.ICodeEditorViewState | null;
}

interface Tab {
  key: string;
  path: string | null;
  title: string;
  view: View;
  text?: Text;
  /** Whether the tab shows the "unsaved" dot. */
  shownDirty?: boolean;
}

registerLatex();
const editor = monaco.editor.create($("editor"), { automaticLayout: true, model: null, theme: "vs-dark" });
const tabs: Tab[] = [];
let active: Tab | null = null;
let root: string | null = null;

const isDirty = (t: Tab) => t.view.isDirty?.() ?? false;

function renderTabs() {
  $("tabs").replaceChildren(
    ...tabs.map((tab) => {
      tab.shownDirty = isDirty(tab);
      const el = h(
        "div",
        { class: `tab${tab === active ? " active" : ""}${tab.shownDirty ? " dirty" : ""}`, title: tab.path ?? tab.title },
        h("button", { role: "tab", "aria-selected": tab === active, onclick: () => activate(tab) }, tab.title),
        h("button", { class: "close", "aria-label": `Close ${tab.title}`, onclick: () => closeTab(tab) }, "×"),
      );
      el.onauxclick = (e) => {
        if (e.button === 1) closeTab(tab);
      };
      return el;
    }),
  );
  $("status-path").textContent = active?.path ?? root ?? "";
  $("status-lang").textContent = active?.view.kind ?? "";
  $("welcome").hidden = active !== null;
}

function activate(tab: Tab | null) {
  if (active?.text) active.text.scroll = editor.saveViewState();
  const changed = active !== tab;
  active = tab;
  for (const t of tabs) if (!t.text) t.view.el.hidden = t !== tab;
  $("editor").hidden = !tab?.text;
  if (tab?.text) {
    editor.setModel(tab.text.model);
    if (tab.text.scroll) editor.restoreViewState(tab.text.scroll);
  } else editor.setModel(null);
  renderTabs();
  tab?.view.focus?.();
  if (changed) {
    fire("active", tab?.path ?? null);
    remember();
  }
}

function addTab(tab: Tab) {
  tab.view.onChange = renderTabs;
  tabs.push(tab);
  if (!tab.text) $("content").append(tab.view.el);
}

async function closeTab(tab: Tab) {
  // Neovim asks about its own unsaved files, then its exit closes the tab.
  if (tab === nvimTab && nvimTab.nvim.running) {
    activate(tab);
    return nvimTab.nvim.command("confirm qall").catch((err) => app.toast(message(err), "error"));
  }
  if (isDirty(tab) && !(await ask(`${tab.title} has unsaved changes. Close it anyway?`, "Close without saving"))) return;
  const i = tabs.indexOf(tab);
  if (i < 0) return;
  tabs.splice(i, 1);
  if (active === tab) {
    active = null;
    activate(tabs[i] ?? tabs[i - 1] ?? null);
  }
  tab.view.dispose?.();
  if (!tab.text) tab.view.el.remove();
  renderTabs();
  remember();
}

// ---------- Text files (Monaco) ----------

function languageFor(path: string): string | undefined {
  const name = basename(path).toLowerCase();
  // The longest matching extension wins, so "x.d.ts" beats ".ts".
  let best: [number, string | undefined] = [0, undefined];
  for (const l of monaco.languages.getLanguages()) {
    if (l.filenames?.some((f) => f.toLowerCase() === name)) return l.id;
    for (const ext of l.extensions ?? []) if (name.endsWith(ext) && ext.length > best[0]) best = [ext.length, l.id];
  }
  return best[1];
}

async function openText(path: string): Promise<Tab> {
  const mtime = await call<number | null>("files.mtime", { path });
  const content = await call<string>("files.read", { path });
  const uri = monaco.Uri.file(path);
  // Another feature (rename, go to definition) may already hold a model for it.
  const model = monaco.editor.getModel(uri) ?? monaco.editor.createModel(content, languageFor(path) ?? "plaintext", uri);
  const text: Text = { model, savedVersion: model.getAlternativeVersionId(), mtime, scroll: null };
  const tab: Tab = {
    key: path,
    path,
    title: basename(path),
    text,
    view: {
      el: $("editor"),
      kind: monaco.languages.getLanguages().find((l) => l.id === model.getLanguageId())?.aliases?.[0] ?? model.getLanguageId(),
      isDirty: () => model.getAlternativeVersionId() !== text.savedVersion,
      save: () => saveText(tab),
      focus: () => editor.focus(),
      dispose: () => model.dispose(),
    },
  };
  model.onDidChangeContent(() => {
    if (tab.shownDirty !== isDirty(tab)) renderTabs();
    fire("change", path);
  });
  return tab;
}

async function saveText(tab: Tab) {
  const { path, text } = tab as { path: string; text: Text };
  const onDisk = await call<number | null>("files.mtime", { path });
  if (onDisk !== null && onDisk !== text.mtime && !(await ask(`${tab.title} was changed by another program. Overwrite it?`, "Overwrite"))) return;
  const version = text.model.getAlternativeVersionId();
  text.mtime = await call<number>("files.write", { path, text: text.model.getValue() });
  text.savedVersion = version;
}

/** Reload open files that another program changed, unless they have edits here. */
async function checkDisk() {
  for (const tab of tabs) {
    if (!tab.text || !tab.path || isDirty(tab)) continue;
    const mtime = await call<number | null>("files.mtime", { path: tab.path }).catch(() => null);
    if (mtime === null || mtime === tab.text.mtime) continue;
    const content = await call<string>("files.read", { path: tab.path }).catch(() => null);
    if (content === null || isDirty(tab)) continue;
    tab.text.mtime = mtime;
    if (content !== tab.text.model.getValue()) {
      tab.text.model.pushEditOperations([], [{ range: tab.text.model.getFullModelRange(), text: content }], () => null);
    }
    tab.text.savedVersion = tab.text.model.getAlternativeVersionId();
    renderTabs();
  }
}

/** Follow a rename, or a move to the trash (to is null). Tabs with edits stay as they are. */
async function followMove(from: string, to: string | null) {
  const wasActive = active;
  for (const tab of tabs.filter((t) => t.path === from || t.path?.startsWith(`${from}/`))) {
    if (isDirty(tab)) {
      app.toast(`${tab.title} was moved. Its unsaved changes are still open here.`);
      continue;
    }
    await closeTab(tab);
    if (to) await app.openFile(to + tab.path!.slice(from.length));
  }
  if (wasActive && tabs.includes(wasActive)) activate(wasActive);
}

// ---------- Neovim ----------

let useNvim = false;
let nvimPath: string | null = null;
let nvimTab: (Tab & { nvim: NvimView }) | null = null;
/** When the user last tried to quit Dewim: if Neovim exits soon after, finish quitting. */
let quitAt = -Infinity;

async function openNvim(): Promise<NvimView | null> {
  if (nvimTab) {
    activate(nvimTab);
    return nvimTab.nvim;
  }
  const el = h("div", {});
  const nvim = new NvimView(el);
  const tab: Tab & { nvim: NvimView } = {
    key: "nvim",
    path: null,
    title: "Neovim",
    nvim,
    view: { el, kind: "Neovim", focus: () => nvim.focus(), save: async () => void (await nvim.command("write")), dispose: () => quit() },
  };
  const quit = () => {
    nvimTab = null;
    useNvim = false;
    nvimPath = null;
    call("nvim.stop").catch(() => {});
  };
  nvim.onExit = () => {
    if (nvimTab === tab) closeTab(tab);
    if (performance.now() - quitAt < 60_000) getCurrentWindow().close();
  };
  nvimTab = tab;
  addTab(tab);
  activate(tab);
  try {
    await nvim.start(root);
    return nvim;
  } catch (err) {
    closeTab(tab);
    app.toast(message(err), "error");
    return null;
  }
}

// ---------- App interface ----------

const viewers: { matches: (p: string) => boolean; create: (p: string) => Promise<View> }[] = [];
const commands = new Map<string, Command>();
const listeners = new Map<string, ((arg: any) => void)[]>();
const panels = new Map<string, { where: "bottom" | "side"; el: HTMLElement; tab: HTMLElement; onShow?: () => void }>();
let closePreview: (() => void) | undefined;

function fire(event: string, arg: string | null) {
  for (const cb of listeners.get(event) ?? []) cb(arg);
}

const opening = new Map<string, Promise<void>>();

let lastOpen = 0;

async function open(path: string, line?: number, col?: number) {
  const mine = ++lastOpen;
  let tab = tabs.find((t) => t.path === path);
  if (!tab) {
    const viewer = viewers.find((v) => v.matches(path));
    if (!viewer && useNvim) {
      const nvim = await openNvim();
      nvimPath = path;
      await nvim?.open(path, line, col);
      fire("open", path);
      return;
    }
    tab = viewer
      ? { key: path, path, title: basename(path), view: await viewer.create(path) }
      : await openText(path);
    addTab(tab);
    fire("open", path);
    // A slow file must not jump in front of one opened after it.
    if (mine !== lastOpen) {
      if (!tab.text) tab.view.el.hidden = true;
      return renderTabs();
    }
  }
  activate(tab);
  if (line && tab.text) {
    const pos = { lineNumber: line, column: col ?? 1 };
    editor.setPosition(pos);
    editor.revealPositionInCenterIfOutsideViewport(pos);
    editor.focus();
  }
}

async function saveTab(tab: Tab) {
  if (!tab.view.save) return;
  await tab.view.save();
  renderTabs();
  fire("save", tab.path ?? nvimPath);
}

const app: App = {
  root: () => root,
  activePath: () => (active === nvimTab && nvimTab ? nvimPath : active?.path ?? null),
  activeText: () => active?.text?.model.getValue() ?? null,

  async openFile(path, line, col) {
    // Two quick clicks must not open the same file twice.
    const busy = opening.get(path);
    if (busy) return busy;
    const job = open(path, line, col)
      .catch((err) => app.toast(`Couldn't open ${basename(path)}: ${message(err)}`, "error"))
      .finally(() => opening.delete(path));
    opening.set(path, job);
    return job;
  },

  async save() {
    if (!active) return;
    try {
      await saveTab(active);
    } catch (err) {
      app.toast(`Couldn't save ${active.title}: ${message(err)}`, "error");
    }
  },

  async saveAll() {
    for (const tab of tabs) {
      if (!isDirty(tab)) continue;
      try {
        await saveTab(tab);
      } catch (err) {
        app.toast(`Couldn't save ${tab.title}: ${message(err)}`, "error");
      }
    }
    if (nvimTab) await call("nvim.command", { command: "silent! wall" }).catch(() => {});
  },

  toast(text, kind = "info") {
    const el = h("div", { class: `toast ${kind}`, title: "Click to dismiss", onclick: () => el.remove() }, text);
    if (kind === "error") el.setAttribute("role", "alert");
    $("toasts").append(el);
    setTimeout(() => el.remove(), kind === "error" ? 12000 : 5000);
  },

  status: (text) => void ($("status-text").textContent = text),

  addCommand: (c) => void commands.set(c.id, c),
  async runCommand(id) {
    try {
      await commands.get(id)?.run();
    } catch (err) {
      app.toast(message(err), "error");
    }
  },
  commands: () => [...commands.values()],

  addViewer: (matches, create) => void viewers.push({ matches, create }),

  addPanel(where, id, title, el, onShow) {
    const tab = h("button", { class: "flat", onclick: () => togglePanel(id) }, title);
    tab.dataset.panel = id;
    el.hidden = true;
    $(where === "side" ? "rail" : "bottom-tabs").append(tab);
    $(where === "side" ? "side-body" : "bottom-body").append(el);
    panels.set(id, { where, el, tab, onShow });
  },

  showPanel(id) {
    const panel = panels.get(id);
    if (!panel) return;
    for (const p of panels.values()) {
      if (p.where !== panel.where) continue;
      p.el.hidden = p !== panel;
      p.tab.setAttribute(p.where === "side" ? "aria-pressed" : "aria-selected", String(p === panel));
    }
    $(panel.where === "side" ? "sidebar" : "bottom").hidden = false;
    panel.onShow?.();
  },

  setPreview(title, el, onClose) {
    const previous = closePreview;
    closePreview = undefined;
    previous?.();
    $("preview-body").replaceChildren(...(el ? [el] : []));
    $("preview-title").textContent = title;
    $("preview").hidden = !el;
    closePreview = onClose;
  },

  on(event: string, cb: (arg: any) => void) {
    listeners.set(event, [...(listeners.get(event) ?? []), cb]);
  },
};

function togglePanel(id: string) {
  const { where, el } = panels.get(id)!;
  const box = $(where === "side" ? "sidebar" : "bottom");
  if (where === "side" && !box.hidden && !el.hidden) {
    box.hidden = true;
    panels.get(id)!.tab.setAttribute("aria-pressed", "false");
  } else app.showPanel(id);
}

// ---------- Folder and session ----------

function openFolder(path: string) {
  root = path;
  document.title = `${basename(path)} - Dewim`;
  fire("folder", path);
  renderTabs();
  remember();
}

let restoring = true;
function remember() {
  if (restoring) return;
  try {
    localStorage.session = JSON.stringify({ root, files: tabs.flatMap((t) => t.path ?? []), active: active?.path });
  } catch {} // storage is only a convenience
}

async function restore() {
  try {
    const s = JSON.parse(localStorage.session ?? "{}");
    if (typeof s.root === "string" && (await call("files.mtime", { path: s.root })) !== null) {
      openFolder(s.root);
      for (const path of s.files ?? []) {
        if ((await call("files.mtime", { path })) !== null) await app.openFile(path);
      }
      if (s.active) await app.openFile(s.active);
    }
  } catch {
  } finally {
    restoring = false;
  }
}

// ---------- Built-in commands ----------

async function chooseFolder() {
  const dir = await pickFolder();
  if (dir) openFolder(dir);
}

function cycleTab(step: number) {
  if (active) activate(tabs[(tabs.indexOf(active) + step + tabs.length) % tabs.length]);
}

const builtIn: Command[] = [
  { id: "file.open_folder", title: "Open folder", keys: "Ctrl+O", run: chooseFolder },
  { id: "file.save", title: "Save", keys: "Ctrl+S", run: () => app.save() },
  { id: "file.save_all", title: "Save all", keys: "Ctrl+Alt+S", run: () => app.saveAll() },
  {
    id: "file.open_as_text",
    title: "Open as text (tables, notebooks)",
    async run() {
      const tab = active;
      if (!tab?.path || tab.text) return;
      const text = await openText(tab.path); // fails for binary files, which keeps the view
      await closeTab(tab);
      if (tabs.includes(tab)) return text.view.dispose?.();
      addTab(text);
      activate(text);
    },
  },
  { id: "tab.close", title: "Close tab", keys: "Ctrl+W", run: () => active && closeTab(active) },
  { id: "tab.next", title: "Next tab", keys: "Ctrl+PageDown", run: () => cycleTab(1) },
  { id: "tab.previous", title: "Previous tab", keys: "Ctrl+PageUp", run: () => cycleTab(-1) },
  {
    id: "view.sidebar",
    title: "Show or hide the sidebar",
    keys: "Ctrl+B",
    run: () => ($("sidebar").hidden = !$("sidebar").hidden),
  },
  { id: "view.close_preview", title: "Close preview", run: () => app.setPreview("", null) },
  {
    id: "editor.neovim",
    title: "Switch between Monaco and Neovim",
    keys: "Ctrl+Shift+N",
    async run() {
      if (useNvim) {
        useNvim = false;
        if (nvimPath) return app.openFile(nvimPath);
        return activate(tabs.find((t) => t !== nvimTab) ?? null);
      }
      const path = active?.text ? active.path : null;
      // The same file must not be edited in two places.
      if (active?.text && isDirty(active)) {
        if (!(await ask(`Save ${active.title} before opening it in Neovim?`, "Save"))) return;
        await saveTab(active);
        if (isDirty(active)) return;
      }
      useNvim = true;
      const nvim = await openNvim();
      if (nvim && path) {
        nvimPath = path;
        await nvim.open(path, editor.getPosition()?.lineNumber);
      }
    },
  },
];

// ---------- Shortcuts ----------

const CODES: Record<string, string> = { Backquote: "`", Comma: ",", Period: ".", Slash: "/" };

function combo(e: KeyboardEvent): string {
  const key = /^[a-z]$/i.test(e.key) ? e.key.toUpperCase() : CODES[e.code] ?? e.key;
  return `${e.ctrlKey || e.metaKey ? "Ctrl+" : ""}${e.altKey ? "Alt+" : ""}${e.shiftKey ? "Shift+" : ""}${key}`;
}

const normal = (keys: string) => {
  const parts = keys.split("+");
  const has = (m: string) => (parts.includes(m) ? `${m}+` : "");
  return has("Ctrl") + has("Alt") + has("Shift") + parts[parts.length - 1];
};

window.addEventListener(
  "keydown",
  (e) => {
    if (!(e.ctrlKey || e.metaKey || e.altKey) || e.getModifierState("AltGraph")) return;
    const keys = combo(e);
    // Neovim and the terminal need plain Ctrl keys (Ctrl+W, Ctrl+P…) and copy/paste for themselves.
    const inside = (e.target as Element | null)?.closest?.(".xterm") || (active === nvimTab && nvimTab?.view.el.contains(e.target as Node));
    if (inside && (!/^Ctrl\+(Alt\+|Shift\+|[`,]$)/.test(keys) || /^Ctrl\+Shift\+[CV]$/.test(keys))) return;
    const command = [...commands.values()].find((c) => c.keys && normal(c.keys) === keys);
    if (!command) return;
    e.preventDefault();
    e.stopPropagation();
    app.runCommand(command.id);
  },
  true,
);

// ---------- Resizing ----------

for (const grip of document.querySelectorAll<HTMLElement>(".grip")) {
  const box = $(grip.dataset.for!);
  const sync = () => (grip.hidden = box.hidden);
  new MutationObserver(sync).observe(box, { attributeFilter: ["hidden"] });
  sync();
  grip.onpointerdown = (e) => {
    grip.setPointerCapture(e.pointerId);
    document.body.classList.add("resizing");
    const start = { x: e.clientX, y: e.clientY, w: box.offsetWidth, h: box.offsetHeight };
    grip.onpointermove = (m) => {
      if (box.id === "bottom") box.style.height = `${Math.min(innerHeight - 160, start.h - m.clientY + start.y)}px`;
      else {
        const d = (m.clientX - start.x) * (box.id === "preview" ? -1 : 1);
        box.style.width = `${Math.min(innerWidth * 0.75, start.w + d)}px`;
      }
    };
    grip.onlostpointercapture = () => {
      grip.onpointermove = null;
      document.body.classList.remove("resizing");
    };
  };
}

// ---------- Start ----------

function applySettings() {
  const theme = getSetting<string>("theme", "dark");
  document.documentElement.dataset.theme = theme;
  monaco.editor.setTheme(theme === "light" ? "vs" : "vs-dark");
  editor.updateOptions({
    fontFamily: getSetting("fontFamily", '"JetBrainsMono Nerd Font", "JetBrains Mono", monospace'),
    fontSize: getSetting("fontSize", 14),
    tabSize: getSetting("tabSize", 4),
    wordWrap: getSetting("wordWrap", false) ? "on" : "off",
    minimap: { enabled: getSetting("minimap", true) },
  });
}

async function start() {
  builtIn.forEach(app.addCommand);
  for (const feature of [files, search, git, terminal, pdf, latex, office, onlyoffice, notebook, media, markdown, outline, templates, lsp, palette, settings]) {
    // One broken feature must not take the editor down with it.
    try {
      feature.init(app);
    } catch (err) {
      app.toast(`Part of Dewim failed to start: ${message(err)}`, "error");
    }
  }
  app.showPanel("files");
  $("welcome-open").onclick = () => app.runCommand("file.open_folder");
  $("bottom-close").onclick = () => ($("bottom").hidden = true);
  $("preview-close").onclick = () => app.setPreview("", null);
  window.addEventListener("focus", checkDisk);
  window.addEventListener("files-changed", checkDisk);
  window.addEventListener("file-moved", (e) => followMove(...(e as CustomEvent<[string, string | null]>).detail));

  await loadSettings().catch((err) => app.toast(message(err), "error"));
  applySettings();
  onSetting(applySettings);
  useNvim = getSetting("neovim", false);
  await restore();
  renderTabs();
}

const unsaved = () => tabs.filter(isDirty).map((t) => t.title);
if (inTauri) {
  // WebKit's own menu has a Reload entry, which would drop unsaved work.
  window.addEventListener("contextmenu", (e) => {
    if (!(e.target as Element).closest("input, textarea")) e.preventDefault();
  });
  getCurrentWindow().onCloseRequested(async (e) => {
    const names = unsaved();
    if (names.length && !(await ask(`These files have unsaved changes: ${names.join(", ")}. Quit anyway?`, "Quit without saving"))) return e.preventDefault();
    if (nvimTab?.nvim.running) {
      e.preventDefault();
      quitAt = performance.now();
      closeTab(nvimTab);
    }
  });
} else {
  window.addEventListener("beforeunload", (e) => {
    if (unsaved().length) e.preventDefault();
  });
}

start();
