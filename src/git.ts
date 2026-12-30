// Git side panel: branch, commit, conflicts, staged and changed files, recent
// commits. A file opens beside the editor as a diff, or as hunks to pick lines from.

import "./git.css";
import type * as monaco from "monaco-editor";
import { loadMonaco, M, whenMonaco } from "./monaco";
import { call } from "./api";
import { ask, askText } from "./dialog";
import { iconButton, type IconName } from "./icons";
import { h, type App } from "./types";

interface FileState { path: string; index: string; work: string; from?: string }
type Operation = "am" | "rebase" | "merge" | "cherry-pick" | "revert";
interface Status {
  repo: boolean;
  /** What git is in the middle of. */
  operation: Operation | null;
  top: string;
  branch: string | null;
  upstream: string | null;
  ahead: number;
  behind: number;
  files: FileState[];
}
interface Commit { hash: string; short: string; author: string; time: number; subject: string }
interface Stash { hash: string; time: number; subject: string }
export interface ChangedFile { status: string; path: string; from?: string }
export interface CommitInfo { message: string; files: ChangedFile[] }
interface Branch { name: string; current: boolean }
interface Blame { hash: string; committed: boolean; author: string; time: number; summary: string }
interface Line { kind: " " | "-" | "+"; text: string; no_newline: boolean }
interface Hunk { old_start: number; old_count: number; new_start: number; new_count: number; section: string; lines: Line[] }
interface Hunks { hash: string; created: boolean; hunks: Hunk[] }

const isConflict = (f: FileState) => f.index === "U" || f.work === "U" || ["AA", "DD"].includes(f.index + f.work);
const isStaged = (f: FileState) => !isConflict(f) && !" ?".includes(f.index);
const isChanged = (f: FileState) => !isConflict(f) && f.work !== " ";
const baseName = (path: string) => path.slice(path.lastIndexOf("/") + 1);
export const count = (n: number, what: string) => `${n} ${what}${n === 1 ? "" : "s"}`;
// After a rename, both names belong to the change.
const pathsOf = (files: FileState[]) => files.flatMap((f) => (f.from ? [f.path, f.from] : [f.path]));
const NAMES: Record<string, string> = {
  M: "Modified", A: "Added", D: "Deleted", R: "Renamed", C: "Copied", T: "Type changed", "?": "Untracked", "!": "Conflict",
};
const CONFLICTS: Record<string, string> = {
  UU: "Changed on both sides", AA: "Added on both sides", DD: "Deleted on both sides", AU: "Added by ours",
  UA: "Added by theirs", DU: "Deleted by ours, changed by theirs", UD: "Changed by ours, deleted by theirs",
};
const OPERATIONS: Record<Operation, string> = {
  am: "Applying patches", rebase: "Rebasing", merge: "Merging", "cherry-pick": "Cherry-picking", revert: "Reverting",
};
/** What ours and theirs stand for. In a rebase it is the other way round from what one expects. */
function sideName(side: "ours" | "theirs", s: Status): string {
  const here = s.branch && s.branch !== "(detached)" ? `your branch ${s.branch}` : "the current branch";
  if (s.operation === "rebase" || s.operation === "am") return side === "ours" ? "the branch you are rebasing onto" : "your commit that is being moved";
  return side === "ours" ? here : s.operation === "merge" ? "the branch being merged" : "the changes being applied";
}

type Shown = { path: string; from?: string };
/** Which two versions to compare: a commit with its first parent or with `base`, or else the index with HEAD or the disk. */
type Side = { staged?: boolean; commit?: string; base?: string };

let showInPreview: (f: Shown, label: string, side: Side) => Promise<void>;
/** Open the changes of a file beside the editor. */
export const openDiff = (f: Shown, label: string, side: Side) => showInPreview(f, label, side);

/** A changed file with the letter for what happened to it. */
export function fileButton(f: { path: string; from?: string }, letter: string) {
  const slash = f.path.lastIndexOf("/");
  return h("button", { class: "git-open", title: `${NAMES[letter] ?? letter}: ${f.from ? `${f.from} → ` : ""}${f.path}` },
    h("span", { class: `git-letter git-${letter === "?" ? "new" : letter === "!" ? "conflict" : letter}` }, letter),
    h("span", { class: "git-name" }, f.path.slice(slash + 1)),
    h("span", { class: "git-dir" }, slash > 0 ? f.path.slice(0, slash) : ""));
}

