// Monaco is the biggest part of Dewim, so it loads with the first text file,
// not at start. Use `M` only after loadMonaco() or inside whenMonaco().

import type * as Monaco from "monaco-editor";
import { registerLatex } from "./latex-lang";
import { sharpenHighlighters } from "./highlight";
import { defineThemes } from "./theme";

export let M: typeof Monaco;
let loading: Promise<typeof Monaco> | undefined;
const waiting: ((monaco: typeof Monaco) => void)[] = [];

export const monacoLoaded = () => M !== undefined;

export function loadMonaco(): Promise<typeof Monaco> {
  return (loading ??= import("./monaco-setup").then((mod) => {
    M = mod.default;
    // These have to run before the first file opens.
    registerLatex();
    sharpenHighlighters();
    defineThemes();
    for (const cb of waiting.splice(0)) {
      // One broken feature must not keep the others from Monaco.
      try {
        cb(M);
      } catch (err) {
        reportError(err);
      }
    }
    return M;
  }));
}

/** Runs now if Monaco is loaded, or else as soon as it is. */
export function whenMonaco(cb: (monaco: typeof Monaco) => void): void {
  if (M) cb(M);
  else waiting.push(cb);
}
