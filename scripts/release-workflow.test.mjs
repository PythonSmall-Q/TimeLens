import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import test from "node:test";

const workflow = readFileSync(new URL("../.github/workflows/release.yml", import.meta.url), "utf8");
const validation = workflow.split("      - name: Resolve release tag\n")[1]
  .split("        run: |\n")[1]
  .split("          git fetch --tags --force")[0];

function accepts(tag, prerelease, event = "workflow_dispatch") {
  const result = spawnSync("bash", ["-e", "-c", validation], {
    env: { ...process.env, EVENT_NAME: event, INPUT_TAG: tag, GITHUB_REF_NAME: tag, IS_PRERELEASE: String(prerelease) },
  });
  assert.equal(result.error, undefined);
  return result.status === 0;
}

test("release tags match the explicitly selected release type", () => {
  for (const tag of ["v0.5.0", "v12.34.56"]) {
    assert.equal(accepts(tag, false), true, tag);
    assert.equal(accepts(tag, false, "push"), true, tag);
    assert.equal(accepts(tag, true), false, tag);
  }
  for (const tag of ["v0.5.0-1", "v0.5.0-rc.1", "v0.5.0-alpha-beta.2"]) {
    assert.equal(accepts(tag, true), true, tag);
    assert.equal(accepts(tag, false), false, tag);
  }
  for (const tag of ["v01.5.0", "v0.5.0.1", "v0.5.0-rc..1", "v0.5.0-01", "v0.5.0+build"]) {
    assert.equal(accepts(tag, false), false, tag);
    assert.equal(accepts(tag, true), false, tag);
  }
});

test("prereleases are isolated from stable updater and extension publication", () => {
  assert.match(workflow, /tags:\s*\n\s*- "v\*"\s*\n\s*- "!v\*-\*"/);
  assert.match(workflow, /prerelease:\s*\n\s*description:.*\n\s*required: true\n\s*default: false\n\s*type: boolean/);
  assert.match(workflow, /includeUpdaterJson: \$\{\{ !\(github\.event_name == 'workflow_dispatch' && inputs\.prerelease\) \}\}/);
  assert.doesNotMatch(workflow, /uploadUpdaterJson:/);
  for (const job of ["build-msix", "build-extensions"]) {
    const body = workflow.split(`  ${job}:\n`)[1].split("\n  build-")[0];
    assert.match(body, /if: github\.event_name == 'push' \|\| !inputs\.prerelease/);
  }
  assert.match(workflow, /prerelease: \$\{\{ github\.event_name == 'workflow_dispatch' && inputs\.prerelease \|\| false \}\}/);
});
