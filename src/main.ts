// The app shell: tabs, panels, commands and shortcuts. Features live in their
// own modules and plug in through the App interface in types.ts.

import type * as monaco from "monaco-editor";
import { M, monacoLoaded, whenMonaco } from "./monaco";
import "./fonts";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { call, inTauri, on, pickFolder } from "./api";
import { ask } from "./dialog";
import { h, type App, type Command, type View } from "./types";
import { NvimView } from "./nvim";
import { getSetting, loadSettings, onSetting, setSetting } from "./settings";
import { fileIcon, icon, iconButton, type IconName } from "./icons";
import { themeName } from "./theme";
import * as docs from "./docs";
import { languageName, openDoc, type Doc } from "./docs";
import * as files from "./files";
import * as trust from "./trust";
import * as search from "./search";
import * as git from "./git";
import * as graph from "./graph";
import * as gitpilot from "./gitpilot";
import * as github from "./github";
import * as terminal from "./terminal";
import * as debug from "./debug";
import * as pdf from "./pdf";
import * as exporting from "./export";
import * as plugins from "./plugins";
import * as papers from "./papers";
import * as results from "./results";
import * as latex from "./latex";
import * as office from "./office";
import * as onlyoffice from "./onlyoffice";
import * as t3code from "./t3code";
import * as askAgent from "./ask";
import * as notebook from "./notebook";
import * as markdown from "./markdown";
import * as media from "./viewers";
import * as outline from "./outline";
import * as templates from "./templates";
import * as lsp from "./lsp";
import * as watch from "./watch";
import * as palette from "./palette";
import * as snippets from "./snippets";
import * as spell from "./spell";
import * as projectCommands from "./commands";
import * as tests from "./tests";
import * as settings from "./settings";
import * as autosave from "./autosave";
import * as recovery from "./recovery";
import * as remote from "./remote";
import { folderName, remoteOf, shownPath } from "./remote";
import { basename, clean, dirname, inside, onWindows, same } from "./paths";
import * as system from "./system";
import * as updates from "./updates";
import * as notes from "./notes";
import * as notesEditor from "./notes-editor";
import * as notesGraph from "./notes-graph";
import * as daily from "./daily";
import * as canvas from "./canvas";
import * as mcp from "./mcp";
import { RUNNABLE } from "./run";
import { canBeShortcut, combo, normal } from "./keys";
import { addEditorKeys, editorCombos, type EditorKey } from "./vscode-keys";

const $ = (id: string) => document.getElementById(id)!;
const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

// ---------- Groups and tabs ----------

interface Tab {
  path: string | null;
  title: string;
  view: View;
  group: Group;
  /** Set for text files, which share their group's Monaco editor. */
  doc?: Doc;
  scroll?: monaco.editor.ICodeEditorViewState | null;
  /** Its place in the tab bar. */
  el?: HTMLElement;
}

/** One side of the split: a row of tabs with its own editor. */
interface Group {
  el: HTMLElement;
  bar: HTMLElement;
  content: HTMLElement;
  editorBox: HTMLElement;
  /** Made when Monaco loads, with the first text file. */
  editor: monaco.editor.IStandaloneCodeEditor | null;
  active: Tab | null;
}

/** In display order; each tab belongs to one group. */
const tabs: Tab[] = [];
const groups: Group[] = [];
/** The group and tab that commands act on. */
let group = addGroup($("group"), $("tabs"), $("content"), $("editor"));
let active: Tab | null = null;
let root: string | null = null;

function addGroup(el: HTMLElement, bar: HTMLElement, content: HTMLElement, editorBox: HTMLElement): Group {
  const g: Group = { el, bar, content, editorBox, editor: null, active: null };
  whenMonaco(() => createEditor(g));
  // Not on the tab bar: drawing it again between press and release would lose the click.
  content.addEventListener("focusin", () => focusGroup(g));
  content.addEventListener("pointerdown", () => focusGroup(g));
  for (const target of [bar, content]) allowDrop(target, g);
  groups.push(g);
  return g;
}

function createEditor(g: Group) {
  const editor = M.editor.create(g.editorBox, {
    automaticLayout: true,
    model: null,
    theme: "dewim-dark",
    "semanticHighlighting.enabled": true,
    // Pop-ups may reach over the panel's rounded edge.
    fixedOverflowWidgets: true,
    padding: { top: 10, bottom: 10 },
    lineHeight: 1.6,
    glyphMargin: true, // where breakpoints go (src/debug.ts)
    overviewRulerBorder: false,
    scrollbar: { verticalScrollbarSize: 10, horizontalScrollbarSize: 10, useShadows: false },
  });
  g.editor = editor;
  editor.onDidChangeCursorPosition(() => g === group && showPosition());
  applySettings();
}

/** The other side of the split, created when first needed. */
function otherGroup(): Group {
  const other = groups.find((g) => g !== group);
  if (other) return other;
  const editorBox = h("div", { class: "editor", hidden: true });
  const bar = h("div", { class: "tabs", role: "tablist" });
  const content = h("div", { class: "content" }, editorBox);
  const el = h("section", { class: "group" }, bar, content);
  $("groups").append(el);
  const g = addGroup(el, bar, content, editorBox);
  applySettings();
  return g;
}

