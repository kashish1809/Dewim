// The file tree in the left sidebar.

import { call } from "./api";
import { ask, askText } from "./dialog";
import { fileIcon, icon, iconButton } from "./icons";
import { h, type App } from "./types";
import type { Changes } from "./watch";
import "./files.css";

interface Entry {
  name: string;
  path: string;
  is_dir: boolean;
}

export const basename = (p: string) => p.split(/[\\/]/).pop() || p;
export const dirname = (p: string) => p.replace(/[\\/][^\\/]*$/, "") || "/";

/** Make `nodes` the content of `parent`, without touching those that are in place already. */
export function arrange(parent: HTMLElement, nodes: HTMLElement[]) {
  const keep = new Set<Node>(nodes);
  for (const n of [...parent.childNodes]) if (!keep.has(n)) n.remove();
  let next = parent.firstChild;
  for (const n of nodes) {
    if (n === next) next = next.nextSibling;
    else parent.insertBefore(n, next);
  }
}

/** Tell open tabs that a file or folder has a new path, or none. */
const moved = (from: string, to: string | null) =>
  window.dispatchEvent(new CustomEvent("file-moved", { detail: [from, to] }));

export function init(app: App) {
  const open = new Set<string>();
  const title = h("h2", {}, "No folder open");
  const tree = h("div", { class: "tree" }, h("p", { class: "empty" }, "The files of the folder you open show up here."));
  const el = h(
    "div",
    { class: "files" },
    h("header", { class: "side-head" }, title,
      iconButton("file-plus", "New file", () => create("create_file")),
      iconButton("folder-plus", "New folder", () => create("create_dir")),
      iconButton("refresh", "Refresh", () => refresh())),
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
    forget(entry.path);
    return update();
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

  /** What the shown folders hold, as last read, and the element of each item. */
  const lists = new Map<string, Promise<Entry[]>>();
  let shown = new Map<string, HTMLElement>();

  function list(path: string): Promise<Entry[]> {
    let l = lists.get(path);
    if (!l) lists.set(path, (l = call<Entry[]>("files.list", { path })));
    return l;
  }

  /** Read an item's folder again, and the item itself if it's a folder. False when neither is shown. */
  function forget(path: string): boolean {
    let any = lists.delete(dirname(path));
    for (const dir of lists.keys()) if (dir.startsWith(path)) any = lists.delete(dir);
    return any;
  }

  async function build(path: string, depth: number, made: typeof shown) {
    for (const entry of await list(path)) {
      const expanded = entry.is_dir && open.has(entry.path);
      // Elements are kept, so focus and scroll position stay as they are.
      const old = shown.get(entry.path);
      const node = old && old.hasAttribute("aria-expanded") === entry.is_dir ? old : makeNode(entry, depth);
      if (entry.is_dir && node.getAttribute("aria-expanded") !== String(expanded)) {
        node.setAttribute("aria-expanded", String(expanded));
        node.children[1].replaceWith(icon(expanded ? "folder-open" : "folder", 15));
      }
      made.set(entry.path, node);
      // A folder that vanished or can't be read just shows as empty.
      if (expanded) await build(entry.path, depth + 1, made).catch(() => {});
    }
  }

  function makeNode(entry: Entry, depth: number): HTMLElement {
    const node = h("button", { class: "node row", title: entry.path },
      entry.is_dir ? icon("chevron", 14) : h("span", { class: "leaf" }),
      entry.is_dir ? icon("folder", 15) : fileIcon(entry.name, 15),
      h("span", {}, entry.name));
    node.dataset.path = entry.path;
    node.style.setProperty("--depth", String(depth));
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
    return node;
  }

  /** Read everything again. */
  function refresh() {
    lists.clear();
    return update();
  }

  let run = 0;
  let latest = Promise.resolve();
  const update = () => (latest = show());

  /** Bring the tree up to date, reading only folders that were forgotten. */
  async function show(): Promise<void> {
    const root = app.root()?.replace(/(.)\/+$/, "$1");
    if (!root) return;
    const mine = ++run;
    const made: typeof shown = new Map();
    let error = "";
    await build(root, 0, made).catch((err) => (error = String((err as Error).message)));
    if (mine !== run) return latest; // a newer update has started
    const nodes = [...made.values()];
    const old = [...shown.values()];
    const focus = old.indexOf(document.activeElement as HTMLElement);
    // Keep the first visible item where it is, also when items above it come or go.
    const y = (el: HTMLElement) => el.getBoundingClientRect().top;
    const first = tree.scrollTop ? old.find((n) => y(n) >= y(tree) && made.get(n.dataset.path!) === n) : undefined;
    const before = first ? y(first) : 0;
    arrange(tree, nodes);
    shown = made;
    if (error) tree.textContent = error;
    if (first) tree.scrollTop += y(first) - before;
    mark();
    // If the focused item is gone, go to the one that took its place.
    if (focus >= 0 && document.activeElement !== old[focus]) {
      (old[focus].isConnected ? old[focus] : nodes[Math.min(focus, nodes.length - 1)])?.focus({ preventScroll: true });
    }
  }

  let waiting = false;
  let last = 0;
  /** After changes on disk: update at most every 200 ms, and never while an update is still reading. */
  function soon() {
    if (waiting) return;
    waiting = true;
    setTimeout(async () => {
      await latest;
      waiting = false;
      last = performance.now();
      void update();
    }, last + 200 - performance.now());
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
    shown.clear();
    refresh();
  });
  app.on("active", mark);
  app.on("save", (path) => {
    if (path && forget(path)) void update();
  });
  window.addEventListener("focus", () => refresh());
  window.addEventListener("files-changed", (e) => {
    const changes = (e as CustomEvent<Changes | undefined>).detail;
    if (!changes || changes.all) {
      lists.clear();
      soon();
    } else if (changes.paths.map(forget).includes(true)) soon();
  });
}
