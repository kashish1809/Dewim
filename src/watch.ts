// Notices when other programs change files, and passes it on as "files-changed"
// on window. Its detail lists what changed; a folder stands for all that is in it.
// Without a detail, anything may have changed.

import { call, on } from "./api";
import { inside, key } from "./paths";
import type { App } from "./types";

export interface Changes {
  paths: string[];
  /** The Git state (HEAD, index or refs) changed. */
  git: boolean;
  /** Too much changed to list, so check everything. */
  all: boolean;
}

interface Follower {
  path: string;
  check: () => void;
  timer?: number;
}

const opened = new Set<string>();
const followers = new Set<Follower>();
let root: string | null = null;
let toldError = false;
let app: App;

/** Run `check` when a file may have changed on disk. Returns a function that stops it. */
export function whenChanged(path: string, check: () => void): () => void {
  const follower: Follower = { path, check };
  const changed = (e: Event) => {
    const c = (e as CustomEvent<Changes | undefined>).detail;
    if (!c || c.all || c.paths.some((p) => inside(p, path))) check();
  };
  window.addEventListener("files-changed", changed);
  window.addEventListener("focus", check);
  followers.add(follower);
  follow(path);
  return () => {
    window.removeEventListener("files-changed", changed);
    window.removeEventListener("focus", check);
    followers.delete(follower);
    clearInterval(follower.timer);
  };
}

function follow(path: string) {
  opened.add(path);
  void update();
}

let running = false;
let again = false;

/** Tell the backend what to watch. One call at a time, so the last one wins. */
async function update() {
  again = true;
  if (running) return;
  running = true;
  while (again) {
    again = false;
    const files = [...opened];
    let missed = files;
    try {
      const answer = await call<{ supported: boolean; missed: string[] }>("watch.set", { root, files });
      if (answer.supported) missed = answer.missed;
    } catch (err) {
      if (!toldError) app.toast((err as Error).message);
      toldError = true;
    }
    if (again) continue;
    // Look every two seconds at files that can't be watched.
    for (const f of followers) {
      clearInterval(f.timer);
      f.timer = missed.includes(f.path) ? window.setInterval(f.check, 2000) : undefined;
    }
  }
  running = false;
}

export function init(application: App): void {
  app = application;
  app.on("folder", (path) => {
    root = path;
    void update();
  });
  app.on("open", (path) => path && follow(path));
  on<{ message: string }>("watch-limit", (e) => app.toast(e.message, "error"));

  const mtime = (path: string) => call<number | null>("files.mtime", { path }).catch(() => null);
  const saved = new Map<string, number | null>();
  app.on("save", async (path) => {
    if (path) saved.set(key(path), await mtime(path));
  });
  on<Changes>("files-watch", async ({ paths, git, all }) => {
    // What Dewim saved itself is no news.
    const own = await Promise.all(paths.map(async (p) => saved.has(key(p)) && (await mtime(p)) === saved.get(key(p))));
    const detail: Changes = { paths: paths.filter((_, i) => !own[i]), git, all };
    if (detail.paths.length || git || all) window.dispatchEvent(new CustomEvent("files-changed", { detail }));
  });
}