const isDirty = (t: Tab) => t.view.isDirty?.() ?? false;
const inGroup = (g: Group) => tabs.filter((t) => t.group === g);

const codeColours = () => getSetting("codeColors", true);

function renderTabs() {
  for (const g of groups) {
    const split = iconButton("split", "Split editor (Ctrl+\\)", () => (activate(g.active), app.runCommand("view.split")));
    // Neovim can switch files by itself, so there the button is always shown.
    const canRun = g.active && (g.active === nvimTab || RUNNABLE.test(g.active.path ?? ""));
    const run = canRun ? iconButton("play", "Run this file (F5)", () => (activate(g.active), app.runCommand("file.run"))) : null;
    const canDebug = g.active && g.active !== nvimTab && debug.DEBUGGABLE.test(g.active.path ?? "");
    const debugIt = canDebug ? iconButton("bug", "Debug this file (F6)", () => (activate(g.active), app.runCommand("debug.start"))) : null;
    const exportIt = g.active && exporting.EXPORTABLE.test(g.active.path ?? "")
      ? iconButton("export", "Export as PDF, Word or HTML", () => (activate(g.active), app.runCommand("export.open"))) : null;
    const on = codeColours();
    const colours = g.active && (g.active.doc || /\.ipynb$/i.test(g.active.path ?? ""))
      ? iconButton("palette", `Turn code colours ${on ? "off" : "on"}`, () => (activate(g.active), app.runCommand("view.colours")))
      : null;
    colours?.classList.toggle("on", on);
    g.bar.replaceChildren(...inGroup(g).map(tabElement), ...(g.active ? [h("div", { class: "tab-tools" }, colours, exportIt, debugIt, run, split)] : []));
    // Keep the open tab in sight when there are many.
    const shown = g.bar.querySelector<HTMLElement>(".tab.active");
    if (shown) g.bar.scrollLeft = Math.min(shown.offsetLeft - 8, Math.max(g.bar.scrollLeft, shown.offsetLeft + shown.offsetWidth + 48 - g.bar.clientWidth));
    // An empty side closes, unless there is nothing open at all.
    g.el.hidden = !g.active && (tabs.length > 0 || g !== groups[0]);
    g.el.classList.toggle("focused", g === group && groups.filter((x) => x.active).length > 1);
  }
  $("status-path").textContent = shownPath(active?.path ?? root ?? "");
  $("status-lang").textContent = active?.view.kind ?? "";
  $("welcome").hidden = tabs.length > 0;
  showPosition();
}

function tabElement(tab: Tab): HTMLElement {
  const current = tab === tab.group.active;
  const el = tab.el = h(
    "div",
    { class: `tab${current ? " active" : ""}${isDirty(tab) ? " dirty" : ""}`, title: tab.path ? shownPath(tab.path) : tab.title, draggable: true },
    h("button", { role: "tab", "aria-selected": current, onclick: () => activate(tab) },
      tab.view.icon ? icon(tab.view.icon, 15) : fileIcon(tab.title, 15), h("span", {}, tab.title)),
    iconButton("x", `Close ${tab.title}`, () => closeTab(tab), "close"),
  );
  el.onauxclick = (e) => {
    if (e.button === 1) closeTab(tab);
  };
  el.ondragstart = (e) => {
    dragged = tab;
    e.dataTransfer?.setData("text/plain", tab.path ?? tab.title);
  };
  el.ondragend = () => (dragged = null);
  allowDrop(el, null, tab);
  return el;
}

/** Update the "unsaved" dots only: drawing the bar again could lose a click or the focus. */
const showDirty = () => tabs.forEach((t) => t.el?.classList.toggle("dirty", isDirty(t)));

let dragged: Tab | null = null;

/** Let a dragged tab be dropped on a group, or before another tab. */
function allowDrop(el: HTMLElement, g: Group | null, before?: Tab) {
  el.addEventListener("dragover", (e) => {
    if (!dragged) return;
    e.preventDefault();
    e.stopPropagation();
  });
  el.addEventListener("drop", (e) => {
    if (!dragged) return;
    e.preventDefault();
    e.stopPropagation();
    if (dragged !== before) moveTab(dragged, g ?? before!.group, before);
    dragged = null;
  });
}

function moveTab(tab: Tab, to: Group, before?: Tab) {
  const from = tab.group;
  if (from !== to) {
    const twin = tab.doc && tabs.find((t) => t.group === to && t.doc === tab.doc);
    const i = inGroup(from).indexOf(tab);
    if (from.active === tab) keepScroll(from);
    tab.group = to;
    if (from.active === tab) {
      from.active = null;
      show(from, inGroup(from)[i] ?? inGroup(from)[i - 1] ?? null);
    }
    if (twin) tabs.splice(tabs.indexOf(twin), 1);
    if (!tab.doc) to.content.append(tab.view.el);
  }
  tabs.splice(tabs.indexOf(tab), 1);
  tabs.splice(before ? tabs.indexOf(before) : tabs.length, 0, tab);
  activate(tab);
}

