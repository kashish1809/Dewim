// Office documents: ONLYOFFICE in an iframe when the document server runs,
// otherwise a read-only PDF view.

import "./office.css";
import { call, on } from "./api";
import { onlyofficeButton } from "./onlyoffice";
import { createPdfView } from "./pdf";
import { h, type App, type View } from "./types";
import { whenChanged } from "./watch";

interface Status {
  docker: "ok" | "missing" | "denied" | "stopped" | "error";
  /** How to fix Docker, when it isn't "ok". */
  hint: string;
  image: boolean;
  container: "missing" | "stopped" | "running";
  ready: boolean;
  libreoffice: boolean;
}

const OFFICE = /\.(docx|xlsx|pptx|odt|ods|odp|doc|xls|ppt|rtf)$/i;
const baseName = (path: string) => path.slice(path.lastIndexOf("/") + 1);
const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

export function init(app: App): void {
  app.addViewer((path) => OFFICE.test(path), (path) => createOfficeView(app, path, true));

  app.addCommand({
    id: "office.start",
    title: "Office: start the document server (experimental)",
    run: async () => {
      try {
        const s = await call<Status>("office.status");
        if (s.docker !== "ok") return app.toast(s.hint, "error");
        if (!s.image) return app.toast("Open an office document and choose “Edit inside Dewim” first.");
        app.toast("Starting the document server…");
        await call("office.start");
        app.toast("The document server is ready.");
      } catch (err) {
        app.toast(message(err), "error");
      }
    },
  });
  app.addCommand({
    id: "office.stop",
    title: "Office: stop the document server",
    run: async () => {
      try {
        await call("office.stop");
        app.toast("The document server has stopped.");
      } catch (err) {
        app.toast(message(err), "error");
      }
    },
  });
  // CSV files open as text; this shows one as a sheet, on request only.
  app.addCommand({
    id: "office.csv",
    title: "Office: open this CSV as a spreadsheet",
    run: async () => {
      const path = app.activePath();
      if (!path || !/\.csv$/i.test(path)) return app.toast("Open a CSV file first.");
      const view = await createOfficeView(app, path, false);
      app.setPreview(baseName(path), view.el, () => view.dispose?.());
    },
  });
}

