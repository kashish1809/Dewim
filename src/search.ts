// Search and replace in files: a side panel with results grouped by file.

import "./search.css";
import { call } from "./api";
import { ask } from "./dialog";
import { fileIcon, icon, iconButton } from "./icons";
import { basename, inside, join, key, relative, trim } from "./paths";
import { h, type App } from "./types";

/** `col` and `endCol` count from 1 in the line, `start` and `end` from 0 in `text`, the part of the line to show. */
interface Match { line: number; col: number; text: string; start: number; end: number; endCol: number; new?: string }
interface FileResult {
  path: string;
  matches: Match[];
  /** Searched as it is in the editor, with its unsaved changes. */
  open: boolean;
  /** Why nothing can be replaced in it. */
  locked: string | null;
}
interface Result {
  /** Names the preview that the backend keeps for a replace. */
  id?: number;
  files: FileResult[];
  count: number;
  truncated: boolean;
  cancelled: boolean;
}
interface Skipped { path: string; why: string }
interface Answer { count: number; files: string[]; skipped: Skipped[] }

/** A place in a line that "Replace all" leaves alone. */
interface Region { from: number; to: number }

/** Characters before a match in the preview of a replace, so that the new text is in sight too. */
const LEAD = 10;
/** Results after this many start folded, so that a long list appears at once. */
const UNFOLDED = 500;
const LONG = 200;

const many = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;
const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

/** Make the changes in a text from an editor. */
function change(text: string, matches: Match[]): string {
  const starts = [text.startsWith("\uFEFF") ? 1 : 0];
  for (let i = text.indexOf("\n"); i >= 0; i = text.indexOf("\n", i + 1)) starts.push(i + 1);
  let out = "";
  let at = 0;
  for (const m of matches) {
    out += text.slice(at, starts[m.line - 1] + m.col - 1) + m.new;
    at = starts[m.line - 1] + m.endCol - 1;
  }
  return out + text.slice(at);
}

