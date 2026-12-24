// Git side panel: branch, commit, staged and changed files, recent commits.

import "./git.css";
import * as monaco from "monaco-editor";
import { call } from "./api";
import { ask, askText } from "./dialog";
import { h, type App } from "./types";

interface FileState { path: string; index: string; work: string; from?: string }
interface Status {
  repo: boolean;
  top: string;
  branch: string | null;
  upstream: string | null;
  ahead: number;
  behind: number;
  files: FileState[];
}
interface Commit { hash: string; short: string; author: string; time: number; subject: string }
interface Stash { hash: string; time: number; subject: string }
interface CommitInfo { message: string; files: { status: string; path: string; from?: string }[] }
interface Branch { name: string; current: boolean }

const isConflict = (f: FileState) => f.index === "U" || f.work === "U" || ["AA", "DD"].includes(f.index + f.work);
const isStaged = (f: FileState) => !isConflict(f) && !" ?".includes(f.index);
const isChanged = (f: FileState) => isConflict(f) || f.work !== " ";
// After a rename, both names belong to the change.
const pathsOf = (files: FileState[]) => files.flatMap((f) => (f.from ? [f.path, f.from] : [f.path]));
const NAMES: Record<string, string> = {
  M: "Modified", A: "Added", D: "Deleted", R: "Renamed", C: "Copied", T: "Type changed", "?": "Untracked", "!": "Conflict",
};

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
      if (s.repo) render(s, log, branches, stashes, remotes);
      else note("This folder is not a Git repository.", button("Initialize repository", () => act("init")));
    } catch (err) {
      if (mine === turn) note((err as Error).message, button("Try again", refresh));
    }
  }

  function note(text: string, action?: HTMLElement) {
    state = null;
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
  const icon = (text: string, title: string, run: () => unknown) => button(text, run, title, "git-icon");

  function render(s: Status, log: Commit[], branches: Branch[], stashes: Stash[], remotes: string[]) {
    // Another commit or branch: the message in the box belongs to a commit that is not the last one.
    if (amending && amending.hash !== log[0]?.hash && !busy) stopAmending();
    const focused = document.activeElement as HTMLElement | null;
    const scroll = el.scrollTop;
    const staged = s.files.filter(isStaged);
    const changed = s.files.filter(isChanged);
    el.replaceChildren(
      branchRow(s, branches),
      h("div", { class: "git-row" },
        button(s.behind ? `Pull ${s.behind}` : "Pull", pull, "Pull (fast-forward only)"),
        !remotes.length ? button("Add remote", addRemote, "Add the remote repository to push to")
          : s.upstream ? button(s.ahead ? `Push ${s.ahead}` : "Push", push, "Push")
          : log.length ? button("Publish", push, "Push this branch for the first time and track it") : null,
        icon("↻", "Refresh", refresh)),
      message,
      h("div", { class: "git-row" }, button(amending ? "Amend" : "Commit", commit, amending ? "Amend the last commit (Ctrl+Enter)" : "Commit staged changes (Ctrl+Enter)"),
        log.length ? amendBox(log[0]) : null),
      section("Staged", staged, true),
      section("Changes", changed, false),
      h("div", { class: "git-head" }, h("span", {}, `Stashes (${stashes.length})`),
        s.files.length && log.length ? icon("+", "Stash all changes", stash) : null),
      ...stashes.map(stashRow),
      h("div", { class: "git-head" }, h("span", {}, "Recent commits")),
      ...(log.length ? log.map(commitRow) : [h("p", { class: "git-note" }, "No commits yet")]),
    );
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
      button("Apply", () => act("stash_apply", args), `Apply and keep ${s.subject}`, "git-icon"),
      button("Pop", () => act("stash_pop", args), `Apply and remove ${s.subject}`, "git-icon"),
      icon("×", `Delete ${s.subject}`, async () => {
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
      h("span", { class: "git-sync", title: `${s.ahead} to push, ${s.behind} to pull` }, `↑${s.ahead} ↓${s.behind}`),
      icon("+", "New branch", () => {
        const name = h("input", { type: "text", class: "git-branch", placeholder: "New branch name", spellcheck: false });
        name.setAttribute("aria-label", "New branch name");
        name.onkeydown = (e) => {
          if (e.key === "Enter" && name.value.trim()) act("create_branch", { branch: name.value.trim() });
          if (e.key === "Escape") cancel();
        };
        row.replaceChildren(name, icon("×", "Cancel", cancel));
        branchForm = row;
        name.focus();
      }));
    const others = branches.filter((b) => !b.current).map((b) => b.name);
    if (others.length) row.append(icon("−", "Delete a merged branch", () => {
      const which = h("select", { class: "git-branch" }, ...others.map((n) => h("option", { value: n }, n)));
      which.setAttribute("aria-label", "Branch to delete");
      row.replaceChildren(which, button("Delete", async () => {
        if (await ask(`Delete the branch "${which.value}" from this computer? Git refuses if it has commits that are not merged.`, "Delete")) {
          act("delete_branch", { branch: which.value }, "Branch deleted");
        }
      }, "Delete this branch", "git-danger"), icon("×", "Cancel", cancel));
      branchForm = row;
      which.focus();
    }));
    return row;
  }

  function section(title: string, files: FileState[], staged: boolean) {
    const all = staged ? icon("−", "Unstage all", () => act("unstage", { paths: pathsOf(files) }))
      : icon("+", "Stage all", () => act("stage", { paths: files.map((f) => f.path) }));
    return h("div", {},
      h("div", { class: "git-head" }, h("span", {}, `${title} (${files.length})`), files.length ? all : null),
      ...files.map((f) => fileRow(f, staged)));
  }

  function fileButton(f: { path: string; from?: string }, letter: string) {
    const slash = f.path.lastIndexOf("/");
    return h("button", { class: "git-open", title: `${NAMES[letter] ?? letter}: ${f.from ? `${f.from} → ` : ""}${f.path}` },
      h("span", { class: `git-letter git-${letter === "?" ? "new" : letter === "!" ? "conflict" : letter}` }, letter),
      h("span", { class: "git-name" }, f.path.slice(slash + 1)),
      h("span", { class: "git-dir" }, slash > 0 ? f.path.slice(0, slash) : ""));
  }

  function fileRow(f: FileState, staged: boolean): HTMLElement {
    const letter = isConflict(f) ? "!" : staged ? f.index : f.work;
    const row = h("div", { class: "git-file" });
    const name = fileButton(f, letter);
    name.onclick = () => openDiff({ path: f.path, from: staged ? f.from : undefined }, staged ? "staged" : "changes", { staged });
    const normal = () => row.replaceChildren(name,
      ...(staged ? [icon("−", `Unstage ${f.path}`, () => act("unstage", { paths: pathsOf([f]) }))] : [
        // Git can't bring back an untracked file, so there is no discard for it.
        ...(letter === "?" || letter === "!" ? [] : [icon("↶", `Discard changes in ${f.path}`, confirm)]),
        icon("+", `Stage ${f.path}`, () => act("stage", { paths: [f.path] })),
      ]));
    // Asked in the row itself: discarding can't be undone.
    const confirm = () => {
      const no = button("Keep", normal, `Keep changes in ${f.path}`);
      row.replaceChildren(h("span", { class: "git-name" }, `Discard ${f.path.slice(f.path.lastIndexOf("/") + 1)}?`),
        button("Discard", () => act("discard", { paths: [f.path] }), `Discard changes in ${f.path}`, "git-danger"), no);
      no.focus();
    };
    normal();
    return row;
  }

  async function openDiff(f: { path: string; from?: string }, label: string, side: { staged?: boolean; commit?: string }) {
    const root = app.root();
    if (!root) return;
    let texts: { before: string; after: string };
    try {
      texts = await call("git.diff_texts", { root, path: f.path, from: f.from, ...side });
    } catch (err) {
      return app.toast((err as Error).message, "error");
    }
    const box = h("div", { class: "git-diff" });
    // The file name in the address gives Monaco the language.
    const uri = (side: string) =>
      monaco.Uri.from({ scheme: "git-diff", authority: side, path: `/${f.path}`, query: String(++diffs) });
    const original = monaco.editor.createModel(texts.before, undefined, uri("before"));
    const modified = monaco.editor.createModel(texts.after, undefined, uri("after"));
    const editor = monaco.editor.createDiffEditor(box, {
      readOnly: true, originalEditable: false, automaticLayout: true, minimap: { enabled: false },
    });
    editor.setModel({ original, modified });
    app.setPreview(`${f.path} (${label})`, box, () => {
      editor.dispose();
      original.dispose();
      modified.dispose();
    });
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
  window.addEventListener("focus", () => { if (!busy) refresh(); });
  app.addCommand({ id: "git.show", title: "Show Git", keys: "Ctrl+Shift+G", run: () => app.showPanel("git") });
  app.addCommand({ id: "git.pull", title: "Git: pull", run: pull });
  app.addCommand({ id: "git.push", title: "Git: push", run: push });
  refresh();
}
