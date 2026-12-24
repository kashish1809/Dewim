// The ONLYOFFICE button: opens documents in the ONLYOFFICE desktop app.

import "./onlyoffice.css";
import { call } from "./api";
import { h, type App } from "./types";

export const DOCUMENTS = /\.(docx?|xlsx?|pptx?|od[tsp]|rtf|csv)$/i;

let app: App;
let found: Promise<string | null> | undefined;

/** The installed app's icon as an image, or null when there is none. */
async function icon(size: number): Promise<HTMLImageElement | null> {
  found ??= call<{ icon: string | null }>("onlyoffice.status").then((s) => s.icon, () => null);
  const src = await found;
  return src ? h("img", { src, alt: "", width: size, height: size }) : null;
}

async function openIn(path: string | null) {
  try {
    await call("onlyoffice.open", { path });
    app.status("Opening ONLYOFFICE…");
  } catch (err) {
    app.toast((err as Error).message, "error");
  }
}

/** A button with the installed app's icon; without one, just the name. */
export function onlyofficeButton(path: () => string | null, label: string): HTMLButtonElement {
  const button = h("button", { class: "oo-button", title: "Open in ONLYOFFICE", onclick: () => openIn(path()) }, label);
  icon(18).then((image) => image && button.prepend(image));
  return button;
}

export function init(a: App) {
  app = a;
  const document_ = () => {
    const path = app.activePath();
    return path && DOCUMENTS.test(path) ? path : null;
  };
  const name = "ONLYOFFICE";
  const button = h("button", { class: "flat oo-rail", title: name, "aria-label": name, onclick: () => openIn(document_()) });
  document.getElementById("rail")!.append(button);
  // The other rail buttons are icons too; the name is only for when there is none.
  icon(20).then((image) => {
    button.classList.toggle("oo-icon", !!image);
    button.append(image ?? name);
  });
  app.addCommand({
    id: "onlyoffice.open",
    title: "Open in ONLYOFFICE",
    keys: "Ctrl+Alt+O",
    async run() {
      await app.save();
      await openIn(document_());
    },
  });
}
