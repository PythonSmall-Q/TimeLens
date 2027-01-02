import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import * as api from "@/services/tauriApi";
import type { PeerSyncBackfillReport, PeerSyncDiscovery, PeerSyncFingerprints, PeerSyncLocalActivityPage, PeerSyncStatus, PeerSyncUsage } from "@/types";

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

function completeFingerprints(value: PeerSyncFingerprints | null | undefined): value is PeerSyncFingerprints {
  return !!value && [value.ca, value.leaf, value.origin].every((part) => typeof part === "string" && /^[a-f0-9]{64}$/i.test(part));
}

function safeError(error: unknown, password?: string): string {
  const message = error instanceof Error ? error.message : typeof error === "string" ? error : "";
  return password ? message.split(password).join("[redacted]") : message;
}

function peerErrorKey(detail: string): string | null {
  const text = detail.toLowerCase();
  if (text.includes("invalid credentials") || text.includes("incorrect password")) return "credentials";
  if (text.includes("change was committed but sync is blocked pending recovery")) return "committedRecovery";
  if (text.includes("authentication temporarily throttled")) return "throttled";
  if (text.includes("pairing was rejected") || text.includes("comparison was not approved")) return "rejected";
  if (text.includes("timed out") || text.includes("pairing request expired") || text.includes("confirmation expired")) return "timeout";
  if (text.includes("fingerprints do not match") || text.includes("trusted peer identity mismatch") || text.includes("invalid remote identity confirmation")) return "identity";
  if (text.includes("peer certificate changed")) return "certificateChanged";
  if (text.includes("some peer listeners are unavailable")) return "partialListener";
  if (text.includes("peer discovery port") || text.includes("address already in use")) return "port";
  if (text.includes("unsupported synchronization protocol version") || text.includes("unsupported peer handshake protocol version")) return "version";
  if (text.includes("system clock") || text.includes("time-zone offset changed")) return "clock";
  if (text.includes("database or disk is full") || text.includes("no space left on device")) return "diskFull";
  if (text.includes("database disk image is malformed") || text.includes("database corruption")) return "database";
  if (text.includes("revoked")) return "revoked";
  if (text.includes("connection refused") || text.includes("connection reset") || text.includes("broken pipe") || text.includes("network is unreachable") || text.includes("no route to host")) return "network";
  return null;
}

