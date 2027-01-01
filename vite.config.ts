import { execFileSync } from "node:child_process";
import { copyFileSync, cpSync, createReadStream, existsSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { extname, join, resolve, sep } from "node:path";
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

/**
 * GitPilot's page for its tab (src/gitpilot.ts): built from the vendor/gitpilot submodule, served
 * as /gitpilot/ while developing, and copied there with its licence when building.
 */
function gitpilotPage(): Plugin {
  const repo = join(import.meta.dirname, "vendor/gitpilot");
  const built = join(repo, "dist-embed");
  const types: Record<string, string> = {
    ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".json": "application/json",
    ".svg": "image/svg+xml", ".png": "image/png", ".ico": "image/x-icon", ".woff": "font/woff", ".woff2": "font/woff2",
  };
  const bridge = join(import.meta.dirname, "src/gitpilot-bridge.js");
  /** GitPilot's page, with Dewim's script before its own. */
  const page = () => {
    const html = readFileSync(join(built, "index.html"), "utf8");
    const at = html.indexOf("<script");
    if (at < 0) throw new Error("GitPilot's page has no script to put Dewim's before");
    return `${html.slice(0, at)}<script src="./dewim-bridge.js"></script>\n    ${html.slice(at)}`;
  };
  let out = "";
  let building = false;
  function build() {
    if (!existsSync(join(repo, "package.json"))) throw new Error("vendor/gitpilot is missing: run git submodule update --init");
    // Vite's NODE_ENV=production would make npm leave out the tools GitPilot is built with.
    const env = { ...process.env };
    delete env.NODE_ENV;
    // On Windows npm is a script, which Node starts only through a shell. The arguments are all written here.
    const run = (...args: string[]) => execFileSync("npm", args, { cwd: repo, stdio: "inherit", env, shell: process.platform === "win32" });
    // npm writes this last, once everything is installed.
    if (!existsSync(join(repo, "node_modules/.package-lock.json"))) run("ci", "--include=dev", "--no-audit", "--no-fund");
    run("run", "--silent", "build:embed");
  }
  return {
    name: "gitpilot-page",
    configResolved(config) {
      out = resolve(config.root, config.build.outDir, "gitpilot");
      building = config.command === "build";
    },
    buildStart() {
      if (building) build();
    },
    configureServer(server) {
      if (!existsSync(join(built, "index.html"))) build();
      server.middlewares.use("/gitpilot", (req, res) => {
        const path = decodeURIComponent((req.url ?? "/").split("?")[0]);
        if (path === "/" || path === "/index.html") {
          res.setHeader("Content-Type", "text/html");
          return void res.end(page());
        }
        if (path === "/dewim-bridge.js") {
          res.setHeader("Content-Type", "text/javascript");
          return void createReadStream(bridge).pipe(res);
        }
        const file = join(built, path);
        if (!file.startsWith(built + sep) || !existsSync(file) || !statSync(file).isFile()) {
          res.statusCode = 404;
          return void res.end();
        }
        res.setHeader("Content-Type", types[extname(file)] ?? "application/octet-stream");
        createReadStream(file).pipe(res);
      });
    },
    writeBundle() {
      cpSync(built, out, { recursive: true });
      copyFileSync(join(repo, "LICENSE"), join(out, "LICENSE"));
      copyFileSync(bridge, join(out, "dewim-bridge.js"));
      writeFileSync(join(out, "index.html"), page());
    },
  };
}

// Settings recommended by Tauri: fixed port, and don't watch the Rust side.
export default defineConfig({
  plugins: [pdfjsFiles(), gitpilotPage()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**", "**/vendor/**"] },
  },
});