const keepScroll = (g: Group) => {
  if (g.active?.doc) g.active.scroll = g.editor?.saveViewState();
};

/** Show a tab in its group without moving the focus. */
function show(g: Group, tab: Tab | null) {
  keepScroll(g);
  g.active = tab;
  for (const t of inGroup(g)) if (!t.doc) t.view.el.hidden = t !== tab;
  g.editorBox.hidden = !tab?.doc;
  g.editor?.setModel(tab?.doc?.model ?? null);
  if (tab?.scroll) g.editor?.restoreViewState(tab.scroll);
}

function focusGroup(g: Group) {
  if (g === group) return;
  group = g;
  setActive(g.active);
}

function setActive(tab: Tab | null) {
  const changed = active !== tab;
  active = tab;
  renderTabs();
  if (changed) {
    fire("active", tab?.path ?? null);
    remember();
  }
}

function activate(tab: Tab | null) {
  if (tab) group = tab.group;
  show(group, tab);
  setActive(tab);
  tab?.view.focus?.();
}

function addTab(tab: Tab) {
  tab.view.onChange = () => {
    showDirty();
    if (tab.view.file && tab.path) fire("edit", tab.path);
  };
  tabs.push(tab);
  if (!tab.doc) {
    tab.view.el.hidden = true;
    tab.group.content.append(tab.view.el);
  }
}

/** `reopening`: the file goes on in another tab, so what others keep about it stays. */
async function closeTab(tab: Tab, reopening = false) {
  // Neovim asks about its own unsaved files, then its exit closes the tab.
  if (tab === nvimTab && nvimTab.nvim.running) {
    activate(tab);
    return nvimTab.nvim.command("confirm qall").catch((err) => app.toast(message(err), "error"));
  }
  const shared = () => tab.doc && tabs.some((t) => t !== tab && t.doc === tab.doc);
  if (!shared()) {
    await saving.get(tab.path ?? "")?.catch(() => {});
    if (isDirty(tab) && tab.path) await autosave.flush(tab.path);
  }
  if (isDirty(tab) && !shared() && !(await ask(`${tab.title} has unsaved changes. Close it anyway?`, "Close without saving"))) return;
  const g = tab.group;
  const i = inGroup(g).indexOf(tab);
  if (i < 0) return;
  const last = !shared();
  tabs.splice(tabs.indexOf(tab), 1);
  if (g.active === tab) {
    g.active = null;
    const next = inGroup(g)[i] ?? inGroup(g)[i - 1] ?? null;
    show(g, next);
    // When a side is empty, go on with the other one.
    if (group === g) activate(next ?? groups.find((x) => x.active)?.active ?? null);
  }
  if (last) tab.view.dispose?.();
  if (last && !reopening && tab.view.file && tab.path) fire("close", tab.path);
  if (!tab.doc) tab.view.el.remove();
  renderTabs();
  remember();
}

// ---------- Text files (Monaco) ----------

/** With `text`, the file is gone from the disk and this is what was in it. */
async function textTab(path: string, g: Group, text?: string): Promise<Tab> {
  const doc = await openDoc(path, onEdit, text);
  const tab: Tab = {
    path,
    title: basename(path),
    group: g,
    doc,
    view: {
      el: g.editorBox,
      kind: languageName(doc),
      isDirty: () => docs.isDirty(doc),
      save: (auto) => docs.saveDoc(doc, auto),
      file: { text: () => docs.textOf(doc), mtime: () => doc.mtime, restore: (text) => docs.setText(doc, text) },
      focus: () => tab.group.editor?.focus(),
      dispose: () => docs.closeDoc(doc),
    },
  };
  return tab;
}

function onEdit(doc: Doc) {
  showDirty();
  fire("change", doc.path);
  fire("edit", doc.path);
}

const checkDisk = () => docs.checkDisk(renderTabs);

function showPosition() {
  const p = active?.doc && group.editor?.getPosition();
  $("status-pos").textContent = p ? `Line ${p.lineNumber}, column ${p.column}` : "";
}

/** Follow a rename, or a move to the trash (to is null). Tabs with edits stay as they are. */
async function followMove(from: string, to: string | null) {
  const wasActive = active;
  for (const tab of tabs.filter((t) => t.path && inside(from, t.path))) {
    if (isDirty(tab)) {
      app.toast(`${tab.title} was moved. Its unsaved changes are still open here.`);
      continue;
    }
    await closeTab(tab);
    if (to) await open(to + tab.path!.slice(from.length), undefined, undefined, tab.group).catch((err) => app.toast(message(err), "error"));
  }
  if (wasActive && tabs.includes(wasActive)) activate(wasActive);
}

// ---------- Neovim ----------

let useNvim = false;
let nvimPath: string | null = null;
let nvimTab: (Tab & { nvim: NvimView }) | null = null;
/** When the user last tried to quit Dewim, and how: if Neovim exits soon after, that goes on. */
let quitAt = -Infinity;
let goOn: () => unknown = () => {};

