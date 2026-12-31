// Writes latest.json, which installed copies of Dewim read to find an update
// (src-tauri/src/updates.rs), from the packages of a release and their .sig files.
//
//   node packaging/latest-json.mjs <folder> <owner/repo> <tag> <out-file>
//
// Each kind of install has its own entry: the Arch package is installed with pacman,
// the .deb and the AppImage by Tauri's updater. A copy installed some other way reads
// the plain "linux-x86_64" entry, only to say that there is a new version.
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";

const [folder, repo, tag, out] = process.argv.slice(2);
if (!folder || !repo || !tag || !out) {
  console.error("usage: node packaging/latest-json.mjs <folder> <owner/repo> <tag> <out-file>");
  process.exit(2);
}

const files = readdirSync(folder, { recursive: true }).map((f) => join(folder, f));
const signed = (ending) => {
  // Exactly one, so a package left over from another build can't be offered by mistake.
  const found = files.filter((f) => f.endsWith(ending));
  if (found.length !== 1) {
    console.error(`Expected one package ending in ${ending}, found ${found.length}.`);
    process.exit(1);
  }
  const [file] = found;
  if (!files.includes(`${file}.sig`)) {
    console.error(`${file} has no .sig beside it.`);
    process.exit(1);
  }
  const name = basename(file);
  return { signature: readFileSync(`${file}.sig`, "utf8").trim(), url: `https://github.com/${repo}/releases/download/${tag}/${encodeURIComponent(name)}` };
};

const arch = process.env.ARCH_NAME ?? "x86_64";
const appimage = signed("_amd64.AppImage");
const platforms = {
  [`linux-${arch}-pacman`]: signed(`-${arch}.pkg.tar.zst`),
  [`linux-${arch}-deb`]: signed("_amd64.deb"),
  [`linux-${arch}-appimage`]: appimage,
  [`linux-${arch}`]: appimage,
};
const version = tag.replace(/^v/, "");
const manifest = { version, notes: `Dewim ${version}: https://github.com/${repo}/releases/tag/${tag}`, pub_date: new Date().toISOString(), platforms };
writeFileSync(out, JSON.stringify(manifest, null, 2) + "\n");
console.log(`Wrote ${out}: ${Object.keys(platforms).join(", ")}`);
