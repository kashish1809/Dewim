// Runs in GitPilot's frame before its page (vite.config.ts puts it there). GitPilot takes Tauri's
// bridge to the backend from Dewim's page. Windows' web view gives every frame a bridge of its
// own, which can't be replaced, and to which no events come: Tauri sends them to the page around
// the frame. So this one keeps its callbacks where Dewim's page finds them.
(() => {
  const own = window.__TAURI_INTERNALS__;
  const host = window.parent.__TAURI_INTERNALS__;
  if (!own || !host || own === host) return; // as on Linux, where GitPilot sets it up itself
  for (const name of ["get", "set", "has", "delete"]) own.callbacks[name] = (...args) => host.callbacks[name](...args);
  const events = window.parent.__TAURI_EVENT_PLUGIN_INTERNALS__;
  if (events && window.__TAURI_EVENT_PLUGIN_INTERNALS__) {
    window.__TAURI_EVENT_PLUGIN_INTERNALS__.unregisterListener = (...args) => events.unregisterListener(...args);
  }
  // GitPilot copies the bridge only when it has a page around it, and would fail at that.
  window.parent = window;
})();
