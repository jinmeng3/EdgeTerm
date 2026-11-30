import { cp, mkdir, readdir } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repositoryRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const bundleRoot = join(repositoryRoot, "src-tauri", "target", "release", "bundle");
const outputRoot = join(repositoryRoot, "dist");
const assetPrefix = /^EdgeTerm[_-]/;
const collected = [];

async function collectBundles(directory) {
  const entries = await readdir(directory, { withFileTypes: true });

  for (const entry of entries) {
    const source = join(directory, entry.name);
    if (assetPrefix.test(entry.name)) {
      await cp(source, join(outputRoot, entry.name), {
        force: true,
        recursive: entry.isDirectory(),
      });
      collected.push(entry.name);
    } else if (entry.isDirectory()) {
      await collectBundles(source);
    }
  }
}

await mkdir(outputRoot, { recursive: true });
await collectBundles(bundleRoot);

if (collected.length === 0) {
  throw new Error(`No EdgeTerm bundles found under ${bundleRoot}`);
}

console.log(`Collected ${collected.length} bundle item(s) into dist/:`);
for (const name of collected.sort()) {
  console.log(`- ${name}`);
}