async function openNvim(): Promise<NvimView | null> {
  if (nvimTab) {
    activate(nvimTab);
    return nvimTab.nvim;
  }
  const el = h("div", {});
  const nvim = new NvimView(el);
  const tab: Tab & { nvim: NvimView } = {
    path: null,
    title: "Neovim",
    group,
    nvim,
    view: { el, kind: "Neovim", icon: "neovim", focus: () => nvim.focus(), save: async () => void (await nvim.command("write")), dispose: () => quit() },
  };
  const quit = () => {
    nvimTab = null;
    useNvim = false;
    nvimPath = null;
    call("nvim.stop").catch(() => {});
  };
  nvim.onExit = () => {
    if (nvimTab === tab) closeTab(tab);
    if (performance.now() - quitAt < 60_000) goOn();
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
const listeners = new Map<string, ((arg: any, more?: any) => void)[]>();
/** `box` is the panel with its heading, `el` what the feature made. */
const panels = new Map<string, { where: "bottom" | "side"; el: HTMLElement; box: HTMLElement; tab: HTMLElement; onShow?: () => void }>();
let closePreview: (() => void) | undefined;

function fire(event: string, arg: string | null, more?: unknown) {
  for (const cb of listeners.get(event) ?? []) cb(arg, more);
}

const opening = new Map<string, Promise<void>>();

let lastOpen = 0;

/** A path as the open tab of its file has it, because Windows takes capital and small letters alike. */
const known = (path: string) => tabs.find((t) => same(t.path, path))?.path ?? clean(path);

async function open(path: string, line?: number, col?: number, side?: Group) {
  const mine = ++lastOpen;
  path = known(path);
  const g = side ?? group;
  // In Neovim mode, text files go to Neovim even if Monaco has them open, unless they have edits there.
  const shown = tabs.filter((t) => t.path === path && !(useNvim && t.doc && !isDirty(t)));
  let tab = shown.find((t) => t.group === g) ?? (side ? undefined : shown[0]);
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
      ? { path, title: basename(path), group: g, view: await viewer.create(path) }
      : await textTab(path, g);
    addTab(tab);
    fire("open", path);
    // A slow file must not jump in front of one opened after it.
    if (mine !== lastOpen) {
      if (!g.active) show(g, tab);
      return renderTabs();
    }
  }
  activate(tab);
  if (line && tab.doc) {
    const pos = { lineNumber: line, column: col ?? 1 };
    const editor = tab.group.editor;
    editor?.setPosition(pos);
    editor?.revealPositionInCenterIfOutsideViewport(pos);
    editor?.focus();
  }
}

/** Running saves by path. Two at once would take each other for another program. */
const saving = new Map<string, Promise<void | false>>();

async function saveTab(tab: Tab, auto = false) {
  const { path, view } = tab;
  if (!view.save) return;
  const key = path ?? "";
  const before = saving.get(key)?.catch(() => {});
  const job = (async () => {
    await before;
    return !auto || isDirty(tab) ? view.save!(auto) : false;
  })();
  saving.set(key, job);
  try {
    if ((await job) === false) return;
  } finally {
    if (saving.get(key) === job) saving.delete(key);
  }
  showDirty();
  fire("save", path ?? nvimPath, auto);
}

/** The tab for each file that can be edited as text. */
const fileTabs = () => [...new Map(tabs.filter((t) => t.path && t.view.file).map((t) => [t.path!, t])).values()];

async function openUnsaved(path: string, text: string, kind: string) {
  path = known(path);
  await opening.get(path);
  let tab = fileTabs().find((t) => t.path === path);
  // A half-edited notebook or table may only be readable as the text it was.
  if (tab && !tab.doc && kind === "text" && !isDirty(tab)) {
    await closeTab(tab, true);
    tab = undefined;
  }
  if (!tab) {
    const gone = (await call<number | null>("files.mtime", { path })) === null;
    const viewer = gone ? undefined : viewers.find((v) => v.matches(path));
    const view = await viewer?.create(path).catch(() => null);
    if (view?.file && view.kind === kind) tab = { path, title: basename(path), group, view };
    else {
      // It was open as text, or can't be shown any other way.
      view?.dispose?.();
      tab = await textTab(path, group, gone ? text : undefined);
    }
    addTab(tab);
    fire("open", path);
  }
  if (tab.view.file!.text() !== text) tab.view.file!.restore(text);
  if (!active) activate(tab);
  renderTabs();
  remember();
}

const app: App = {
  root: () => root,
  activePath: () => (active === nvimTab && nvimTab ? nvimPath : active?.path ?? null),
  activeText: () => active?.doc?.model.getValue() ?? null,
  cursor() {
    const p = active?.doc && group.editor?.getPosition();
    return p ? { line: p.lineNumber, col: p.column } : null;
  },
  inNeovim: () => !!nvimTab && active === nvimTab,
  async insert(text) {
    if (app.inNeovim()) return void (await call("nvim.paste", { text }));
    const editor = active?.doc ? group.editor : null;
    const range = editor?.getSelection();
    if (!editor || !range) return;
    editor.executeEdits("dewim", [{ range, text, forceMoveMarkers: true }]);
    editor.focus();
  },
  trusted: () => trusted,
  askTrust,
  openFolder,

  async openFile(path, line, col) {
    path = known(path);
    // Two quick clicks must not open the same file twice.
    const busy = opening.get(path);
    if (busy) return busy;
    const job = open(path, line, col)
      .catch((err) => app.toast(`Couldn't open ${basename(path)}: ${message(err)}`, "error"))
      .finally(() => opening.delete(path));
    opening.set(path, job);
    return job;
  },

  openTab(title, create) {
    let tab = tabs.find((t) => !t.path && t.title === title);
    if (!tab) addTab((tab = { path: null, title, group, view: create() }));
    activate(tab);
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

  openFiles: () => fileTabs().map((t) => ({
    ...t.view.file!, path: t.path!, kind: t.doc ? "text" : t.view.kind, dirty: isDirty(t), autoSave: () => saveTab(t, true),
  })),
  openUnsaved,
  mayQuit,

  toast(text, kind = "info") {
    const el = h("div", { class: `toast ${kind}`, title: "Click to dismiss", onclick: () => el.remove() }, text);
    if (kind === "error") el.setAttribute("role", "alert");
    $("toasts").append(el);
    setTimeout(() => el.remove(), kind === "error" ? 12000 : 5000);
  },

  status: (text) => void ($("status-text").textContent = text),

  addCommand(c) {
    defaultKeys.set(c.id, c.keys);
    commands.set(c.id, c);
  },
  removeCommand(id) {
    defaultKeys.delete(id);
    commands.delete(id);
  },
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
    const image = where === "side" && id in RAIL ? icon(RAIL[id], 19) : null;
    const tab = h("button", { title, "aria-label": title, onclick: () => togglePanel(id) }, image ?? title);
    tab.dataset.panel = id;
    let box = el;
    if (where === "side" && !el.querySelector(".side-head")) {
      box = h("section", {}, h("header", { class: "side-head" }, h("h2", {}, title)), el);
    }
    if (where === "side") box.classList.add("side-panel");
    box.hidden = el.hidden = true;
    $(where === "side" ? "rail" : "bottom-tabs").append(tab);
    $(where === "side" ? "side-body" : "bottom-body").append(box);
    panels.set(id, { where, el, box, tab, onShow });
  },

  showPanel(id) {
    const panel = panels.get(id);
    if (!panel) return;
    for (const p of panels.values()) {
      if (p.where !== panel.where) continue;
      p.box.hidden = p.el.hidden = p !== panel;
      p.tab.setAttribute(p.where === "side" ? "aria-pressed" : "aria-selected", String(p === panel));
    }
    $(panel.where === "side" ? "sidebar" : "bottom").hidden = false;
    panel.onShow?.();
  },

  setPanelTitle(id, title) {
    const tab = panels.get(id)?.tab;
    if (!tab) return;
    tab.textContent = title;
    tab.title = title;
    tab.setAttribute("aria-label", title);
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

  on(event: string, cb: (arg: any, more?: any) => void) {
    listeners.set(event, [...(listeners.get(event) ?? []), cb]);
  },
};

const RAIL: Record<string, IconName> = { files: "files", search: "search", git: "git", github: "pr", debug: "bug", tests: "tests", commands: "commands", outline: "outline", notes: "notes" };

function togglePanel(id: string) {
  const { where, el } = panels.get(id)!;
  const box = $(where === "side" ? "sidebar" : "bottom");
  if (where === "side" && !box.hidden && !el.hidden) {
    box.hidden = true;
    panels.get(id)!.tab.setAttribute("aria-pressed", "false");
  } else app.showPanel(id);
}

// ---------- Folder and session ----------

let lastFolder = 0;

async function openFolder(path: string) {
  const mine = ++lastFolder;
  path = clean(path);
  const there = remoteOf(path);
  if (there && !(await remote.connect(there.host))) return;
  // Asked first, so nothing starts in the new folder before we know.
  const known = await call<boolean>("trust.get", { root: path }).catch(() => false);
  if (mine !== lastFolder) return; // another one was opened while this one connected
  trusted = known;
  root = path;
  document.title = `${folderName(path)}${there ? ` on ${there.host}` : ""} - Dewim`;
  showTrust();
  fire("folder", path);
  addRecent(path);
  renderTabs();
  remember();
  if (!starting) void recovery.recover(); // at the start it waits for the session's tabs
  if (!trusted) void askTrust(); // not awaited: the folder's files open behind the question
}

let trusted = false;
let starting = true;

function recentFolders(): string[] {
  try {
    const list = JSON.parse(localStorage.recent ?? "[]");
    return Array.isArray(list) ? list.filter((p) => typeof p === "string") : [];
  } catch {
    return [];
  }
}

function addRecent(path: string) {
  try {
    localStorage.recent = JSON.stringify([path, ...recentFolders().filter((p) => !same(p, path))].slice(0, 6));
  } catch {} // storage is only a convenience
  showRecent();
}

function showRecent() {
  const recent = recentFolders().filter((p) => !same(p, root));
  $("recent").replaceChildren(
    ...(recent.length ? [h("h2", {}, "Recent folders")] : []),
    ...recent.map((path) => h("button", { class: "row", title: shownPath(path), onclick: () => openFolder(path).catch((err) => app.toast(message(err), "error")) },
      icon(remoteOf(path) ? "server" : "folder", 17), folderName(path), h("small", {}, shownPath(dirname(path))))),
  );
}

/** The open question, so that a second asker waits for the same answer. */
let asking: Promise<boolean> | null = null;

/** Ask whether to trust the open folder, unless it already is. */
function askTrust(why?: string): Promise<boolean> {
  if (!root) return Promise.resolve(false);
  if (trusted) return Promise.resolve(true);
  const folder = root;
  const there = remoteOf(folder);
  asking ??= trust.askTrust(there?.path ?? folder, why, there?.host).then(async (answer) => {
    if (answer.trust && root === folder) await setTrust(true, answer.parent ? dirname(folder) : folder);
    return trusted && root === folder;
  }).finally(() => (asking = null));
  return asking;
}

/** The status bar says when the folder is restricted; clicking there asks again. */
function showTrust() {
  const button = $("status-trust");
  button.hidden = !root || trusted;
  button.replaceChildren(icon("shield", 13), "Restricted");
  button.title = "This folder isn't trusted, so language servers and agents are off. Click to decide.";
  button.onclick = () => void askTrust();
}

async function setTrust(on: boolean, where = root) {
  if (!root || !where) return app.toast("Open a folder first.");
  try {
    await call("trust.set", { root: where, trusted: on });
    trusted = await call<boolean>("trust.get", { root });
  } catch (err) {
    return app.toast(`Couldn't change the folder's trust: ${message(err)}`, "error");
  }
  showTrust();
  if (trusted) fire("trust", root);
  if (on && trusted) app.toast(where === root ? `Folder trusted.${remoteOf(root) ? "" : " Language servers can start."}` : `Every folder in ${basename(where)} is trusted now.`);
  if (!on) app.toast("This folder is no longer trusted. Running language servers stop when you restart Dewim.");
}

let restoring = true;
function remember() {
  if (restoring) return;
  const paths = (g?: Group) => (g ? inGroup(g).flatMap((t) => t.path ?? []) : []);
  try {
    localStorage.session = JSON.stringify({ root, files: paths(groups[0]), right: paths(groups[1]), active: active?.path });
  } catch {} // storage is only a convenience
}

/** Restore the last session, unless the command line asks for another folder. */
async function restore(cli?: CliOpen | null) {
  const folder = cli?.folder;
  try {
    const s = JSON.parse(localStorage.session ?? "{}");
    if (folder && !same(folder, s.root)) return;
    const exists = async (path: string) => (await call("files.mtime", { path })) !== null;
    const there = typeof s.root === "string" ? remoteOf(s.root) : null;
    if (there) {
      if (cli?.files.length) return; // these shouldn't wait for another computer
      try {
        await remote.connect(there.host, false);
      } catch (err) {
        return app.toast(`${shownPath(s.root)} wasn't opened again. ${message(err)}`);
      }
      if (root) return; // the user went on with another folder
    }
    if (typeof s.root === "string" && (await exists(s.root))) {
      await openFolder(s.root);
      for (const path of s.files ?? []) if (await exists(path)) await app.openFile(path);
      for (const path of s.right ?? []) if (await exists(path)) await open(path, undefined, undefined, groups[1] ?? otherGroup());
      if (s.active) await app.openFile(s.active);
    }
  } catch {
  } finally {
    restoring = false;
  }
}

/** What `dewim [folder|file[:line[:col]]]...` asks for, in this start or a later one. */
interface CliOpen {
  folder: string | null;
  files: { path: string; line: number | null; col: number | null }[];
  newWindow?: boolean;
}

async function openFromCli(cli: CliOpen) {
  if (cli.folder && !same(cli.folder, root)) await openFolder(cli.folder);
  for (const f of cli.files) await app.openFile(f.path, f.line ?? undefined, f.col ?? undefined);
}

// ---------- Built-in commands ----------

async function chooseFolder() {
  const dir = await pickFolder();
  if (dir) await openFolder(dir);
}

function cycleTab(step: number) {
  const list = inGroup(group);
  if (active) activate(list[(list.indexOf(active) + step + list.length) % list.length]);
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
      if (!tab?.path || tab.doc) return;
      const text = await textTab(tab.path, tab.group); // fails for binary files, which keeps the view
      await closeTab(tab);
      if (tabs.includes(tab)) return text.view.dispose?.();
      await checkDisk(); // auto save may have written the file as its tab closed
      addTab(text);
      activate(text);
    },
  },
  {
    id: "file.run",
    title: "Run this file",
    keys: "F5",
    async run() {
      if (debug.paused()) return debug.resume(); // F5 continues a paused program, as in other editors
      if (active && active === nvimTab) nvimPath = await call<string | null>("nvim.path");
      const path = app.activePath();
      if (!path || !RUNNABLE.test(path)) return app.toast("Open a code file to run it.");
      await app.save();
      if (!active?.view.isDirty?.()) terminal.runInTerminal(path); // else saving failed, which it already said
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
  { id: "view.colours", title: "Turn code colours on or off", run: () => setSetting("codeColors", !codeColours()) },
  {
    id: "view.split",
    title: "Split editor",
    keys: "Ctrl+\\",
    async run() {
      if (!active) return;
      const to = otherGroup();
      // Only text can be shown twice; other views move over.
      if (active.doc && active.path) await open(active.path, undefined, undefined, to);
      else moveTab(active, to);
    },
  },
  {
    id: "view.move_tab",
    title: "Move tab to the other side",
    keys: "Ctrl+Alt+\\",
    run: () => active && moveTab(active, otherGroup()),
  },
  { id: "view.focus_left", title: "Go to the left side", keys: "Ctrl+1", run: () => groups[0].active && activate(groups[0].active) },
  { id: "view.focus_right", title: "Go to the right side", keys: "Ctrl+2", run: () => groups[1]?.active && activate(groups[1].active) },
  { id: "folder.trust", title: "Trust this folder", run: () => setTrust(true) },
  { id: "folder.distrust", title: "Stop trusting this folder", run: () => setTrust(false) },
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
      const path = active?.doc ? active.path : null;
      // The same file must not be edited in two places.
      if (active?.doc && isDirty(active)) {
        if (!(await ask(`Save ${active.title} before opening it in Neovim?`, "Save"))) return;
        await saveTab(active);
        if (isDirty(active)) return;
      }
      useNvim = true;
      const nvim = await openNvim();
      if (nvim && path) {
        nvimPath = path;
        await nvim.open(path, group.editor?.getPosition()?.lineNumber);
      }
    },
  },
];

