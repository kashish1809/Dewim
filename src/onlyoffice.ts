// The ONLYOFFICE button: opens documents in the ONLYOFFICE desktop app.

import "./onlyoffice.css";
import { call } from "./api";
import { h, type App } from "./types";

export const DOCUMENTS = /\.(docx?|xlsx?|pptx?|od[tsp]|rtf|csv)$/i;

let app: App;
let icon: Promise<string | null> | undefined;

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
  icon ??= call<{ icon: string | null }>("onlyoffice.status").then((s) => s.icon, () => null);
  icon.then((src) => {
    if (src) button.prepend(h("img", { src, alt: "", width: 18, height: 18 }));
  });
  return button;
}

export function init(a: App) {
  app = a;
  const document_ = () => {
    const path = app.activePath();
    return path && DOCUMENTS.test(path) ? path : null;
  };
  const button = onlyofficeButton(document_, "ONLYOFFICE");
  button.classList.add("flat", "oo-rail");
  document.getElementById("rail")!.append(button);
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
