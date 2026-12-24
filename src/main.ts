import * as monaco from "monaco-editor";
import editorWorker from "monaco-editor/esm/vs/editor/editor.worker?worker";
import jsonWorker from "monaco-editor/esm/vs/language/json/json.worker?worker";
import cssWorker from "monaco-editor/esm/vs/language/css/css.worker?worker";
import htmlWorker from "monaco-editor/esm/vs/language/html/html.worker?worker";
import tsWorker from "monaco-editor/esm/vs/language/typescript/ts.worker?worker";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { NvimView } from "./nvim";

// ---------- Monaco setup ----------

self.MonacoEnvironment = {
  getWorker(_id: string, label: string) {
    if (label === "json") return new jsonWorker();
    if (["css", "scss", "less"].includes(label)) return new cssWorker();
    if (["html", "handlebars", "razor"].includes(label)) return new htmlWorker();
    if (["typescript", "javascript"].includes(label)) return new tsWorker();
    return new editorWorker();
  },
};

const editor = monaco.editor.create(document.getElementById("editor")!, {
  theme: "vs-dark",
  automaticLayout: true,
  fontSize: 14,
  minimap: { enabled: true },
  model: null,
});

// ---------- Types & state ----------

interface Entry {
  name: string;
  path: string;
  is_dir: boolean;
}

interface Tab {
  path: string;
  model: monaco.editor.ITextModel;
  savedVersion: number;
}

const tabs: Tab[] = [];
let activePath: string | null = null;
let rootDir: string | null = null;
let nvimMode = false;

const $ = (id: string) => document.getElementById(id)!;
const basename = (p: string) => p.split(/[\\/]/).pop() ?? p;
// Quote a path for a Vim command: fnameescape('...') with ' doubled.
const vimPath = (p: string) => `fnameescape('${p.replace(/'/g, "''")}')`;

const nvim = new NvimView($("nvim"));
nvim.onExit = () => setMode(false);

// ---------- Helpers ----------

function languageFor(path: string): string {
  const name = basename(path).toLowerCase();
  const ext = name.includes(".") ? "." + name.split(".").pop() : "";
  const lang = monaco.languages
    .getLanguages()
    .find((l) => l.extensions?.includes(ext) || l.filenames?.map((f) => f.toLowerCase()).includes(name));
  return lang?.id ?? "plaintext";
}

const isDirty = (t: Tab) => t.model.getAlternativeVersionId() !== t.savedVersion;

function updateStatus() {
  const tab = tabs.find((t) => t.path === activePath);
  $("status-path").textContent = nvimMode ? rootDir ?? "" : tab?.path ?? "";
  $("status-lang").textContent = nvimMode ? "Neovim" : tab ? tab.model.getLanguageId() : "";
  $("welcome").style.display = tab || nvimMode ? "none" : "flex";
  document.querySelectorAll<HTMLElement>(".node").forEach((n) =>
    n.classList.toggle("active", n.dataset.path === activePath),
  );
}

// ---------- Tabs ----------

function renderTabs() {
  const bar = $("tabs");
  bar.innerHTML = "";
  for (const tab of tabs) {
    const el = document.createElement("div");
    el.className = "tab" + (tab.path === activePath ? " active" : "") + (isDirty(tab) ? " dirty" : "");
    el.title = tab.path;
    el.innerHTML = `<span></span><span class="close">×</span>`;
    el.firstElementChild!.textContent = basename(tab.path);
    el.onclick = () => activate(tab.path);
    (el.querySelector(".close") as HTMLElement).onclick = (e) => {
      e.stopPropagation();
      closeTab(tab.path);
    };
    bar.appendChild(el);
  }
  updateStatus();
}

function activate(path: string) {
  const tab = tabs.find((t) => t.path === path);
  if (!tab) return;
  activePath = path;
  editor.setModel(tab.model);
  editor.focus();
  renderTabs();
}

async function openFile(path: string) {
  if (nvimMode) return nvim.command(`execute 'edit' ${vimPath(path)}`);
  if (tabs.some((t) => t.path === path)) return activate(path);
  try {
    const text = await invoke<string>("read_file", { path });
    const model = monaco.editor.createModel(text, languageFor(path), monaco.Uri.file(path));
    const tab: Tab = { path, model, savedVersion: model.getAlternativeVersionId() };
    model.onDidChangeContent(() => renderTabs());
    tabs.push(tab);
    activate(path);
  } catch (err) {
    alert(String(err));
  }
}