export function init(app: App): void {
  const field = (label: string) => {
    const el = h("input", { type: "text", placeholder: label, spellcheck: false });
    el.setAttribute("aria-label", label);
    return el;
  };
  const input = field("Search in files");
  const flags = { case: false, word: false, regex: false };
  const toggle = (key: keyof typeof flags, text: string, title: string) => {
    const b = h("button", { class: "search-toggle", title }, text);
    b.setAttribute("aria-label", title);
    b.setAttribute("aria-pressed", "false");
    b.onclick = () => {
      flags[key] = !flags[key];
      b.setAttribute("aria-pressed", String(flags[key]));
      left.clear();
      run();
    };
    return b;
  };
  const withInput = field("Replace with");
  const withBar = h("div", { class: "search-bar", hidden: true }, withInput);
  const expand = iconButton("chevron", "Replace in files (Ctrl+Shift+H)", () => {
    showReplace(!replacing());
    (replacing() ? withInput : input).focus();
  }, "search-expand");
  expand.setAttribute("aria-expanded", "false");
  const summary = h("span", { role: "status" });
  const allButton = h("button", { class: "search-all", hidden: true, onclick: () => replace() }, "Replace all");
  const done = h("div", { class: "search-done", role: "status", hidden: true });
  const results = h("div", { class: "search-results" });
  const el = h("div", { class: "search" },
    h("div", { class: "search-fields" }, expand,
      h("div", {},
        h("div", { class: "search-bar" }, input, h("div", { class: "search-toggles" },
          toggle("case", "Aa", "Match case"), toggle("word", "ab", "Whole word"), toggle("regex", ".*", "Regular expression"))),
        withBar)),
    done, h("div", { class: "search-summary" }, summary, allButton), results);

  let timer = 0;
  let turn = 0; // only the newest search may show its results
  /** The results on screen, or null while they no longer fit the fields. `texts` are the unsaved texts that were searched, by the key of their path. */
  let shown: { root: string; result: Result; texts: Map<string, string> } | null = null;
  let busy = false;
  /** Unticked matches, and what was replaced already, by path and line. */
  const left = new Map<string, Region[]>();
  const folded = new Set<string>();
  /** How to take back the last replace. */
  let undo: { disk: boolean; editors: { path: string; before: string; after: string }[] } | null = null;

  const replacing = () => !withBar.hidden;

  function showReplace(on: boolean) {
    if (on === replacing()) return;
    withBar.hidden = !on;
    expand.setAttribute("aria-expanded", String(on));
    run();
  }

  async function run(keepPlace = false) {
    clearTimeout(timer);
    const mine = ++turn;
    const folder = app.root();
    const query = input.value;
    shown = null;
    allButton.hidden = true;
    if (!folder || !query) {
      results.replaceChildren();
      summary.textContent = folder ? "" : "Open a folder to search in it.";
      call("search.cancel").catch(() => {});
      return;
    }
    summary.textContent = "Searching…";
    const root = trim(folder);
    const open = app.openFiles().filter((f) => f.dirty && inside(root, f.path)).map((f) => ({ path: f.path, text: f.text() }));
    const texts = new Map(open.map((f) => [key(f.path), f.text]));
    try {
      const result = await call<Result>("search.text", { root, query, ...flags, open, replace: replacing() ? withInput.value : null });
      if (mine !== turn || result.cancelled) return;
      shown = { root, result, texts };
      const top = results.scrollTop;
      show(root, result);
      if (keepPlace) results.scrollTop = top;
    } catch (err) {
      if (mine !== turn) return;
      results.replaceChildren();
      summary.textContent = message(err);
    }
  }

  // ---------- Which matches to replace ----------

  const lineOf = (f: FileResult, m: Match) => `${f.path}\n${m.line}`;
  const covers = (m: Match) => (r: Region) => r.from === m.col || (r.from < m.col && m.col < r.to);
  const picked = (f: FileResult, m: Match) => !left.get(lineOf(f, m))?.some(covers(m));

  function pick(f: FileResult, m: Match, on: boolean) {
    const regions = left.get(lineOf(f, m)) ?? [];
    left.set(lineOf(f, m), on ? regions.filter((r) => !covers(m)(r)) : [...regions, { from: m.col, to: m.endCol }]);
    summarize();
  }

  /** After a replace: remember where the new text is, so it isn't replaced again, and move what came after it. */
  function mark(f: FileResult, matches: Match[]) {
    const lines = new Map<string, Match[]>();
    for (const m of matches) lines.set(lineOf(f, m), [...(lines.get(lineOf(f, m)) ?? []), m]);
    for (const [line, changes] of lines) {
      const moved = (col: number) => changes.reduce((sum, m) => (m.endCol <= col && m.col < col ? sum + m.new!.length - (m.endCol - m.col) : sum), col);
      left.set(line, [
        ...(left.get(line) ?? []).map((r) => ({ from: moved(r.from), to: moved(r.to) })),
        ...changes.map((m) => ({ from: moved(m.col), to: moved(m.col) + m.new!.length })),
      ]);
    }
  }

  // ---------- Results ----------

  function summarize() {
    if (!shown) return;
    const { files, count, truncated } = shown.result;
    const where = many(files.length, "file");
    const usable = replacing() ? files.filter((f) => !f.locked) : [];
    const chosen = usable.reduce((n, f) => n + f.matches.filter((m) => picked(f, m)).length, 0);
    const out = count - chosen;
    summary.textContent = !count ? "No results"
      : truncated ? `First ${many(count, "result")} in ${where}. Narrow your search to ${replacing() ? "replace them all" : "see the rest"}.`
      : `${many(count, "result")} in ${where}${replacing() && out ? `, ${out} left out` : ""}`;
    allButton.hidden = !replacing() || !count || truncated;
    allButton.disabled = !chosen;
  }

  function show(root: string, r: Result) {
    summarize();
    let seen = 0;
    results.replaceChildren(...r.files.map((f) => {
      const slash = f.path.lastIndexOf("/");
      const name = basename(f.path);
      const group = h("details", { class: "turns", open: !folded.has(f.path) && seen < UNFOLDED });
      seen += f.matches.length;
      const only = replacing() && !f.locked && !r.truncated
        ? iconButton("swap", `Replace in ${name}`, (e) => (e.preventDefault(), replace(f)), "search-one") : null;
      const note = replacing() && f.locked ? f.locked : f.open ? "unsaved" : "";
      group.append(h("summary", { title: f.open ? `${f.path}, with its unsaved changes` : f.path }, icon("chevron", 14), fileIcon(f.path, 15), h("span", {}, name),
        h("span", { class: "search-dir" }, slash > 0 ? f.path.slice(0, slash) : ""),
        note ? h("span", { class: "search-note" }, note) : null, only,
        h("span", { class: "pill" }, String(f.matches.length))));
      let filled = false;
      const fill = () => {
        if (filled || !group.open) return;
        filled = true;
        group.append(...f.matches.map((m) => rowOf(root, f, m)));
      };
      fill();
      group.ontoggle = () => {
        fill();
        if (group.open) folded.delete(f.path);
        else folded.add(f.path);
      };
      return group;
    }));
  }

  function rowOf(root: string, f: FileResult, m: Match): HTMLElement {
    // Drop the indentation, so the match is visible in a narrow panel.
    const indent = Math.min(m.text.length - m.text.trimStart().length, m.start);
    const old = m.text.slice(m.start, m.end);
    const change = replacing() && !f.locked && m.new !== undefined;
    const before = m.text.slice(indent, m.start);
    const row = h("button", { class: "search-match", title: `Line ${m.line}` },
      change && before.length > LEAD + 2 ? `…${before.slice(-LEAD)}` : before,
      ...(change ? [old ? h("del", {}, old) : null, m.new ? h("ins", {}, m.new.length > LONG ? `${m.new.slice(0, LONG)}…` : m.new) : null] : [h("mark", {}, old)]),
      m.text.slice(m.end));
    row.onclick = () => app.openFile(join(root, f.path), m.line, m.col);
    if (!change) return row;
    const box = h("input", { type: "checkbox", checked: picked(f, m), title: "Include in Replace all" });
    box.setAttribute("aria-label", `Include line ${m.line} in Replace all`);
    box.onchange = () => pick(f, m, box.checked);
    return h("div", { class: "search-change" }, box, row, iconButton("swap", "Replace this one", () => replace(f, m), "search-one"));
  }

  // ---------- Replacing ----------

  function report(text: string, skipped: Skipped[]) {
    const lines = skipped.slice(0, 5).map((s) => `Left ${s.path} alone: ${s.why}.`);
    if (skipped.length > 5) lines.push(`Left ${skipped.length - 5} more files alone.`);
    done.hidden = false;
    done.replaceChildren(h("p", {}, [text, ...lines].join("\n")),
      ...(undo ? [h("button", { class: "flat", onclick: takeBack }, "Undo")] : []));
  }

  const noticeChanges = (paths: string[]) => {
    if (paths.length) window.dispatchEvent(new CustomEvent("files-changed", { detail: { paths, git: false, all: false } }));
  };

  /** Replace every ticked match, or those of one file, or a single one. */
  async function replace(file?: FileResult, match?: Match) {
    if (!shown || busy) return;
    const from = shown;
    const { root, result, texts } = from;
    const todo = (file ? [file] : result.files)
      .map((f) => ({ f, full: join(root, f.path), picks: match ? [f.matches.indexOf(match)] : f.matches.flatMap((m, i) => (picked(f, m) ? [i] : [])) }))
      .filter(({ f, picks }) => !f.locked && picks.length);
    const total = todo.reduce((n, t) => n + t.picks.length, 0);
    if (!total) return;
    if (!file && !(await ask(`Replace ${many(total, "result")} in ${many(todo.length, "file")}? You can undo it here afterwards.`, "Replace"))) return;
    if (shown !== from || busy) return;
    busy = true;
    allButton.disabled = done.hidden = true;
    try {
      const skipped: Skipped[] = [];
      const inNeovim = (await call<string[] | null>("nvim.unsaved").catch(() => null) ?? []).map(key);
      const dirty = new Set(app.openFiles().filter((f) => f.dirty).map((f) => key(f.path)));
      const onDisk = todo.filter(({ f, full }) => {
        const why = f.open ? "" : dirty.has(key(full)) ? "it was edited after the search" : inNeovim.includes(key(full)) ? "it has unsaved changes in Neovim" : null;
        if (why) skipped.push({ path: f.path, why });
        return why === null;
      });
      const answer: Answer = onDisk.length
        ? await call("search.replace", { id: result.id, files: onDisk.map(({ f, picks }) => ({ path: f.path, picks })) })
        : { count: 0, files: [], skipped: [] };
      skipped.push(...answer.skipped);
      undo = { disk: answer.count > 0, editors: [] };
      const changed = new Set(answer.files);
      let { count } = answer;
      // Unsaved files change in their editor, and stay unsaved.
      for (const { f, full, picks } of todo) {
        if (!f.open) continue;
        const open = app.openFiles().find((o) => key(o.path) === key(full));
        const before = texts.get(key(full))!;
        try {
          if (open?.text() !== before) throw new Error("it was edited after the search");
          open.restore(change(before, picks.map((i) => f.matches[i])));
          undo.editors.push({ path: open.path, before, after: open.text() });
          changed.add(f.path);
          count += picks.length;
        } catch (err) {
          skipped.push({ path: f.path, why: message(err) });
        }
      }
      noticeChanges(answer.files.map((p) => join(root, p)));
      if (!count) undo = null;
      const unsaved = undo?.editors.length ?? 0;
      report(`${count ? `Replaced ${many(count, "result")} in ${many(changed.size, "file")}.` : "Nothing was replaced."}${unsaved ? ` ${many(unsaved, "file")} with unsaved changes changed in the editor only.` : ""}`, skipped);
      if (file) {
        for (const { f, picks } of todo) if (changed.has(f.path)) mark(f, picks.map((i) => f.matches[i]));
        await run(true);
      } else {
        turn++; // a search still on its way shows the text from before
        shown = null;
        results.replaceChildren();
        summary.textContent = "";
        allButton.hidden = true;
      }
    } catch (err) {
      report(message(err), []);
      void run(true);
    } finally {
      busy = false;
    }
  }

  async function takeBack() {
    if (!undo || busy) return;
    busy = done.hidden = true;
    const { disk, editors } = undo;
    undo = null;
    const root = app.root() ?? "";
    const skipped: Skipped[] = [];
    let files = 0;
    try {
      if (disk) {
        const answer = await call<Answer>("search.undo_replace");
        files += answer.files.length;
        skipped.push(...answer.skipped);
        noticeChanges(answer.files.map((p) => join(root, p)));
      }
      for (const { path, before, after } of editors) {
        const open = app.openFiles().find((o) => o.path === path);
        if (open?.text() === after) {
          open.restore(before);
          files++;
        } else skipped.push({ path: relative(root, path), why: "it was edited after the replace" });
      }
      report(files ? `Undone in ${many(files, "file")}.` : "Nothing was undone.", skipped);
    } catch (err) {
      report(message(err), []);
    } finally {
      busy = false;
      left.clear();
      void run(true);
    }
  }

  for (const box of [input, withInput]) {
    box.oninput = () => {
      if (box === input) left.clear();
      shown = null; // what is shown no longer fits, so it can't be used
      allButton.disabled = true;
      clearTimeout(timer);
      timer = window.setTimeout(run, 250);
    };
    box.onkeydown = (e) => { if (e.key === "Enter" && !e.isComposing) run(); };
  }
  app.on("folder", () => {
    left.clear();
    folded.clear();
    undo = null;
    done.hidden = true;
    results.replaceChildren();
    run();
  });

  app.addPanel("side", "search", "Search", el);
  app.addCommand({
    id: "search.show",
    title: "Search in files",
    keys: "Ctrl+Shift+F",
    run() {
      app.showPanel("search");
      input.focus();
      input.select();
    },
  });
  app.addCommand({
    id: "search.replace",
    title: "Replace in files",
    keys: "Ctrl+Shift+H",
    run() {
      app.showPanel("search");
      showReplace(true);
      const box = input.value ? withInput : input;
      box.focus();
      box.select();
    },
  });
}
