/// <reference path="../../../docs/dewim-plugin.d.ts" />

const WAYS = {
  "A to Z": (lines, compare) => lines.sort(compare),
  "Z to A": (lines, compare) => lines.sort((a, b) => compare(b, a)),
  "Shortest first": (lines, compare) => lines.sort((a, b) => a.length - b.length || compare(a, b)),
  "A to Z, each line once": (lines, compare) => lines.sort(compare).filter((l, i, all) => i === 0 || compare(all[i - 1], l) !== 0),
};

async function sort(way) {
  const selection = await dewim.editor.selection();
  const doc = await dewim.editor.document();
  if (!selection || !doc) return dewim.ui.notify("Open a text file first.");
  if (selection.version !== doc.version) return dewim.ui.notify("The text changed just now. Try again.");

  const lines = doc.text.split("\n");
  // Whole lines, however the selection starts and ends. One that ends before a line's first character leaves that line out.
  let from = selection.line - 1;
  let to = selection.endLine - (selection.endCol === 1 && selection.endLine > selection.line ? 1 : 0);
  if (!selection.text) {
    from = 0;
    to = lines.length - (lines.at(-1) === "" ? 1 : 0); // a final newline stays at the end
  }
  // Numbers by their value: "file 2" before "file 10".
  const { compare } = new Intl.Collator("en", { numeric: true, sensitivity: (await dewim.settings.get("case")) ? "variant" : "accent" });
  const sorted = WAYS[way](lines.slice(from, to), compare);
  const text = [...lines.slice(0, from), ...sorted, ...lines.slice(to)].join("\n");
  if (text !== doc.text) await dewim.editor.setText(text, doc.version);
}

dewim.commands.register({ id: "sort" }, () => sort("A to Z"));
dewim.commands.register({ id: "sort-as" }, async () => {
  const names = Object.keys(WAYS);
  const choice = await dewim.ui.pick("Sort the lines by", names);
  if (choice !== null) await sort(names[choice]);
});