function closeTab(path: string) {
  const i = tabs.findIndex((t) => t.path === path);
  if (i < 0) return;
  const tab = tabs[i];
  if (isDirty(tab) && !confirm(`${basename(path)} has unsaved changes. Close anyway?`)) return;
  tabs.splice(i, 1);
  tab.model.dispose();
  if (activePath === path) {
    const next = tabs[i] ?? tabs[i - 1];
    activePath = null;
    if (next) return activate(next.path);
    editor.setModel(null);
  }
  renderTabs();
}

async function saveActive() {
  const tab = tabs.find((t) => t.path === activePath);
  if (!tab) return;
  try {
    await invoke("write_file", { path: tab.path, contents: tab.model.getValue() });
    tab.savedVersion = tab.model.getAlternativeVersionId();
    renderTabs();
  } catch (err) {
    alert("Save failed: " + err);
  }
}

// ---------- File tree ----------

async function renderDir(path: string, container: HTMLElement, depth: number) {
  let entries: Entry[];
  try {
    entries = await invoke<Entry[]>("read_dir", { path });
  } catch (err) {
    container.textContent = String(err);
    return;
  }
  for (const entry of entries) {
    const node = document.createElement("div");
    node.className = "node";
    node.dataset.path = entry.path;
    node.style.paddingLeft = `${8 + depth * 12}px`;
    node.innerHTML = `<span class="arrow">${entry.is_dir ? "▸" : ""}</span><span></span>`;
    node.lastElementChild!.textContent = entry.name;
    container.appendChild(node);

    if (entry.is_dir) {
      const children = document.createElement("div");
      children.hidden = true;
      container.appendChild(children);
      let loaded = false;
      node.onclick = async () => {
        if (!loaded) {
          await renderDir(entry.path, children, depth + 1);
          loaded = true;
        }
        children.hidden = !children.hidden;
        node.querySelector(".arrow")!.textContent = children.hidden ? "▸" : "▾";
      };
    } else {
      node.onclick = () => openFile(entry.path);
    }
  }
}

async function openFolder() {
  const dir = await open({ directory: true, multiple: false });
  if (typeof dir !== "string") return;
  rootDir = dir;
  $("folder-name").textContent = basename(dir);
  const tree = $("tree");
  tree.innerHTML = "";
  await renderDir(dir, tree, 0);
  if (nvimMode) nvim.command(`execute 'cd' ${vimPath(dir)}`);
  updateStatus();
}

// ---------- Editor mode: Monaco or embedded Neovim ----------

async function setMode(useNvim: boolean) {
  nvimMode = useNvim;
  $("editor").hidden = useNvim;
  $("tabs").hidden = useNvim;
  $("nvim").hidden = !useNvim;
  $("mode").textContent = useNvim ? "Monaco" : "Neovim";
  updateStatus();
  if (!useNvim) return editor.focus();

  (document.activeElement as HTMLElement | null)?.blur();
  try {
    await nvim.start();
    if (rootDir) nvim.command(`execute 'cd' ${vimPath(rootDir)}`);
    if (activePath) nvim.command(`execute 'edit' ${vimPath(activePath)}`);
  } catch (err) {
    alert(String(err));
    setMode(false);
  }
}

// ---------- Shortcuts ----------

editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, saveActive);
$("open-folder").onclick = openFolder;
$("mode").onclick = () => setMode(!nvimMode);

window.addEventListener("keydown", (e) => {
  const ctrl = e.ctrlKey || e.metaKey;
  const key = e.key.toLowerCase();
  // App shortcuts that work in both modes
  if (ctrl && e.shiftKey && key === "n") { e.preventDefault(); setMode(!nvimMode); return; }
  if (ctrl && e.shiftKey && key === "o") { e.preventDefault(); openFolder(); return; }
  // In Neovim mode every other key goes to Neovim (so Ctrl+O, Ctrl+W work as in Vim)
  if (nvimMode) { nvim.sendKey(e); return; }

  if (!ctrl) return;
  if (key === "o") { e.preventDefault(); openFolder(); }
  if (key === "s") { e.preventDefault(); saveActive(); }
  if (key === "w") { e.preventDefault(); if (activePath) closeTab(activePath); }
});

updateStatus();
