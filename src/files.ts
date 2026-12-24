// The file tree in the left sidebar.

import { call } from "./api";
import { askText } from "./dialog";
import { h, type App } from "./types";

interface Entry {
  name: string;
  path: string;
  is_dir: boolean;
}

export const basename = (p: string) => p.split(/[\\/]/).pop() || p;
export const dirname = (p: string) => p.replace(/[\\/][^\\/]*$/, "") || "/";

export function init(app: App) {
  const open = new Set<string>();
  const title = h("span", {}, "No folder open");
  const tree = h("div", { class: "tree" });
  const tool = (text: string, label: string, run: () => void) =>
    h("button", { class: "flat", title: label, "aria-label": label, onclick: run }, text);
  const el = h(
    "div",
    { class: "files" },
    h("header", {}, title,
      tool("+ File", "New file", () => create("create_file")),
      tool("+ Folder", "New folder", () => create("create_dir")),
      tool("⟳", "Refresh", () => refresh())),
    tree,
  );
  app.addPanel("side", "files", "Files", el);

  /** Folder that new files go into: the focused or active item's folder. */
  let target: string | null = null;

  async function create(cmd: "create_file" | "create_dir") {
    const dir = target ?? app.root();
    if (!dir) return app.runCommand("file.open_folder");
    const name = await askText(cmd === "create_file" ? `New file in ${basename(dir)}:` : `New folder in ${basename(dir)}:`, "", "Create");
    if (!name) return;
    const path = `${dir}/${name}`;
    try {
      await call(`files.${cmd}`, { path });
      open.add(dir);
      await refresh();
      if (cmd === "create_file") await app.openFile(path);
    } catch (err) {
      app.toast(String((err as Error).message), "error");
    }
  }

  async function rename(entry: Entry) {
    const name = await askText("New name:", entry.name, "Rename");
    if (!name || name === entry.name) return;
    try {
      await call("files.rename", { from: entry.path, to: `${dirname(entry.path)}/${name}` });
      await refresh();
    } catch (err) {
      app.toast(String((err as Error).message), "error");
    }
  }

  async function build(path: string, depth: number): Promise<HTMLElement[]> {
    const out: HTMLElement[] = [];
    for (const entry of await call<Entry[]>("files.list", { path })) {
      const expanded = entry.is_dir && open.has(entry.path);
      const node = h(
        "button",
        { class: "node", title: entry.path },
        h("span", { class: "arrow" }, entry.is_dir ? (expanded ? "▾" : "▸") : ""),
        entry.name,
      );
      node.dataset.path = entry.path;
      node.style.paddingLeft = `${8 + depth * 12}px`;
      if (entry.is_dir) node.setAttribute("aria-expanded", String(expanded));
      node.onfocus = () => (target = entry.is_dir ? entry.path : dirname(entry.path));
      node.onclick = () => {
        if (!entry.is_dir) return void app.openFile(entry.path);
        if (!open.delete(entry.path)) open.add(entry.path);
        refresh();
      };
      node.onkeydown = (e) => {
        if (e.key === "F2") rename(entry);
        else if (e.key === "ArrowDown") (node.nextElementSibling as HTMLElement | null)?.focus();
        else if (e.key === "ArrowUp") (node.previousElementSibling as HTMLElement | null)?.focus();
        else return;
        e.preventDefault();
      };
      out.push(node);
      // A folder that vanished or can't be read just shows as empty.
      if (expanded) out.push(...(await build(entry.path, depth + 1).catch(() => [])));
    }
    return out;
  }

  let run = 0;
  async function refresh() {
    const root = app.root();
    if (!root) return;
    const mine = ++run;
    try {
      const nodes = await build(root, 0);
      if (mine !== run) return; // a newer refresh has started
      const focused = (document.activeElement as HTMLElement | null)?.dataset?.path;
      const top = tree.scrollTop;
      tree.replaceChildren(...nodes);
      tree.scrollTop = top;
      mark();
      if (focused) nodes.find((n) => n.dataset.path === focused)?.focus();
    } catch (err) {
      tree.textContent = String((err as Error).message);
    }
  }

  function mark() {
    const active = app.activePath();
    for (const n of tree.querySelectorAll<HTMLElement>(".node")) n.classList.toggle("active", n.dataset.path === active);
  }

  app.on("folder", (root) => {
    open.clear();
    target = null;
    title.textContent = basename(root);
    title.title = root;
    tree.replaceChildren();
    refresh();
  });
  app.on("active", mark);
  app.on("save", () => refresh());
  window.addEventListener("focus", () => refresh());
  window.addEventListener("files-changed", () => refresh());
}
