// Plugins: small programs of the user's own or from others (docs/plugins.md). This part
// is there at start; the host and the page load when a plugin is on or the page opens.

import { call } from "./api";
import { dirname } from "./paths";
import type { Info } from "./plugin-host";
import type { App } from "./types";

export interface Entry {
  id: string;
  /** Missing when plugin.json or the code can't be used; `error` says why. */
  info?: Info;
  error?: string;
  /** "new" and "changed" wait for the user to allow them. */
  state?: "new" | "changed" | "ok";
  on?: boolean;
  /** Being worked on: saving one of its files starts it again. */
  dev?: boolean;
}

let app: App;
let loading: Promise<typeof import("./plugin-host")> | undefined;

export const list = () => call<{ dir: string; plugins: Entry[] }>("plugins.list");

export const loadHost = () =>
  (loading ??= import("./plugin-host").then((host) => {
    host.init(app);
    return host;
  }));

/** Called when the app is ready: turn on the plugins that the user has allowed. */
export async function load() {
  const { dir, plugins } = await list();
  const on = plugins.filter((p) => p.on && p.info);
  if (!on.length) return;
  const host = await loadHost();
  host.ownFolder.path = dirname(dir);
  await import("./plugins-page").then((page) => page.follow(app));
  const waiting = on.filter((p) => p.state !== "ok").map((p) => p.info!.name);
  if (waiting.length) app.toast(`${waiting.join(", ")} changed and ${waiting.length === 1 ? "is" : "are"} off until you look at ${waiting.length === 1 ? "it" : "them"} in Plugins.`);
  await Promise.all(on.filter((p) => p.state === "ok").map((p) => host.enable(p.info!)));
}

export function init(a: App): void {
  app = a;
  const page = (run: (m: typeof import("./plugins-page")) => unknown) => async () => {
    await loadHost();
    await run(await import("./plugins-page"));
  };
  app.addCommand({ id: "plugins.show", title: "Plugins", run: page((m) => m.show(app)) });
  app.addCommand({ id: "plugins.create", title: "Create a plugin…", run: page((m) => m.create(app)) });
  app.addCommand({ id: "plugins.install_folder", title: "Install a plugin from a folder…", run: page((m) => m.installFolder(app)) });
  app.addCommand({ id: "plugins.install_git", title: "Install a plugin from a Git address…", run: page((m) => m.installGit(app)) });
}
