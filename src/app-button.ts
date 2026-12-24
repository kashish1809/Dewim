// Buttons for other desktop apps, with the installed app's own icon.

import "./app-button.css";
import { call } from "./api";
import { h } from "./types";

const icons = new Map<string, Promise<string | null>>();

/** The app's icon as an image, or null when it has none. `module` is its backend module. */
async function icon(module: string, size: number): Promise<HTMLImageElement | null> {
  if (!icons.has(module)) {
    icons.set(module, call<{ icon: string | null }>(`${module}.status`).then((s) => s.icon, () => null));
  }
  const src = await icons.get(module);
  return src ? h("img", { src, alt: "", width: size, height: size }) : null;
}

/** A button with the app's icon and a label. */
export function appButton(module: string, title: string, label: string, run: () => void): HTMLButtonElement {
  const button = h("button", { class: "app-button", title, onclick: run }, label);
  icon(module, 18).then((image) => image && button.prepend(image));
  return button;
}

/** A button at the bottom of the side rail: the icon, or the name when there is none. */
export function railApp(module: string, name: string, title: string, run: () => void) {
  const button = h("button", { class: "flat rail-app", title, "aria-label": title, onclick: run });
  document.getElementById("rail-apps")!.append(button);
  icon(module, 20).then((image) => {
    button.classList.toggle("rail-name", !image);
    button.append(image ?? name);
  });
}
