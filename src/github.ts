// Pull requests and issues of the open folder's repository on GitHub, through
// GitHub's own command line, gh. The list is a side panel; each one opens in a tab.
// Whatever other people see is only sent when its own button is pressed.

import "./github.css";
import { call } from "./api";
import { ask, askForm } from "./dialog";
import { ago, count, fileButton } from "./git";
import { icon, iconButton, type IconName } from "./icons";
import { loadRenderer } from "./markdown";
import { onWindows } from "./paths";
import { runProgram } from "./terminal";
import { h, type App, type View } from "./types";

type Kind = "pr" | "issue";
interface User { login?: string }
interface Item {
  number: number;
  title: string;
  author: User | null;
  state: "OPEN" | "CLOSED" | "MERGED";
  createdAt: string;
  updatedAt: string;
  labels: { name: string }[];
  isDraft?: boolean;
  reviewDecision?: string;
  headRefName?: string;
}
interface Comment { author: User | null; body: string; createdAt: string }
interface Review { author: User | null; body: string; submittedAt: string | null; state: string }
interface LineComment { user: User | null; body: string; created_at: string; path: string; line: number | null; original_line: number | null }
/** A check that GitHub ran (name, status, conclusion), or a status that a service reported (context, state). */
interface Check { name?: string; workflowName?: string; status?: string; conclusion?: string; detailsUrl?: string; context?: string; state?: string; targetUrl?: string }
interface Details extends Item {
  body: string;
  url: string;
  comments: Comment[];
}
interface Pull extends Details {
  baseRefName: string;
  headRefName: string;
  headRefOid: string;
  headRepositoryOwner: User | null;
  isCrossRepository: boolean;
  mergeable: "MERGEABLE" | "CONFLICTING" | "UNKNOWN";
  mergeStateStatus: string;
  reviews: Review[];
  statusCheckRollup: Check[] | null;
  additions: number;
  deletions: number;
  changedFiles: number;
}
interface Repo {
  isFork: boolean;
  parent: { name: string; owner: User } | null;
  defaultBranchRef: { name: string } | null;
  mergeCommitAllowed: boolean;
  squashMergeAllowed: boolean;
  rebaseMergeAllowed: boolean;
  viewerDefaultMergeMethod: string;
  viewerPermission: string;
}
interface FilePatch {
  status: string; path: string; from: string | null; binary: boolean; added: number; removed: number;
  hunks: { old: number; new: number; section: string; lines: string[] }[];
}
type Setup = { state: "missing" } | { state: "no_repo" } | { state: "signed_out"; host: string } | { state: "no_remote"; hosts: string[] }
  | { state: "ready"; repos: { remote: string; repo: string }[] };

