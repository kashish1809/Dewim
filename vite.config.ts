import { defineConfig } from "vite";

// Settings recommended by Tauri: fixed port, and don't watch the Rust side.
export default defineConfig({
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**"] },
  },
});
