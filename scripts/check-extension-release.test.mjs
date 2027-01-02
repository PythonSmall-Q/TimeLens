import assert from "node:assert/strict";
import test from "node:test";
import { latestAssets, needsRelease } from "./check-extension-release.mjs";

test("finds the newest published asset independently for each extension", () => {
  const releases = [
    { tag_name: "v3", published_at: "2027-01-03", draft: false, assets: [
      { name: "TimeLens-3-edge.zip", state: "uploaded" },
    ] },
    { tag_name: "v2", published_at: "2027-01-02", draft: false, assets: [
      { name: "TimeLens-2-vscode.vsix", state: "uploaded" },
      { name: "TimeLens-2-edge.zip", state: "uploaded" },
    ] },
    { tag_name: "draft", published_at: "2027-01-04", draft: true, assets: [
      { name: "TimeLens-4-vscode.vsix", state: "uploaded" },
    ] },
    { tag_name: "v4-rc.1", published_at: "2027-01-05", draft: false, prerelease: true, assets: [
      { name: "TimeLens-4-rc.1-vscode.vsix", state: "uploaded" },
      { name: "TimeLens-4-rc.1-edge.zip", state: "uploaded" },
    ] },
  ];
  assert.deepEqual(latestAssets(releases), {
    edge: { tag: "v3", name: "TimeLens-3-edge.zip" },
    vscode: { tag: "v2", name: "TimeLens-2-vscode.vsix" },
  });
});

test("publishes only when the corresponding package version differs or is missing", () => {
  assert.equal(needsRelease("1.2.1", "1.2.1"), false);
  assert.equal(needsRelease("1.2.1", "1.2.0"), true);
  assert.equal(needsRelease("0.4.1", undefined), true);
});
