import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import PeerSyncSection from "./PeerSyncSection";
import settings from "@/i18n/locales/en/settings.json";
import type { PeerSyncStatus } from "@/types";

const api = vi.hoisted(() => ({
  peerSyncStatus: vi.fn(),
  peerSyncUsage: vi.fn(),
  peerSyncDiscover: vi.fn(),
  peerSyncUnlock: vi.fn(),
  peerSyncCreateAccount: vi.fn(),
  peerSyncEnable: vi.fn(),
  peerSyncDisable: vi.fn(),
  peerSyncConnect: vi.fn(),
  peerSyncApprove: vi.fn(),
  peerSyncReject: vi.fn(),
  peerSyncRevoke: vi.fn(),
  peerSyncSyncNow: vi.fn(),
}));
vi.mock("@/services/tauriApi", () => api);
vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, values?: Record<string, string>) => {
      const text = settings.peerSync[key.replace("peerSync.", "") as keyof typeof settings.peerSync] ?? key;
      return text.replace(/\{\{(\w+)\}\}/g, (_, name: string) => values?.[name] ?? "");
    },
  }),
}));

const base: PeerSyncStatus = {
  enabled: true, locked: false, account_name: "Alice", device_name: "Desktop", device_id: "one",
  listen_address: "192.168.1.1:1234", peers: [], pending: [], error: null,
};
const local = { ca: "a".repeat(64), leaf: "b".repeat(64), origin: "c".repeat(64) };
const remote = { ca: "d".repeat(64), leaf: "e".repeat(64), origin: "f".repeat(64) };

