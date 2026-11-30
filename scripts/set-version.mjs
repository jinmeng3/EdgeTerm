import {
  closeSync,
  openSync,
  readFileSync,
  renameSync,
  statSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { randomUUID } from "node:crypto";

const semverPattern = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;

function parseTomlPackageVersion(content, packageName = null) {
  const lines = content.match(/[^\n]*\n|[^\n]+$/g) ?? [];
  let section;
  const matches = [];
  const finishSection = () => {
    if (section && section.version && (packageName === null || section.name === packageName)) {
      const { index, match } = section.version;
      matches.push({
        value: match[2],
        replace(version) {
          lines[index] = `${match[1]}${version}${match[3]}${match[4] ?? ""}`;
        },
      });
    }
  };

  for (const [index, line] of lines.entries()) {
    const trimmed = line.trim();
    if (trimmed.startsWith("[")) {
      finishSection();
      section = trimmed === "[package]" || trimmed === "[[package]]" ? {} : undefined;
      continue;
    }
    if (!section) continue;

    const nameMatch = line.match(/^name\s*=\s*"([^"]+)"\s*(?:#.*)?(?:\r?\n)?$/);
    if (nameMatch) section.name = nameMatch[1];

    const versionMatch = line.match(/^(\s*version\s*=\s*")([^"]+)("\s*(?:#.*)?)(\r?\n)?$/);
    if (versionMatch) section.version = { index, match: versionMatch };
  }
  finishSection();

  return { matches, content: () => lines.join("") };
}

function requireSingleVersion(matches, label) {
  if (matches.length !== 1) {
    throw new Error(`Expected exactly one ${label} version, found ${matches.length}`);
  }
  return matches[0];
}

function stageAndReplace(files) {
  const staged = [];
  const backups = [];
  const installed = [];

  try {
    for (const file of files) {
      const suffix = `${process.pid}.${randomUUID()}`;
      const temporaryPath = join(dirname(file.path), `.${basename(file.path)}.${suffix}.tmp`);
      const backupPath = join(dirname(file.path), `.${basename(file.path)}.${suffix}.bak`);
      const stagedFile = { ...file, temporaryPath, backupPath };
      const descriptor = openSync(temporaryPath, "wx", statSync(file.path).mode);
      staged.push(stagedFile);
      try {
        writeFileSync(descriptor, file.content, "utf8");
      } finally {
        closeSync(descriptor);
      }
    }

    for (const file of staged) {
      renameSync(file.path, file.backupPath);
      backups.push(file);
      renameSync(file.temporaryPath, file.path);
      installed.push(file);
    }
  } catch (error) {
    const rollbackErrors = [];
    for (const file of installed.reverse()) {
      try {
        unlinkSync(file.path);
      } catch (rollbackError) {
        rollbackErrors.push(rollbackError);
      }
    }
    for (const file of backups.reverse()) {
      try {
        renameSync(file.backupPath, file.path);
      } catch (rollbackError) {
        rollbackErrors.push(rollbackError);
      }
    }
    if (rollbackErrors.length) {
      throw new AggregateError([error, ...rollbackErrors], "Version update failed and rollback was incomplete");
    }
    throw error;
  } finally {
    for (const file of staged) {
      try {
        unlinkSync(file.temporaryPath);
      } catch {}
    }
  }

  for (const file of backups) {
    try {
      unlinkSync(file.backupPath);
    } catch (error) {
      console.error(`Could not remove version-update backup ${file.backupPath}: ${error.message}`);
    }
  }
}

export function updateVersion(version, paths = {
  package: fileURLToPath(new URL("../package.json", import.meta.url)),
  packageLock: fileURLToPath(new URL("../package-lock.json", import.meta.url)),
  cargoManifest: fileURLToPath(new URL("../src-tauri/Cargo.toml", import.meta.url)),
  cargoLock: fileURLToPath(new URL("../src-tauri/Cargo.lock", import.meta.url)),
}) {
  if (!semverPattern.test(version)) {
    throw new Error("Version must use major.minor.patch format (for example 1.2.3)");
  }

  const packageJson = JSON.parse(readFileSync(paths.package, "utf8"));
  const packageLock = JSON.parse(readFileSync(paths.packageLock, "utf8"));
  const cargoManifestSource = readFileSync(paths.cargoManifest, "utf8");
  const cargoLockSource = readFileSync(paths.cargoLock, "utf8");
  const manifestVersion = parseTomlPackageVersion(cargoManifestSource);
  const lockVersion = parseTomlPackageVersion(cargoLockSource, "edgeterm");

  const currentVersions = [
    ["package.json", packageJson.version],
    ["package-lock.json", packageLock.version],
    ["package-lock.json packages[\"\"].version", packageLock.packages?.[""]?.version],
    ["src-tauri/Cargo.toml", requireSingleVersion(manifestVersion.matches, "Cargo.toml package").value],
    ["src-tauri/Cargo.lock", requireSingleVersion(lockVersion.matches, "Cargo.lock edgeterm package").value],
  ];
  if (currentVersions.some(([, current]) => typeof current !== "string")) {
    throw new Error("Could not read every application version from the package manifests and lockfiles");
  }
  const expectedVersion = currentVersions[0][1];
  const mismatch = currentVersions.find(([, current]) => current !== expectedVersion);
  if (mismatch) {
    throw new Error(`Version mismatch: ${currentVersions[0][0]}=${expectedVersion}, ${mismatch[0]}=${mismatch[1]}`);
  }

  packageJson.version = version;
  packageLock.version = version;
  packageLock.packages[""].version = version;
  manifestVersion.matches[0].replace(version);
  lockVersion.matches[0].replace(version);

  stageAndReplace([
    { path: paths.package, content: `${JSON.stringify(packageJson, null, 2)}\n` },
    { path: paths.packageLock, content: `${JSON.stringify(packageLock, null, 2)}\n` },
    { path: paths.cargoManifest, content: manifestVersion.content() },
    { path: paths.cargoLock, content: lockVersion.content() },
  ]);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  try {
    const version = process.argv[2];
    if (!version || !semverPattern.test(version)) {
      console.error("Usage: npm run version:set -- <major.minor.patch>");
      process.exitCode = 1;
    } else {
      updateVersion(version);
      console.log(`EdgeTerm version set to ${version}`);
    }
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
