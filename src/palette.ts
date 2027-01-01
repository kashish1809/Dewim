// Command palette and quick open: one dialog with a filter box and a list.

import "./palette.css";
import { call } from "./api";
import { icon } from "./icons";
import { join, slashes } from "./paths";
import { h, type App } from "./types";

export interface Item {
  label: string;
  /** A second line under the label. */
  detail?: string;
  /** Shown on the right, e.g. a shortcut. */
  hint?: string;
  run(): unknown;
}

/** Finds items for what is typed. It may give them more than once, as they come, with a note under the list. */
export type Search = (query: string, put: (items: Item[], note?: string) => void) => void;

const MAX_SHOWN = 100;
let close: (() => void) | null = null;

/** Match the letters of `query` in order. Returns a score (higher is better) and positions, or null. */
export function fuzzy(query: string, text: string): { score: number; at: number[] } | null {
  const q = query.toLowerCase().replace(/\s+/g, "");
  const t = text.toLowerCase();
  const base = text.lastIndexOf("/") + 1;
  // A whole match in the file name beats scattered letters.
  const whole = q ? Math.max(t.indexOf(q, base), -1) : -1;
  if (whole >= 0) {
    const at = Array.from(q, (_, i) => whole + i);
    return { score: 1000 - (whole - base) - text.length / 100, at };
  }
  const at: number[] = [];
  let score = 0;
  let from = 0;
  for (const c of q) {
    const i = t.indexOf(c, from);
    if (i < 0) return null;
    if (at.length && i === from) score += 5;
    if (i === 0 || /[\s/_.\-:]/.test(text[i - 1]) || (/[a-z]/.test(text[i - 1]) && /[A-Z]/.test(text[i]))) score += 4;
    if (i >= base) score += 1;
    at.push(i);
    from = i + 1;
  }
  return { score: score - text.length / 100, at };
}

function highlighted(text: string, at: number[]): HTMLElement {
  const el = h("span", { class: "palette-label" });
  const hits = new Set(at);
  for (let i = 0; i < text.length; ) {
    const hit = hits.has(i);
    let j = i;
    while (j < text.length && hits.has(j) === hit) j++;
    el.append(hit ? h("mark", {}, text.slice(i, j)) : text.slice(i, j));
    i = j;
  }
  return el;
}

/** Choose from a list, which is filtered here, or found by `source` itself. `typed` changes what was typed before it is looked for. */
export function pick(label: string, empty: string, source: Item[] | Promise<Item[]> | Search, typed = (text: string) => text) {
  close?.();
  const before = document.activeElement as HTMLElement | null;
  const input = h("input", { type: "text", spellcheck: false, placeholder: label });
  const list = h("div", { class: "palette-list", id: "palette-list" });
  list.setAttribute("role", "listbox");
  list.setAttribute("aria-label", label);
  for (const [k, v] of Object.entries({
    role: "combobox", "aria-label": label, "aria-expanded": "true", "aria-controls": "palette-list", "aria-autocomplete": "list",
  })) input.setAttribute(k, v);
  const box = h("div", { class: "palette-box" }, h("div", { class: "palette-top" }, icon("search", 18), input), list);
  box.setAttribute("role", "dialog");
  box.setAttribute("aria-modal", "true");
  box.setAttribute("aria-label", label);
  const back = h("div", { class: "palette-back" }, box);

  const search = typeof source === "function" ? source : null;
  let all: Item[] | null = null;
  let note = "";
  let shown: Item[] = [];
  let selected = 0;

  const end = () => {
    if (close !== end) return;
    close = null;
    back.remove();
    before?.focus();
  };
  const choose = (item?: Item) => {
    if (!item) return;
    end(); // first, so the command can move the focus
    item.run();
  };
  const select = (i: number) => {
    selected = shown.length ? (i + shown.length) % shown.length : 0;
    [...list.children].forEach((el, n) => el.setAttribute("aria-selected", String(n === selected)));
    const el = shown.length ? list.children[selected] : null;
    el?.scrollIntoView({ block: "nearest" });
    if (el) input.setAttribute("aria-activedescendant", el.id);
    else input.removeAttribute("aria-activedescendant");
  };
  const render = () => {
    if (!all) return list.replaceChildren(h("div", { class: "palette-empty" }, "Loading…"));
    const found = all
      .map((item) => ({ item, m: search ? { score: 0, at: [] } : fuzzy(typed(input.value), item.label) }))
      .filter((r) => r.m !== null);
    if (!search && input.value.trim()) found.sort((a, b) => b.m!.score - a.m!.score);
    shown = found.slice(0, MAX_SHOWN).map((r) => r.item);
    list.replaceChildren(
      ...found.slice(0, MAX_SHOWN).map(({ item, m }, i) => {
        const el = h("div", { class: "palette-item", id: `palette-${i}` },
          item.detail ? h("span", { class: "palette-two" }, highlighted(item.label, m!.at), h("small", {}, item.detail)) : highlighted(item.label, m!.at),
          item.hint ? h("kbd", {}, item.hint) : null);
        el.setAttribute("role", "option");
        // mousedown would take the focus from the input
        el.onmousedown = (e) => e.preventDefault();
        el.onclick = () => choose(item);
        return el;
      }),
    );
    if (note || !shown.length) list.append(h("div", { class: "palette-empty", role: "status" }, note || (all.length || (search && input.value.trim()) ? "No matches" : empty)));
    select(0);
  };
  const find = () => {
    const query = input.value;
    search!(query, (items, text = "") => {
      if (close !== end || input.value !== query) return; // closed, or an answer to older words
      const at = selected;
      [all, note] = [items, text];
      render();
      if (at < shown.length) select(at);
    });
  };

  input.oninput = search ? () => (select(0), find()) : render;
  back.onmousedown = (e) => { if (e.target === back) { e.preventDefault(); end(); } };
  back.onkeydown = (e) => {
    const page = 10;
    const move: Record<string, number> = { ArrowDown: 1, ArrowUp: -1, PageDown: page, PageUp: -page };
    if (e.isComposing) return;
    if (e.key in move) {
      const to = selected + move[e.key];
      select(Math.abs(move[e.key]) === 1 ? to : Math.min(shown.length - 1, Math.max(0, to)));
    } else if (e.key === "Enter") choose(shown[selected]);
    else if (e.key === "Escape") end();
    else if (e.key !== "Tab") return; // the input is the only stop
    e.preventDefault();
    e.stopPropagation();
  };

  close = end;
  document.body.append(back);
  input.focus();
  render();
  if (typeof source === "function") return find();
  Promise.resolve(source).then(
    (r) => { all = r; if (close === end) render(); },
    (err) => { if (close === end) list.replaceChildren(h("div", { class: "palette-empty" }, (err as Error).message)); },
  );
}

export function init(app: App): void {
  app.addCommand({
    id: "palette.commands",
    title: "Show all commands",
    keys: "Ctrl+Shift+P",
    run: () => pick("Type a command", "No commands",
      app.commands()
        .filter((c) => c.id !== "palette.commands")
        .map((c) => ({ label: c.title, hint: c.keys, run: () => app.runCommand(c.id) }))),
  });
  app.addCommand({
    id: "palette.files",
    title: "Go to file",
    keys: "Ctrl+P",
    run() {
      const root = app.root();
      if (!root) return app.toast("Open a folder first.");
      pick("Search files by name", "No files in this folder", call<string[]>("search.files", { root }).then((files) =>
        files.map((f) => ({ label: f, run: () => app.openFile(join(root, f)) }))), slashes);
    },
  });
}
