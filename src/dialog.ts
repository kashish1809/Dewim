// Questions to the user. Tauri's dialog plugin replaces window.confirm with an
// async version whose result is always truthy, so Dewim uses its own.

import { h } from "./types";

function show<T>(message: string, body: HTMLElement | null, okLabel: string, result: () => T, cancelled: T): Promise<T> {
  return new Promise((resolve) => {
    const before = document.activeElement as HTMLElement | null;
    const dialog = h(
      "dialog",
      { class: "ask", "aria-label": message },
      h("form", { method: "dialog" },
        h("p", {}, message),
        body,
        h("footer", {},
          h("button", { type: "button", class: "flat", onclick: () => dialog.close("") }, "Cancel"),
          h("button", { class: "primary", value: "ok" }, okLabel))),
    );
    // Keep shortcuts and editor keys out of the dialog.
    dialog.addEventListener("keydown", (e) => {
      e.stopPropagation();
      if (e.key === "Enter" && e.ctrlKey) dialog.querySelector<HTMLElement>("button[value=ok]")!.click();
    });
    dialog.onclose = () => {
      dialog.remove();
      before?.focus();
      resolve(dialog.returnValue === "ok" ? result() : cancelled);
    };
    document.body.append(dialog);
    dialog.showModal();
    dialog.querySelector<HTMLElement>("input:not([type=radio]), input:checked, textarea, select, button[value=ok]")!.focus();
  });
}

/** Ask a yes/no question. */
export const ask = (message: string, okLabel = "OK") => show(message, null, okLabel, () => true, false);

/** Ask with fields of your own; null when cancelled. Ctrl+Enter answers too, for fields with several lines. */
export const askForm = <T>(message: string, fields: HTMLElement, okLabel: string, result: () => T) => show<T | null>(message, fields, okLabel, result, null);

/** Ask for a line of text; null when cancelled. */
export function askText(message: string, initial = "", okLabel = "OK"): Promise<string | null> {
  const input = h("input", { value: initial });
  input.select();
  return show<string | null>(message, input, okLabel, () => input.value.trim(), null);
}
