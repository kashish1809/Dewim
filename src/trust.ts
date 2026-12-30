// The question whether to trust a folder, asked when one opens. Language
// servers and coding agents can run code from the folder they work in, so
// they wait for a yes. Until then the folder is in restricted mode.

import { giveBack } from "./dialog";
import { icon, type IconName } from "./icons";
import { h } from "./types";

export interface Answer {
  trust: boolean;
  /** Trust the folder above too, and so every folder in it. */
  parent: boolean;
}

const dirname = (path: string) => path.replace(/\/[^/]*\/?$/, "") || "/";
const basename = (path: string) => path.replace(/\/$/, "").split("/").pop() || path;

/** A long path with its middle left out: /home/me/…/work/project */
function shorten(path: string, max = 46): string {
  if (path.length <= max) return path;
  const parts = path.split("/");
  for (let keep = parts.length - 2; keep > 1; keep--) {
    const short = [...parts.slice(0, 3), "…", ...parts.slice(-keep)].join("/");
    if (short.length <= max) return short;
  }
  return `…/${parts.slice(-2).join("/")}`;
}

/** Ask whether to trust `root`. `why` says what is waiting for the answer. `host` is the computer it is on, if not this one. */
export function askTrust(root: string, why?: string, host?: string): Promise<Answer> {
  return new Promise((resolve) => {
    const before = document.activeElement as HTMLElement | null;
    const parent = dirname(root);
    // Only offer the folder above when it is a project folder, not / or a home folder.
    const parentBox = parent.split("/").filter(Boolean).length >= 3
      ? h("input", { type: "checkbox", id: "trust-parent" })
      : null;
    const item = (name: IconName, text: string) => h("li", {}, icon(name, 14), h("span", {}, text));

    const dialog = h("dialog", { class: "trust", "aria-labelledby": "trust-title", "aria-describedby": "trust-lead" },
      h("form", { method: "dialog" },
        h("div", { class: "trust-badge", "aria-hidden": "true" }, icon("shield", 22)),
        h("h2", { id: "trust-title" }, "Do you trust this folder?"),
        h("p", { id: "trust-lead", class: "trust-lead" },
          `${host ? "Its own commands and Git" : "Language servers, coding agents and Git"} can run code from a folder, such as its build scripts and Git hooks. Trust only folders whose code you know.`),
        h("div", { class: "trust-folder", title: root },
          icon(host ? "server" : "folder", 18),
          h("div", {}, h("strong", {}, basename(root)), h("small", {}, host ? `On ${host}: ${shorten(root)}` : shorten(root)))),
        why ? h("p", { class: "trust-why" }, why) : null,
        h("div", { class: "trust-modes" },
          h("section", { class: "trust-mode yes" },
            h("h3", {}, "Trusted"),
            h("ul", {},
              ...(host ? [] : [item("check", "Completions, errors and go to definition")]),
              item("check", host ? "The project's own commands" : "Tests and the project's own commands"),
              item("check", host ? "Git hooks" : "Coding agents in T3 Code"))),
          h("section", { class: "trust-mode no" },
            h("h3", {}, "Restricted"),
            h("ul", {},
              item("check", host ? "Reading, editing and running" : "Reading, editing, running and debugging"),
              item("minus", host ? "No project commands or Git hooks" : "No language servers, agents or Git hooks")))),
        parentBox
          ? h("label", { class: "trust-parent", for: "trust-parent" }, parentBox,
            h("span", {}, "Also trust every folder in ", h("strong", { title: parent }, basename(parent))))
          : null,
        h("footer", {},
          h("button", { class: "flat", value: "no" }, "Not now"),
          h("button", { class: "primary", value: "yes" }, "Trust folder")),
      ),
    );
    // Keep shortcuts and editor keys out of the dialog.
    dialog.addEventListener("keydown", (e) => e.stopPropagation());
    // A click on the dimmed page around it means "not now".
    dialog.addEventListener("click", (e) => {
      if (e.target === dialog) dialog.close("no");
    });
    dialog.onclose = () => {
      dialog.remove();
      giveBack(before);
      resolve({ trust: dialog.returnValue === "yes", parent: dialog.returnValue === "yes" && !!parentBox?.checked });
    };
    document.body.append(dialog);
    dialog.showModal();
    dialog.querySelector<HTMLElement>("button[value=yes]")!.focus();
  });
}
