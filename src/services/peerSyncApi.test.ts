import { beforeEach, expect, it, vi } from "vitest";
import * as api from "./tauriApi";

const invoke = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

beforeEach(() => invoke.mockClear());

it("uses the provisional peer sync invoke names and argument keys", async () => {
  await api.peerSyncStatus();
  await api.peerSyncUsage("2025-01-03");
  await api.peerSyncCreateAccount("alice", "secret", "desktop");
  await api.peerSyncUnlock("secret");
  await api.peerSyncEnable();
  await api.peerSyncDisable();
  await api.peerSyncConnect("host:123");
  const localFingerprints = { ca: "a", leaf: "b", origin: "c" };
  const remoteFingerprints = { ca: "d", leaf: "e", origin: "f" };
  await api.peerSyncApprove("request", localFingerprints, remoteFingerprints);
  await api.peerSyncReject("request");
  await api.peerSyncRevoke("device");
  await api.peerSyncSyncNow();
  await api.peerSyncDiscover();
  expect(invoke.mock.calls).toEqual([
    ["peer_sync_status"], ["peer_sync_usage", { date: "2025-01-03" }],
    ["peer_sync_create_account", { username: "alice", password: "secret", deviceName: "desktop" }],
    ["peer_sync_unlock", { password: "secret" }], ["peer_sync_enable"], ["peer_sync_disable"],
    ["peer_sync_connect", { address: "host:123" }],
    ["peer_sync_approve", { requestId: "request", localFingerprints, remoteFingerprints }], ["peer_sync_reject", { requestId: "request" }],
    ["peer_sync_revoke", { deviceId: "device" }], ["peer_sync_sync_now"], ["peer_sync_discover"],
  ]);
});
