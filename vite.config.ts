import { cpSync, createReadStream, existsSync } from "node:fs";
import { join, resolve } from "node:path";
import { defineConfig, type Plugin } from "vite";

/** Serve and copy the files PDF.js loads by itself (character maps, fonts, decoders) as /pdfjs/. */
function pdfjsFiles(): Plugin {
  const from = join(import.meta.dirname, "node_modules/pdfjs-dist");
  const dirs = ["cmaps", "standard_fonts", "wasm", "iccs"];
  let out = "";
  return {
    name: "pdfjs-files",
    configResolved(config) {
      out = resolve(config.root, config.build.outDir, "pdfjs");
    },
    configureServer(server) {
      server.middlewares.use("/pdfjs", (req, res) => {
        const name = /^\/([a-z_]+)\/(\w[\w.-]*)(?:\?.*)?$/.exec(req.url ?? "");
        const file = name && dirs.includes(name[1]) ? join(from, name[1], name[2]) : "";
        if (!file || !existsSync(file)) {
          res.statusCode = 404;
          return void res.end();
        }
        const type = file.endsWith(".wasm") ? "application/wasm" : file.endsWith(".js") ? "text/javascript" : "application/octet-stream";
        res.setHeader("Content-Type", type);
        createReadStream(file).pipe(res);
      });
    },
    writeBundle() {
      for (const dir of dirs) {
        if (existsSync(join(from, dir))) cpSync(join(from, dir), join(out, dir), { recursive: true });
      }
    },
  };
}

// Settings recommended by Tauri: fixed port, and don't watch the Rust side.
export default defineConfig({
  plugins: [pdfjsFiles()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**"] },
  },
});
