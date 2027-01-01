// The Notes panel: links to and from the active note, its properties, the
// tags of the folder, bookmarks and note search.

import "./notes.css";
import { call, on } from "./api";
import { askText } from "./dialog";
import { fileIcon, icon, iconButton } from "./icons";
import { basename, inside, isAbsolute, join, relative, same } from "./paths";
import { getSetting, setSetting } from "./settings";
import { h, type App } from "./types";

interface Line {
  path: string;
  line: number;
  col: number;
  text: string;
}
interface Mention extends Line {
  len: number;
}
interface Tag {
  tag: string;
  count: number;
  paths: string[];
}
interface Note {
  path: string;
  title: string;
  aliases: string[];
  properties: Record<string, unknown> | null;
}
interface TagNode {
  name: string;
  full: string;
  paths: Set<string>;
  own: string[];
  kids: Map<string, TagNode>;
}

const MAX = 500;
const isNote = (path: string | null): path is string => !!path && /\.(md|markdown)$/i.test(path);
const stem = (path: string) => basename(path).replace(/\.[^.]*$/, "");

export function init(app: App): void {
  const el = h("div", { class: "notes-panel", role: "region", "aria-label": "Notes" });
  let timer = 0;
  let turn = 0; // the latest refresh; older answers are dropped
  let shown: Record<string, string> = {}; // what each section was made from, to keep focus when nothing changed
  let lastQuery = "";
  let pendingTag = "";
  // Properties changed in an open tab but not saved yet, which the saved file doesn't have.
  let unsaved: { path: string; props: Record<string, unknown> } | null = null;
  const tagNodes = new Map<string, HTMLDetailsElement>();

  function section(title: string, open = true) {
    const count = h("span", { class: "pill", hidden: true });
    const body = h("div", { class: "notes-body" });
    const details = h("details", { class: "notes-section", open }, h("summary", {}, icon("chevron", 14), h("span", {}, title), count), body);
    el.append(details);
    return { details, body, count };
  }
  const search = section("Search");
  search.details.hidden = true;
  const backlinks = section("Backlinks");
  const unlinked = section("Unlinked mentions", false);
  const properties = section("Properties");
  const tags = section("Tags");
  const bookmarks = section("Bookmarks");

  const root = () => app.root();
  const abs = (p: string) => {
    const r = root();
    return isAbsolute(p) || !r ? p : join(r, p);
  };
  const rel = (p: string) => {
    const r = root();
    return r ? relative(r, p) : p;
  };
  const empty = (text: string) => h("p", { class: "notes-empty" }, text);
  const setCount = (s: { count: HTMLElement }, n: number | null) => {
    s.count.hidden = n === null;
    s.count.textContent = n === null ? "" : String(n);
  };
  const fill = (key: string, s: { body: HTMLElement; count: HTMLElement }, made: string, count: number | null, nodes: () => Node[]) => {
    if (shown[key] === made) return;
    shown[key] = made;
    setCount(s, count);
    s.body.replaceChildren(...nodes());
  };
  const more = (total: number) => (total > MAX ? empty(`Showing ${MAX} of ${total}.`) : null);

  /** Rows of lines, grouped by note, each opening at its line and column. */
  function grouped(items: Line[], extra?: (m: Line) => HTMLElement | null): Node[] {
    const groups = new Map<string, Line[]>();
    for (const m of items.slice(0, MAX)) {
      const p = abs(m.path);
      groups.set(p, [...(groups.get(p) ?? []), m]);
    }
    const out: Node[] = [...groups].map(([path, lines]) => {
      const name = rel(path);
      const slash = name.lastIndexOf("/");
      return h("details", { class: "notes-group", open: true },
        h("summary", { title: name }, icon("chevron", 14), fileIcon(path, 15), h("span", { class: "notes-name" }, stem(path)),
          h("span", { class: "notes-dir" }, slash > 0 ? name.slice(0, slash) : ""), h("span", { class: "pill" }, String(lines.length))),
        ...lines.map((m) => h("div", { class: "notes-line" },
          h("button", { class: "notes-text", title: `Line ${m.line}: ${m.text}`, onclick: () => app.openFile(path, m.line, m.col) }, m.text || "(empty line)"),
          extra?.(m) ?? null)));
    });
    const tail = more(items.length);
    if (tail) out.push(tail);
    return out;
  }

  /** Change a note's text: in its open tab as an unsaved change, else on disk. */
  async function edit(path: string, change: (text: string) => Promise<string>): Promise<void> {
    const open = app.openFiles().find((f) => same(f.path, path));
    if (open) {
      open.restore(await change(open.text()));
      return;
    }
    const mtime = await call<number | null>("files.mtime", { path });
    const text = await call<string>("files.read", { path });
    await call("files.write", { path, text: await change(text), mtime });
  }

  async function linkIt(m: Mention, target: string, row: Element | null) {
    const path = abs(m.path);
    try {
      await edit(path, async (text) => {
        // The mention was found in the saved file; make sure the line is still the same.
        const line = text.split(/\r?\n/)[m.line - 1] ?? "";
        if (line.trim().slice(0, 200) !== m.text) throw new Error("The note changed. Try again.");
        return call<string>("notes.link_text", { root: root(), text, line: m.line, col: m.col, len: m.len, target });
      });
      // An open tab keeps the link unsaved, so the saved file still has the mention.
      row?.remove();
    } catch (err) {
      app.toast(`Not linked: ${(err as Error).message}`, "error");
      later();
    }
  }

  // Properties

  const shownValue = (v: unknown) => (Array.isArray(v) ? v.join(", ") : v !== null && typeof v === "object" ? JSON.stringify(v) : String(v ?? ""));
  function parsed(was: unknown, text: string): unknown {
    const t = text.trim();
    if (Array.isArray(was)) return t ? t.split(",").map((s) => s.trim()).filter(Boolean) : [];
    if (typeof was === "number" && t !== "" && !Number.isNaN(Number(t))) return Number(t);
    if (typeof was === "boolean" && (t === "true" || t === "false")) return t === "true";
    if (was !== null && typeof was === "object") {
      try {
        return JSON.parse(t);
      } catch {
        return t;
      }
    }
    return t;
  }

  async function setProperties(path: string, props: Record<string, unknown>, changes: Record<string, unknown>) {
    try {
      // Only what changed: an open tab may have other properties by now than the saved file.
      await edit(path, (text) => call<string>("notes.set_properties_text", { root: root(), text, properties: changes }));
      const next = { ...props, ...changes };
      const open = app.openFiles().find((f) => same(f.path, path));
      unsaved = open?.dirty ? { path, props: Object.fromEntries(Object.entries(next).filter(([, v]) => v !== null)) } : null;
    } catch (err) {
      app.toast(`Properties not changed: ${(err as Error).message}`, "error");
    }
    later();
  }

  function propertyRows(path: string, props: Record<string, unknown>): Node[] {
    const rows: Node[] = Object.entries(props).map(([key, value]) => {
      const input = h("input", { class: "notes-value", value: shownValue(value), "aria-label": key });
      const apply = () => {
        const next = parsed(value, input.value);
        if (JSON.stringify(next) !== JSON.stringify(value)) setProperties(path, props, { [key]: next });
      };
      input.onchange = apply;
      input.onkeydown = (e) => {
        if (e.key === "Enter") input.blur();
      };
      return h("div", { class: "notes-property" }, h("span", { class: "notes-key", title: key }, key), input,
        iconButton("x", `Remove ${key}`, () => setProperties(path, props, { [key]: null }), "notes-remove"));
    });
    if (!rows.length) rows.push(empty("No properties"));
    const key = h("input", { class: "notes-key-input", placeholder: "Name", "aria-label": "New property name" });
    const value = h("input", { class: "notes-value", placeholder: "Value", "aria-label": "New property value" });
    const add = () => {
      const k = key.value.trim();
      if (k) setProperties(path, props, { [k]: value.value.includes(",") ? parsed([], value.value) : value.value.trim() });
    };
    value.onkeydown = key.onkeydown = (e) => {
      if (e.key === "Enter") add();
    };
    rows.push(h("div", { class: "notes-property notes-add" }, key, value, iconButton("plus", "Add property", add, "notes-remove")));
    return rows;
  }

  // Tags

  function tagTree(list: Tag[]): TagNode {
    const top: TagNode = { name: "", full: "", paths: new Set(), own: [], kids: new Map() };
    for (const t of list) {
      const full = t.tag.replace(/^#/, "");
      let node = top;
      full.split("/").forEach((part, i, parts) => {
        const at = parts.slice(0, i + 1).join("/");
        let kid = node.kids.get(part);
        if (!kid) node.kids.set(part, (kid = { name: part, full: at, paths: new Set(), own: [], kids: new Map() }));
        t.paths.forEach((p) => kid!.paths.add(p));
        node = kid;
      });
      node.own = t.paths;
    }
    return top;
  }

  function tagRows(top: TagNode): Node[] {
    tagNodes.clear();
    let made = 0;
    const node = (n: TagNode): HTMLElement | null => {
      if (made++ >= MAX) return null;
      const d = h("details", { class: "notes-tag" },
        h("summary", { title: `#${n.full}` }, icon("chevron", 14), icon("tag", 14), h("span", { class: "notes-name" }, n.name), h("span", { class: "pill" }, String(n.paths.size))));
      tagNodes.set(n.full.toLowerCase(), d);
      d.append(...[...n.kids.values()].map(node).filter((x): x is HTMLElement => !!x));
      let filled = false;
      const notes = () => {
        if (filled || !d.open) return;
        filled = true;
        d.append(...n.own.slice(0, MAX).map((p) => h("button", { class: "notes-note", title: rel(abs(p)), onclick: () => app.openFile(abs(p)) }, fileIcon(p, 15), h("span", {}, stem(p)))));
        const tail = more(n.own.length);
        if (tail) d.append(tail);
      };
      d.ontoggle = notes;
      return d;
    };
    const out: Node[] = [...top.kids.values()].map(node).filter((x): x is HTMLElement => !!x);
    if (made > MAX) out.push(empty(`Showing ${MAX} tags.`));
    return out.length ? out : [empty("No tags")];
  }

  function showTag(tag: string) {
    const d = tagNodes.get(tag.replace(/^#/, "").toLowerCase());
    if (!d) return false;
    tags.details.open = true;
    for (let p: HTMLElement | null = d; p && p !== tags.body; p = p.parentElement) if (p instanceof HTMLDetailsElement) p.open = true;
    d.scrollIntoView({ block: "nearest" });
    d.querySelector("summary")?.focus();
    return true;
  }

  // Bookmarks

  const allBookmarks = (): Record<string, string[]> => {
    const all = getSetting<Record<string, string[]>>("bookmarks", {});
    return all && typeof all === "object" && !Array.isArray(all) ? all : {};
  };
  const ownBookmarks = () => {
    const r = root();
    const list = r ? allBookmarks()[r] : null;
    return Array.isArray(list) ? list.filter((p) => typeof p === "string") : [];
  };
  async function setBookmarks(list: string[]) {
    const r = root();
    if (!r) return;
    const all = { ...allBookmarks() };
    if (list.length) all[r] = list;
    else delete all[r];
    await setSetting("bookmarks", all);
    showBookmarks();
  }
  function showBookmarks() {
    const list = ownBookmarks();
    fill("bookmarks", bookmarks, JSON.stringify([root(), list]), list.length || null, () => {
      if (!list.length) return [empty(root() ? "No bookmarks" : "Open a folder")];
      const out: Node[] = list.slice(0, MAX).map((p) => h("div", { class: "notes-line" },
        h("button", { class: "notes-note", title: p, onclick: () => app.openFile(abs(p)) }, fileIcon(p, 15), h("span", {}, p)),
        iconButton("x", `Remove bookmark ${p}`, () => setBookmarks(ownBookmarks().filter((b) => b !== p)), "notes-remove")));
      const tail = more(list.length);
      if (tail) out.push(tail);
      return out;
    });
  }

  // Search

  async function runSearch(query: string) {
    const r = root();
    if (!r) return app.toast("Open a folder to search its notes.");
    lastQuery = query;
    search.details.hidden = false;
    search.details.open = true;
    search.body.replaceChildren(empty("Searching…"));
    try {
      const found = await call<Line[]>("notes.search", { root: r, query, limit: MAX });
      if (query !== lastQuery) return;
      setCount(search, found.length);
      search.body.replaceChildren(...(found.length ? grouped(found) : [empty("No notes match.")]));
    } catch (err) {
      search.body.replaceChildren(empty((err as Error).message));
    }
  }

  // Refresh

  async function refresh() {
    if (el.hidden) return;
    const mine = ++turn;
    const r = root();
    const path = app.activePath();
    showBookmarks();
    if (!r) {
      shown = {};
      for (const s of [backlinks, unlinked, properties, tags]) {
        setCount(s, null);
        s.body.replaceChildren(empty("Open a folder"));
      }
      return;
    }
    const failed = (s: { body: HTMLElement }, key: string) => (err: unknown) => {
      if (mine !== turn) return;
      shown[key] = "";
      s.body.replaceChildren(empty(`Could not load: ${(err as Error).message}`));
    };

    call<Tag[]>("notes.tags", { root: r }).then((list) => {
      if (mine !== turn) return;
      fill("tags", tags, JSON.stringify([r, list]), list.length || null, () => tagRows(tagTree(list)));
      if (pendingTag && showTag(pendingTag)) pendingTag = "";
    }, failed(tags, "tags"));

    if (!isNote(path)) {
      for (const [key, s] of [["backlinks", backlinks], ["unlinked", unlinked], ["properties", properties]] as const)
        fill(key, s, "none", null, () => [empty("Open a Markdown note")]);
      return;
    }
    call<Line[]>("notes.backlinks", { root: r, path }).then((list) => {
      if (mine !== turn) return;
      fill("backlinks", backlinks, JSON.stringify([path, list]), list.length, () => (list.length ? grouped(list) : [empty("No backlinks")]));
    }, failed(backlinks, "backlinks"));
    call<Mention[]>("notes.unlinked", { root: r, path }).then((list) => {
      if (mine !== turn) return;
      const target = stem(path);
      fill("unlinked", unlinked, JSON.stringify([path, list]), list.length, () =>
        list.length
          ? grouped(list, (m) => h("button", { class: "notes-link flat", title: `Link to ${target}`, onclick: (e: MouseEvent) => linkIt(m as Mention, target, (e.currentTarget as Element).parentElement) }, "Link it"))
          : [empty("No unlinked mentions")]);
    }, failed(unlinked, "unlinked"));
    call<Note>("notes.note", { root: r, path }).then((note) => {
      if (mine !== turn) return;
      if (unsaved && (unsaved.path !== path || !app.openFiles().find((f) => same(f.path, path))?.dirty)) unsaved = null;
      const saved = note.properties && typeof note.properties === "object" && !Array.isArray(note.properties) ? note.properties : {};
      const props = unsaved?.props ?? saved;
      fill("properties", properties, JSON.stringify([path, props]), Object.keys(props).length || null, () => propertyRows(path, props));
    }, failed(properties, "properties"));
  }

  function later() {
    clearTimeout(timer);
    timer = window.setTimeout(refresh, 300);
  }

  app.addPanel("side", "notes", "Notes", el, refresh);
  app.on("active", later);
  app.on("save", later);
  app.on("folder", () => {
    shown = {};
    search.details.hidden = true;
    later();
  });
  on("files-watch", later);

  window.addEventListener("dewim-notes-tag", (e) => {
    const tag = String((e as CustomEvent).detail ?? "");
    if (!tag) return;
    app.showPanel("notes");
    if (!showTag(tag)) {
      pendingTag = tag;
      later();
    }
  });

  app.addCommand({
    id: "notes.bookmark",
    title: "Bookmark this file",
    run: () => {
      const r = root();
      const path = app.activePath();
      if (!r || !path || !inside(r, path)) return app.toast("Open a file in the folder to bookmark it.");
      const p = rel(path);
      const list = ownBookmarks();
      const had = list.includes(p);
      setBookmarks(had ? list.filter((b) => b !== p) : [...list, p]);
      app.status(had ? `Removed bookmark ${p}` : `Bookmarked ${p}`);
    },
  });
  app.addCommand({
    id: "notes.search",
    title: "Search notes…",
    run: async () => {
      const query = await askText("Search notes:", lastQuery, "Search");
      if (!query) return;
      app.showPanel("notes");
      await runSearch(query);
    },
  });
  app.addCommand({
    id: "notes.tag",
    title: "Show tags",
    run: () => {
      app.showPanel("notes");
      tags.details.open = true;
      tags.details.scrollIntoView({ block: "nearest" });
      (tags.body.querySelector("summary") ?? tags.details.querySelector("summary"))?.focus();
    },
  });
}
