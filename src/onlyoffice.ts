// The ONLYOFFICE button: opens documents in the ONLYOFFICE desktop app.

import { call } from "./api";
import { appButton, railApp } from "./app-button";
import type { App } from "./types";

export const DOCUMENTS = /\.(docx?|xlsx?|pptx?|od[tsp]|rtf|csv)$/i;

let app: App;

async function openIn(path: string | null) {
  try {
    await call("onlyoffice.open", { path });
    app.status("Opening ONLYOFFICE…");
  } catch (err) {
    app.toast((err as Error).message, "error");
  }
}

export const onlyofficeButton = (path: () => string | null, label: string) =>
  appButton("onlyoffice", "Open in ONLYOFFICE", label, () => openIn(path()));

export function init(a: App) {
  app = a;
  const activeDocument = () => {
    const path = app.activePath();
    return path && DOCUMENTS.test(path) ? path : null;
  };
  railApp("onlyoffice", "ONLYOFFICE", "ONLYOFFICE", () => openIn(activeDocument()));
  app.addCommand({
    id: "onlyoffice.open",
    title: "Open in ONLYOFFICE",
    keys: "Ctrl+Alt+O",
    async run() {
      await app.save();
      await openIn(activeDocument());
    },
  });
}
