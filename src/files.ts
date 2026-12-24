// The file tree in the left sidebar.

import { call } from "./api";
import { ask, askText } from "./dialog";
import { h, type App } from "./types";
import "./files.css";

interface Entry {
  name: string;
  path: string;
  is_dir: boolean;
}

export const basename = (p: string) => p.split(/[\\/]/).pop() || p;
export const dirname = (p: string) => p.replace(/[\\/][^\\/]*$/, "") || "/";

/** Tell open tabs that a file or folder has a new path, or none. */
const moved = (from: string, to: string | null) =>
  window.dispatchEvent(new CustomEvent("file-moved", { detail: [from, to] }));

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

  const fail = (err: unknown) => app.toast(String((err as Error).message), "error");
  const nodeOf = (path: string) => [...tree.querySelectorAll<HTMLElement>(".node")].find((n) => n.dataset.path === path);

  /** Reload the tree and open tabs, then focus an item. */
  async function changed(focus?: string) {
    window.dispatchEvent(new Event("files-changed"));
    await refresh();
    if (focus) nodeOf(focus)?.focus();
  }

  async function create(cmd: "create_file" | "create_dir", dir = target ?? app.root()) {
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
      const to = `${dirname(entry.path)}/${name}`;
      await call("files.rename", { from: entry.path, to });
      moved(entry.path, to);
      await changed(to);
    } catch (err) {
      fail(err);
    }
  }

  async function duplicate(entry: Entry) {
    try {
      await changed(await call<string>("files.duplicate", { path: entry.path, root: app.root() }));
    } catch (err) {
      fail(err);
    }
  }

  async function trash(entry: Entry) {
    const what = entry.is_dir ? `the folder "${entry.name}" and everything in it` : `"${entry.name}"`;
    if (!(await ask(`Move ${what} to the trash?`, "Move to trash"))) return;
    const node = nodeOf(entry.path);
    const next = (node?.nextElementSibling ?? node?.previousElementSibling) as HTMLElement | null | undefined;
    try {
      await call("files.trash", { path: entry.path, root: app.root() });
      moved(entry.path, null);
      if (target === entry.path) target = null;
      await changed(next?.dataset.path);
    } catch (err) {
      fail(err);
    }
  }

  function toggle(entry: Entry) {
    if (!open.delete(entry.path)) open.add(entry.path);
    return refresh();
  }

  const copy = (text: string) => navigator.clipboard.writeText(text).then(() => app.toast("Copied."), fail);

  /** Show the menu for an item, or for the open folder itself (null), which only takes new items. */
  function menu(entry: Entry | null, x: number, y: number) {
    const root = app.root();
    if (!root) return;
    const dir = !entry ? root : entry.is_dir ? entry.path : dirname(entry.path);
    const items: [string, string, () => unknown][] = [
      ["New file", "", () => create("create_file", dir)],
      ["New folder", "", () => create("create_dir", dir)],
    ];
    if (entry) {
      items.unshift(["Open", "Enter", () => (entry.is_dir ? open.has(entry.path) || toggle(entry) : app.openFile(entry.path))]);
      items.push(
        ["Rename", "F2", () => rename(entry)],
        ["Duplicate", "", () => duplicate(entry)],
        ["Copy path", "", () => copy(entry.path)],
        ["Copy relative path", "", () => copy(entry.path.slice(root.replace(/\/$/, "").length + 1))],
        ["Move to trash", "Delete", () => trash(entry)],
      );
    }
    const close = () => {
      box.remove();
      window.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("blur", close);
    };
    const outside = (e: Event) => box.contains(e.target as Node) || close();
    // Back to the item first, so dialogs return the focus there.
    const back = () => {
      close();
      if (entry) nodeOf(entry.path)?.focus();
    };
    const buttons = items.map(([label, keys, act]) =>
      h("button", { role: "menuitem", tabIndex: -1, onclick: () => (back(), act()) }, label, keys ? h("span", { class: "keys" }, keys) : null));
    const box = h("div", { class: "files-menu", role: "menu", "aria-label": entry?.name ?? basename(root) }, ...buttons);
    box.oncontextmenu = (e) => e.preventDefault();
    box.onkeydown = (e) => {
      e.stopPropagation();
      const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
      const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: -1 }[e.key];
      if (to !== undefined) buttons.at(to % buttons.length)!.focus();
      else if (e.key === "Escape" || e.key === "Tab") back();
      else return;
      e.preventDefault();
    };
    document.querySelector(".files-menu")?.remove();
    document.body.append(box);
    box.style.left = `${Math.max(0, Math.min(x, innerWidth - box.offsetWidth - 4))}px`;
    box.style.top = `${Math.max(0, Math.min(y, innerHeight - box.offsetHeight - 4))}px`;
    window.addEventListener("pointerdown", outside, true);
    window.addEventListener("blur", close);
    buttons[0].focus();
  }
  tree.oncontextmenu = (e) => {
    e.preventDefault();
    menu(null, e.clientX, e.clientY);
  };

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
        toggle(entry);
      };
      node.oncontextmenu = (e) => {
        e.preventDefault();
        e.stopPropagation();
        menu(entry, e.clientX, e.clientY);
      };
      node.onkeydown = (e) => {
        if (e.ctrlKey || e.altKey || e.metaKey) return;
        const expanded = open.has(entry.path);
        if (e.key === "F2") rename(entry);
        else if (e.key === "Delete") trash(entry);
        else if (e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey)) {
          const r = node.getBoundingClientRect();
          menu(entry, r.left + 24, r.bottom);
        }
        // Left closes a folder or goes to its parent; Right opens it or goes to its first item.
        else if (e.key === "ArrowLeft") expanded ? toggle(entry) : nodeOf(dirname(entry.path))?.focus();
        else if (e.key === "ArrowRight") {
          const next = node.nextElementSibling as HTMLElement | null;
          if (entry.is_dir && !expanded) toggle(entry);
          else if (next && dirname(next.dataset.path!) === entry.path) next.focus();
        }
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
