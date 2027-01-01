// GitPilot in a tab: the whole Git manager, on the repository of the open folder. Its page is
// built from the vendor/gitpilot submodule into dist/gitpilot (vite.config.ts) and shown in a
// frame. Its backend is a plugin of Dewim's (src-tauri/src/lib.rs), so it runs only in the app.

import "./gitpilot.css";
import { inTauri } from "./api";
import { h, type App, type View } from "./types";

const TITLE = "GitPilot";
/** GitPilot runs Git as it is, without Dewim's precautions for folders you haven't trusted. */
const WHY = "GitPilot runs Git here, and a repository's own settings can make Git run programs.";

/** What GitPilot's page offers the app it runs in (vendor/gitpilot/src/main.tsx and AppStore.tsx). */
interface Page extends Window {
  /** Ends GitPilot's file watches and listeners, before its frame goes. */
  gitpilotClose?: () => void;
  /** Shows a section of the repository: "history", "changes", "branches"… */
  gitpilotShow?: (section: string) => void;
}

interface GitPilotView {
  view: View;
  show(section: string | null): void;
  /** Another folder was opened. */
  reload(): void;
}

export function init(app: App): void {
  /** Set while the tab is open. */
  let tab: GitPilotView | null = null;

  async function open(section: string | null) {
    if (!inTauri) return app.toast("GitPilot runs only in the Dewim app.");
    if (!app.root()) return app.toast("Open a folder first.");
    if (!(await app.askTrust(WHY))) return;
    const fresh = !tab;
    app.openTab(TITLE, () => {
      tab = gitPilotView(app, section, () => (tab = null));
      return tab.view;
    });
    if (!fresh) tab?.show(section);
  }
  app.on("folder", () => tab?.reload());
  app.on("trust", () => tab?.reload());
  app.addCommand({ id: "gitpilot.open", title: "GitPilot: open", run: () => open(null) });
  app.addCommand({ id: "gitpilot.history", title: "GitPilot: show the history and branches", run: () => open("history") });
}

function gitPilotView(app: App, first: string | null, onClose: () => void): GitPilotView {
  const trust = h("button", { class: "primary" }, "Trust folder");
  trust.onclick = () => void app.askTrust(WHY);
  const waiting = h("div", { class: "gitpilot-wait" }, h("p", {}, "GitPilot starts once you trust this folder. ", WHY), trust);
  let frame: HTMLIFrameElement | null = null;
  const el = h("div", { class: "gitpilot" }, waiting);
  const page = () => frame?.contentWindow as Page | null | undefined;
  const themeNow = () => document.documentElement.dataset.theme ?? "dark";
  let theme = "";
  let shown = "";

  /** A new page for the open folder, or the question when it isn't trusted. */
  function load(section: string | null) {
    const root = app.root() ?? "";
    if (frame && shown === root && theme === themeNow() && app.trusted() && !section) return;
    page()?.gitpilotClose?.();
    frame?.remove();
    frame = null;
    shown = root;
    theme = themeNow();
    waiting.hidden = app.trusted();
    if (!app.trusted()) return;
    const query = new URLSearchParams({ embed: "", repo: root, theme });
    if (section) query.set("section", section);
    frame = h("iframe", { class: "gitpilot-frame", title: TITLE, src: `gitpilot/index.html?${query}` }) as HTMLIFrameElement;
    // The web view's own menu has a Reload entry, as in Dewim's page (main.ts).
    frame.addEventListener("load", (e) => (e.currentTarget as HTMLIFrameElement).contentWindow?.addEventListener("contextmenu", (m) => {
      if (!(m.target as Element).closest("input, textarea")) m.preventDefault();
    }));
    el.append(frame);
  }
  // GitPilot takes Dewim's theme when its page starts.
  const themes = new MutationObserver(() => themeNow() !== theme && load(null));
  themes.observe(document.documentElement, { attributeFilter: ["data-theme"] });
  load(first);

  return {
    view: {
      el,
      kind: TITLE,
      icon: "git",
      focus: () => frame?.contentWindow?.focus(),
      dispose() {
        themes.disconnect();
        page()?.gitpilotClose?.();
        onClose();
      },
    },
    show(section) {
      if (section) page()?.gitpilotShow?.(section);
    },
    reload: () => load(null),
  };
}