export function init(app: App): void {
  const el = h("div", { class: "git" });
  // Kept between refreshes, so typing is never lost.
  const message = h("textarea", { class: "git-message", rows: 3, placeholder: "Commit message (Ctrl+Enter to commit)" });
  message.setAttribute("aria-label", "Commit message");
  // The commit being amended, and what was typed before its message replaced it.
  let amending: { hash: string; draft: string } | null = null;
  let state: Status | null = null;
  let turn = 0;
  let busy = false;
  // The branch row while it asks for a name, so a refresh doesn't close it.
  let branchForm: HTMLElement | null = null;
  // The recent commit whose details are open.
  let shown: { hash: string; el: HTMLElement } | null = null;
  // Shows again what is open beside the editor, when files or the index changed.
  let updateView: (() => void) | null = null;

  async function refresh() {
    const root = app.root();
    const mine = ++turn;
    if (!root) return note("Open a folder to use Git.");
    try {
      const s = await call<Status>("git.status", { root });
      const [log, branches, stashes, remotes] = s.repo
        ? await Promise.all([call<Commit[]>("git.log", { root, limit: 30 }), call<Branch[]>("git.branches", { root }),
          call<Stash[]>("git.stashes", { root }), call<string[]>("git.remotes", { root })])
        : [[], [], [], []];
      if (mine !== turn) return;
      state = s;
      tellBranch(s.repo ? s.branch : null);
      if (s.repo) render(s, log, branches, stashes, remotes);
      else note("This folder is not a Git repository.", button("Initialize repository", () => act("init")));
    } catch (err) {
      if (mine === turn) note((err as Error).message, button("Try again", refresh));
    }
    updateView?.();
  }

  /** For the status bar. */
  const tellBranch = (branch: string | null) => window.dispatchEvent(new CustomEvent("git-branch", { detail: branch }));

  function note(text: string, action?: HTMLElement) {
    state = null;
    tellBranch(null);
    el.replaceChildren(h("p", { class: "git-note" }, text), action ? h("div", { class: "git-row" }, action) : "");
  }

  /** Run one Git command at a time, then refresh. True when it worked. */
  async function act(cmd: string, args: Record<string, unknown> = {}, doneText = ""): Promise<boolean> {
    const root = app.root();
    if (!root || busy) return false;
    busy = true;
    el.classList.add("git-busy");
    try {
      await call(`git.${cmd}`, { root, ...args });
      branchForm = null;
      if (doneText) app.toast(doneText);
      // Discard, checkout and pull change files that may be open in tabs.
      window.dispatchEvent(new Event("files-changed"));
      return true;
    } catch (err) {
      app.toast((err as Error).message, "error");
      return false;
    } finally {
      busy = false;
      el.classList.remove("git-busy");
      refresh();
    }
  }

  async function commit() {
    if (!state?.repo) return;
    if (!message.value.trim()) return message.focus();
    if (amending) {
      // Nothing left to push means the last commit is on the upstream.
      if (state.upstream && !state.ahead && !(await ask(
        `The last commit is already on ${state.upstream}. Amending rewrites it, so you will not be able to push normally, and others may have it. Amend anyway?`, "Amend"))) return;
      if (!amending) return;
      if (await act("commit", { message: message.value, amend: amending.hash })) stopAmending();
      return;
    }
    if (!state.files.some(isStaged)) return app.toast("Stage the changes you want to commit first.");
    if (await act("commit", { message: message.value })) message.value = "";
  }

  function stopAmending() {
    if (amending) message.value = amending.draft;
    amending = null;
  }

  function amendBox(last: Commit) {
    const box = h("input", { type: "checkbox", checked: !!amending });
    box.onchange = async () => {
      const root = app.root();
      if (box.checked && root) {
        try {
          const info = await call<CommitInfo>("git.show_commit", { root, hash: last.hash });
          amending = { hash: last.hash, draft: message.value };
          message.value = info.message;
          message.focus();
        } catch (err) {
          app.toast((err as Error).message, "error");
        }
      } else stopAmending();
      refresh();
    };
    return h("label", { class: "git-amend", title: "Replace the last commit instead of adding a new one" }, box, "Amend last commit");
  }
  message.onkeydown = (e) => {
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      e.stopPropagation();
      commit();
    }
  };

  const pull = () => act("pull", {}, "Pulled");
  const push = () => act("push", {}, "Pushed");

  async function addRemote() {
    const url = await askText("Address of the remote repository, such as https://github.com/you/name.git or git@github.com:you/name.git:", "", "Add");
    if (url) act("add_remote", { url }, "Remote added as origin");
  }

  function button(text: string, run: () => unknown, title = text, cls = "") {
    const b = h("button", { class: cls, title, onclick: () => run() }, text);
    b.setAttribute("aria-label", title);
    return b;
  }
  const icon = (name: IconName, title: string, run: () => unknown) => iconButton(name, title, run);

  const heading = (text: string, n: number) => h("span", {}, text, n ? h("span", { class: "pill" }, String(n)) : null);

  function render(s: Status, log: Commit[], branches: Branch[], stashes: Stash[], remotes: string[]) {
    // Another commit or branch: the message in the box belongs to a commit that is not the last one.
    if (amending && amending.hash !== log[0]?.hash && !busy) stopAmending();
    const focused = document.activeElement as HTMLElement | null;
    const scroll = el.scrollTop;
    const staged = s.files.filter(isStaged);
    const changed = s.files.filter(isChanged);
    const conflicts = s.files.filter(isConflict);
    el.replaceChildren(...[
      branchRow(s, branches),
      h("div", { class: "git-row" },
        button(s.behind ? `Pull ${s.behind}` : "Pull", pull, "Pull (fast-forward only)"),
        !remotes.length ? button("Add remote", addRemote, "Add the remote repository to push to")
          : s.upstream ? button(s.ahead ? `Push ${s.ahead}` : "Push", push, "Push")
          : log.length ? button("Publish", push, "Push this branch for the first time and track it") : null,
        icon("refresh", "Refresh", refresh)),
      s.operation ? operationRow(s.operation, conflicts.length) : null,
      ...(conflicts.length ? [h("div", { class: "git-head" }, heading("Conflicts", conflicts.length)), ...conflicts.map((f) => conflictRow(f, s))] : []),
      message,
      h("div", { class: "git-row" }, button(amending ? "Amend" : "Commit", commit, amending ? "Amend the last commit (Ctrl+Enter)" : "Commit staged changes (Ctrl+Enter)", "primary"),
        log.length ? amendBox(log[0]) : null),
      staged.length ? section("Staged", staged, true) : null,
      section("Changes", changed, false),
      h("div", { class: "git-head" }, heading("Stashes", stashes.length),
        s.files.length && log.length ? icon("plus", "Stash all changes", stash) : null),
      ...stashes.map(stashRow),
      h("div", { class: "git-head" }, h("span", {}, "Recent commits"), icon("graph", "Show the commit graph", () => app.runCommand("graph.show"))),
      ...(log.length ? log.map(commitRow) : [h("p", { class: "git-note" }, "No commits yet")]),
    ].filter((c) => c !== null));
    el.scrollTop = scroll;
    if (focused && el.contains(focused)) focused.focus();
  }

  async function stash() {
    const name = await askText("Stash all changes, including untracked files. Message (optional):", "", "Stash");
    if (name !== null) act("stash_save", { message: name }, "Changes stashed");
  }

  function stashRow(s: Stash) {
    const args = { hash: s.hash };
    return h("div", { class: "git-file", title: `${s.subject} · ${new Date(s.time * 1000).toLocaleString()}` },
      h("span", { class: "git-name" }, s.subject),
      button("Apply", () => act("stash_apply", args), `Apply and keep ${s.subject}`, "git-text"),
      button("Pop", () => act("stash_pop", args), `Apply and remove ${s.subject}`, "git-text"),
      icon("x", `Delete ${s.subject}`, async () => {
        if (await ask(`Delete the stash "${s.subject}"? This can't be undone.`, "Delete")) act("stash_drop", args);
      }));
  }

  function commitRow(c: Commit) {
    const open = shown?.hash === c.hash ? shown.el : null;
    const row = h("button", { class: "git-commit", title: `${c.short} · ${c.author} · ${new Date(c.time * 1000).toLocaleString()}` },
      h("span", { class: "git-hash" }, c.short), h("span", { class: "git-name" }, c.subject));
    row.setAttribute("aria-expanded", String(!!open));
    const box = h("div", {}, row, open);
    row.onclick = async () => {
      const root = app.root();
      const wasOpen = shown?.hash === c.hash;
      shown?.el.previousElementSibling?.setAttribute("aria-expanded", "false");
      shown?.el.remove();
      shown = null;
      if (wasOpen || !root) return;
      const details = h("div", { class: "git-details" });
      shown = { hash: c.hash, el: details };
      row.setAttribute("aria-expanded", "true");
      box.append(details);
      try {
        const info = await call<CommitInfo>("git.show_commit", { root, hash: c.hash });
        details.append(h("p", { class: "git-note" }, info.message), ...info.files.map((f) => {
          const name = fileButton(f, f.status);
          name.onclick = () => openDiff(f, c.short, { commit: c.hash });
          return h("div", { class: "git-file" }, name);
        }));
      } catch (err) {
        details.append(h("p", { class: "git-note" }, (err as Error).message));
      }
    };
    return box;
  }

  function branchRow(s: Status, branches: Branch[]) {
    if (branchForm) return branchForm;
    const cancel = () => {
      branchForm = null;
      refresh();
    };
    const names = branches.map((b) => b.name);
    // A new repository's branch, or a detached HEAD, is not in the list.
    if (s.branch && !names.includes(s.branch)) names.unshift(s.branch);
    const pick = h("select", { class: "git-branch", title: s.upstream ? `Tracks ${s.upstream}` : "Not pushed to a remote yet" },
      ...names.map((n) => h("option", { value: n }, n)));
    pick.setAttribute("aria-label", "Branch");
    pick.value = s.branch ?? "";
    pick.onchange = () => act("checkout", { branch: pick.value });
    const row = h("div", { class: "git-row" }, pick,
      s.upstream ? h("span", { class: "git-sync", title: `${s.ahead} to push, ${s.behind} to pull` }, `↑${s.ahead} ↓${s.behind}`) : null,
      icon("plus", "New branch", () => {
        const name = h("input", { type: "text", class: "git-branch", placeholder: "New branch name", spellcheck: false });
        name.setAttribute("aria-label", "New branch name");
        name.onkeydown = (e) => {
          if (e.key === "Enter" && name.value.trim()) act("create_branch", { branch: name.value.trim() });
          if (e.key === "Escape") cancel();
        };
        row.replaceChildren(name, icon("x", "Cancel", cancel));
        branchForm = row;
        name.focus();
      }));
    const others = branches.filter((b) => !b.current).map((b) => b.name);
    if (others.length) row.append(icon("trash", "Delete a merged branch", () => {
      const which = h("select", { class: "git-branch" }, ...others.map((n) => h("option", { value: n }, n)));
      which.setAttribute("aria-label", "Branch to delete");
      row.replaceChildren(which, button("Delete", async () => {
        if (await ask(`Delete the branch "${which.value}" from this computer? Git refuses if it has commits that are not merged.`, "Delete")) {
          act("delete_branch", { branch: which.value }, "Branch deleted");
        }
      }, "Delete this branch", "danger"), icon("x", "Cancel", cancel));
      branchForm = row;
      which.focus();
    }));
    return row;
  }

  function operationRow(op: Operation, conflicts: number) {
    const go = button("Continue", () => act("continue", { operation: op }), conflicts ? "Resolve every conflict first" : `Continue the ${op}`);
    go.disabled = conflicts > 0;
    return h("div", { class: "git-row git-operation" }, h("span", { class: "git-name" }, OPERATIONS[op]), go,
      button("Abort", async () => {
        if (await ask(`Abort the ${op}? Files go back to how they were before it started, and the conflicts you resolved are lost.`, "Abort")) act("abort", { operation: op });
      }, `Abort the ${op}`, "danger"));
  }

  function conflictRow(f: FileState, s: Status) {
    const what = CONFLICTS[f.index + f.work] ?? NAMES["!"];
    const name = fileButton(f, "!");
    name.title = `${what}: ${f.path}`;
    name.onclick = () => openConflict(f.path, s.top);
    const use = (side: "ours" | "theirs") => button(`Use ${side}`, async () => {
      const deletes = (side === "ours" ? f.index : f.work) === "D" || f.index + f.work === (side === "ours" ? "UA" : "AU");
      const question = deletes ? `Delete ${f.path}, as ${sideName(side, s)} does?` : `Replace ${f.path} with the version from ${sideName(side, s)}?`;
      if (await ask(`${question} Changes you made in this file since are lost.`, deletes ? "Delete" : "Replace")) act("conflict_use", { path: f.path, side });
    }, `Use ${side} for ${f.path}: the version from ${sideName(side, s)}`, "git-small");
    return h("div", { class: "git-conflict-file" }, h("div", { class: "git-file" }, name),
      h("div", { class: "git-what" }, what),
      h("div", { class: "git-row" }, use("ours"), use("theirs"),
        button("Mark as resolved", () => resolve(f.path), `Mark ${f.path} as resolved, as it is on disk`, "git-small")));
  }

  async function openConflict(path: string, top: string) {
    const root = app.root();
    if (!root) return;
    const at = await call<{ line: number | null }>("git.conflict_line", { root, path }).catch(() => null);
    app.openFile(`${top}/${path}`, at?.line ?? undefined);
  }

  async function resolve(path: string) {
    const root = app.root();
    if (!root || busy) return;
    try {
      const r = await call<{ resolved: boolean; line?: number | null; missing?: boolean }>("git.conflict_resolve", { root, path });
      if (r.resolved) return refresh();
      const problem = r.missing ? `${path} is not on disk, so this records it as deleted.` : `${path} still has a conflict marker in line ${r.line}.`;
      if (await ask(`${problem} Mark it as resolved anyway?`, "Mark as resolved")) act("conflict_resolve", { path, force: true });
    } catch (err) {
      app.toast((err as Error).message, "error");
      refresh();
    }
  }

  function section(title: string, files: FileState[], staged: boolean) {
    const all = staged ? icon("minus", "Unstage all", () => act("unstage", { paths: pathsOf(files) }))
      : icon("plus", "Stage all", () => act("stage", { paths: files.map((f) => f.path) }));
    return h("div", {},
      h("div", { class: "git-head" }, heading(title, files.length), files.length ? all : null),
      ...files.map((f) => fileRow(f, staged)),
      files.length ? null : h("p", { class: "git-note" }, "Nothing has changed."));
  }

  function fileRow(f: FileState, staged: boolean): HTMLElement {
    const letter = staged ? f.index : f.work;
    const row = h("div", { class: "git-file" });
    const name = fileButton(f, letter);
    name.onclick = () => openDiff({ path: f.path, from: staged ? f.from : undefined }, staged ? "staged" : "changes", { staged });
    const normal = () => row.replaceChildren(name,
      ...(staged ? [icon("minus", `Unstage ${f.path}`, () => act("unstage", { paths: pathsOf([f]) }))] : [
        // Git can't bring back an untracked file, so there is no discard for it.
        ...(letter === "?" ? [] : [icon("undo", `Discard changes in ${f.path}`, confirm)]),
        icon("plus", `Stage ${f.path}`, () => act("stage", { paths: [f.path] })),
      ]));
    // Asked in the row itself: discarding can't be undone.
    const confirm = () => {
      const no = button("Keep", normal, `Keep changes in ${f.path}`);
      row.replaceChildren(h("span", { class: "git-name" }, `Discard ${baseName(f.path)}?`),
        button("Discard", () => act("discard", { paths: [f.path] }), `Discard changes in ${f.path}`, "danger"), no);
      no.focus();
    };
    normal();
    return row;
  }

  /** Monaco's diff, and for files that are not committed yet also the hunks. */
  showInPreview = async (f, label, side) => {
    const body = h("div", { class: "git-body" });
    let close = await showDiff(f, side, body);
    if (!close) return;
    const show = async (hunks: boolean) => {
      close?.();
      updateView = close = null;
      tabs.forEach((t, i) => t.setAttribute("aria-pressed", String(hunks === (i === 1))));
      if (hunks) updateView = showHunks(f, !!side.staged, body);
      else close = await showDiff(f, side, body);
    };
    const tabs = [["Diff", "Show the file side by side"], ["Hunks", "Show the changes as a list, to pick single lines"]].map(([text, title], i) =>
      button(text, () => show(i === 1), title, "flat"));
    tabs[0].setAttribute("aria-pressed", "true");
    tabs[1].setAttribute("aria-pressed", "false");
    app.setPreview(`${f.path} (${label})`, h("div", { class: "git-view" }, side.commit ? null : h("div", { class: "git-tabs" }, ...tabs), body), () => {
      close?.();
      updateView = null;
    });
  };

  /** Returns what to call when it goes away, or null when there is nothing to show. */
  async function showDiff(f: Shown, side: Side, body: HTMLElement): Promise<(() => void) | null> {
    const root = app.root();
    if (!root) return null;
    let texts: { before: string; after: string };
    try {
      texts = await call("git.diff_texts", { root, path: f.path, from: f.from, ...side });
    } catch (err) {
      app.toast((err as Error).message, "error");
      return null;
    }
    await loadMonaco();
    const box = h("div", { class: "git-diff" });
    body.replaceChildren(box);
    // The file name in the address gives Monaco the language.
    const uri = (side: string) =>
      M.Uri.from({ scheme: "git-diff", authority: side, path: `/${f.path}`, query: String(++diffs) });
    const original = M.editor.createModel(texts.before, undefined, uri("before"));
    const modified = M.editor.createModel(texts.after, undefined, uri("after"));
    const editor = M.editor.createDiffEditor(box, {
      readOnly: true, originalEditable: false, automaticLayout: true, minimap: { enabled: false },
    });
    // Monaco 0.52 draws the menus of all editors with the services of the one it made last. A comparison takes
    // its services with it when it closes, so let a plain editor, whose services stay, be the last one.
    M.editor.create(h("div")).dispose();
    editor.setModel({ original, modified });
    return () => {
      editor.setModel(null); // or a comparison still at work would reach for the closed editor
      editor.dispose();
      original.dispose();
      modified.dispose();
    };
  }

  /** The changes as a list to pick lines from. Returns a function that brings it up to date. */
  function showHunks(f: Shown, staged: boolean, body: HTMLElement): () => void {
    const list = h("div", { class: "git-hunks" });
    body.replaceChildren(list);
    let current = "";
    let turn = 0;
    const update = async () => {
      const root = app.root();
      const mine = ++turn;
      if (!root) return;
      let d: Hunks;
      try {
        d = await call<Hunks>("git.hunks", { root, path: f.path, from: f.from, staged });
      } catch (err) {
        if (mine !== turn) return;
        current = "";
        return list.replaceChildren(h("p", { class: "git-note" }, (err as Error).message));
      }
      // The same change as before: keep what is picked.
      if (mine !== turn || (current && current === d.hash)) return;
      current = d.hash;
      const focused = [...list.children].findIndex((c) => c.contains(document.activeElement));
      const scroll = list.scrollTop;
      list.replaceChildren(...(d.hunks.length ? d.hunks.map((hunk, i) => hunkBox(f, staged, d, hunk, i))
        : [h("p", { class: "git-note" }, `No ${staged ? "staged" : "unstaged"} lines in this file.`)]));
      list.scrollTop = scroll;
      // After an action by keyboard, go on with the hunk that took its place.
      if (focused >= 0) (list.children[Math.min(focused, list.children.length - 1)].querySelector("button") ?? list).focus();
    };
    list.tabIndex = -1;
    update();
    return update;
  }

  function hunkBox(f: Shown, staged: boolean, d: Hunks, hunk: Hunk, at: number) {
    const boxes: HTMLInputElement[] = [];
    const lineOf = new Map<HTMLInputElement, number>();
    let last = 0;
    let [o, n] = [hunk.old_start, hunk.new_start];
    const rows = hunk.lines.map((line, i) => {
      const [old, now] = [line.kind === "+" ? "" : String(o++), line.kind === "-" ? "" : String(n++)];
      const cells = [h("span", { class: "git-number" }, old), h("span", { class: "git-number" }, now),
        h("code", {}, line.kind + line.text.replace(/\r$/, ""), line.text.endsWith("\r") ? h("span", { class: "git-mark", title: "Windows line ending" }, "␍") : null,
          line.no_newline ? h("span", { class: "git-mark" }, " no newline at end") : null)];
      if (line.kind === " ") return h("div", { class: "git-line" }, h("span"), ...cells);
      const box = h("input", { type: "checkbox" });
      box.setAttribute("aria-label", `${line.kind === "+" ? `Added line ${now}` : `Removed line ${old}`}: ${line.text}`);
      const me = boxes.push(box) - 1;
      lineOf.set(box, i);
      // One stop for the Tab key per hunk; arrows move between its lines.
      box.tabIndex = me ? -1 : 0;
      box.onfocus = () => boxes.forEach((b) => (b.tabIndex = b === box ? 0 : -1));
      box.onclick = (e) => {
        if (e.shiftKey) for (let k = Math.min(last, me); k <= Math.max(last, me); k++) boxes[k].checked = box.checked;
        last = me;
        sync();
      };
      box.onkeydown = (e) => {
        const to = { ArrowDown: me + 1, ArrowUp: me - 1, Home: 0, End: boxes.length - 1 }[e.key];
        if (to === undefined || e.ctrlKey || e.altKey || e.metaKey) return;
        e.preventDefault();
        const next = boxes[to];
        if (!next) return;
        if (e.shiftKey) next.checked = box.checked;
        next.focus();
        sync();
      };
      // Shift+click picks a range here, and must not select text instead.
      const onmousedown = (e: MouseEvent) => void (e.shiftKey && e.preventDefault());
      return h("label", { class: `git-line ${line.kind === "+" ? "git-added" : "git-removed"}`, onmousedown }, box, ...cells);
    });

    const picked = () => boxes.filter((b) => b.checked);
    const run = async (action: "stage" | "unstage" | "discard") => {
      // With nothing picked, a button means the whole hunk.
      const lines = (picked().length ? picked() : boxes).map((b) => lineOf.get(b)!);
      if (action === "discard" && !(await ask(`Discard ${count(lines.length, "changed line")} in ${f.path}? This can't be undone.`, "Discard"))) return;
      act("apply_lines", { path: f.path, from: f.from, staged, action, hash: d.hash, hunk: at, lines });
    };
    const buttons = (staged ? ["unstage"] as const : d.created ? ["stage"] as const : ["stage", "discard"] as const).map((action) => {
      const b = button("", () => run(action), "", action === "discard" ? "danger" : "");
      return { b, name: action[0].toUpperCase() + action.slice(1) };
    });
    const all = h("input", { type: "checkbox" });
    all.setAttribute("aria-label", "Pick every changed line of this hunk");
    all.onchange = () => {
      boxes.forEach((b) => (b.checked = all.checked));
      sync();
    };
    const sync = () => {
      const some = picked().length;
      all.checked = some === boxes.length;
      all.indeterminate = some > 0 && some < boxes.length;
      for (const { b, name } of buttons) {
        b.textContent = some ? `${name} ${count(some, "line")}` : `${name} hunk`;
        b.title = b.textContent;
        b.setAttribute("aria-label", `${b.textContent}, ${place}`);
      }
    };
    const place = staged ? `line ${hunk.old_start}` : `line ${hunk.new_start}`;
    sync();
    return h("section", { class: "git-hunk" },
      h("header", {}, all, h("span", { class: "git-name" }, `${place[0].toUpperCase()}${place.slice(1)}  ${hunk.section}`), ...buttons.map(({ b }) => b)),
      ...rows);
  }
  let diffs = 0;

  app.addPanel("side", "git", "Git", el, refresh);
  app.on("folder", () => {
    message.value = "";
    amending = branchForm = shown = null;
    note("Loading…");
    refresh();
  });
  app.on("save", refresh);
  for (const event of ["focus", "files-changed"]) window.addEventListener(event, () => { if (!busy) refresh(); });
  app.addCommand({ id: "git.show", title: "Show Git", keys: "Ctrl+Shift+G", run: () => app.showPanel("git") });
  app.addCommand({ id: "git.pull", title: "Git: pull", run: pull });
  app.addCommand({ id: "git.push", title: "Git: push", run: push });
  initBlame(app);
  refresh();
}

