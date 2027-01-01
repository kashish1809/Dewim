// The commit graph: every branch as lanes in a tab, the files and diffs of each
// commit, and what can be done with one. Only the rows in sight are drawn.

import "./graph.css";
import { call, inTauri } from "./api";
import { ask, askForm, askText } from "./dialog";
import { ago, count, fileButton, openDiff, type ChangedFile, type CommitInfo } from "./git";
import { icon, iconButton } from "./icons";
import { showMenu, type MenuItem } from "./menu";
import { basename } from "./paths";
import { h, type App, type View } from "./types";

/** A column and a colour. */
type Point = [number, number];
interface Row { col: number; colour: number; pass: Point[]; up: Point[]; down: Point[] }
interface Commit {
  hash: string;
  parents: string[];
  author: string;
  time: number;
  subject: string;
  /** Its place in the graph; missing in search results and file histories. */
  row?: Row;
  /** In a file's history: the file's name then, and before a rename. */
  path?: string;
  from?: string;
}
interface Ref { name: string; hash: string }
interface Refs { refs: Ref[]; head: string | null; branch: string | null; key: string }
interface Page { commits: Commit[]; lanes?: unknown; more: boolean }
interface Loss { count: number; commits: string[] }

const TITLE = "Commits";
const PAGE = 1000;
const HEIGHT = 28;
const LANE = 14;
/** The graph takes this many lanes at most, unless the commit itself is further out. */
const WIDEST = 10;
const COLOURS = 8;

const short = (hash: string) => hash.slice(0, 8);
const shortRef = (name: string) => name.replace(/^refs\/(heads|remotes|tags)\//, "");
const kindOf = (name: string) => name.split("/")[1] as "heads" | "remotes" | "tags";

/** The lines and the dot of one commit. */
function drawing(row: Row, lanes: number, head: boolean): SVGSVGElement {
  const make = (tag: string, attrs: Record<string, unknown>) => {
    const el = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, String(v));
    return el;
  };
  const x = (col: number) => col * LANE + LANE;
  const mid = HEIGHT / 2;
  const colour = (n: number) => `stroke: var(--lane-${n % COLOURS})`;
  const width = (Math.max(lanes, row.col + 1) + 1) * LANE;
  const me = x(row.col);
  const out = make("svg", { width, height: HEIGHT, "aria-hidden": "true" }) as SVGSVGElement;
  out.append(
    ...row.pass.map(([col, c]) => make("path", { d: `M${x(col)} 0V${HEIGHT}`, style: colour(c) })),
    ...row.up.map(([col, c]) => make("path", { d: `M${x(col)} 0C${x(col)} ${mid},${me} 2,${me} ${mid}`, style: colour(c) })),
    ...row.down.map(([col, c]) => make("path", { d: `M${me} ${mid}C${me} ${HEIGHT - 2},${x(col)} ${mid},${x(col)} ${HEIGHT}`, style: colour(c) })),
    // The commit you are on is a ring.
    make("circle", { cx: me, cy: mid, r: head ? 4.5 : 3.5, style: `${colour(row.colour)}; fill: ${head ? "var(--bg)" : `var(--lane-${row.colour % COLOURS})`}` }),
  );
  return out;
}

export function init(app: App): void {
  /** Set while the tab is open. */
  let tab: GraphView | null = null;

  function open(file: string | null) {
    if (!app.root()) return app.toast("Open a folder first.");
    app.openTab(TITLE, () => {
      tab = graphView(app, () => (tab = null));
      return tab.view;
    });
    tab?.show(file);
  }
  app.on("folder", () => tab?.folder());
  app.addCommand({ id: "graph.show", title: "Git: show the commit graph", keys: "Ctrl+Alt+G", run: () => open(null) });
  app.addCommand({
    id: "graph.file",
    title: "Git: history of this file",
    run() {
      const path = app.activePath();
      if (!path) return app.toast("Open a file to see its history.");
      open(path);
    },
  });
}