/** `asks`: closing asks about unsaved changes first, so closing means "don't save". */
async function createOfficeView(app: App, path: string, asks: boolean): Promise<View> {
  const text = h("span", { class: "office-text", role: "status" });
  const actions = h("span");
  const bar = h("div", { class: "bar office-bar" }, text, actions);
  const body = h("div", { class: "office-body" });
  const el = h("div", { class: "office" }, bar, body);

  let frame: HTMLIFrameElement | null = null;
  let origin = "";
  /** The path without symbolic links, as events name it. */
  let realPath = path;
  let pdf: (View & { reload(): Promise<void> }) | null = null;
  let dirty = false;
  /** Whether the document has loaded in the editor. */
  let ready = false;
  /** Counts the editor's reports of new changes, to notice typing during a save. */
  let edits = 0;
  /** The editor holds changes the document server doesn't have. Alone in a
   *  document, it sends them only every ten minutes or on Ctrl+S inside it. */
  let unsent = false;
  /** The file was written after Ctrl+S in the editor, and what it holds is still to be confirmed. */
  let written = false;
  let busy = false;
  let closed = false;

  const say = (msg: string, error = false) => {
    text.textContent = msg;
    text.classList.toggle("office-error", error);
    bar.hidden = false;
  };
  const setDirty = (value: boolean) => {
    if (dirty === value) return;
    dirty = value;
    view.onChange?.();
  };

  const view: View = {
    el,
    kind: "Office",
    isDirty: () => dirty,
    save: async () => {
      if (!frame || !ready) return;
      for (let i = 0; unsent && i < 15; i++) await new Promise((r) => setTimeout(r, 200));
      if (unsent) throw new Error("the latest changes are still in the editor. Click in the document and press Ctrl+S there.");
      const before = edits;
      await call("office.save", { path });
      if (edits === before) setDirty(false);
    },
    focus: () => (frame ? frame.focus() : pdf?.focus?.()),
    dispose: () => {
      closed = true;
      unwatch();
      if (asks && dirty) void call("office.discard", { path }).catch(() => {});
      window.removeEventListener("message", onMessage);
      off.forEach((f) => f());
      pdf?.dispose?.();
      el.remove();
    },
  };

  // After Ctrl+S in the editor, more may have been typed before the file was
  // written. Asking for a save again tells: usually there is nothing new.
  const confirmSaved = () => {
    written = false;
    view.save!().catch((err) => say(`Not saved: ${message(err)}`, true));
  };

  // Only messages from our own page in our own frame count.
  const onMessage = (e: MessageEvent) => {
    if (!frame || e.source !== frame.contentWindow || e.origin !== origin) return;
    const m = e.data;
    if (m?.source !== "dewim-office") return;
    if (m.type === "ready") ready = true;
    else if (m.type === "dirty") {
      // "false" only means the changes reached the document server, not the
      // file, so the dirty mark stays until the file is written.
      unsent = m.value === true;
      if (unsent) {
        edits++;
        setDirty(true);
      } else if (written) confirmSaved();
    } else if (m.type === "error") {
      say(`The editor reported: ${m.value}. If it can't download the file, a firewall may block Docker. With ufw, run: sudo ufw allow in on docker0`, true);
    }
  };
  window.addEventListener("message", onMessage);

  const off = [
    on<{ path: string; copy: string | null; by: "button" | "command" | "close" }>("office-saved", (p) => {
      if (p.path !== realPath) return;
      // For "command", view.save is waiting and decides.
      if (p.by === "button") {
        // This report can overtake the editor's message that its changes are sent.
        written = true;
        if (!unsent) confirmSaved();
      }
      if (p.by === "close" && !unsent) setDirty(false);
      if (p.copy) say(`Saved as ${baseName(p.copy)}. The original was kept, because its format can't be written or another program changed it.`);
    }),
    on<{ path: string; message: string }>("office-error", (p) => {
      if (p.path !== realPath) return;
      say(`Not saved: ${p.message}`, true);
      if (frame) setDirty(true);
    }),
    on<{ line: string }>("office-progress", (p) => {
      if (busy) say(p.line);
    }),
  ];

  async function showEditor() {
    const opened = await call<{ url: string; path: string }>("office.open", { path });
    if (closed) return;
    const { url } = opened;
    realPath = opened.path;
    pdf?.dispose?.();
    pdf = null;
    origin = new URL(url).origin;
    frame = h("iframe", { class: "office-frame", src: url, title: baseName(path), allow: "clipboard-read; clipboard-write; fullscreen" });
    body.replaceChildren(frame);
    actions.replaceChildren();
    bar.hidden = true;
    view.kind = "Office (experimental editor)";
    view.onChange?.();
  }

  let shown: number | null = null;
  let refresh = async () => {};
  const unwatch = whenChanged(path, () => refresh());

  async function showPreview(status: Status) {
    say("Read-only view");
    actions.replaceChildren(
      onlyofficeButton(() => path, "Open in ONLYOFFICE"),
      h("button", { class: "flat", onclick: () => setUp() }, "Edit inside Dewim (experimental)"),
    );
    const mtime = () => call<number | null>("files.mtime", { path }).catch(() => null);
    shown = await mtime();
    refresh = async () => {
      // Saved in ONLYOFFICE or elsewhere: show the new version.
      const now = await mtime();
      if (closed || frame || busy || now === null || now === shown) return;
      await showPreview(status);
    };
    view.kind = "Office (read-only)";
    try {
      const out = await call<{ pdf: string }>("office.preview", { path });
      const made = await createPdfView(out.pdf);
      // Editing may have started, or the tab closed, in the meantime.
      if (closed || frame) return made.dispose?.();
      pdf?.dispose?.();
      pdf = made;
      body.replaceChildren(made.el);
    } catch (err) {
      if (!frame) body.replaceChildren(h("div", { class: "office-note" }, message(err)));
    }
  }

  async function setUp() {
    const s = await call<Status>("office.status").catch((err) => say(message(err), true));
    if (!s) return;
    if (s.docker !== "ok") {
      say(s.hint, true);
      actions.replaceChildren(h("button", { onclick: () => setUp() }, "Check again"));
      return;
    }
    if (s.image) return install(false);
    say("Editing inside Dewim is experimental, so keep a copy of important files. It uses ONLYOFFICE Document Server, which runs in Docker on this computer only. The download is 2 to 4 GB and happens once.");
    actions.replaceChildren(h("button", { onclick: () => install(true) }, "Download and start"));
  }

  async function install(download: boolean) {
    busy = true;
    try {
      if (download) {
        say("Downloading…");
        actions.replaceChildren(h("button", { onclick: () => call("office.cancel_pull") }, "Cancel"));
        await call("office.pull");
      }
      actions.replaceChildren();
      say("Starting the document server…");
      await call("office.start");
      busy = false;
      await showEditor();
    } catch (err) {
      say(message(err), true);
      actions.replaceChildren(h("button", { onclick: () => setUp() }, "Try again"));
    } finally {
      busy = false;
    }
  }

  const status = await call<Status>("office.status");
  if (status.ready) {
    try {
      await showEditor();
      return view;
    } catch (err) {
      app.toast(message(err), "error");
    }
  }
  body.replaceChildren(h("div", { class: "office-note" }, "Preparing a preview…"));
  void showPreview(status);
  return view;
}