export default function PeerSyncSection() {
  const { t } = useTranslation("settings");
  const explainError = (detail: string) => {
    const key = peerErrorKey(detail);
    return key ? t(`peerSync.error_${key}`) : detail;
  };
  const [status, setStatus] = useState<PeerSyncStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [username, setUsername] = useState("");
  const [deviceName, setDeviceName] = useState("");
  const [setupPassword, setSetupPassword] = useState("");
  const [unlockPassword, setUnlockPassword] = useState("");
  const [rotationPassword, setRotationPassword] = useState("");
  const [address, setAddress] = useState("");
  const [verified, setVerified] = useState<Record<string, string>>({});
  const [revoking, setRevoking] = useState<string | null>(null);
  const [date, setDate] = useState(localDate);
  const [usage, setUsage] = useState<PeerSyncUsage[] | null>(null);
  const [usageError, setUsageError] = useState<string | null>(null);
  const [usageVersion, setUsageVersion] = useState(0);
  const [discovered, setDiscovered] = useState<PeerSyncDiscovery[] | null>(null);
  const [discovering, setDiscovering] = useState(false);
  const [discoveryError, setDiscoveryError] = useState<string | null>(null);
  const [activityOpen, setActivityOpen] = useState(false);
  const [activityPage, setActivityPage] = useState<PeerSyncLocalActivityPage | null>(null);
  const [activityLoading, setActivityLoading] = useState(false);
  const [activityError, setActivityError] = useState<string | null>(null);
  const [deletingSequence, setDeletingSequence] = useState<string | null>(null);
  const [backfillOffset, setBackfillOffset] = useState("");
  const [backfillConsent, setBackfillConsent] = useState(false);
  const [backfillResult, setBackfillResult] = useState<{ date: string; report: PeerSyncBackfillReport } | null>(null);
  const mounted = useRef(false);
  const actionInProgress = useRef(false);
  const sequence = useRef(0);
  const discoverySequence = useRef(0);
  const discoveryInFlight = useRef<number | null>(null);
  const activitySequence = useRef(0);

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
    const discoveryRequests = discoverySequence;
    const activityRequests = activitySequence;
    mounted.current = true;
    void refresh();
    const timer = window.setInterval(() => {
      if (!actionInProgress.current) void refresh();
    }, 5000);
    return () => {
      mounted.current = false;
      invalidate();
      discoveryRequests.current++;
      activityRequests.current++;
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

  useEffect(() => {
    activitySequence.current++;
    setActivityPage(null);
    setActivityError(null);
    setActivityLoading(false);
    setActivityOpen(false);
    setDeletingSequence(null);
    setBackfillConsent(false);
    setBackfillResult(null);
  }, [date]);

  const canDiscover = !!status?.enabled && !status.locked && !statusError;
  const nextActivityCursor = activityPage?.next_cursor;
  const offsetMinutes = Number(backfillOffset);
  const validBackfillOffset = /^-?\d+$/.test(backfillOffset) && Number.isInteger(offsetMinutes) && offsetMinutes >= -1080 && offsetMinutes <= 1080;

  const discover = useCallback(async (manual = false) => {
    if (discoveryInFlight.current !== null) return;
    const request = ++discoverySequence.current;
    discoveryInFlight.current = request;
    if (manual) {
      setDiscovering(true);
      setDiscoveryError(null);
    }
    try {
      const result = await api.peerSyncDiscover();
      if (mounted.current && request === discoverySequence.current) {
        setDiscovered(result);
        setDiscoveryError(null);
      }
    } catch (reason) {
      if (mounted.current && request === discoverySequence.current) {
        setDiscovered(null);
        setDiscoveryError(safeError(reason) || " ");
      }
    } finally {
      if (discoveryInFlight.current === request) discoveryInFlight.current = null;
      if (mounted.current && request === discoverySequence.current) setDiscovering(false);
    }
  }, []);

  useEffect(() => {
    const requests = discoverySequence;
    const inFlight = discoveryInFlight;
    if (!canDiscover) {
      requests.current++;
      inFlight.current = null;
      setDiscovered(null);
      setDiscoveryError(null);
      setDiscovering(false);
      return;
    }
    void discover();
    const timer = window.setInterval(() => void discover(), 5000);
    return () => {
      requests.current++;
      inFlight.current = null;
      window.clearInterval(timer);
    };
  }, [canDiscover, discover]);

  const loadActivities = async (cursor: string | null) => {
    const request = ++activitySequence.current;
    setActivityLoading(true);
    setActivityError(null);
    try {
      const page = await api.peerSyncLocalActivities(date, cursor);
      if (mounted.current && request === activitySequence.current) {
        setActivityPage((previous) => ({
          items: cursor && previous ? [...previous.items, ...page.items] : page.items,
          next_cursor: page.next_cursor,
        }));
      }
    } catch (reason) {
      if (mounted.current && request === activitySequence.current) setActivityError(safeError(reason) || " ");
    } finally {
      if (mounted.current && request === activitySequence.current) setActivityLoading(false);
    }
  };

  const run = async (operation: () => Promise<void>, password?: string, successNotice?: string) => {
    if (actionInProgress.current) return;
    actionInProgress.current = true;
    sequence.current++;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await operation();
      if (mounted.current && successNotice) setNotice(successNotice);
    } catch (reason) {
      if (mounted.current) {
        const detail = explainError(safeError(reason, password));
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
  const usageDevices: PeerSyncUsage[] = (() => {
    if (!status) return usage ?? [];
    const byId = new Map((usage ?? []).map((item) => [item.device_id, item]));
    const devices: PeerSyncUsage[] = [];
    if (status.device_id) {
      devices.push(byId.get(status.device_id) ?? {
        device_id: status.device_id,
        device_name: status.device_name ?? status.device_id,
        total_seconds: 0,
        apps: [],
        connected: true,
      });
    }
    for (const peer of status.peers) {
      if (devices.some((device) => device.device_id === peer.device_id)) continue;
      devices.push(byId.get(peer.device_id) ?? {
        device_id: peer.device_id,
        device_name: peer.device_name,
        total_seconds: 0,
        apps: [],
        connected: peer.connected,
      });
    }
    for (const item of usage ?? []) {
      if (!devices.some((device) => device.device_id === item.device_id)) devices.push(item);
    }
    return devices;
  })();
  return (
    <div className="space-y-4 text-sm">
      <p role="status" className="rounded-xl border border-amber-500/50 p-3 text-amber-600">{t("peerSync.unavailableWarning")}</p>
      <p className="text-text-secondary">{t("peerSync.optIn")}</p>
      <p className="text-xs text-text-secondary">{t("peerSync.deletionScope")}</p>
      <p className="text-xs text-text-secondary">{t("peerSync.deviceHours")}</p>
      <p className="text-xs text-text-secondary" id="peer-sync-password-requirements">{t("peerSync.passwordRequirements")}</p>
      {loading && <p role="status">{t("peerSync.loading")}</p>}
      {statusError && <p role="alert" className="text-red-500">{t("peerSync.statusFailed")} {explainError(statusError)}</p>}
      {error && <p role="alert" className="text-red-500">{error}</p>}
      {notice && <p role="status">{notice}</p>}
      {status?.error && <p role="alert" className="text-red-500">{t("peerSync.backendError", { error: explainError([setupPassword, unlockPassword, rotationPassword].reduce((message, password) => safeError(message, password), status.error)) })}</p>}
      {!!status?.invalid_peer_count && <p role="alert" className="text-red-500">{t("peerSync.invalidTrustRecords", { count: status.invalid_peer_count })}</p>}
      {!!status?.invalid_address_count && <p role="alert" className="text-red-500">{t("peerSync.invalidPeerAddresses", { count: status.invalid_address_count })}</p>}
      {status?.certificate_needs_rotation && <p role="alert" className="text-amber-600">{t("peerSync.certificateNeedsRotation")}</p>}
      <button className={buttonClass} disabled={busy} onClick={() => { setLoading(true); void refresh(); setUsageVersion((version) => version + 1); }}>{t("peerSync.refresh")}</button>
      <div className="space-y-2">
        <h4 className="font-semibold">{t("peerSync.usageTitle")}</h4>
        <label className="block">{t("peerSync.usageDate")}<input className="ui-field block" type="date" value={date} onChange={(e) => setDate(e.target.value)} /></label>
        <p className="text-xs text-text-secondary">{t("peerSync.usageExplanation")}</p>
        {date && !usage && !usageError && <p role="status">{t("peerSync.usageLoading")}</p>}
        {usageError && <p role="alert" className="text-red-500">{t("peerSync.usageFailed")} {explainError(usageError)}</p>}
        {usage && (
          <>
            {usageDevices.length === 0 && <p>{t("peerSync.usageEmpty")}</p>}
            <div className="grid gap-3 md:grid-cols-2">
              {usageDevices.map((item) => (
                <div key={item.device_id} className="rounded-xl border border-surface-border p-3 space-y-2">
                  {item.device_id === "local" ? (
                    <p className="font-semibold">{t("peerSync.localUsageDevice", { duration: duration(item.total_seconds) })} <span className="text-xs text-text-secondary break-all">({item.device_id})</span></p>
                  ) : (
                    <>
                      <p className="font-semibold">{item.device_name} <span className="text-xs text-text-secondary break-all">({item.device_id})</span></p>
                      <p>{t("peerSync.usageDevice", { name: item.device_name, id: item.device_id, duration: duration(item.total_seconds) })}</p>
                    </>
                  )}
                  {!item.apps ? (
                    <p className="text-xs text-text-secondary">{t("peerSync.appDetailsUnavailable")}</p>
                  ) : item.apps.length === 0 ? (
                    <p className="text-xs text-text-secondary">{t("peerSync.usageEmpty")}</p>
                  ) : (
                    <ul className="space-y-1">
                      {item.apps.map((app) => (
                        <li key={app.app_id} className="flex justify-between gap-3 text-xs">
                          <span className="break-all">{app.app_id}</span>
                          <span>{duration(app.total_seconds)}</span>
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              ))}
            </div>
          </>
        )}
      </div>
      {status?.account_name && !status.locked && (
        <div className="space-y-2">
          <button className={buttonClass} disabled={busy || activityLoading || !date} onClick={() => {
            if (activityOpen) {
              activitySequence.current++;
              setActivityOpen(false);
              setActivityLoading(false);
            } else {
              setActivityOpen(true);
              void loadActivities(null);
            }
          }}>{t(activityOpen ? "peerSync.hideLocalRecords" : "peerSync.showLocalRecords")}</button>
          {activityOpen && (
            <div className="space-y-2">
              <p className="text-xs text-text-secondary">{t("peerSync.localRecordsHint")}</p>
              {activityLoading && <p role="status">{t("peerSync.usageLoading")}</p>}
              {activityError && <p role="alert" className="text-red-500">{t("peerSync.usageFailed")} {explainError(activityError)}</p>}
              {activityPage && activityPage.items.length === 0 && <p>{t("peerSync.usageEmpty")}</p>}
              {activityPage?.items.map((item) => (
                <div key={item.sequence} className="rounded-xl border border-surface-border p-2">
                  <p>{item.app_name} · {new Date(item.started_at_ms).toLocaleString(undefined, { timeZone: "UTC" })} UTC · {duration(item.duration_seconds)} · #{item.sequence}</p>
                  {deletingSequence === item.sequence ? (
                    <div className="space-x-2">
                      <p>{t("peerSync.deleteLocalConfirm")}</p>
                      <button className={buttonClass} disabled={busy} onClick={() => {
                        setDeletingSequence(null);
                        void run(async () => {
                          await api.peerSyncDeleteLocalActivity(item.sequence);
                          setActivityPage((previous) => previous ? { ...previous, items: previous.items.filter((record) => record.sequence !== item.sequence) } : null);
                        });
                      }}>{t("peerSync.deleteLocalConfirmButton")}</button>
                      <button className={buttonClass} disabled={busy} onClick={() => setDeletingSequence(null)}>{t("peerSync.cancel")}</button>
                    </div>
                  ) : <button className={buttonClass} disabled={busy} onClick={() => setDeletingSequence(item.sequence)}>{t("peerSync.deleteLocalRecord")}</button>}
                </div>
              ))}
              {nextActivityCursor && <button className={buttonClass} disabled={busy || activityLoading} onClick={() => void loadActivities(nextActivityCursor)}>{t("peerSync.loadMoreRecords")}</button>}
            </div>
          )}
        </div>
      )}
      {status?.account_name && !status.locked && !status.discovery_only && (
        <form className="space-y-2" onSubmit={(event) => {
          event.preventDefault();
          if (!date || !validBackfillOffset || !backfillConsent) return;
          const selectedDate = date;
          setBackfillConsent(false);
          setBackfillResult(null);
          void run(async () => {
            const report = await api.peerSyncBackfill(selectedDate, offsetMinutes, true);
            setBackfillResult({ date: selectedDate, report });
            activitySequence.current++;
            setActivityLoading(false);
            setActivityOpen(false);
            setActivityPage(null);
          });
        }}>
          <h4 className="font-semibold">{t("peerSync.backfillTitle")}</h4>
          <p className="text-xs text-text-secondary">{t("peerSync.backfillHint", { date })}</p>
          <label className="block">{t("peerSync.backfillOffset")}<input className="ui-field block" type="number" step="1" min="-1080" max="1080" value={backfillOffset} onChange={(event) => setBackfillOffset(event.target.value)} disabled={busy || !status.enabled} /></label>
          <label className="flex items-center gap-2"><input className="ui-checkbox" type="checkbox" checked={backfillConsent} onChange={(event) => setBackfillConsent(event.target.checked)} disabled={busy || !status.enabled} />{t("peerSync.backfillConsent")}</label>
          <button className={buttonClass} disabled={busy || !status.enabled || !date || !validBackfillOffset || !backfillConsent}>{t("peerSync.backfillSubmit")}</button>
          {backfillResult && <p role="status">{t("peerSync.backfillResult", { date: backfillResult.date, ...backfillResult.report })}</p>}
          {backfillResult?.report.summary_mismatch && <p role="alert" className="text-amber-600">{t("peerSync.backfillSummaryMismatch", { duration: duration(backfillResult.report.unrepresented_seconds) })}</p>}
        </form>
      )}
      {status && (
        <>
          <div className="space-y-2 text-text-secondary">
            <p>{t(status.enabled ? "peerSync.enabled" : "peerSync.disabled")}</p>
            {!status.account_name ? <p>{t("peerSync.needsAccount")}</p> : status.locked ? <p>{t("peerSync.locked")}</p> : !status.enabled ? <p>{t("peerSync.readyToEnable")}</p> : status.discovery_only ? <p>{t("peerSync.discoveryOnly")}</p> : !status.error && <p>{t("peerSync.readyToConnect")}</p>}
            <p>{t("peerSync.accountStatus", { name: status.account_name || t("peerSync.notSet") })}</p>
            <p>{t("peerSync.deviceStatus", { name: status.device_name || t("peerSync.notSet"), id: status.device_id || t("peerSync.notSet") })}</p>
            <p>{t("peerSync.listenAddress", { address: status.listen_address || t("peerSync.notSet") })}</p>
            <button className={buttonClass} disabled={busy || !!statusError || (!status.enabled && (!status.account_name || status.locked))} onClick={() => void run(status.enabled ? api.peerSyncDisable : api.peerSyncEnable)}>
              {t(status.enabled ? "peerSync.disable" : "peerSync.enable")}
            </button>
            <button className={`${buttonClass} ml-2`} disabled={busy || !!statusError || status.locked || !status.enabled || status.discovery_only} onClick={() => void run(api.peerSyncSyncNow)}>{t("peerSync.syncNow")}</button>
          </div>
          {busy && <p role="status">{t("peerSync.working")}</p>}
          {status.account_name && status.locked && (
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
          {status.account_name && !status.locked && !status.discovery_only && (
            <form className="space-y-2" autoComplete="off" onSubmit={(event) => {
              event.preventDefault();
              const password = rotationPassword;
              setRotationPassword("");
              void run(() => api.peerSyncRotateCertificate(password), password, t("peerSync.certificateRotated"));
            }}>
              <h4 className="font-semibold">{t("peerSync.rotateCertificate")}</h4>
              <p className="text-xs text-text-secondary">{t("peerSync.rotateCertificateHint")}</p>
              <label className="block">{t("peerSync.unlockPassword")}<input className={field} type="password" autoComplete="off" aria-describedby="peer-sync-password-requirements" disabled={busy || status.enabled} value={rotationPassword} onChange={(e) => setRotationPassword(e.target.value)} /></label>
              <button className={buttonClass} disabled={busy || !!statusError || status.enabled || !validPassword(rotationPassword)}>{t("peerSync.rotateCertificate")}</button>
            </form>
          )}
          {!status.account_name && <form className="space-y-2" autoComplete="off" onSubmit={(event) => {
            event.preventDefault();
            const password = setupPassword;
            setSetupPassword("");
            void run(() => api.peerSyncCreateAccount(username.trim(), password, deviceName.trim()), password);
          }}>
            <h4 className="font-semibold">{t("peerSync.setup")}</h4>
            <label className="block">{t("peerSync.username")}<input className={field} value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="off" /></label>
            <label className="block">{t("peerSync.deviceName")}<input className={field} value={deviceName} onChange={(e) => setDeviceName(e.target.value)} autoComplete="off" /></label>
            <label className="block">{t("peerSync.setupPassword")}<input className={field} type="password" value={setupPassword} onChange={(e) => setSetupPassword(e.target.value)} autoComplete="off" aria-describedby="peer-sync-password-requirements" /></label>
            <button className={buttonClass} disabled={busy || !!statusError || !username.trim() || !deviceName.trim() || !validPassword(setupPassword)}>{t("peerSync.create")}</button>
          </form>}
          <form className="space-y-2" autoComplete="off" onSubmit={(event) => {
            event.preventDefault();
            void run(() => api.peerSyncConnect(address.trim()), undefined, t("peerSync.connectSubmitted"));
          }}>
            <h4 className="font-semibold">{t("peerSync.connectTitle")}</h4>
            <div className="space-y-2">
              <p id="peer-sync-discovery-warning" className="text-xs text-text-secondary">{t("peerSync.discoveryWarning")}</p>
              {!canDiscover && !statusError && <p className="text-xs text-text-secondary">{t("peerSync.discoveryUnavailable")}</p>}
              <button type="button" className={buttonClass} aria-describedby="peer-sync-discovery-warning" disabled={busy || discovering || !canDiscover} onClick={() => void discover(true)}>
                {t(discovering ? "peerSync.discovering" : discovered ? "peerSync.discoverAgain" : "peerSync.discover")}
              </button>
              {canDiscover && discoveryError && <p role="alert" className="text-red-500">{t("peerSync.discoveryFailed")} {explainError(discoveryError)}</p>}
              {canDiscover && discovered && (
                discovered.every((item) => item.addresses.length === 0) ? <p role="status">{t("peerSync.discoveryEmpty")}</p> : (
                  <ul className="space-y-2">
                    {discovered.map((item, index) => (
                      <li key={`${item.instance}-${index}`} className="break-all">
                        <span>{t("peerSync.untrustedInstance", { name: item.instance })}</span>
                        <div className="flex flex-wrap gap-2">
                          {item.addresses.map((found, position) => (
                            <button type="button" key={`${found}-${position}`} className={buttonClass} disabled={busy} aria-pressed={address === found} onClick={() => setAddress(found)}>{found}</button>
                          ))}
                        </div>
                      </li>
                    ))}
                  </ul>
                )
              )}
            </div>
            <p className="text-xs text-text-secondary">{t("peerSync.manualAddress")}</p>
            <label className="block">{t("peerSync.address")}<input className={field} value={address} onChange={(e) => setAddress(e.target.value)} autoComplete="off" /></label>
            <button className={buttonClass} disabled={busy || !!statusError || status.locked || !status.enabled || status.discovery_only || !address.trim()}>{t("peerSync.connect")}</button>
          </form>
          <div className="space-y-2">
            <h4 className="font-semibold">{t("peerSync.pending")}</h4>
            {status.pending.length === 0 && <p className="text-text-secondary">{t("peerSync.noPending")}</p>}
            {status.pending.map((request) => {
              const local = request.local_fingerprints;
              const remote = request.remote_fingerprints;
              const complete = completeFingerprints(local) && completeFingerprints(remote);
              const comparison = complete ? JSON.stringify([local.ca, local.leaf, local.origin, remote.ca, remote.leaf, remote.origin]) : "";
              return (
              <div key={request.id} className="rounded-xl border border-surface-border p-3 space-y-2">
                <p>{request.device_name}</p>
                <p className="text-text-secondary">{t("peerSync.compare")}</p>
                {complete ? (
                  ([["localFingerprint", local], ["remoteFingerprint", remote]] as const).map(([label, fingerprints]) => (
                    <div key={label} className="space-y-1">
                      <p className="font-semibold">{t(`peerSync.${label}`)}</p>
                      {(["ca", "leaf", "origin"] as const).map((kind) => (
                        <p key={kind} className="break-all">{t(`peerSync.fingerprint_${kind}`)}: <code>{fingerprints[kind]}</code></p>
                      ))}
                    </div>
                  ))
                ) : <p role="alert" className="text-red-500">{t("peerSync.fingerprintsUnavailable")}</p>}
                <p>{t("peerSync.expires", { time: request.expires_at })}</p>
                <label className="flex items-center gap-2"><input className="ui-checkbox" type="checkbox" disabled={!complete} checked={!!comparison && verified[request.id] === comparison} onChange={(e) => setVerified((v) => ({ ...v, [request.id]: e.target.checked ? comparison : "" }))} />{t("peerSync.verified")}</label>
                <div className="flex gap-2">
                  <button className={buttonClass} disabled={busy || !!statusError || status.locked || !status.enabled || status.discovery_only || !comparison || verified[request.id] !== comparison} onClick={() => { if (complete) void run(() => api.peerSyncApprove(request.id, local, remote)); }}>{t("peerSync.approve")}</button>
                  <button className={buttonClass} disabled={busy || !!statusError || status.locked} onClick={() => void run(() => api.peerSyncReject(request.id))}>{t("peerSync.reject")}</button>
                </div>
              </div>
            );})}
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
                    <p>{t("peerSync.revokeConfirm", { name: peer.device_name })} <span className="break-all">({peer.device_id})</span></p>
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