const PAGE = 30;
/** A file with more lines than this shows the rest only when asked. */
const MANY_LINES = 1500;
const METHODS: Record<string, string> = { merge: "Merge commit", squash: "Squash into one commit", rebase: "Rebase the commits" };
const name = (user: User | null) => user?.login || "someone";
const when = (time: string | null) => ago(Date.parse(time ?? "") / 1000 || 0);
const plain = (repo: string) => repo.replace(/^github\.com\//, "");
const message = (err: unknown) => (err as Error).message;

function look(item: Item, kind: Kind): { icon: IconName; state: string; cls: string } {
  if (item.state === "MERGED") return { icon: "merge", state: "Merged", cls: "gh-closed" };
  if (item.state === "CLOSED") return { icon: kind === "pr" ? "pr" : "check", state: "Closed", cls: "gh-closed" };
  return { icon: kind, state: item.isDraft ? "Draft" : "Open", cls: item.isDraft ? "gh-draft" : "gh-open" };
}

/** What a check says, and whether that is good news. */
function outcome(c: Check): { text: string; kind: "" | "good" | "bad" } {
  const said = (c.context ? c.state : c.status && c.status !== "COMPLETED" ? c.status : c.conclusion) || "PENDING";
  const text = { SUCCESS: "Passed", FAILURE: "Failed", ERROR: "Failed", TIMED_OUT: "Timed out", CANCELLED: "Cancelled", SKIPPED: "Skipped", NEUTRAL: "Neutral",
    ACTION_REQUIRED: "Needs action", STARTUP_FAILURE: "Didn't start", STALE: "Out of date", IN_PROGRESS: "Running" }[said] ?? "Waiting";
  return { text, kind: said === "SUCCESS" ? "good" : ["FAILURE", "ERROR", "TIMED_OUT", "STARTUP_FAILURE", "ACTION_REQUIRED"].includes(said) ? "bad" : "" };
}

export function init(app: App): void {
  const el = h("div", { class: "github" });
  let kind: Kind = "pr";
  let filter = "all";
  let state = "open";
  let limit = PAGE;
  /** Repositories to choose from, and the chosen one, as host/owner/name. */
  let repos: string[] = [];
  let repo: string | null = null;
  const infos = new Map<string, Promise<Repo>>();
  let loadedAt = 0;
  let turn = 0;
  /** What was typed for a new pull request or issue, until it is sent. */
  const drafts = new Map<string, Record<string, string>>();
  const search = h("input", { type: "search", placeholder: "Search", spellcheck: false });
  search.setAttribute("aria-label", "Search on GitHub");
  const list = h("div");
  list.setAttribute("role", "status");

  const info = (of: string) => {
    let i = infos.get(of);
    if (!i) {
      infos.set(of, (i = call<Repo>("github.repo", { root: app.root(), repo: of })));
      i.catch(() => infos.delete(of));
    }
    return i;
  };
  const remembered = () => `github:${app.root()}`;

  // ---------- The panel ----------

  function help(text: string, label?: string, run?: () => unknown) {
    el.replaceChildren(h("p", { class: "github-help" }, text), label ? h("button", { onclick: run }, label) : "",
      h("button", { class: "flat", onclick: () => setup() }, "Check again"));
  }

  /** Run a command that gets GitHub ready in the terminal, then look again. */
  const prepare = async (title: string, cmd: string[]) => {
    await runProgram(title, cmd, null);
    setup();
  };
  const signIn = (host: string) => prepare("Sign in to GitHub", ["gh", "auth", "login", "--hostname", host]);

  async function setup() {
    const root = app.root();
    const mine = ++turn;
    repo = null;
    if (!root) return el.replaceChildren(h("p", { class: "github-help" }, "Open a folder to see its pull requests and issues."));
    el.replaceChildren(h("p", { class: "github-help" }, "Loading…"));
    try {
      const s = await call<Setup>("github.setup", { root });
      if (mine !== turn) return;
      if (s.state === "missing") {
        const cmd = onWindows ? ["winget", "install", "GitHub.cli"] : ["sudo", "pacman", "-S", "--needed", "github-cli"];
        // A program only sees what was added to PATH before it started.
        const then = onWindows ? "\nThen start Dewim again." : "";
        return help(`Dewim uses GitHub's own command line, which isn't installed. Install it with:\n${cmd.join(" ")}${then}`, "Install in the terminal", () => prepare("Install github-cli", cmd));
      }
      if (s.state === "signed_out") return help(`You are not signed in to ${s.host}. Sign in with:\ngh auth login`, "Sign in in the terminal", () => signIn(s.host));
      if (s.state === "no_repo") return help("This folder is not a Git repository.");
      if (s.state === "no_remote") {
        const [host] = s.hosts;
        if (!host) return help("This repository has no remote on GitHub. Add one in the Git panel.");
        return help(`None of this repository's remotes is on GitHub (${s.hosts.join(", ")}). If ${host} is a GitHub Enterprise server, sign in to it with:\ngh auth login --hostname ${host}`,
          "Sign in in the terminal", () => signIn(host));
      }
      repos = [...new Set(s.repos.map((r) => r.repo))];
      // A fork's pull requests are in the repository it was made from, so that one comes first.
      const i = await info(repos[0]).catch(() => null); // if this fails, the list says why
      if (mine !== turn) return;
      if (i?.isFork && i.parent) repos = [...new Set([[repos[0].split("/")[0], i.parent.owner.login, i.parent.name].join("/"), ...repos])];
      const last = localStorage.getItem(remembered());
      repo = last && repos.includes(last) ? last : repos[0];
      draw();
      load();
    } catch (err) {
      if (mine === turn) help(message(err), message(err).includes("gh auth login") ? "Sign in in the terminal" : undefined, () => signIn("github.com"));
    }
  }

  function select(label: string, options: [string, string][], value: string, change: (v: string) => void) {
    const s = h("select", { "aria-label": label }, ...options.map(([v, text]) => h("option", { value: v }, text)));
    s.value = value;
    s.onchange = () => {
      change(s.value);
      limit = PAGE;
      load();
    };
    return s;
  }

  function draw() {
    const kinds = ([["pr", "Pull requests"], ["issue", "Issues"]] as const).map(([k, text]) => {
      const b = h("button", { onclick: () => {
        kind = k;
        filter = "all";
        limit = PAGE;
        draw();
        load();
      } }, text);
      b.setAttribute("aria-pressed", String(k === kind));
      return b;
    });
    const filters: [string, string][] = [["all", "Everyone's"], ["mine", "Mine"], kind === "pr" ? ["review", "Review requested"] : ["assigned", "Assigned to me"]];
    el.replaceChildren(
      h("div", { class: "github-fields" },
        repos.length > 1 ? select("Repository", repos.map((r) => [r, plain(r)]), repo!, (v) => {
          repo = v;
          try { localStorage.setItem(remembered(), v); } catch { /* storage is only a convenience */ }
        }) : h("small", { class: "git-note", style: "padding: 0 4px" }, plain(repo!)),
        h("div", { class: "github-kinds" }, ...kinds),
        h("div", { class: "github-pair" },
          select("Whose", filters, filter, (v) => (filter = v)),
          select("State", [["open", "Open"], ["closed", "Closed"]], state, (v) => (state = v))),
        search,
        h("div", { class: "github-pair", style: "grid-template-columns: 1fr auto" },
          h("button", { onclick: () => (kind === "pr" ? newPull() : newIssue()) }, icon("plus", 14), kind === "pr" ? "New pull request" : "New issue"),
          iconButton("refresh", "Refresh", () => load()))),
      list);
  }

  async function load() {
    const root = app.root();
    const mine = ++turn;
    const of = repo;
    const what = kind;
    if (!root || !of) return;
    if (!list.children.length || limit === PAGE) list.replaceChildren(h("p", { class: "git-note" }, "Loading…"));
    try {
      const r = await call<{ items: Item[]; more: boolean }>("github.list", { root, repo: of, kind: what, filter, state, text: search.value, limit });
      if (mine !== turn) return;
      loadedAt = Date.now();
      list.replaceChildren(...r.items.map((item) => row(of, what, item)),
        r.items.length ? "" : h("p", { class: "git-note" }, what === "pr" ? "No pull requests here." : "No issues here."),
        r.more ? h("button", { class: "flat", onclick: () => ((limit += PAGE), load()) }, "Show more") : "");
    } catch (err) {
      if (mine !== turn) return;
      list.replaceChildren(h("p", { class: "github-help" }, message(err)), h("button", { onclick: () => setup() }, "Try again"));
    }
  }

  function row(of: string, what: Kind, item: Item) {
    const l = look(item, what);
    const i = icon(l.icon, 15);
    i.classList.add(l.cls);
    const review = { APPROVED: "approved", CHANGES_REQUESTED: "changes requested" }[item.reviewDecision ?? ""];
    const facts = [`#${item.number}`, name(item.author), when(item.updatedAt), l.state === "Open" ? "" : l.state.toLowerCase(), review, ...item.labels.map((x) => x.name)];
    return h("button", { class: "row", title: item.title, onclick: () => open(of, what, item.number) }, i,
      h("span", { class: "github-item" }, h("strong", {}, item.title), h("small", {}, facts.filter(Boolean).join(" · "))));
  }

  let timer = 0;
  search.oninput = () => {
    clearTimeout(timer);
    timer = window.setTimeout(() => {
      limit = PAGE;
      load();
    }, 500);
  };

  // ---------- New ones ----------

  const field = (label: string, input: HTMLElement) => h("label", {}, label, input);

  async function newIssue() {
    const [root, of] = [app.root(), repo];
    if (!root || !of) return;
    const key = `issue ${of}`;
    const draft = drafts.get(key) ?? {};
    const title = h("input", { value: draft.title ?? "", required: true, maxLength: 256 });
    const text = h("textarea", { value: draft.body ?? "", placeholder: "Markdown" });
    const form = h("div", { class: "gh-form" }, field("Title", title), field("Description", text));
    form.oninput = () => drafts.set(key, { title: title.value, body: text.value });
    if (!(await askForm(`New issue in ${plain(of)}. Everyone who can see the repository can read it.`, form, "Create issue", () => true))) return;
    try {
      app.status("Creating the issue…");
      const url = await call<string>("github.create_issue", { root, repo: of, title: title.value, body: text.value });
      drafts.delete(key);
      done(of, "issue", url, "Issue created");
    } catch (err) {
      app.toast(`The issue wasn't created, and your text is kept. ${message(err)}`, "error");
    } finally {
      app.status("");
    }
  }

  async function newPull() {
    const [root, of] = [app.root(), repo];
    if (!root || !of) return;
    let key = "";
    try {
      const [b, i] = await Promise.all([
        call<{ name: string; title: string; body: string; remote: string; remotes: { remote: string; repo: string }[] }>("github.branch", { root, repo: of }), info(of)]);
      if (!b.remotes.length) return app.toast("This repository has no remote to push to. Add one in the Git panel.");
      key = `pr ${of} ${b.name}`;
      const draft = drafts.get(key) ?? { title: b.title, body: b.body, base: i.defaultBranchRef?.name ?? "main", draft: "" };
      const title = h("input", { value: draft.title, required: true, maxLength: 256 });
      const text = h("textarea", { value: draft.body, placeholder: "Markdown" });
      const base = h("input", { value: draft.base, required: true, spellcheck: false });
      const isDraft = h("input", { type: "checkbox", checked: !!draft.draft });
      const remote = h("select", {}, ...b.remotes.map((r) => h("option", { value: r.remote }, `${r.remote} (${plain(r.repo)})`)));
      remote.value = [b.remote, "origin", b.remotes[0].remote].find((r) => b.remotes.some((x) => x.remote === r))!;
      const form = h("div", { class: "gh-form" }, field("Title", title), field("Description", text), field("Merge into the branch", base),
        b.remotes.length > 1 ? field(`${b.name} is pushed to`, remote) : null, h("label", { class: "check" }, isDraft, "Draft: not ready for review yet"));
      form.oninput = () => drafts.set(key, { title: title.value, body: text.value, base: base.value, draft: isDraft.checked ? "yes" : "" });
      if (!(await askForm(`New pull request in ${plain(of)}, with the commits of ${b.name}.`, form, "Create pull request", () => true))) return;
      const args = { root, repo: of, branch: b.name, title: title.value, body: text.value, base: base.value, draft: isDraft.checked, remote: remote.value };
      app.status("Creating the pull request…");
      let made = await call<{ url?: string; push?: string; to?: string }>("github.create_pr", args);
      if (made.push) {
        if (!(await ask(`${made.push} has commits that are not on ${plain(made.to!)} yet. Push it there first?`, "Push and create"))) return;
        made = await call("github.create_pr", { ...args, push: true });
        window.dispatchEvent(new Event("files-changed"));
      }
      drafts.delete(key);
      done(of, "pr", made.url ?? "", "Pull request created");
    } catch (err) {
      app.toast(`The pull request wasn't created${drafts.has(key) ? ", and your text is kept" : ""}. ${message(err)}`, "error");
    } finally {
      app.status("");
    }
  }

  function done(of: string, what: Kind, url: string, text: string) {
    app.toast(text);
    if (of === repo) load();
    const number = Number(/\/(\d+)\s*$/.exec(url)?.[1]);
    if (number) open(of, what, number);
  }

  const open = (of: string, what: Kind, number: number) =>
    app.openTab(`${plain(of)}#${number}`, () => page(app, of, what, number, info, () => of === repo && load()));

  // ---------- Start ----------

  app.addPanel("side", "github", "GitHub", el, () => {
    if (!repo) setup();
    else if (Date.now() - loadedAt > 60_000) load();
  });
  app.on("folder", () => {
    infos.clear();
    search.value = "";
    // GitHub is only asked once someone looks.
    if (el.hidden) repo = null;
    else setup();
  });
  app.addCommand({ id: "github.show", title: "Show GitHub pull requests and issues", keys: "Ctrl+Alt+H", run: () => app.showPanel("github") });
  const fresh = (run: () => unknown) => async () => {
    app.showPanel("github");
    for (let i = 0; !repo && i < 100; i++) await new Promise((r) => setTimeout(r, 100));
    if (repo) await run();
  };
  app.addCommand({ id: "github.new_pr", title: "GitHub: new pull request", run: fresh(newPull) });
  app.addCommand({ id: "github.new_issue", title: "GitHub: new issue", run: fresh(newIssue) });
}

/** One pull request or issue in a tab. */
function page(app: App, repo: string, kind: Kind, number: number, info: (repo: string) => Promise<Repo>, changed: () => void): View {
  const root = app.root();
  const args = { root, repo, kind, number };
  const word = kind === "pr" ? "pull request" : "issue";
  const el = h("div", { class: "gh-page", tabIndex: 0 });
  const text = h("textarea", { placeholder: "Write a comment (Markdown)" });
  text.setAttribute("aria-label", "Comment");
  let part: "talk" | "checks" | "files" = "talk";
  let turn = 0;
  let sending = false;
  let patches: Promise<FilePatch[]> | null = null;
  let patchesOf = "";

  const view: View = {
    el, kind: kind === "pr" ? "Pull request" : "Issue", icon: kind,
    // A comment that isn't sent yet, so closing the tab asks first.
    isDirty: () => text.value.trim() !== "",
    focus: () => el.contains(document.activeElement) || el.focus(),
    dispose: () => void turn++,
  };
  text.oninput = () => view.onChange?.();

  async function load() {
    const mine = ++turn;
    if (!el.children.length) el.replaceChildren(h("div", { class: "gh-column" }, h("p", { class: "gh-line" }, "Loading…")));
    try {
      const lines = kind === "pr" ? call<LineComment[]>("github.line_comments", args).catch(() => null) : [];
      const [item, i, comments, { renderMarkdown }] = await Promise.all([
        call<Pull>(`github.${kind}`, args), info(repo).catch(() => null), lines, loadRenderer()]);
      if (mine !== turn) return;
      const scroll = el.scrollTop;
      const focused = document.activeElement === text;
      draw(item, i, comments, (md) => renderMarkdown(md, null));
      el.scrollTop = scroll;
      if (focused) text.focus();
    } catch (err) {
      if (mine !== turn) return;
      if (el.querySelector("h1")) return app.toast(message(err), "error");
      el.replaceChildren(h("div", { class: "gh-column" }, h("p", {}, message(err)), h("div", {}, h("button", { onclick: () => load() }, "Try again"))));
    }
  }

  /** One at a time, so two clicks can't send twice. */
  async function send(cmd: string, more: Record<string, unknown>, doneText: string): Promise<boolean> {
    if (sending) return false;
    sending = true;
    el.classList.add("git-busy");
    try {
      await call(`github.${cmd}`, { ...args, ...more });
      app.toast(doneText);
      changed();
      return true;
    } catch (err) {
      app.toast(message(err), "error");
      return false;
    } finally {
      sending = false;
      el.classList.remove("git-busy");
      load();
    }
  }

  const button = (label: string, run: () => unknown, cls = "") => h("button", { class: cls, onclick: run }, label);
  const pill = (label: string, cls = "") => h("span", { class: `pill ${cls}` }, label);

  function draw(item: Pull, i: Repo | null, lines: LineComment[] | null, md: (text: string) => HTMLElement) {
    const l = look(item, kind);
    const open = item.state === "OPEN";
    const checks = item.statusCheckRollup ?? [];
    const failed = checks.filter((c) => outcome(c).kind === "bad").length;
    const talk = item.comments.length + (item.reviews?.length ?? 0) + (lines?.length ?? 0);
    const head = item.isCrossRepository ? `${name(item.headRepositoryOwner)}:${item.headRefName}` : item.headRefName;
    const parts: [typeof part, string][] = [["talk", talk ? `Conversation ${talk}` : "Conversation"],
      ["checks", failed ? `Checks: ${failed} of ${checks.length} failed` : `Checks ${checks.length}`], ["files", `Files ${item.changedFiles}`]];
    const body = h("div", { class: "gh-part" });
    const show = () => body.replaceChildren(...(part === "talk" ? conversation(item, lines, md) : part === "checks" ? checkRows(checks) : files(item)));
    const tabs = parts.map(([p, label]) => {
      const b = button(label, () => {
        part = p;
        tabs.forEach((t, n) => t.setAttribute("aria-pressed", String(parts[n][0] === p)));
        show();
      });
      b.setAttribute("aria-pressed", String(p === part));
      return b;
    });
    show();
    el.replaceChildren(h("div", { class: "gh-column" },
      h("h1", {}, item.title, " ", h("small", {}, `#${number}`)),
      h("div", { class: "gh-line" }, pill(l.state, l.state === "Open" ? "good" : ""), `${name(item.author)}, ${when(item.createdAt)}`,
        ...(kind === "pr" ? [h("span", {}, "wants to merge"), h("code", {}, head), "into", h("code", {}, item.baseRefName),
          h("span", { class: "gh-added" }, `+${item.additions}`), h("span", { class: "gh-removed" }, `−${item.deletions}`)] : []),
        ...item.labels.map((x) => pill(x.name))),
      h("div", { class: "gh-line" },
        kind === "pr" ? button("Check out", () => checkout(item)) : null,
        button("Open on GitHub", () => call("github.browse", args).catch((err) => app.toast(message(err), "error"))),
        item.state === "MERGED" ? null : button(open ? `Close ${word}` : `Reopen ${word}`, async () => {
          if (await ask(`${open ? "Close" : "Reopen"} ${word} #${number}? Everyone who follows it is told.`, open ? "Close it" : "Reopen it")) send(open ? "close" : "reopen", {}, open ? "Closed" : "Reopened");
        }),
        iconButton("refresh", "Refresh", () => load())),
      kind === "pr" ? h("div", { class: "gh-tabs" }, ...tabs) : null,
      body,
      kind === "pr" && open && i ? mergeBox(item, i, checks, failed) : null,
      writeBox(item)));
  }

  // ---------- Conversation ----------

  function conversation(item: Pull, lines: LineComment[] | null, md: (text: string) => HTMLElement) {
    const card = (who: User | null, time: string | null, body: string, ...extra: (Node | string)[]) =>
      h("article", { class: "gh-card" }, h("header", {}, h("strong", {}, name(who)), when(time), ...extra), body.trim() ? md(body) : null);
    const REVIEWS: Record<string, [string, string]> = { APPROVED: ["Approved", "good"], CHANGES_REQUESTED: ["Requested changes", "bad"], COMMENTED: ["Reviewed", ""], DISMISSED: ["Review dismissed", ""], PENDING: ["Review not sent yet", ""] };
    const events: [string, HTMLElement][] = [
      ...item.comments.map((c): [string, HTMLElement] => [c.createdAt, card(c.author, c.createdAt, c.body)]),
      // A review that only holds comments on lines says nothing by itself.
      ...(item.reviews ?? []).filter((r) => r.body.trim() || r.state !== "COMMENTED").map((r): [string, HTMLElement] => [r.submittedAt ?? "", card(r.author, r.submittedAt, r.body, pill(...(REVIEWS[r.state] ?? ["Reviewed", ""])))]),
      ...(lines ?? []).map((c): [string, HTMLElement] => [c.created_at, card(c.user, c.created_at, c.body, h("span", {}, "on"), h("code", { class: "git-hash" }, `${c.path}${c.line ?? c.original_line ? `:${c.line ?? c.original_line}` : ""}`))]),
    ];
    events.sort((a, b) => (a[0] < b[0] ? -1 : 1));
    return [
      item.body.trim() ? card(item.author, item.createdAt, item.body) : h("p", { class: "gh-line" }, "No description."),
      ...events.map(([, e]) => e),
      lines === null || lines.length === 100 ? h("p", { class: "gh-line" }, lines ? "These are the first 100 comments on lines. The rest is on GitHub." : "Comments on single lines couldn't be loaded.") : "",
    ];
  }

  function writeBox(item: Pull) {
    const written = () => text.value.trim() !== "" || (text.focus(), app.toast("Write something first."), false);
    // What was typed while it was sent stays.
    const sendText = async (cmd: string, more: Record<string, unknown>, doneText: string) => {
      const body = text.value;
      if (!(await send(cmd, { ...more, body }, doneText)) || text.value !== body) return;
      text.value = "";
      view.onChange?.();
    };
    const review = async (verdict: string, doneText: string) => {
      if (verdict !== "approve" && !written()) return;
      if (verdict === "approve" && !(await ask(`Approve #${number} as it is at commit ${item.headRefOid.slice(0, 8)}?`, "Approve"))) return;
      await sendText("review", { verdict, head: item.headRefOid }, doneText);
    };
    return h("div", { class: "gh-write" }, text, h("div", { class: "gh-line" },
      button("Comment", () => written() && sendText("comment", {}, "Comment sent"), "primary"),
      ...(kind === "pr" && item.state === "OPEN" ? [
        button("Approve", () => review("approve", "Approved")),
        button("Request changes", () => review("request_changes", "Changes requested")),
        button("Review without a verdict", () => review("comment", "Review sent"))] : [])));
  }

  // ---------- Pull requests only ----------

  async function checkout(item: Pull) {
    if (app.root() !== root) return app.toast("This pull request belongs to another folder. Open that one first.");
    if (!(await ask(`Check out #${number} (${item.headRefName}) in this folder? Your current branch stays as it is; Git refuses if files you changed are in the way.`, "Check out"))) return;
    if (await send("checkout", {}, `On the branch of #${number} now`)) window.dispatchEvent(new Event("files-changed"));
  }

  const checkRows = (checks: Check[]) => checks.length ? checks.map((c) => {
    const o = outcome(c);
    const url = c.detailsUrl || c.targetUrl;
    return h("div", { class: "gh-check" }, pill(o.text, o.kind), h("strong", {}, c.context ?? [c.workflowName, c.name].filter(Boolean).join(" / ")),
      url ? iconButton("copy", "Copy the link to its details", () => navigator.clipboard.writeText(url).then(() => app.toast("Link address copied"), () => app.toast("Couldn't copy.", "error"))) : null);
  }) : [h("p", { class: "gh-line" }, "No checks ran for this pull request.")];

  function files(item: Pull) {
    const box = h("div", { class: "gh-part" }, h("p", { class: "gh-line" }, "Loading…"));
    if (patchesOf !== item.headRefOid) {
      patchesOf = item.headRefOid;
      patches = null;
    }
    patches ??= call<FilePatch[]>("github.diff", args);
    patches.then((list) => {
      // Many open files would take long to draw.
      const small = list.length <= 20 && list.reduce((n, f) => n + f.added + f.removed, 0) < 1000;
      box.replaceChildren(...list.map((f) => fileBox(f, small)), list.length ? "" : h("p", { class: "gh-line" }, "No files changed."));
    }, (err) => {
      patches = null;
      box.replaceChildren(h("p", {}, message(err)));
    });
    return [box];
  }

  function fileBox(f: FilePatch, open: boolean) {
    const name = fileButton({ path: f.path, from: f.from ?? undefined }, f.status);
    const box = h("details", { class: "gh-file" }, h("summary", { title: name.title }, icon("chevron", 14), ...name.childNodes,
      h("span", { class: "gh-added" }, `+${f.added}`), h("span", { class: "gh-removed" }, `−${f.removed}`)));
    // Its lines are only made when someone looks.
    box.ontoggle = () => {
      if (box.open && box.children.length === 1) box.append(...lineRows(f, MANY_LINES));
    };
    box.open = open;
    return box;
  }

  function lineRows(f: FilePatch, most: number): HTMLElement[] {
    if (f.binary) return [h("p", { class: "git-note", style: "padding: 8px 12px" }, "This is a binary file.")];
    if (!f.hunks.length) return [h("p", { class: "git-note", style: "padding: 8px 12px" }, "Its lines didn't change.")];
    const out: HTMLElement[] = [];
    let rest = 0;
    for (const hunk of f.hunks) {
      let [o, n] = [hunk.old, hunk.new];
      if (out.length < most) out.push(h("div", { class: "gh-section" }, `Line ${hunk.new}  ${hunk.section}`));
      for (const line of hunk.lines) {
        const sign = line[0];
        const [old, now] = [sign === "+" || sign === "\\" ? "" : String(o++), sign === "-" || sign === "\\" ? "" : String(n++)];
        if (out.length >= most) rest++;
        else out.push(h("div", { class: `git-line ${sign === "+" ? "git-added" : sign === "-" ? "git-removed" : ""}` },
          h("span", { class: "git-number" }, old), h("span", { class: "git-number" }, now), h("code", { class: sign === "\\" ? "git-mark" : "" }, sign === "\\" ? "no newline at end" : line)));
      }
    }
    if (rest) {
      const more = h("button", { class: "flat", onclick: () => {
        const box = more.parentElement!;
        box.replaceChildren(box.firstElementChild!, ...lineRows(f, Infinity));
      } }, `Show ${count(rest, "more line")}`);
      out.push(more);
    }
    return out;
  }

  function mergeBox(item: Pull, i: Repo, checks: Check[], failed: number) {
    if (!["ADMIN", "MAINTAIN", "WRITE"].includes(i.viewerPermission)) return null;
    const allowed = Object.keys(METHODS).filter((m) => ({ merge: i.mergeCommitAllowed, squash: i.squashMergeAllowed, rebase: i.rebaseMergeAllowed })[m]);
    const waiting = checks.filter((c) => ["Waiting", "Running"].includes(outcome(c).text)).length;
    const state = item.isDraft ? "This is a draft. Mark it as ready on GitHub before it can be merged."
      : item.mergeable === "CONFLICTING" ? `It conflicts with ${item.baseRefName}. Check it out, merge ${item.baseRefName} into it, resolve the conflicts and push.`
      : item.mergeStateStatus === "BLOCKED" ? "GitHub doesn't allow merging yet: a review or a check that the repository asks for is missing."
      : item.mergeable === "UNKNOWN" ? "GitHub is still working out whether it can be merged. Refresh in a moment."
      : item.mergeStateStatus === "BEHIND" ? `${item.baseRefName} has newer commits, which the repository wants in here first.`
      : failed ? `It can be merged, but ${count(failed, "check")} failed.` : waiting ? `It can be merged, but ${count(waiting, "check")} still to finish.` : "It can be merged.";
    const how = h("select", { "aria-label": "How to merge" }, ...allowed.map((m) => h("option", { value: m }, METHODS[m])));
    how.value = allowed.includes(i.viewerDefaultMergeMethod.toLowerCase()) ? i.viewerDefaultMergeMethod.toLowerCase() : allowed[0] ?? "";
    const go = button("Merge…", async () => {
      const warn = failed ? ` ${count(failed, "check")} failed.` : waiting ? ` ${count(waiting, "check")} still to finish.` : "";
      if (await ask(`Merge #${number} "${item.title}" into ${item.baseRefName} of ${plain(repo)}?${warn}\n\n${METHODS[how.value]}, at commit ${item.headRefOid.slice(0, 8)}. This can't be undone from here.`, "Merge")) {
        send("merge", { method: how.value, head: item.headRefOid }, "Merge sent to GitHub");
      }
    });
    go.disabled = item.isDraft === true || item.mergeable === "CONFLICTING" || !allowed.length;
    return h("div", { class: "gh-merge" }, h("p", {}, state), how, go);
  }

  load();
  return view;
}
