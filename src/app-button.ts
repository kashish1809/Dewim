// Buttons for other desktop apps, with the installed app's own icon.

import "./app-button.css";
import { call } from "./api";
import { icon, type IconName } from "./icons";
import { h } from "./types";

const icons = new Map<string, Promise<string | null>>();

/** The app's icon as an image, or null when it has none. `module` is its backend module. */
async function appIcon(module: string, size: number): Promise<HTMLImageElement | null> {
  if (!icons.has(module)) {
    icons.set(module, call<{ icon: string | null }>(`${module}.status`).then((s) => s.icon, () => null));
  }
  const src = await icons.get(module);
  if (!src) icons.delete(module); // It may get installed while Dewim is open.
  return src ? h("img", { src, alt: "", width: size, height: size }) : null;
}

/** A button with the app's icon and a label. */
export function appButton(module: string, title: string, label: string, run: () => void): HTMLButtonElement {
  const button = h("button", { class: "app-button", title, onclick: run }, label);
  appIcon(module, 18).then((image) => image && button.prepend(image));
  return button;
}

/**
 * A button at the bottom of the side rail: the app's icon, or a line icon until it is installed.
 * Returns a function that looks for the icon again.
 */
export function railApp(module: string, title: string, fallback: IconName, run: () => void) {
  const button = h("button", { class: "icon-button rail-app", title, "aria-label": title, onclick: run }, icon(fallback, 19));
  document.getElementById("rail-apps")!.append(button);
  const show = async () => {
    if (button.querySelector("img")) return;
    const image = await appIcon(module, 22);
    if (!image) return;
    button.replaceChildren(image);
    window.removeEventListener("focus", show);
  };
  // Until it has a logo, look again whenever someone comes back to Dewim.
  window.addEventListener("focus", show);
  show();
  return show;
}
