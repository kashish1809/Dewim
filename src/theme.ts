// Monaco colours that match styles.css.

import * as monaco from "monaco-editor";

const rules = (c: Record<string, string>) =>
  Object.entries({
    comment: c.comment,
    keyword: c.keyword,
    string: c.string,
    "string.escape": c.escape,
    number: c.number,
    regexp: c.escape,
    type: c.type,
    class: c.type,
    interface: c.type,
    enum: c.type,
    namespace: c.type,
    function: c.function,
    method: c.function,
    macro: c.function,
    tag: c.tag,
    "attribute.name": c.function,
    "attribute.value": c.string,
    parameter: c.parameter,
  }).map(([token, foreground]) => ({ token, foreground, ...(token === "comment" ? { fontStyle: "italic" } : {}) }));

export function defineThemes() {
  monaco.editor.defineTheme("dewim-dark", {
    base: "vs-dark",
    inherit: true,
    rules: rules({ comment: "737aa2", keyword: "bb9af7", string: "9ece6a", escape: "89ddff", number: "ff9e64", type: "2ac3de", function: "7aa2f7", tag: "f7768e", parameter: "e0af68" }),
    colors: {
      "editor.background": "#1a1b26",
      "editor.foreground": "#c0caf5",
      "editor.lineHighlightBackground": "#20222f",
      "editor.selectionBackground": "#33467c",
      "editorLineNumber.foreground": "#565f89",
      "editorLineNumber.activeForeground": "#a9b1d6",
      "editorCursor.foreground": "#c0caf5",
      "editorWidget.background": "#16161e",
      "editorWidget.border": "#2a2b3a",
      "editorSuggestWidget.selectedBackground": "#2b3252",
      "editorInlayHint.foreground": "#737aa2",
      "editorInlayHint.background": "#00000000",
      "input.background": "#1a1b26",
      focusBorder: "#7aa2f7",
    },
  });
  monaco.editor.defineTheme("dewim-light", {
    base: "vs",
    inherit: true,
    rules: rules({ comment: "5d6483", keyword: "7a3ec8", string: "3d7a1c", escape: "0b6e8a", number: "a8500b", type: "0b6e8a", function: "2f5fd0", tag: "c4314b", parameter: "8f5e00" }),
    colors: {
      "editor.foreground": "#2b3048",
      "editorWidget.background": "#f3f4f8",
      "editorWidget.border": "#d5d8e3",
      "editorInlayHint.background": "#00000000",
      focusBorder: "#2f5fd0",
    },
  });
}
