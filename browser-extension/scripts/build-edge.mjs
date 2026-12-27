import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";

const extensionDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const sourceDir = mkdtempSync(path.join(os.tmpdir(), "timelens-edge-"));
const ignoredEntries = new Set([
  ".git",
  ".web-ext-config.json",
  "dist",
  "node_modules",
  "package-lock.json",
  "package.json",
  "scripts",
]);

try {
  cpSync(extensionDir, sourceDir, {
    recursive: true,
    filter(source) {
      const relativePath = path.relative(extensionDir, source);
      if (!relativePath) return true;
      return !relativePath
        .split(path.sep)
        .some((entry) => ignoredEntries.has(entry))
        && !relativePath.endsWith(".md")
        && relativePath !== "index.html";
    },
  });

  const manifestPath = path.join(sourceDir, "manifest.json");
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  if (!manifest.background?.service_worker) {
    throw new Error("Edge manifest requires a background service worker");
  }
  delete manifest.background.scripts;
  writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`);

  const webExtCli = path.join(extensionDir, "node_modules", "web-ext", "bin", "web-ext.js");
  const result = spawnSync(
    process.execPath,
    [
      webExtCli,
      "build",
      "--source-dir",
      sourceDir,
      "--artifacts-dir",
      path.join(extensionDir, "dist"),
      "--overwrite-dest",
      "--filename",
      `timelens-${manifest.version}-edge.zip`,
    ],
    { cwd: extensionDir, stdio: "inherit" },
  );

  if (result.error) throw result.error;
  if (result.status !== 0) process.exitCode = result.status ?? 1;
} finally {
  rmSync(sourceDir, { recursive: true, force: true });
}
