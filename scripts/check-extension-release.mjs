import { execFileSync } from "node:child_process";
import { appendFileSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

export function latestAssets(releases) {
  const result = {};
  const published = releases.filter((release) => !release.draft && !release.prerelease && release.published_at);
  published.sort((a, b) => b.published_at.localeCompare(a.published_at));
  for (const release of published) {
    for (const asset of release.assets) {
      for (const kind of ["vscode", "edge"]) {
        const suffix = kind === "vscode" ? "-vscode.vsix" : "-edge.zip";
        if (!result[kind] && asset.state === "uploaded" && asset.name.startsWith("TimeLens-") && asset.name.endsWith(suffix)) {
          result[kind] = { tag: release.tag_name, name: asset.name };
        }
      }
    }
  }
  return result;
}

export function needsRelease(currentVersion, publishedVersion) {
  return currentVersion !== publishedVersion;
}

function main() {
  const repository = process.env.GITHUB_REPOSITORY;
  const output = process.env.GITHUB_OUTPUT;
  if (!repository || !output) throw new Error("GITHUB_REPOSITORY and GITHUB_OUTPUT are required");

  const pages = JSON.parse(execFileSync("gh", [
    "api", "--paginate", "--slurp", `repos/${repository}/releases?per_page=100`,
  ], { encoding: "utf8" }));
  const assets = latestAssets(pages.flat());
  const current = {
    vscode: JSON.parse(readFileSync("vscode-extension/package.json", "utf8")).version,
    edge: JSON.parse(readFileSync("browser-extension/manifest.json", "utf8")).version,
  };
  for (const [kind, version] of Object.entries(current)) {
    if (typeof version !== "string" || !version) throw new Error(`Missing ${kind} version`);
  }
  const tempDir = mkdtempSync(path.join(os.tmpdir(), "timelens-release-"));
  try {
    for (const kind of ["vscode", "edge"]) {
      let publishedVersion;
      const asset = assets[kind];
      if (asset) {
        execFileSync("gh", [
          "release", "download", asset.tag, "--repo", repository,
          "--pattern", asset.name, "--dir", tempDir,
        ], { stdio: "inherit" });
        const manifest = kind === "vscode" ? "extension/package.json" : "manifest.json";
        const contents = execFileSync("unzip", ["-p", path.join(tempDir, asset.name), manifest], { encoding: "utf8" });
        publishedVersion = JSON.parse(contents).version;
        if (typeof publishedVersion !== "string" || !publishedVersion) {
          throw new Error(`Missing version in ${asset.name}`);
        }
      }
      const publish = needsRelease(current[kind], publishedVersion);
      console.log(`${kind}: current=${current[kind]}, published=${publishedVersion ?? "none"}, publish=${publish}`);
      appendFileSync(output, `${kind}=${publish}\n`);
    }
  } finally {
    rmSync(tempDir, { recursive: true, force: true });
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main();
