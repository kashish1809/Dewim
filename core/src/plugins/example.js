/// <reference path="./dewim-plugin.d.ts" />

// This file is the whole plugin. Save it and Dewim starts it again.
// Everything a plugin can do is in `dewim`: type "dewim." or read dewim-plugin.d.ts.
// What you print with console.log is in Plugins > Log.

console.log("Hello from", dewim.id);

// The command is also in plugin.json, so it is in the command palette before the plugin runs.
// The plugin itself starts when the command is used for the first time.
dewim.commands.register({ id: "hello" }, async () => {
  const selection = await dewim.editor.selection();
  if (!selection || !selection.text) {
    await dewim.ui.notify("Select some text in the editor, then run this again.");
    return;
  }
  const name = await dewim.ui.askText("Who says hello?", { value: "Dewim" });
  if (name === null) return; // cancelled

  // The version makes sure that nothing changed since we read the selection.
  await dewim.editor.setSelection(`${name} says hello to ${selection.text}`, selection.version);

  // Remember something for the next time.
  const times = ((await dewim.storage.get("times")) ?? 0) + 1;
  await dewim.storage.set("times", times);
  await dewim.status.set(`Said hello ${times} times`);
});

// More to try. The first needs "start": true in plugin.json, to run without a command:
//
// dewim.on("save", (file) => dewim.ui.notify(`Saved ${file.name}`));
//
// dewim.panel.show({ content: [
//   { type: "heading", text: "A panel" },
//   { type: "button", text: "Press me", run: () => dewim.ui.notify("Pressed") },
// ] });
