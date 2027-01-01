// Installs Dewim with its Windows installer, checks the `dewim` command, the PATH and
// `dewim mcp`, and removes it again. It changes your PATH for a while, so it runs only on a
// machine that is thrown away afterwards, such as GitHub's.
//   CI=1 node packaging/test-windows.mjs [the setup.exe]
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

if (process.platform !== "win32" || !process.env.CI) {
  console.error("This installs and removes Dewim on Windows. Run it only on a test machine, with CI=1.");
  process.exit(2);
}
const { version } = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8"));
const built = "src-tauri/target/release/bundle/nsis";
const setup = resolve(process.argv[2] ?? join(built, readdirSync(built).find((f) => f.endsWith(`_${version}_x64-setup.exe`)) ?? "missing"));
const folder = join(process.env.LOCALAPPDATA, "Dewim");
const program = join(folder, "dewim.exe");

const powershell = (script, env = {}) =>
  execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", script], { encoding: "utf8", env: { ...process.env, ...env } }).trim();
/** The user's PATH as it is in the registry, with names such as %USERPROFILE% left as they are, and its type. */
const readPath = () => JSON.parse(powershell(`$k = Get-Item HKCU:\\Environment
  $there = $k.GetValueNames() -contains 'Path'
  ConvertTo-Json @{ text = [string]$k.GetValue('Path', '', 'DoNotExpandEnvironmentNames'); kind = $(if ($there) { [string]$k.GetValueKind('Path') } else { '' }) }`));
const writePath = (text, kind) => powershell("New-ItemProperty HKCU:\\Environment -Name Path -Value $env:NEW_PATH -PropertyType $env:NEW_KIND -Force | Out-Null", { NEW_PATH: text, NEW_KIND: kind });

let failed = 0;
function check(name, run) {
  try {
    run();
    console.log(`ok    ${name}`);
  } catch (err) {
    failed++;
    console.log(`::error title=${name}::${String(err.message ?? err).replace(/\n/g, " | ")}`);
  }
}
function same(what, is, wanted) {
  if (is !== wanted) throw new Error(`${what} is ${JSON.stringify(is)}, not ${JSON.stringify(wanted)}`);
}
/** Runs an installer and waits for it. `_?=` keeps the uninstaller from moving to another folder and returning at once. */
function run(file, args) {
  const r = spawnSync(file, args, { stdio: "inherit", windowsVerbatimArguments: true, timeout: 300_000 });
  if (r.status !== 0) throw new Error(`${file} ended with ${r.status ?? r.signal ?? r.error}`);
}

const before = readPath();
// Longer than the 1,024 characters that the installer's own language could hold.
const long = ["%USERPROFILE%\\first", ...Array.from({ length: 80 }, (_, i) => `C:\\some folder\\number ${i}`), before.text].filter(Boolean).join(";");
writePath(long, "ExpandString");

check("It installs for this user, without an administrator", () => {
  run(setup, ["/S"]);
  for (const name of ["dewim.exe", "uninstall.exe", "LICENSE.txt", "GitPilot-LICENSE.txt"]) {
    if (!existsSync(join(folder, name))) throw new Error(`there is no ${name} in ${folder}`);
  }
});
check("Its folder is at the end of a long PATH, and the rest is as it was", () => {
  const { text, kind } = readPath();
  same("the PATH", text, `${long}${long.endsWith(";") ? "" : ";"}${folder}`);
  same("its type", kind, "ExpandString");
});
check("The dewim command works", () => {
  const env = { ...process.env, PATH: `${folder};${process.env.PATH}`, Path: undefined };
  const r = spawnSync("dewim", ["--version"], { encoding: "utf8", env, timeout: 30_000 });
  same("the version", r.stdout?.trim(), `dewim ${version}`);
});
check("dewim mcp answers", () => {
  const notes = mkdtempSync(join(tmpdir(), "dewim-notes-"));
  writeFileSync(join(notes, "a.md"), "# A\n");
  const hello = { jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "test", version: "1" } } };
  const r = spawnSync(program, ["mcp", notes], { input: `${JSON.stringify(hello)}\n`, encoding: "utf8", timeout: 30_000 });
  const answer = JSON.parse(r.stdout.split("\n")[0] || "null");
  if (!answer?.result?.serverInfo) throw new Error(`it said ${r.stdout} ${r.stderr}`);
});
check("Installing it again adds nothing to the PATH", () => {
  run(setup, ["/S"]);
  same("the PATH", readPath().text, `${long}${long.endsWith(";") ? "" : ";"}${folder}`);
});
check("Removing it takes the program and its folder in the PATH away", () => {
  run(join(folder, "uninstall.exe"), ["/S", `_?=${folder}`]);
  if (existsSync(program)) throw new Error("dewim.exe is still there");
  // An entry that was empty before, as after a last semicolon, may be filled and then gone.
  same("the PATH", readPath().text, long.replace(/;$/, ""));
});

if (before.kind) writePath(before.text, before.kind);
else powershell("Remove-ItemProperty HKCU:\\Environment -Name Path");
process.exit(failed ? 1 : 0);
