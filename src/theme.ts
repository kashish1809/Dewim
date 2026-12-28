// Monaco colours that match styles.css.

import type * as monaco from "monaco-editor";
import { M } from "./monaco";

/** Which colour each kind of token gets. A longer name wins over a shorter one. */
const TOKENS = {
  comment: "comment",
  keyword: "keyword operator.sql",
  string: "string attribute.value variable.source",
  escape: "string.escape string.link string.math regexp",
  number: "number constant attribute.value.number attribute.value.unit attribute.value.hex",
  type:
    "type namespace attribute.name keyword.type " +
    // Languages like C and Java call their own types keywords.
    "int char void float double long short bool boolean byte signed unsigned string object decimal auto wchar_t".replace(/\S+/g, "keyword.$&"),
  function: "function predefined",
  macro: "macro annotation metatag tag.python keyword.directive",
  tag: "tag",
  parameter: "parameter variable.shell variable.php variable.perl variable.scss variable.predefined",
  property: "property string.key variable.bibtex",
  operator: "operator delimiter",
};
type Colours = Record<keyof typeof TOKENS | "text", string>;

const DARK: Colours = {
  text: "d6d8d7", comment: "8b918e", keyword: "c792ea", string: "a5d67c", escape: "5ccfc4", number: "f5a262", type: "f2cc6b",
  function: "6cb6ff", macro: "f58ec0", tag: "f47c84", parameter: "e8b49a", property: "9fd3f0", operator: "9fb0bb",
};
const LIGHT: Colours = {
  text: "1b1d1c", comment: "686d6b", keyword: "8a2ec4", string: "25762b", escape: "0a7770", number: "b04a00", type: "876000",
  function: "1a5fc8", macro: "b5267c", tag: "c02c3a", parameter: "95481c", property: "1f6b92", operator: "52606a",
};

/** The theme's name, with or without colours for code. */
export const themeName = (light: boolean, colours: boolean) => `dewim-${light ? "light" : "dark"}${colours ? "" : "-plain"}`;

function define(light: boolean, c: Colours, colors: Record<string, string>) {
  const styles = [
    { token: "comment", foreground: c.comment, fontStyle: "italic" },
    { token: "emphasis", fontStyle: "italic" },
    { token: "strong", fontStyle: "bold" },
  ];
  const coloured = Object.entries(TOKENS).flatMap(([colour, names]) =>
    colour === "comment" ? [] : names.split(" ").map((token) => ({ token, foreground: c[colour as keyof Colours] })));
  for (const on of [true, false]) {
    const brackets = on ? [c.type, c.keyword, c.function] : [c.text];
    M.editor.defineTheme(themeName(light, on), {
      base: light ? "vs" : "vs-dark",
      inherit: false, // or Monaco's own colours for some languages would show through
      rules: on ? [...styles, ...coloured] : styles,
      colors: {
        "editor.foreground": `#${c.text}`,
        ...Object.fromEntries([1, 2, 3, 4, 5, 6].map((n) => [`editorBracketHighlight.foreground${n}`, `#${brackets[(n - 1) % brackets.length]}`])),
        ...colors,
      },
    });
  }
}

export function defineThemes() {
  define(false, DARK, {
    "editor.background": "#161616",
    "editor.lineHighlightBackground": "#1d1d1d",
    "editor.lineHighlightBorder": "#00000000",
    "editor.selectionBackground": "#3a3d3c",
    "editor.inactiveSelectionBackground": "#2a2c2b",
    "editor.selectionHighlightBackground": "#ffffff1c",
    "editor.wordHighlightBackground": "#2f3231",
    "editor.findMatchBackground": "#6b5328",
    "editor.findMatchHighlightBackground": "#4a3d2288",
    "editorLineNumber.foreground": "#565656",
    "editorLineNumber.activeForeground": "#b6b6b6",
    "editorIndentGuide.background1": "#262626",
    "editorIndentGuide.activeBackground1": "#454545",
    "editorCursor.foreground": "#ffffff",
    "editorWidget.background": "#1a1a1a",
    "editorWidget.border": "#333333",
    "editorHoverWidget.background": "#1a1a1a",
    "editorSuggestWidget.selectedBackground": "#2c2c2c",
    "editorSuggestWidget.highlightForeground": "#ffffff",
    "editorInlayHint.foreground": "#7a7a7a",
    "editorInlayHint.background": "#00000000",
    "editorGutter.background": "#161616",
    "minimap.background": "#161616",
    "scrollbarSlider.background": "#ffffff14",
    "scrollbarSlider.hoverBackground": "#ffffff26",
    "scrollbarSlider.activeBackground": "#ffffff33",
    "editorOverviewRuler.border": "#00000000",
    "input.background": "#161616",
    "input.border": "#333333",
    "list.hoverBackground": "#212121",
    "diffEditor.insertedTextBackground": "#80bda326",
    "diffEditor.removedTextBackground": "#e58e8426",
    "diffEditor.insertedLineBackground": "#80bda314",
    "diffEditor.removedLineBackground": "#e58e8414",
    focusBorder: "#8d8d8d",
  });
  define(true, LIGHT, {
    "editor.background": "#ffffff",
    "editor.lineHighlightBackground": "#f4f5f4",
    "editor.lineHighlightBorder": "#00000000",
    "editor.selectionBackground": "#d3dbd7",
    "editor.inactiveSelectionBackground": "#e4e9e6",
    "editor.selectionHighlightBackground": "#0000001a",
    "editorLineNumber.foreground": "#a3a8a6",
    "editorLineNumber.activeForeground": "#454948",
    "editorIndentGuide.background1": "#e7e9e8",
    "editorIndentGuide.activeBackground1": "#b9bebb",
    "editorCursor.foreground": "#111111",
    "editorWidget.background": "#ffffff",
    "editorWidget.border": "#cbcecc",
    "editorInlayHint.foreground": "#727775",
    "editorInlayHint.background": "#00000000",
    "scrollbarSlider.background": "#0000001a",
    focusBorder: "#686d6b",
  });
}