export function ago(time: number): string {
  const seconds = Math.max(0, Date.now() / 1000 - time);
  const units: [string, number][] = [["year", 31557600], ["month", 2629800], ["day", 86400], ["hour", 3600], ["minute", 60]];
  const unit = units.find(([, size]) => seconds >= size);
  return unit ? `${count(Math.floor(seconds / unit[1]), unit[0])} ago` : "just now";
}

/** Who last changed the line with the cursor, in the status bar. Off until asked for. */
function initBlame(app: App) {
  const KEY = "gitBlame";
  const out = h("span", { class: "git-blame" });
  document.getElementById("status")?.insertBefore(out, document.getElementById("status-lang"));
  let on = false;
  try { on = localStorage.getItem(KEY) === "on"; } catch { /* storage is only a convenience */ }
  let timer = 0;
  let running = false;
  // The file whose text was found to be the same as on disk.
  let saved: string | null = null;

  const clear = () => {
    out.textContent = out.title = "";
  };
  const later = () => {
    clearTimeout(timer);
    clear();
    if (on) timer = window.setTimeout(show, 300);
  };
  const reset = () => {
    saved = null;
    later();
  };

  async function show() {
    // One at a time: a long history can take a while.
    if (running) return void (timer = window.setTimeout(show, 300));
    const [path, at] = [app.activePath(), app.cursor()];
    if (!path || !at) return;
    const stale = () => !on || app.activePath() !== path || app.cursor()?.line !== at.line;
    running = true;
    try {
      // Unsaved edits move lines, so git's answer would be about another one.
      if (saved !== path) {
        const disk = await call<string>("files.read", { path });
        const same = (text: string | null) => text?.replace(/\r\n?/g, "\n");
        if (stale() || same(disk) !== same(app.activeText())) return;
        saved = path;
      }
      const b = await call<Blame>("git.blame", { root: path.slice(0, path.lastIndexOf("/")) || "/", path, line: at.line });
      if (stale() || saved !== path) return;
      out.textContent = b.committed ? `${b.author}, ${ago(b.time)}: ${b.summary}` : "Not committed yet";
      out.title = b.committed ? `${b.hash.slice(0, 8)} · ${b.author} · ${new Date(b.time * 1000).toLocaleString()}\n${b.summary}` : "";
    } catch {
      // Not a file git knows, or an empty last line: nothing to show.
    } finally {
      running = false;
    }
  }

  const watch = (e: monaco.editor.ICodeEditor) => void e.onDidChangeCursorPosition(later);
  whenMonaco(() => {
    M.editor.getEditors().forEach(watch);
    M.editor.onDidCreateEditor(watch);
  });
  app.on("active", later);
  app.on("change", reset);
  app.on("save", reset);
  window.addEventListener("focus", reset);
  window.addEventListener("files-changed", reset);
  app.addCommand({
    id: "git.toggle_blame",
    title: "Git: show or hide who last changed the current line",
    run() {
      on = !on;
      try { localStorage.setItem(KEY, on ? "on" : "off"); } catch { /* not remembered */ }
      app.toast(on ? "The status bar now shows who last changed the current line." : "Line history is off.");
      later();
    },
  });
}
