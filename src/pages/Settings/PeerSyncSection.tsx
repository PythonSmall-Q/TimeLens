import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import * as api from "@/services/tauriApi";
import type { PeerSyncDiscovery, PeerSyncStatus, PeerSyncUsage } from "@/types";

const buttonClass = "text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 disabled:opacity-50 disabled:cursor-not-allowed";

function localDate(): string {
  const date = new Date();
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`;
}

function duration(total: number): string {
  const seconds = Math.max(0, Math.floor(total));
  return `${String(Math.floor(seconds / 3600)).padStart(2, "0")}:${String(Math.floor(seconds % 3600 / 60)).padStart(2, "0")}:${String(seconds % 60).padStart(2, "0")}`;
}

function validPassword(password: string): boolean {
  const length = new TextEncoder().encode(password).length;
  return length >= 12 && length <= 1024;
}

function safeError(error: unknown, password?: string): string {
  const message = error instanceof Error ? error.message : typeof error === "string" ? error : "";
  return password ? message.split(password).join("[redacted]") : message;
}

export default function PeerSyncSection() {
  const { t } = useTranslation("settings");
  const [status, setStatus] = useState<PeerSyncStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [username, setUsername] = useState("");
  const [deviceName, setDeviceName] = useState("");
  const [setupPassword, setSetupPassword] = useState("");
  const [unlockPassword, setUnlockPassword] = useState("");
  const [address, setAddress] = useState("");
  const [connectUsername, setConnectUsername] = useState("");
  const [connectPassword, setConnectPassword] = useState("");
  const [verified, setVerified] = useState<Record<string, string>>({});
  const [revoking, setRevoking] = useState<string | null>(null);
  const [date, setDate] = useState(localDate);
  const [usage, setUsage] = useState<PeerSyncUsage[] | null>(null);
  const [usageError, setUsageError] = useState<string | null>(null);
  const [usageVersion, setUsageVersion] = useState(0);
  const [discovered, setDiscovered] = useState<PeerSyncDiscovery[] | null>(null);
  const [discovering, setDiscovering] = useState(false);
  const [discoveryError, setDiscoveryError] = useState<string | null>(null);
  const mounted = useRef(false);
  const actionInProgress = useRef(false);
  const sequence = useRef(0);

  const invalidate = useCallback(() => { sequence.current++; }, []);
  const refresh = useCallback(async () => {
    const request = ++sequence.current;
    try {
      const next = await api.peerSyncStatus();
      if (mounted.current && request === sequence.current) {
        setStatus(next);
        setStatusError(null);
      }
    } catch (reason) {
      if (mounted.current && request === sequence.current) setStatusError(safeError(reason) || " ");
    } finally {
      if (mounted.current && request === sequence.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    mounted.current = true;
    void refresh();
    const timer = window.setInterval(() => {
      if (!actionInProgress.current) void refresh();
    }, 5000);
    return () => {
      mounted.current = false;
      invalidate();
      window.clearInterval(timer);
    };
  }, [invalidate, refresh]);

  useEffect(() => {
    let active = true;
    setUsage(null);
    setUsageError(null);
    if (date) {
      void api.peerSyncUsage(date).then((result) => {
        if (active) setUsage(result);
      }).catch((reason: unknown) => {
        if (active) setUsageError(safeError(reason) || " ");
      });
    }
    return () => { active = false; };
  }, [date, usageVersion]);

  const canDiscover = !!status?.enabled && !status.locked && !statusError;

  useEffect(() => {
    if (!canDiscover) {
      setDiscovered(null);
      setDiscoveryError(null);
    }
  }, [canDiscover]);

  const discover = async () => {
    setDiscovering(true);
    setDiscovered(null);
    setDiscoveryError(null);
    try {
      const result = await api.peerSyncDiscover();
      if (mounted.current) setDiscovered(result);
    } catch (reason) {
      if (mounted.current) setDiscoveryError(safeError(reason) || " ");
    } finally {
      if (mounted.current) setDiscovering(false);
    }
  };

  const run = async (operation: () => Promise<void>, password?: string) => {
    if (actionInProgress.current) return;
    actionInProgress.current = true;
    sequence.current++;
    setBusy(true);
    setError(null);
    try {
      await operation();
    } catch (reason) {
      if (mounted.current) {
        const detail = safeError(reason, password);
        setError(detail ? t("peerSync.actionFailedDetail", { error: detail }) : t("peerSync.actionFailed"));
      }
    } finally {
      if (mounted.current) {
        await refresh();
        if (mounted.current) {
          setUsageVersion((version) => version + 1);
          setBusy(false);
        }
      }
      actionInProgress.current = false;
    }
  };

  const field = "ui-field w-full";
  return (
    <div className="space-y-4 text-sm">
      <p className="text-text-secondary">{t("peerSync.optIn")}</p>
      <p className="text-xs text-text-secondary">{t("peerSync.deletionScope")}</p>
      <p className="text-xs text-text-secondary">{t("peerSync.deviceHours")}</p>
      <p className="text-xs text-text-secondary" id="peer-sync-password-requirements">{t("peerSync.passwordRequirements")}</p>
      {loading && <p role="status">{t("peerSync.loading")}</p>}
      {statusError && <p role="alert" className="text-red-500">{t("peerSync.statusFailed")} {statusError}</p>}
      {error && <p role="alert" className="text-red-500">{error}</p>}
      {status?.error && <p role="alert" className="text-red-500">{t("peerSync.backendError", { error: [setupPassword, connectPassword, unlockPassword].reduce((message, password) => safeError(message, password), status.error) })}</p>}
      <button className={buttonClass} disabled={busy} onClick={() => { setLoading(true); void refresh(); setUsageVersion((version) => version + 1); }}>{t("peerSync.refresh")}</button>
      <div className="space-y-2">
        <h4 className="font-semibold">{t("peerSync.usageTitle")}</h4>
        <label className="block">{t("peerSync.usageDate")}<input className="ui-field block" type="date" value={date} onChange={(e) => setDate(e.target.value)} /></label>
        <p className="text-xs text-text-secondary">{t("peerSync.usageExplanation")}</p>
        {date && !usage && !usageError && <p role="status">{t("peerSync.usageLoading")}</p>}
        {usageError && <p role="alert" className="text-red-500">{t("peerSync.usageFailed")} {usageError}</p>}
        {usage && (
          <>
            <p>{t("peerSync.usageTotal", { duration: duration(usage.reduce((sum, item) => sum + item.total_seconds, 0)) })}</p>
            {usage.length === 0 && <p>{t("peerSync.usageEmpty")}</p>}
            <ul>{usage.map((item) => <li key={item.device_id}>{t("peerSync.usageDevice", { name: item.device_name, id: item.device_id, duration: duration(item.total_seconds) })}</li>)}</ul>
          </>
        )}
      </div>
      {status && (
        <>
          <div className="space-y-2 text-text-secondary">
            <p>{t(status.enabled ? "peerSync.enabled" : "peerSync.disabled")}</p>
            {status.locked && <p>{t("peerSync.locked")}</p>}
            <p>{t("peerSync.accountStatus", { name: status.account_name || t("peerSync.notSet") })}</p>
            <p>{t("peerSync.deviceStatus", { name: status.device_name || t("peerSync.notSet"), id: status.device_id || t("peerSync.notSet") })}</p>
            <p>{t("peerSync.listenAddress", { address: status.listen_address || t("peerSync.notSet") })}</p>
            <button className={buttonClass} disabled={busy || !!statusError || (status.locked && !status.enabled)} onClick={() => void run(status.enabled ? api.peerSyncDisable : api.peerSyncEnable)}>
              {t(status.enabled ? "peerSync.disable" : "peerSync.enable")}
            </button>
            <button className={`${buttonClass} ml-2`} disabled={busy || !!statusError || status.locked || !status.enabled} onClick={() => void run(api.peerSyncSyncNow)}>{t("peerSync.syncNow")}</button>
          </div>
          {busy && <p role="status">{t("peerSync.working")}</p>}
          {status.locked && (
            <form className="space-y-2" autoComplete="off" onSubmit={(event) => {
              event.preventDefault();
              const password = unlockPassword;
              void run(async () => {
                try {
                  await api.peerSyncUnlock(password);
                } finally {
                  setUnlockPassword("");
                }
              }, password);
            }}>
              <label className="block">{t("peerSync.unlockPassword")}<input className={field} type="password" autoComplete="off" aria-describedby="peer-sync-password-requirements" disabled={busy} value={unlockPassword} onChange={(e) => setUnlockPassword(e.target.value)} /></label>
              <button className={buttonClass} disabled={busy || !!statusError || !validPassword(unlockPassword)}>{t("peerSync.unlock")}</button>
            </form>
          )}
          <form className="space-y-2" autoComplete="off" onSubmit={(event) => {
            event.preventDefault();
            const password = setupPassword;
            setSetupPassword("");
            void run(() => api.peerSyncCreateAccount(username.trim(), password, deviceName.trim()), password);
          }}>
            <h4 className="font-semibold">{t("peerSync.setup")}</h4>
            <label className="block">{t("peerSync.username")}<input className={field} value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="off" /></label>
            <label className="block">{t("peerSync.deviceName")}<input className={field} value={deviceName} onChange={(e) => setDeviceName(e.target.value)} autoComplete="off" /></label>
            <label className="block">{t("peerSync.setupPassword")}<input className={field} type="password" value={setupPassword} onChange={(e) => setSetupPassword(e.target.value)} autoComplete="off" aria-describedby="peer-sync-password-requirements" /></label>
            <button className={buttonClass} disabled={busy || !!statusError || status.locked || !username.trim() || !deviceName.trim() || !validPassword(setupPassword)}>{t("peerSync.create")}</button>
          </form>
          <form className="space-y-2" autoComplete="off" onSubmit={(event) => {
            event.preventDefault();
            const password = connectPassword;
            setConnectPassword("");
            void run(() => api.peerSyncConnect(address.trim(), connectUsername.trim(), password), password);
          }}>
            <h4 className="font-semibold">{t("peerSync.connectTitle")}</h4>
            <div className="space-y-2">
              <p id="peer-sync-discovery-warning" className="text-xs text-text-secondary">{t("peerSync.discoveryWarning")}</p>
              <button type="button" className={buttonClass} aria-describedby="peer-sync-discovery-warning" disabled={busy || discovering || !canDiscover} onClick={() => void discover()}>
                {t(discovering ? "peerSync.discovering" : discovered ? "peerSync.discoverAgain" : "peerSync.discover")}
              </button>
              {canDiscover && discoveryError && <p role="alert" className="text-red-500">{t("peerSync.discoveryFailed")} {discoveryError}</p>}
              {canDiscover && discovered && (
                discovered.every((item) => item.addresses.length === 0) ? <p role="status">{t("peerSync.discoveryEmpty")}</p> : (
                  <ul className="space-y-2">
                    {discovered.map((item, index) => (
                      <li key={`${item.instance}-${index}`} className="break-all">
                        <span>{t("peerSync.untrustedInstance", { name: item.instance })}</span>
                        <div className="flex flex-wrap gap-2">
                          {item.addresses.map((found, position) => (
                            <button type="button" key={`${found}-${position}`} className={buttonClass} onClick={() => setAddress(found)}>{found}</button>
                          ))}
                        </div>
                      </li>
                    ))}
                  </ul>
                )
              )}
            </div>
            <label className="block">{t("peerSync.address")}<input className={field} value={address} onChange={(e) => setAddress(e.target.value)} autoComplete="off" /></label>
            <label className="block">{t("peerSync.connectUsername")}<input className={field} value={connectUsername} onChange={(e) => setConnectUsername(e.target.value)} autoComplete="off" /></label>
            <label className="block">{t("peerSync.connectPassword")}<input className={field} type="password" value={connectPassword} onChange={(e) => setConnectPassword(e.target.value)} autoComplete="off" aria-describedby="peer-sync-password-requirements" /></label>
            <button className={buttonClass} disabled={busy || !!statusError || status.locked || !status.enabled || !address.trim() || !connectUsername.trim() || !validPassword(connectPassword)}>{t("peerSync.connect")}</button>
          </form>
          <div className="space-y-2">
            <h4 className="font-semibold">{t("peerSync.pending")}</h4>
            {status.pending.length === 0 && <p className="text-text-secondary">{t("peerSync.noPending")}</p>}
            {status.pending.map((request) => (
              <div key={request.id} className="rounded-xl border border-surface-border p-3 space-y-2">
                <p>{request.device_name}</p>
                <p className="text-text-secondary">{t("peerSync.compare")}</p>
                <p className="break-all">{t("peerSync.localFingerprint")}: <code>{request.local_fingerprint}</code></p>
                <p className="break-all">{t("peerSync.remoteFingerprint")}: <code>{request.remote_fingerprint}</code></p>
                <p>{t("peerSync.expires", { time: request.expires_at })}</p>
                <label className="flex items-center gap-2"><input className="ui-checkbox" type="checkbox" checked={verified[request.id] === JSON.stringify([request.local_fingerprint, request.remote_fingerprint])} onChange={(e) => setVerified((v) => ({ ...v, [request.id]: e.target.checked ? JSON.stringify([request.local_fingerprint, request.remote_fingerprint]) : "" }))} />{t("peerSync.verified")}</label>
                <div className="flex gap-2">
                  <button className={buttonClass} disabled={busy || !!statusError || status.locked || !status.enabled || verified[request.id] !== JSON.stringify([request.local_fingerprint, request.remote_fingerprint])} onClick={() => void run(() => api.peerSyncApprove(request.id))}>{t("peerSync.approve")}</button>
                  <button className={buttonClass} disabled={busy || !!statusError || status.locked} onClick={() => void run(() => api.peerSyncReject(request.id))}>{t("peerSync.reject")}</button>
                </div>
              </div>
            ))}
          </div>
          <div className="space-y-2">
            <h4 className="font-semibold">{t("peerSync.devices")}</h4>
            {status.peers.length === 0 && <p className="text-text-secondary">{t("peerSync.noDevices")}</p>}
            {status.peers.map((peer) => (
              <div key={peer.device_id} className="rounded-xl border border-surface-border p-3 space-y-2">
                <p>{peer.device_name} ({peer.device_id})</p>
                <p className="break-all">{peer.address} — {t(peer.connected ? "peerSync.connected" : "peerSync.disconnected")}</p>
                {revoking === peer.device_id ? (
                  <div className="space-y-2">
                    <p>{t("peerSync.revokeConfirm", { name: peer.device_name })}</p>
                    <div className="flex gap-2">
                      <button className={buttonClass} disabled={busy || !!statusError || status.locked} onClick={() => { setRevoking(null); void run(() => api.peerSyncRevoke(peer.device_id)); }}>{t("peerSync.confirmRevoke")}</button>
                      <button className={buttonClass} disabled={busy} onClick={() => setRevoking(null)}>{t("peerSync.cancel")}</button>
                    </div>
                  </div>
                ) : <button className={buttonClass} disabled={busy || !!statusError || status.locked} onClick={() => setRevoking(peer.device_id)}>{t("peerSync.revoke")}</button>}
              </div>
            ))}
          </div>
        </>
      )}
    </div>
  );
}