// ---------- Shortcuts ----------

/** Each command's own shortcut, before the user changes it. */
const defaultKeys = new Map<string, string | undefined>();
/** Keys that the code editor keeps while it has the keyboard. */
let keysForEditor = new Set<string>();
let editorKeyRules: monaco.IDisposable | undefined;

const editorKeys = (): EditorKey[] => {
  const keys = getSetting<unknown>("editorKeys", []);
  return Array.isArray(keys) ? keys : [];
};

/** The user's shortcuts ("keys": command id to shortcut, "" for none) win over the commands' own. */
function applyKeys() {
  const own = getSetting<Record<string, unknown>>("keys", {});
  const taken = new Set(Object.values(own).filter((k): k is string => typeof k === "string" && k !== "").map(normal));
  for (const c of commands.values()) {
    const base = defaultKeys.get(c.id);
    const mine = own[c.id];
    c.keys = typeof mine === "string" ? mine || undefined : base && taken.has(normal(base)) ? undefined : base;
  }
  keysForEditor = editorCombos(editorKeys());
}

function applyEditorKeys() {
  if (!monacoLoaded()) return;
  editorKeyRules?.dispose();
  editorKeyRules = addEditorKeys(M, editorKeys());
}

window.addEventListener(
  "keydown",
  (e) => {
    if (!canBeShortcut(e)) return;
    // An open question comes first.
    if ((e.target as Element | null)?.closest?.("dialog")) return;
    const keys = combo(e);
    // Neovim and the terminal need plain Ctrl keys (Ctrl+W, Ctrl+P…) and copy/paste for themselves.
    const inside = (e.target as Element | null)?.closest?.(".xterm") || (active === nvimTab && nvimTab?.view.el.contains(e.target as Node));
    if (inside && (!/^Ctrl\+(Alt\+|Shift\+|[`,]$)/.test(keys) || /^Ctrl\+Shift\+[CV]$/.test(keys))) return;
    // A shortcut imported for the code editor wins while the editor has the keyboard.
    if (keysForEditor.has(keys) && (e.target as Element | null)?.closest?.(".monaco-editor")) return;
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

const MONO = getComputedStyle(document.documentElement).getPropertyValue("--mono").trim();

function applySettings() {
  const theme = getSetting<string>("theme", "dark");
  document.documentElement.dataset.theme = theme;
  if (!monacoLoaded()) return; // the rest is done when it loads
  M.editor.setTheme(themeName(theme === "light", codeColours()));
  // More editor options, such as those imported from VS Code; Dewim's own settings win.
  const extra = getSetting<Record<string, unknown>>("editorOptions", {});
  const options = {
    ...extra,
    fontFamily: [getSetting("fontFamily", ""), MONO].filter(Boolean).join(", "),
    fontSize: getSetting("fontSize", 14),
    tabSize: getSetting("tabSize", 4),
    wordWrap: (getSetting("wordWrap", false) ? "on" : "off") as "on" | "off",
    minimap: { ...(extra.minimap as object), enabled: getSetting("minimap", true) },
  };
  for (const g of groups) g.editor?.updateOptions(options);
}

async function start() {
  builtIn.forEach(app.addCommand);
  for (const feature of [files, search, git, terminal, debug, pdf, latex, office, t3code, onlyoffice, notebook, media, markdown, outline, templates, lsp, palette, settings, system, watch, autosave, recovery, spell, snippets, graph, gitpilot, github, askAgent, projectCommands, tests, exporting, papers, results, plugins, remote, updates, notes, notesEditor, notesGraph, daily, canvas, mcp]) {
    // One broken feature must not take the editor down with it.
    try {
      feature.init(app);
    } catch (err) {
      app.toast(`Part of Dewim failed to start: ${message(err)}`, "error");
    }
  }
  app.showPanel("files");
  const closers: [string, string, () => void][] = [
    ["bottom", "Close panel", () => ($("bottom").hidden = true)],
    ["preview", "Close preview", () => app.setPreview("", null)],
  ];
  for (const [id, title, close] of closers) {
    const button = iconButton("x", title, close);
    button.id = `${id}-close`;
    $(id).querySelector("header")!.append(button);
  }
  $("rail-apps").append(
    iconButton("terminal", "Terminal (Ctrl+`)", () => app.runCommand("terminal.toggle")),
    iconButton("settings", "Settings (Ctrl+,)", () => app.runCommand("settings.open")),
  );
  window.addEventListener("git-branch", (e) => {
    const branch = (e as CustomEvent<string | null>).detail;
    $("status-branch").hidden = !branch;
    $("status-branch").replaceChildren(...(branch ? [icon("git", 13), branch] : []));
  });
  window.addEventListener("focus", checkDisk);
  window.addEventListener("files-changed", checkDisk);
  window.addEventListener("file-moved", (e) => followMove(...(e as CustomEvent<[string, string | null]>).detail));

  await loadSettings().catch((err) => app.toast(message(err), "error"));
  applySettings();
  onSetting(applySettings);
  onSetting((key) => key === "codeColors" && renderTabs());
  applyKeys();
  onSetting((key) => (key === "keys" || key === "editorKeys") && applyKeys());
  onSetting((key) => key === "editorKeys" && applyEditorKeys());
  whenMonaco(applyEditorKeys);
  // After the user's shortcuts are known, so it shows theirs.
  const starts: [IconName, string, string][] = [
    ["folder-open", "Open folder", "file.open_folder"],
    ["server", "Open folder over SSH", "ssh.open"],
    ["file-plus", "New file from a template", "file.new_from_template"],
    ["command", "Find a command", "palette.commands"],
  ];
  $("welcome-actions").append(...starts.filter(([, , id]) => commands.has(id)).map(([name, text, id]) => {
    const keys = commands.get(id)?.keys;
    return h("button", { class: "row", onclick: () => app.runCommand(id) }, icon(name, 17), h("span", {}, text), keys ? h("kbd", {}, keys.replaceAll("+", " ")) : null);
  }));
  useNvim = getSetting("neovim", false);
  // Files from a later start wait until the session is back.
  let ready = () => {};
  const started = new Promise<void>((done) => (ready = done));
  on<CliOpen>("cli-open", (cli) => started.then(() => openFromCli(cli)));
  const cli = await call<CliOpen>("cli.args").catch(() => null);
  // An extra window starts empty and leaves the saved session alone.
  if (!cli?.newWindow) await restore(cli);
  if (cli) await openFromCli(cli);
  starting = false;
  void recovery.recover();
  // A Dewim that crashed just now keeps hold of its backups while the system writes its core dump.
  setTimeout(recovery.recover, 10_000);
  ready();
  showRecent();
  renderTabs();
  plugins.load().catch((err) => app.toast(message(err), "error"));
}

const unsaved = () => [...new Set(tabs.filter(isDirty).map((t) => t.title))];

/** See App. Neovim asks about its own files, so Dewim waits until it has quit, and then `quit` comes again. */
async function mayQuit(quit: () => unknown, cancelled = () => {}): Promise<boolean> {
  await autosave.flush();
  const names = unsaved();
  if (names.length && !(await ask(`These files have unsaved changes: ${names.join(", ")}. Quit anyway?`, "Quit without saving"))) return cancelled(), false;
  if (performance.now() - quitAt > 60_000 && (await t3code.isRunning()) && !(await ask("T3 Code is running. Quitting stops it, and any agents still working in it.", "Quit"))) return cancelled(), false;
  if (nvimTab?.nvim.running) {
    quitAt = performance.now();
    goOn = quit;
    closeTab(nvimTab);
    return false;
  }
  await recovery.discardAll();
  return true;
}

if (inTauri) {
  // WebKit's own menu has a Reload entry, which would drop unsaved work.
  window.addEventListener("contextmenu", (e) => {
    if (!(e.target as Element).closest("input, textarea")) e.preventDefault();
  });
  getCurrentWindow().onCloseRequested(async (e) => {
    // Staying open after "Restart" (src/updates.ts) means the next quit is an ordinary one.
    if (!(await mayQuit(() => getCurrentWindow().close(), () => void updates.restartCancelled()))) e.preventDefault();
  });
  // Windows' web view would leave Dewim's page for a file that is dropped on it.
  if (onWindows) {
    for (const type of ["dragover", "drop"] as const) {
      window.addEventListener(type, (e) => e.dataTransfer?.types.includes("Files") && e.preventDefault());
    }
  }
} else {
  window.addEventListener("beforeunload", (e) => {
    if (unsaved().length) e.preventDefault();
  });
}

start();