interface GraphView {
  view: View;
  /** Show every commit, or the history of a file. */
  show(file: string | null): void;
  /** Another folder was opened. */
  folder(): void;
}

function graphView(app: App, onClose: () => void): GraphView {
  let refs: Refs | null = null;
  let commits: Commit[] = [];
  let at = new Map<string, number>();
  let labels = new Map<string, Ref[]>();
  let lanes: unknown = null;
  let width = 1;
  let more = false;
  /** The file whose history is shown, by its full path. */
  let file: string | null = null;
  /** The chosen commit, and the one it is compared with. */
  let chosen: string | null = null;
  let other: string | null = null;
  /** Waits for the second commit to compare with this one. */
  let comparing: Commit | null = null;
  /** Only the newest request may show its answer. */
  let turn = 0;
  let loading = false;
  let busy = false;

  const branches = h("select", { "aria-label": "Branches to show" });
  const search = h("input", { type: "search", placeholder: "Search message, author, hash", spellcheck: false });
  search.setAttribute("aria-label", "Search commits by message, author or hash");
  const note = h("span", { class: "graph-note", role: "status" });
  const reset = iconButton("x", "Show all commits again", () => show(null));
  const space = h("div", { class: "graph-space" });
  const list = h("div", { class: "graph-list", tabIndex: 0, role: "listbox", "aria-label": "Commits" }, space);
  const details = h("aside", { class: "graph-details", hidden: true });
  details.setAttribute("aria-label", "Commit");
  const el = h("div", { class: "graph" },
    h("div", { class: "bar" }, branches, search, note, reset, iconButton("refresh", "Refresh", () => reload()),
      ...(inTauri ? [iconButton("git", "Open in GitPilot", () => app.runCommand("gitpilot.history"))] : [])),
    h("div", { class: "graph-main" }, list, details));

  // ---------- Loading ----------

  const message = (err: unknown) => (err as Error).message;
  const inGraph = () => !file && !search.value.trim();
  const tips = () => {
    const only = refs?.refs.filter((r) => r.name === branches.value) ?? [];
    return [...new Set((only.length ? only : refs?.refs ?? []).map((r) => r.hash).concat(only.length || !refs?.head ? [] : refs.head))];
  };

  /** Read the branches, then as many commits as are shown now. */
  async function reload() {
    const root = app.root();
    const mine = ++turn;
    loading = false;
    if (!root) return empty("Open a folder to see its commits.");
    try {
      const now = await call<Refs>("graph.refs", { root });
      if (mine !== turn) return;
      refs = now;
      labels = new Map();
      for (const r of now.refs) labels.set(r.hash, [...(labels.get(r.hash) ?? []), r]);
      const names = now.refs.filter((r) => kindOf(r.name) !== "tags").map((r) => r.name);
      const wanted = names.includes(branches.value) ? branches.value : "";
      branches.replaceChildren(h("option", { value: "" }, "All branches"), ...names.map((n) => h("option", { value: n }, shortRef(n))));
      branches.value = wanted;
      await load(true);
    } catch (err) {
      if (mine === turn) empty(message(err));
    }
  }

  function empty(text: string) {
    refs = null;
    commits = [];
    at = new Map();
    more = false;
    choose(null);
    note.textContent = text;
    draw();
  }

  /** Read the first commits, or the next ones. */
  async function load(first: boolean) {
    const root = app.root();
    if (!root || !refs || (!first && (loading || !more))) return;
    const mine = first ? ++turn : turn;
    loading = true;
    const text = search.value.trim();
    reset.hidden = inGraph();
    branches.disabled = !!file;
    if (first) note.textContent = text || file ? "Searching…" : "";
    try {
      const page = file ? await call<Page>("graph.history", { root, path: file })
        : text ? await call<Page>("graph.search", { root, text, tips: tips() })
        : await call<Page>("graph.page", {
            root, tips: tips(), lanes: first ? null : lanes, skip: first ? 0 : commits.length,
            limit: first ? Math.min(Math.max(commits.length, PAGE), 10_000) : PAGE,
          });
      if (mine !== turn) return;
      if (first) {
        commits = [];
        at = new Map();
        width = 1;
      }
      for (const c of page.commits) {
        at.set(c.hash, commits.push(c) - 1);
        for (const [col] of [...(c.row?.pass ?? []), ...(c.row?.up ?? []), ...(c.row?.down ?? [])]) width = Math.max(width, col + 1);
      }
      lanes = page.lanes;
      more = inGraph() && page.more;
      const n = commits.length;
      const cut = page.more ? `The first ${count(n, "commit")}` : n ? count(n, "commit") : "No commits";
      note.textContent = file ? `${cut} changed ${basename(file)}` : text ? `${cut} found` : n ? "" : "No commits yet";
      if (chosen && !at.has(chosen)) choose(null);
      draw();
    } catch (err) {
      if (mine !== turn) return;
      if (first) empty(message(err));
      else app.toast(message(err), "error");
    } finally {
      if (mine === turn) loading = false;
    }
  }

  // ---------- The list ----------

  let frame = 0;
  const drawSoon = () => {
    frame ||= requestAnimationFrame(() => {
      frame = 0;
      draw();
    });
  };

  function draw() {
    space.style.height = `${commits.length * HEIGHT}px`;
    const from = Math.max(0, Math.floor(list.scrollTop / HEIGHT) - 6);
    const to = Math.min(commits.length, Math.ceil((list.scrollTop + list.clientHeight) / HEIGHT) + 6);
    space.replaceChildren(...commits.slice(from, to).map((c, i) => rowOf(c, from + i)));
    const current = chosen ? at.get(chosen) : undefined;
    if (current !== undefined && current >= from && current < to) list.setAttribute("aria-activedescendant", `graph-${current}`);
    else list.removeAttribute("aria-activedescendant");
    if (to > commits.length - 200) void load(false);
  }

  /** Without lanes: one line for a file's history, only dots for what a search found. */
  const plainRow = (i: number): Row => ({
    col: 0, colour: 0, pass: [], up: file && i ? [[0, 0]] : [], down: file && i < commits.length - 1 ? [[0, 0]] : [],
  });

  function rowOf(c: Commit, i: number): HTMLElement {
    const picked = c.hash === chosen || c.hash === other;
    const row = h("div", { class: `graph-row${c.hash === chosen ? " at" : ""}`, id: `graph-${i}`, role: "option" },
      drawing(c.row ?? plainRow(i), Math.min(width, WIDEST), c.hash === refs?.head),
      ...labelsOf(c.hash),
      h("span", { class: "graph-subject" }, c.subject || "(no message)"),
      h("span", { class: "graph-author" }, c.author),
      h("span", { class: "graph-time", title: new Date(c.time * 1000).toLocaleString() }, ago(c.time)));
    row.setAttribute("aria-selected", String(picked));
    row.style.top = `${i * HEIGHT}px`;
    row.onclick = (e) => ((e.ctrlKey || e.metaKey) && chosen && chosen !== c.hash ? compare(commits[at.get(chosen)!], c) : pick(c.hash));
    row.oncontextmenu = (e) => {
      e.preventDefault();
      if (!comparing) choose(c.hash);
      actionsMenu(c, e.clientX, e.clientY);
    };
    return row;
  }

  function labelsOf(hash: string): HTMLElement[] {
    const here = labels.get(hash) ?? [];
    const current = `refs/heads/${refs?.branch}`;
    const order = [...here].sort((a, b) => Number(b.name === current) - Number(a.name === current));
    const shown = order.slice(0, 3).map((r) => h("span", { class: `graph-ref${r.name === current ? " current" : ""}`, title: r.name === current ? `${shortRef(r.name)}: the branch you are on` : shortRef(r.name) },
      icon(kindOf(r.name) === "tags" ? "tag" : "git", 11), h("span", {}, shortRef(r.name))));
    if (refs?.head === hash && !refs.branch) shown.unshift(h("span", { class: "graph-ref current", title: "You are on this commit, not on a branch" }, "HEAD"));
    if (order.length > 3) shown.push(h("span", { class: "graph-ref", title: order.slice(3).map((r) => shortRef(r.name)).join("\n") }, `+${order.length - 3}`));
    return shown;
  }

  function reveal(i: number) {
    const top = i * HEIGHT;
    if (top < list.scrollTop) list.scrollTop = top;
    else if (top + HEIGHT > list.scrollTop + list.clientHeight) list.scrollTop = top + HEIGHT - list.clientHeight;
  }

  list.onscroll = drawSoon;
  new ResizeObserver(drawSoon).observe(list);
  list.onkeydown = (e) => {
    if (e.ctrlKey || e.altKey || e.metaKey || !commits.length) return;
    const i = chosen ? at.get(chosen) ?? -1 : -1;
    const page = Math.max(1, Math.floor(list.clientHeight / HEIGHT) - 1);
    const to = { ArrowDown: i + 1, ArrowUp: i - 1, PageDown: i + page, PageUp: i - page, Home: 0, End: commits.length - 1 }[e.key];
    if (to !== undefined) {
      const next = Math.min(Math.max(to, 0), commits.length - 1);
      // While a second commit is looked for, moving must not choose it yet.
      choose(commits[next].hash);
      reveal(next);
    } else if (e.key === "Enter" && comparing && chosen) pick(chosen);
    else if (e.key === "Enter") details.querySelector("button")?.focus();
    else if (e.key === "Escape" && comparing) stopComparing();
    else if ((e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey)) && i >= 0) {
      const r = document.getElementById(`graph-${i}`)?.getBoundingClientRect();
      if (r) actionsMenu(commits[i], r.left + 60, r.bottom);
    } else return;
    e.preventDefault();
  };

  // ---------- One commit, or two ----------

  function pick(hash: string) {
    if (comparing && comparing.hash !== hash) compare(comparing, commits[at.get(hash)!]);
    else choose(hash);
  }

  function stopComparing() {
    comparing = null;
    note.textContent = "";
  }

  let shown = 0;
  let waiting = 0;

  /** Choose a commit, and show it once the arrow keys rest. */
  function choose(hash: string | null) {
    if (hash === chosen && !other) return;
    chosen = hash;
    other = null;
    shown++;
    clearTimeout(waiting);
    if (!hash) details.hidden = true;
    else waiting = window.setTimeout(() => showCommit(commits[at.get(hash)!]), 60);
    drawSoon();
  }

  const files = (list: ChangedFile[], open: (f: ChangedFile) => void, isThis = (_: ChangedFile) => false) =>
    [h("h3", {}, list.length ? count(list.length, "changed file") : "No files changed"), ...[...list].sort((a, b) => Number(isThis(b)) - Number(isThis(a))).map((f) => {
      const b = fileButton(f, f.status);
      b.classList.toggle("this", isThis(f));
      b.onclick = () => open(f);
      return h("div", { class: "git-file" }, b);
    })];

  const copyButton = (hash: string) => iconButton("copy", "Copy the full hash", () =>
    navigator.clipboard.writeText(hash).then(() => app.toast("Hash copied."), () => app.toast("Couldn't copy.", "error")));

  async function showCommit(c: Commit | undefined) {
    const root = app.root();
    if (!c || !root) return;
    const mine = ++shown;
    let info: CommitInfo;
    try {
      info = await call<CommitInfo>("git.show_commit", { root, hash: c.hash });
    } catch (err) {
      if (mine === shown) app.toast(message(err), "error");
      return;
    }
    if (mine !== shown) return;
    const [title, ...rest] = info.message.split("\n");
    const body = rest.join("\n").trim();
    const menu = h("button", { onclick: () => {
      const r = menu.getBoundingClientRect();
      actionsMenu(c, r.left, r.bottom + 4, () => menu.focus());
    } }, "Actions", icon("down", 13));
    menu.setAttribute("aria-haspopup", "menu");
    details.replaceChildren(
      h("div", { class: "graph-buttons" }, menu, h("button", { onclick: () => startComparing(c) }, "Compare with…")),
      h("h2", {}, title || "(no message)"),
      body ? h("p", { class: "graph-message" }, body) : "",
      h("dl", {},
        h("dt", {}, "Author"), h("dd", {}, c.author),
        h("dt", {}, "Date"), h("dd", {}, new Date(c.time * 1000).toLocaleString()),
        h("dt", {}, "Hash"), h("dd", {}, h("code", { class: "git-hash", title: c.hash }, c.hash.slice(0, 16)), copyButton(c.hash)),
        ...(c.parents.length ? [h("dt", {}, c.parents.length > 1 ? "Parents" : "Parent"), h("dd", {}, ...c.parents.map((p) =>
          h("button", { class: "graph-hash", title: "Go to this commit", onclick: () => goTo(p) }, short(p))))] : [])),
      ...files(info.files, (f) => openDiff(f, short(c.hash), { commit: c.hash }), (f) => !!c.path && f.path === c.path));
    details.hidden = false;
    details.scrollTop = 0;
  }

  /** Go to a commit that may not be in the list yet. */
  async function goTo(hash: string) {
    if (!inGraph() && !at.has(hash)) {
      search.value = "";
      file = null;
      await load(true);
    }
    const mine = turn;
    while (!at.has(hash) && more && mine === turn) await (loading ? new Promise((r) => setTimeout(r, 50)) : load(false));
    const i = at.get(hash);
    if (i === undefined) return mine === turn && app.toast("That commit isn't in this list. This copy of the repository may not have its whole history.");
    choose(hash);
    list.scrollTop = Math.max(0, i * HEIGHT - list.clientHeight / 2);
    draw();
    list.focus();
  }

  function startComparing(c: Commit) {
    comparing = c;
    note.textContent = `Click the commit to compare with ${short(c.hash)}, or press Enter on it. Esc cancels.`;
    list.focus();
  }

  async function compare(a: Commit, b: Commit) {
    const root = app.root();
    if (!root) return;
    if (comparing) stopComparing();
    // From the older to the newer one, which is further up. A search in between can have left only one in the list.
    const [i, j] = [at.get(a.hash), at.get(b.hash)];
    const [from, to] = (i !== undefined && j !== undefined ? i > j : a.time < b.time) ? [a, b] : [b, a];
    clearTimeout(waiting);
    const mine = ++shown;
    try {
      const changed = await call<ChangedFile[]>("graph.compare", { root, from: from.hash, to: to.hash });
      if (mine !== shown) return;
      chosen = b.hash;
      other = a.hash;
      const name = (c: Commit) => `${short(c.hash)} ${c.subject}`;
      details.replaceChildren(
        h("h2", {}, "Two commits compared"),
        h("dl", {}, h("dt", {}, "From"), h("dd", {}, name(from)), h("dt", {}, "To"), h("dd", {}, name(to))),
        ...files(changed, (f) => openDiff(f, `${short(from.hash)} to ${short(to.hash)}`, { commit: to.hash, base: from.hash })));
      details.hidden = false;
      draw();
    } catch (err) {
      if (mine === shown) app.toast(message(err), "error");
    }
  }

  // ---------- Actions ----------

  /** Run one change at a time, in the folder it was asked for: another can open while a question is on screen. The events make this view, the Git panel and open files look again. */
  async function act<T>(root: string, cmd: string, args: Record<string, unknown>, doneText: string): Promise<T | null> {
    if (busy) return null;
    busy = true;
    try {
      const out = await call<T>(`graph.${cmd}`, { root, ...args });
      if ((out as { stopped?: boolean } | null)?.stopped) {
        app.showPanel("git");
        app.toast("Git stopped before it was done, most likely at a conflict. Resolve it in the Git panel and press Continue, or press Abort.");
      } else app.toast(doneText);
      return out;
    } catch (err) {
      app.toast(message(err), "error");
      return null;
    } finally {
      busy = false;
      window.dispatchEvent(new Event("files-changed"));
    }
  }

  const named = (c: Commit) => `${short(c.hash)} "${c.subject}"`;
  const lost = (l: Loss) => `${l.commits.join("\n")}${l.count > l.commits.length ? `\nand ${count(l.count - l.commits.length, "more commit")}` : ""}`;

  function actionsMenu(c: Commit, x: number, y: number, back = () => list.focus()) {
    const root = app.root();
    if (!root) return;
    const items: MenuItem[] = [];
    const here = labels.get(c.hash) ?? [];
    const branch = refs?.branch;
    const onto = branch ?? "the current commit";
    const isHead = c.hash === refs?.head;
    const { hash } = c;
    const first = comparing ?? (chosen ? commits[at.get(chosen)!] : null);
    if (first && first.hash !== hash) items.push([`Compare with ${short(first.hash)}`, "", () => compare(first, c)]);
    for (const r of here) {
      const name = shortRef(r.name);
      if (kindOf(r.name) === "tags" || name === branch && kindOf(r.name) === "heads") continue;
      items.push([`Check out ${name}`, "", () => act(root, "checkout", { ref: r.name, hash }, `On ${name} now`)]);
    }
    items.push(
      ["New branch here…", "", async () => {
        const name = await askText(`Name of the new branch at ${named(c)}:`, "", "Create");
        if (name) act(root, "create_branch", { name, hash }, `Branch ${name} created`);
      }],
      ["New tag here…", "", async () => {
        const name = await askText(`Name of the new tag at ${named(c)}:`, "", "Create");
        if (name) act(root, "create_tag", { name, hash }, `Tag ${name} created`);
      }]);
    if (!isHead) {
      const merges = here.length ? here.filter((r) => r.name !== `refs/heads/${branch}`) : [null];
      for (const r of merges) {
        const what = r ? shortRef(r.name) : short(hash);
        items.push([`Merge ${what} into ${onto}`, "", async () => {
          if (await ask(`Merge ${what} into ${onto}? This brings in every commit that ${what} has and ${onto} doesn't.`, "Merge")) {
            act(root, "merge", r ? { ref: r.name, hash } : { hash }, `Merged ${what}`);
          }
        }]);
      }
      items.push([`Cherry-pick onto ${onto}`, "", async () => {
        const note = c.parents.length > 1 ? " It is a merge, so this applies everything it brought to its first parent." : "";
        if (await ask(`Apply the changes of ${named(c)} to ${onto} as a new commit?${note}`, "Cherry-pick")) act(root, "cherry_pick", { hash }, "Commit applied");
      }]);
    }
    items.push([`Revert on ${onto}`, "", async () => {
      const note = c.parents.length > 1 ? " It is a merge, so this undoes everything it brought to its first parent." : "";
      if (await ask(`Undo the changes of ${named(c)} with a new commit on ${onto}? The commit itself stays in the history.${note}`, "Revert")) act(root, "revert", { hash }, "Commit reverted");
    }]);
    items.push([`Reset ${onto} to here…`, "", () => resetTo(c)]);
    for (const r of here) {
      const name = shortRef(r.name);
      if (kindOf(r.name) === "heads" && name !== branch) items.push([`Delete branch ${name}…`, "", () => deleteBranch(r)]);
    }
    items.push(["Copy hash", "", () => navigator.clipboard.writeText(hash).then(() => app.toast("Hash copied."), () => app.toast("Couldn't copy.", "error"))]);
    showMenu(items, x, y, `Commit ${short(hash)}`, back);
  }

  async function deleteBranch(r: Ref) {
    const root = app.root();
    if (!root) return;
    const name = shortRef(r.name);
    const args = { ref: r.name, hash: r.hash };
    try {
      const loss = await call<Loss>("graph.branch_loss", { root, ...args });
      const what = loss.count
        ? `Delete the branch ${name} from this computer? ${count(loss.count, "commit")} on it ${loss.count === 1 ? "is" : "are"} on no other branch or tag, and will be lost:\n\n${lost(loss)}`
        : `Delete the branch ${name} from this computer? Its commits are on other branches too, so nothing is lost.`;
      if (await ask(what, "Delete")) act(root, "delete_branch", { ...args, count: loss.count }, `Branch ${name} deleted`);
    } catch (err) {
      app.toast(message(err), "error");
    }
  }

  async function resetTo(c: Commit) {
    const root = app.root();
    if (!root) return;
    let loss: { branch: string | null; commits: Loss; files: string[]; key: string };
    try {
      loss = await call("graph.reset_loss", { root, hash: c.hash });
    } catch (err) {
      return app.toast(message(err), "error");
    }
    const modes: [string, string, string][] = [
      ["soft", "Soft", "Keep all changes since then, staged and ready to commit again"],
      ["mixed", "Mixed", "Keep all changes since then in the files, not staged"],
      ["hard", "Hard", "Make the files as they are in that commit, and throw changes away"],
    ];
    const fields = h("div", { class: "graph-modes", role: "radiogroup" }, ...modes.map(([value, name, text]) =>
      h("label", {}, h("input", { type: "radio", name: "mode", value, checked: value === "mixed" }), h("span", {}, h("strong", {}, name), h("small", {}, text)))));
    const what = loss.branch ?? "HEAD";
    const gone = loss.commits.count
      ? ` ${count(loss.commits.count, "commit")} will be on no branch or tag any more:\n\n${lost(loss.commits)}` : "";
    const mode = await askForm(`Move ${what} to ${named(c)}?${gone}`, fields, "Reset", () => fields.querySelector<HTMLInputElement>(":checked")!.value);
    if (!mode) return;
    if (mode === "hard") {
      const { files } = loss;
      const some = files.slice(0, 10).join("\n") + (files.length > 10 ? `\nand ${count(files.length - 10, "more file")}` : "");
      const parts = [
        files.length ? `The changes in ${count(files.length, "file")} that are not committed are thrown away, and can't be brought back:\n\n${some}` : "No uncommitted changes are lost.",
        loss.commits.count ? `${count(loss.commits.count, "commit")} will be on no branch or tag any more. For a while, "git reflog" in a terminal still finds ${loss.commits.count === 1 ? "it" : "them"}.` : "",
      ];
      if (!(await ask(`Hard reset ${what} to ${short(c.hash)}?\n\n${parts.filter(Boolean).join("\n\n")}`, files.length ? "Throw away and reset" : "Hard reset"))) return;
    }
    act(root, "reset", { hash: c.hash, mode, key: loss.key }, `${what} is at ${short(c.hash)} now`);
  }

  // ---------- Staying up to date ----------

  let timer = 0;
  search.oninput = () => {
    clearTimeout(timer);
    timer = window.setTimeout(() => {
      file = null;
      list.scrollTop = 0;
      load(true);
    }, 250);
  };
  search.onkeydown = (e) => {
    if (e.key !== "Escape" || !search.value) return;
    search.value = "";
    load(true);
  };
  branches.onchange = () => {
    list.scrollTop = 0;
    load(true);
  };

  const check = async () => {
    const root = app.root();
    const mine = turn;
    if (!root || busy) return;
    const now = await call<Refs>("graph.refs", { root }).catch(() => null);
    if (mine === turn && now?.key !== refs?.key) reload();
  };
  const changed = (e: Event) => {
    const detail = (e as CustomEvent<{ git: boolean; all: boolean } | null>).detail;
    if (!detail || detail.git || detail.all) check();
  };
  window.addEventListener("focus", check);
  window.addEventListener("files-changed", changed);

  function show(path: string | null) {
    const same = refs && inGraph() && !path;
    file = path;
    search.value = "";
    comparing = null;
    if (same) return void check();
    list.scrollTop = 0;
    reload();
  }

  return {
    show,
    folder() {
      commits = [];
      branches.value = "";
      choose(null);
      refs = null;
      show(null);
    },
    view: {
      el, kind: "Commits", icon: "graph",
      focus: () => list.focus(),
      dispose() {
        turn++;
        window.removeEventListener("focus", check);
        window.removeEventListener("files-changed", changed);
        onClose();
      },
    },
  };
}