describe("LAN sync settings", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    api.peerSyncStatus.mockResolvedValue(base);
    api.peerSyncUsage.mockResolvedValue([]);
    api.peerSyncCreateAccount.mockResolvedValue(undefined);
    api.peerSyncConnect.mockResolvedValue(undefined);
    api.peerSyncApprove.mockResolvedValue(undefined);
    api.peerSyncReject.mockResolvedValue(undefined);
    api.peerSyncRevoke.mockResolvedValue(undefined);
  });

  it("creates the first account despite locked status and reports connection failures", async () => {
    api.peerSyncStatus.mockResolvedValueOnce({ ...base, enabled: false, locked: true, account_name: null, device_name: null, device_id: null })
      .mockResolvedValue(base);
    api.peerSyncConnect.mockRejectedValue("connection failed");
    render(<PeerSyncSection />);
    expect(screen.getByText(settings.peerSync.unavailableWarning)).toBeInTheDocument();
    fireEvent.change(await screen.findByLabelText("Account name"), { target: { value: " Alice " } });
    fireEvent.change(screen.getByLabelText("Device name"), { target: { value: " Desktop " } });
    const password = screen.getByLabelText("Account password");
    fireEvent.change(password, { target: { value: "secretsecret" } });
    fireEvent.click(screen.getByRole("button", { name: "Create account" }));
    expect(password).toHaveValue("");
    await waitFor(() => expect(api.peerSyncCreateAccount).toHaveBeenCalledWith("Alice", "secretsecret", "Desktop"));
    await waitFor(() => expect(screen.queryByLabelText("Account password")).not.toBeInTheDocument());
    fireEvent.change(screen.getByLabelText("Device address"), { target: { value: "192.168.1.2:1234" } });
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await screen.findByText("Sync operation failed: connection failed");
    expect(api.peerSyncConnect).toHaveBeenCalledWith("192.168.1.2:1234");
  });

  it("requires fingerprint verification, rejects requests and confirms revocation", async () => {
    const pending = { id: "request", device_name: "Laptop", local_fingerprints: local, remote_fingerprints: remote, expires_at: "tomorrow" };
    api.peerSyncStatus.mockResolvedValue({ ...base, pending: [pending], peers: [{ device_id: "two", device_name: "Laptop", address: "host", connected: true }] });
    render(<PeerSyncSection />);
    expect(await screen.findByText(local.ca)).toBeInTheDocument();
    expect(screen.getByText(remote.origin)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Approve pairing" })).toBeDisabled();
    fireEvent.click(screen.getByLabelText(settings.peerSync.verified));
    fireEvent.click(screen.getByRole("button", { name: "Approve pairing" }));
    await waitFor(() => expect(api.peerSyncApprove).toHaveBeenCalledWith("request", local, remote));
    await waitFor(() => expect(screen.getByRole("button", { name: "Reject pairing" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Reject pairing" }));
    await waitFor(() => expect(api.peerSyncReject).toHaveBeenCalledWith("request"));
    await waitFor(() => expect(screen.getByRole("button", { name: "Revoke device" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Revoke device" }));
    expect(api.peerSyncRevoke).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Confirm revoke" }));
    await waitFor(() => expect(api.peerSyncRevoke).toHaveBeenCalledWith("two"));
  });

  it("refreshes status, displays failures, and stops polling after unmount", async () => {
    vi.useFakeTimers();
    try {
      const view = render(<PeerSyncSection />);
      await act(async () => {});
      expect(api.peerSyncStatus).toHaveBeenCalledTimes(1);
      api.peerSyncStatus.mockRejectedValueOnce("offline");
      await act(async () => { vi.advanceTimersByTime(5000); });
      expect(screen.getByText(`${settings.peerSync.statusFailed} offline`)).toBeInTheDocument();
      await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Refresh status" })); });
      expect(screen.queryByText(`${settings.peerSync.statusFailed} offline`)).not.toBeInTheDocument();
      view.unmount();
      await act(async () => { vi.advanceTimersByTime(10000); });
      expect(api.peerSyncStatus).toHaveBeenCalledTimes(3);
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows per-device usage separately and removes aggregate totals on failure", async () => {
    api.peerSyncUsage.mockResolvedValueOnce([
      { device_id: "one", device_name: "Desktop", total_seconds: 3600, apps: [{ app_id: "Editor", total_seconds: 3600 }] },
      { device_id: "two", device_name: "Laptop", total_seconds: 5400, apps: [{ app_id: "Browser", total_seconds: 5400 }] },
    ]).mockRejectedValueOnce("offline");
    render(<PeerSyncSection />);
    expect(await screen.findByText("Desktop (one): 01:00:00")).toBeInTheDocument();
    expect(screen.getByText("Laptop (two): 01:30:00")).toBeInTheDocument();
    expect(screen.getByText("Editor")).toBeInTheDocument();
    expect(screen.getByText("Browser")).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Local date"), { target: { value: "2025-01-03" } });
    expect(await screen.findByText(`${settings.peerSync.usageFailed} offline`)).toBeInTheDocument();
    expect(api.peerSyncUsage).toHaveBeenLastCalledWith("2025-01-03");
    expect(screen.queryByText(/Aggregate device-hours:/)).not.toBeInTheDocument();
  });

  it("unlocks without enabling sync and clears the password on failure", async () => {
    api.peerSyncStatus.mockResolvedValue({ ...base, enabled: false, locked: true });
    api.peerSyncUnlock.mockRejectedValue("wrong secret");
    render(<PeerSyncSection />);
    const input = await screen.findByLabelText("Unlock password");
    expect(screen.getByRole("button", { name: "Enable LAN sync" })).toBeDisabled();
    fireEvent.change(input, { target: { value: "secretsecret" } });
    fireEvent.click(screen.getByRole("button", { name: "Unlock account" }));
    await screen.findByText("Sync operation failed: wrong secret");
    expect(input).toHaveValue("");
    expect(api.peerSyncUnlock).toHaveBeenCalledWith("secretsecret");
    expect(api.peerSyncEnable).not.toHaveBeenCalled();
  });

  it("does not enable sync after a successful unlock", async () => {
    api.peerSyncStatus.mockResolvedValueOnce({ ...base, enabled: false, locked: true })
      .mockResolvedValue({ ...base, enabled: false, locked: false });
    api.peerSyncUnlock.mockResolvedValue(undefined);
    render(<PeerSyncSection />);
    fireEvent.change(await screen.findByLabelText("Unlock password"), { target: { value: "secretsecret" } });
    fireEvent.click(screen.getByRole("button", { name: "Unlock account" }));
    await waitFor(() => expect(screen.queryByLabelText("Unlock password")).not.toBeInTheDocument());
    expect(api.peerSyncEnable).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Enable LAN sync" })).toBeEnabled();
  });

  it("requires a fresh comparison if fingerprints change and shows service error details", async () => {
    const request = { id: "request", device_name: "Laptop", local_fingerprints: local, remote_fingerprints: remote, expires_at: "tomorrow" };
    api.peerSyncStatus.mockResolvedValueOnce({ ...base, pending: [request] })
      .mockResolvedValue({ ...base, error: "secret", pending: [{ ...request, remote_fingerprints: { ...remote, leaf: "0".repeat(64) } }] });
    render(<PeerSyncSection />);
    fireEvent.click(await screen.findByLabelText(settings.peerSync.verified));
    expect(screen.getByRole("button", { name: "Approve pairing" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Refresh status" }));
    await screen.findByText("0".repeat(64));
    expect(screen.getByRole("button", { name: "Approve pairing" })).toBeDisabled();
    expect(screen.getByText("Sync service error: secret")).toBeInTheDocument();
  });

  it("validates account passwords by UTF-8 bytes", async () => {
    api.peerSyncStatus.mockResolvedValue({ ...base, enabled: false, locked: true, account_name: null });
    render(<PeerSyncSection />);
    fireEvent.change(await screen.findByLabelText("Account name"), { target: { value: "Alice" } });
    fireEvent.change(screen.getByLabelText("Device name"), { target: { value: "Desktop" } });
    const input = screen.getByLabelText("Account password");
    const button = screen.getByRole("button", { name: "Create account" });
    fireEvent.change(input, { target: { value: "abc" } });
    expect(button).toBeDisabled();
    fireEvent.change(input, { target: { value: "密码密码" } });
    expect(button).toBeEnabled();
    fireEvent.change(input, { target: { value: "x".repeat(1025) } });
    expect(button).toBeDisabled();
    fireEvent.change(input, { target: { value: "x".repeat(1024) } });
    expect(button).toBeEnabled();
  });

  it("clears and redacts the password when account creation fails", async () => {
    api.peerSyncStatus.mockResolvedValue({ ...base, enabled: false, locked: true, account_name: null });
    api.peerSyncCreateAccount.mockRejectedValue("secretsecret rejected");
    render(<PeerSyncSection />);
    fireEvent.change(await screen.findByLabelText("Account name"), { target: { value: "Alice" } });
    fireEvent.change(screen.getByLabelText("Device name"), { target: { value: "Desktop" } });
    fireEvent.change(screen.getByLabelText("Account password"), { target: { value: "secretsecret" } });
    fireEvent.click(screen.getByRole("button", { name: "Create account" }));
    expect(await screen.findByText("Sync operation failed: [redacted] rejected")).toBeInTheDocument();
    expect(screen.getByLabelText("Account password")).toHaveValue("");
  });

  it("discovers on request and only fills the address, clearing stale hints on failure", async () => {
    api.peerSyncDiscover.mockResolvedValueOnce([{ instance: "Laptop", addresses: ["192.168.1.2:1234"] }])
      .mockRejectedValueOnce("mDNS unavailable");
    render(<PeerSyncSection />);
    const button = await screen.findByRole("button", { name: "Discover devices" });
    expect(screen.getByText(settings.peerSync.discoveryWarning)).toBeInTheDocument();
    expect(api.peerSyncDiscover).not.toHaveBeenCalled();
    fireEvent.click(button);
    fireEvent.click(await screen.findByRole("button", { name: "192.168.1.2:1234" }));
    expect(screen.getByLabelText("Device address")).toHaveValue("192.168.1.2:1234");
    expect(api.peerSyncConnect).not.toHaveBeenCalled();
    expect(api.peerSyncApprove).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await waitFor(() => expect(api.peerSyncConnect).toHaveBeenCalledWith("192.168.1.2:1234"));
    expect(await screen.findByText(settings.peerSync.connectSubmitted)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Refresh discovery" }));
    expect(await screen.findByText(`${settings.peerSync.discoveryFailed} mDNS unavailable`)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "192.168.1.2:1234" })).not.toBeInTheDocument();
  });

  it("does not allow approval without all six complete fingerprints", async () => {
    api.peerSyncStatus.mockResolvedValue({ ...base, pending: [
      { id: "old", device_name: "Laptop", expires_at: "tomorrow" },
      { id: "incomplete", device_name: "Laptop", expires_at: "tomorrow", local_fingerprints: local, remote_fingerprints: { ...remote, leaf: "short" } },
    ] });
    render(<PeerSyncSection />);
    expect(await screen.findAllByText(settings.peerSync.fingerprintsUnavailable)).toHaveLength(2);
    expect(screen.getAllByRole("button", { name: "Approve pairing" }).every((button) => button.hasAttribute("disabled"))).toBe(true);
    expect(screen.getAllByRole("checkbox", { name: settings.peerSync.verified }).every((box) => box.hasAttribute("disabled"))).toBe(true);
  });

  it("keeps identically named devices separate by stable ID", async () => {
    api.peerSyncStatus.mockResolvedValue({ ...base, peers: [{ device_id: "two", device_name: "Desktop", address: "host", connected: false }] });
    api.peerSyncUsage.mockResolvedValue([
      { device_id: "one", device_name: "Desktop", total_seconds: 30, apps: [] },
      { device_id: "two", device_name: "Desktop", total_seconds: 60, apps: [] },
    ]);
    render(<PeerSyncSection />);
    expect(await screen.findByText("Desktop (one): 00:00:30")).toBeInTheDocument();
    expect(screen.getByText("Desktop (two): 00:01:00")).toBeInTheDocument();
  });

  it("supports older usage responses without application details", async () => {
    api.peerSyncUsage.mockResolvedValue([{ device_id: "one", device_name: "Desktop", total_seconds: 30 }]);
    render(<PeerSyncSection />);
    expect(await screen.findByText("Desktop (one): 00:00:30")).toBeInTheDocument();
    expect(screen.getByText(settings.peerSync.appDetailsUnavailable)).toBeInTheDocument();
  });

  it("labels pre-identity local usage without presenting the sentinel as a device ID", async () => {
    api.peerSyncStatus.mockResolvedValue({ ...base, enabled: false, locked: true, account_name: null, device_id: null });
    api.peerSyncUsage.mockResolvedValue([{ device_id: "local", device_name: "", total_seconds: 30, apps: [] }]);
    render(<PeerSyncSection />);
    expect(await screen.findByText("This device (identity not created): 00:00:30")).toBeInTheDocument();
    expect(screen.queryByText(/\(local\)/)).not.toBeInTheDocument();
  });

  it("ignores discovery results that arrive after sync is disabled", async () => {
    let resolveDiscovery!: (value: Array<{ instance: string; addresses: string[] }>) => void;
    api.peerSyncDiscover.mockReturnValue(new Promise((resolve) => { resolveDiscovery = resolve; }));
    render(<PeerSyncSection />);
    fireEvent.click(await screen.findByRole("button", { name: "Discover devices" }));
    api.peerSyncStatus.mockResolvedValue({ ...base, enabled: false });
    fireEvent.click(screen.getByRole("button", { name: "Refresh status" }));
    await screen.findByText(settings.peerSync.disabled);
    await act(async () => { resolveDiscovery([{ instance: "Old", addresses: ["old:123"] }]); });
    expect(screen.queryByRole("button", { name: "old:123" })).not.toBeInTheDocument();
  });

  it("allows discovery hints but disables pairing and sync in discovery-only mode", async () => {
    api.peerSyncStatus.mockResolvedValue({ ...base, discovery_only: true, pending: [
      { id: "request", device_name: "Laptop", expires_at: "tomorrow", local_fingerprints: local, remote_fingerprints: remote },
    ] });
    api.peerSyncDiscover.mockResolvedValue([{ instance: "Laptop", addresses: ["192.168.1.2:1234"] }]);
    render(<PeerSyncSection />);
    expect(await screen.findByText(settings.peerSync.discoveryOnly)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Discover devices" }));
    fireEvent.click(await screen.findByRole("button", { name: "192.168.1.2:1234" }));
    fireEvent.click(screen.getByLabelText(settings.peerSync.verified));
    expect(screen.getByRole("button", { name: "Connect" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Sync now" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Approve pairing" })).toBeDisabled();
  });
});
