import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { emit } from "@tauri-apps/api/event";
import { convertFileSrc } from "@tauri-apps/api/core";
import { open as openFileDialog } from "@tauri-apps/plugin-dialog";
import { useSettingsStore } from "@/stores/settingsStore";
import LanguageSwitcher from "@/components/LanguageSwitcher";
import { Moon, Sun, Activity, Database, Info, Rocket, Keyboard, PanelsTopLeft, ArrowLeft, Search, Lock, Copy, User, Shield, Droplet, Sparkles, Image, Palette, Zap } from "lucide-react";
import clsx from "clsx";
import * as api from "@/services/tauriApi";
import { APP_VERSION } from "../../version";
import type {
  ApiAuditLogEntry,
  ApiTokenMetadata,
  DataHealthSummary,
  DataIntegrityResult,
  DataGapResult,
  OrphanRowResult,
  MigrationRehearsalReport,
  MigrationStatus,
  ArchiveSchedulerSettings,
  CompressionResult,
  ProfileInfo,
  LegacyDataInfo,
  EncryptionStatus,
  ExecutableOption,
  InstallChannelInfo,
  LocalApiSecuritySettings,
  RepairAssistantResult,
  RetentionPolicyInfo,
  RetentionRunResult,
  ShortcutSettings,
  TrackingTransparencyReport,
  WidgetConfig,
  WidgetPermissionEntry,
} from "@/types";
import ExePickerInput from "@/components/ExePickerInput";
import BackupSection from "./BackupSection";
import LlmSettings from "./LlmSettings";
import VisualStudio from "./VisualStudio";
import NavigationStudio from "./NavigationStudio";

import SettingsCard from "./SettingsCard";
import { SKIN_PALETTES, type SkinPaletteId } from "@/utils/skinPalettes";
import { check as checkUpdater, type Update } from "@tauri-apps/plugin-updater";
import { transitionUpdateFlow, type UpdateFlowState } from "./updateFlow";

function SettingsRow({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex items-center justify-between gap-4">
      <span className="text-sm text-text-secondary flex-shrink-0">{label}</span>
      <div className="flex-1 flex justify-end">{children}</div>
    </div>
  );
}

function parseColor(value: string): [number, number, number] | null {
  const match = value.match(/rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)/);
  if (match) return [Number(match[1]), Number(match[2]), Number(match[3])];
  const hex = value.trim().replace(/^#/, "");
  if (/^[0-9a-f]{6}$/i.test(hex)) return [parseInt(hex.slice(0, 2), 16), parseInt(hex.slice(2, 4), 16), parseInt(hex.slice(4, 6), 16)];
  return null;
}

function relativeLuminance(rgb: [number, number, number]): number {
  const channels = rgb.map((channel) => channel / 255).map((channel) => channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4);
  return 0.2126 * channels[0] + 0.7152 * channels[1] + 0.0722 * channels[2];
}

export default function Settings() {
  const { t } = useTranslation(["settings", "common"]);
  const tauriConfirm = useCallback(async (message: string, title?: string) => {
    const { confirm } = await import("@tauri-apps/plugin-dialog");
    return confirm(message, { title: title ?? t("title"), kind: "warning" });
  }, [t]);
  const [launchAtStartup, setLaunchAtStartup] = useState(false);
  const [silentStartup, setSilentStartup] = useState(true);
  const [autoOpenWidgets, setAutoOpenWidgets] = useState(true);
  const [fadeOnBlur, setFadeOnBlur] = useState(true);
  const [installChannelInfo, setInstallChannelInfo] = useState<InstallChannelInfo | null>(null);
  const [launchPrivilege, setLaunchPrivilege] = useState<{ supported: boolean; elevated: boolean } | null>(null);
  const [launchPrivilegeError, setLaunchPrivilegeError] = useState<string | null>(null);
  const [launchPrivilegeBusy, setLaunchPrivilegeBusy] = useState(false);
  const [dataHealth, setDataHealth] = useState<DataHealthSummary | null>(null);
  const [repairPreview, setRepairPreview] = useState<RepairAssistantResult | null>(null);
  const [retentionInfo, setRetentionInfo] = useState<RetentionPolicyInfo | null>(null);
  const [trackingTransparency, setTrackingTransparency] = useState<TrackingTransparencyReport | null>(null);
  const [repairing, setRepairing] = useState(false);
  const [repairError, setRepairError] = useState<string | null>(null);
  const [repairRunMode, setRepairRunMode] = useState<"preview" | "apply" | null>(null);
  const [settingSearch, setSettingSearch] = useState("");
  const [activeSection, setActiveSection] = useState<
    | "general"
    | "appearance"
    | "trayIcon"
    | "privacyCenter"
    | "tracking"
    | "startup"
    | "widgets"
    | "shortcuts"
    | "data"
    | "dataHealth"
    | "backup"
    | "retention"
    | "profiles"
    | "encryption"
    | "transparency"
    | "extensionBridge"
    | "aiAssistant"
    | "about"
    | null
  >(null);
  const [executableOptions, setExecutableOptions] = useState<ExecutableOption[]>([]);
  const [ignoredApps, setIgnoredAppsState] = useState<string[]>([]);
  const [excludePickerValue, setExcludePickerValue] = useState("");
  const [localApiSecurity, setLocalApiSecurity] = useState<LocalApiSecuritySettings>({
    token_required: false,
    allowlist_enforced: false,
    rate_limit_per_min: 240,
  });
  const [apiAllowlistText, setApiAllowlistText] = useState("");
  const [apiTokens, setApiTokens] = useState<ApiTokenMetadata[]>([]);
  const [apiAuditLogs, setApiAuditLogs] = useState<ApiAuditLogEntry[]>([]);
  const [newTokenLabel, setNewTokenLabel] = useState("vscode-local-client");
  const [newTokenDataScopes, setNewTokenDataScopes] = useState<string[]>(["screen-time:read", "vscode:read"]);
  const [newTokenOperationScopes, setNewTokenOperationScopes] = useState<string[]>(["vscode:write"]);
  const [lastIssuedToken, setLastIssuedToken] = useState<string | null>(null);
  const [apiGovernanceBusy, setApiGovernanceBusy] = useState<
    null | "issue" | "refresh" | "allowlist" | "settings"
  >(null);
  const [apiGovernanceMessage, setApiGovernanceMessage] = useState<string | null>(null);
  const [extensionBridgeKey, setExtensionBridgeKey] = useState<string | null>(null);
  const [extensionBridgeBusy, setExtensionBridgeBusy] = useState<"load" | "rotate" | null>(null);
  const [extensionBridgeMessage, setExtensionBridgeMessage] = useState<string | null>(null);
  const [trayIconStyle, setTrayIconStyleState] = useState<"auto" | "color" | "black" | "white">("auto");
  const [retentionRunning, setRetentionRunning] = useState(false);
  const [retentionRunResult, setRetentionRunResult] = useState<RetentionRunResult | null>(null);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [updateCheckResult, setUpdateCheckResult] = useState<{ status: "upToDate" | "available" | "error"; version?: string; url?: string; message?: string } | null>(null);
  const [updateFlow, setUpdateFlow] = useState<UpdateFlowState>({ phase: "idle" });
  const [pendingUpdate, setPendingUpdate] = useState<Update | null>(null);
  const [shortcuts, setShortcutState] = useState<ShortcutSettings>({
    open_widget_center: "Alt+W",
    toggle_widget_visibility: "Alt+Shift+W",
    start_recording: "Alt+R",
    pause_recording: "Alt+P",
  });
  const [widgetList, setWidgetList] = useState<WidgetConfig[]>([]);
  const [widgetPermissions, setWidgetPermissions] = useState<Record<string, WidgetPermissionEntry[]>>({});
  const [widgetAutoBlur, setWidgetAutoBlur] = useState<Record<string, boolean>>({});
  const [autoBlurDialogOpen, setAutoBlurDialogOpen] = useState(false);
  const [contrastMessage, setContrastMessage] = useState<string | null>(null);

  // v2.0.0 data health state
  const [integrityResult, setIntegrityResult] = useState<DataIntegrityResult | null>(null);
  const [gapResult, setGapResult] = useState<DataGapResult | null>(null);
  const [orphanRows, setOrphanRows] = useState<OrphanRowResult[] | null>(null);
  const [migrationRehearsal, setMigrationRehearsal] = useState<MigrationRehearsalReport | null>(null);
  const [migrationStatus, setMigrationStatus] = useState<MigrationStatus | null>(null);
  const [migrationBusy, setMigrationBusy] = useState(false);
  const [dataHealthActionError, setDataHealthActionError] = useState<string | null>(null);

  // v2.0.0 retention/archive state
  const [archiveSchedulerSettings, setArchiveSchedulerSettingsState] = useState<ArchiveSchedulerSettings>({
    enabled: false,
    daily_run_hour: 2,
    run_on_battery: true,
  });
  const [archiveSettingsLoading, setArchiveSettingsLoading] = useState(false);
  const [compressionResult, setCompressionResult] = useState<CompressionResult | null>(null);
  const [compressDays, setCompressDays] = useState(30);
  const [compressBusy, setCompressBusy] = useState(false);

  // v2.0.0 profiles state
  const [profiles, setProfiles] = useState<ProfileInfo[]>([]);
  const [currentProfile, setCurrentProfile] = useState<string>("default");
  const [profileDialogOpen, setProfileDialogOpen] = useState(false);
  const [newProfileName, setNewProfileName] = useState("");
  const [profilesBusy, setProfilesBusy] = useState<boolean>(false);

  // v2.0.0 legacy data import state
  const [legacyDataInfo, setLegacyDataInfo] = useState<LegacyDataInfo | null>(null);
  const [legacyImportBusy, setLegacyImportBusy] = useState(false);

  // v2.0.0 encryption state
  const [encryptionStatus, setEncryptionStatus] = useState<EncryptionStatus | null>(null);
  const [encryptionPassphrase, setEncryptionPassphrase] = useState("");
  const [encryptionBusy, setEncryptionBusy] = useState(false);

  const {
    theme,
    setTheme,
    appBackgroundImage,
    widgetBackgroundImage,
    appBackgroundFit,
    widgetBackgroundFit,
    appBackgroundOverlay,
    widgetBackgroundOverlay,
    appBackgroundBlur,
    widgetBackgroundBlur,
    skinPalette,
    setAppBackgroundImage,
    setWidgetBackgroundImage,
    setAppBackgroundFit,
    setWidgetBackgroundFit,
    setAppBackgroundOverlay,
    setWidgetBackgroundOverlay,
    setAppBackgroundBlur,
    setWidgetBackgroundBlur,
    setSkinPalette,
    monitoringActive,
    setMonitoringActive,
    samplingIntervalMs,
    setSamplingInterval,
    debounceMs,
    setDebounce,
    setAutoOpenWidgets: setStoreAutoOpenWidgets,
    ignoreSystemProcesses,
    setIgnoreSystemProcesses,
    idleTimePolicy,
    setIdleTimePolicy,
    trackWindowTitles,
    setTrackWindowTitles,
    weekStartDay,
    setWeekStartDay,
    excludeTimelens,
    setExcludeTimelens,
    notificationQuietHoursEnabled,
    notificationQuietStart,
    notificationQuietEnd,
    notificationCooldownMin,
    setNotificationQuietHoursEnabled,
    setNotificationQuietStart,
    setNotificationQuietEnd,
    setNotificationCooldownMin,
    reducedMotion,
    compactWidgets,
    setCompactWidgets,
    animationMode,
    setAnimationMode,
    animationConfig,
    setAnimationConfig,
    updateMode,
    setUpdateMode,
  } = useSettingsStore();

  const updateSkin = (kind: "app" | "widget", path: string) => {
    if (kind === "app") setAppBackgroundImage(path);
    else setWidgetBackgroundImage(path);
    void emit("timelens-skin-changed", {
      app: kind === "app" ? path : appBackgroundImage,
      widget: kind === "widget" ? path : widgetBackgroundImage,
      appBackgroundImage: kind === "app" ? path : appBackgroundImage,
      widgetBackgroundImage: kind === "widget" ? path : widgetBackgroundImage,
      appFit: appBackgroundFit,
      widgetFit: widgetBackgroundFit,
      appOverlay: appBackgroundOverlay,
      widgetOverlay: widgetBackgroundOverlay,
      appBlur: appBackgroundBlur,
      widgetBlur: widgetBackgroundBlur,
    });
  };

  const updateSkinOptions = (
    kind: "app" | "widget",
    fit: "cover" | "contain" | "stretch",
    overlay: number,
    blur: number,
  ) => {
    if (kind === "app") {
      setAppBackgroundFit(fit);
      setAppBackgroundOverlay(overlay);
      setAppBackgroundBlur(blur);
    } else {
      setWidgetBackgroundFit(fit);
      setWidgetBackgroundOverlay(overlay);
      setWidgetBackgroundBlur(blur);
    }
    void emit("timelens-skin-changed", {
      app: appBackgroundImage,
      widget: widgetBackgroundImage,
      appFit: kind === "app" ? fit : appBackgroundFit,
      widgetFit: kind === "widget" ? fit : widgetBackgroundFit,
      appOverlay: kind === "app" ? overlay : appBackgroundOverlay,
      widgetOverlay: kind === "widget" ? overlay : widgetBackgroundOverlay,
      appBlur: kind === "app" ? blur : appBackgroundBlur,
      widgetBlur: kind === "widget" ? blur : widgetBackgroundBlur,
    });
  };

  const updatePalette = (palette: SkinPaletteId) => {
    setSkinPalette(palette);
    void emit("timelens-skin-changed", { skinPalette: palette });
  };

  const chooseSkinImage = async (kind: "app" | "widget") => {
    try {
      const selected = await openFileDialog({
        multiple: false,
        directory: false,
        filters: [{ name: "Images", extensions: ["png", "jpg", "jpeg", "webp", "gif"] }],
      });
      if (typeof selected === "string") {
        const relativePath = await api.importSkinImage(selected);
        updateSkin(kind, relativePath);
      }
    } catch {
      // A cancelled or unavailable native picker leaves the current skin unchanged.
    }
  };

  useEffect(() => {
    api.getAppSettings()
      .then((s) => {
        setLaunchAtStartup(s.launch_at_startup);
        setSilentStartup(s.silent_startup);
        setAutoOpenWidgets(s.auto_open_widgets);
        setIgnoreSystemProcesses(s.ignore_system_processes);
        setIdleTimePolicy(s.idle_time_policy);
        setTrackWindowTitles(s.track_window_titles);
        setShortcutState(s.shortcuts);
      })
      .catch(() => {});

    api.getLocalApiSecuritySettings()
      .then(setLocalApiSecurity)
      .catch(() => {});

    api.getApiClientAllowlist()
      .then((list) => setApiAllowlistText(list.join("\n")))
      .catch(() => {});

    api.listApiTokens()
      .then(setApiTokens)
      .catch(() => {});

    api.getApiAuditLog(40, 0)
      .then(setApiAuditLogs)
      .catch(() => {});

    api.getTrayIconStyle()
      .then((s) => setTrayIconStyleState(s as "auto" | "color" | "black" | "white"))
      .catch(() => {});

    api.getInstallChannelInfo()
      .then(setInstallChannelInfo)
      .catch(() => {});

    api.getDataHealthSummary()
      .then(setDataHealth)
      .catch(() => {});

    api.getRetentionPolicyInfo()
      .then(setRetentionInfo)
      .catch(() => {});

    api.getTrackingTransparency()
      .then(setTrackingTransparency)
      .catch(() => {});

    // v2.0.0 initial loads
    api.getMigrationStatus()
      .then(setMigrationStatus)
      .catch(() => {});

    api.getArchiveSchedulerSettings()
      .then(setArchiveSchedulerSettingsState)
      .catch(() => {});

    api.listProfiles()
      .then(setProfiles)
      .catch(() => {});

    api.getCurrentProfile()
      .then(setCurrentProfile)
      .catch(() => {});

    api.detectLegacyData()
      .then(setLegacyDataInfo)
      .catch(() => {});

    api.getDatabaseEncryptionStatus()
      .then(setEncryptionStatus)
      .catch(() => {});

    const mergeOptions = (incoming: ExecutableOption[]) => {
      setExecutableOptions((prev) => {
        const map = new Map<string, ExecutableOption>();
        for (const row of [...prev, ...incoming]) {
          if (!row.exe_path) continue;
          map.set(row.exe_path, row);
        }
        return Array.from(map.values());
      });
    };

    api.getRecentExecutables(300)
      .then((recent) => {
        mergeOptions(recent);

        // Auto-seed TimeLens exclusion on first run
        api.getIgnoredApps().then((ignored) => {
          const normalized = ignored.map(normalizeExePath);
          setIgnoredAppsState(normalized);
          if (normalized.length === 0 && excludeTimelens) {
            const tlExes = recent
              .filter((x) => normalizeExePath(x.exe_path).includes("timelens"))
              .map((x) => normalizeExePath(x.exe_path));
            if (tlExes.length > 0) {
              setIgnoredAppsState(tlExes);
              api.setIgnoredApps(tlExes).catch(() => {});
            }
          }
        }).catch(() => {});
      })
      .catch(() => {});

    // Load running executables in background to avoid blocking settings UI.
    api.getRunningExecutables()
      .then((running) => mergeOptions(running))
      .catch(() => {});

    const fade = localStorage.getItem("timelens-widget-fade-on-blur");
    setFadeOnBlur(fade !== "0");

    // Load widget permission matrix for the widgets settings panel.
    const loadWidgetPermissions = async () => {
      try {
        const widgets = await api.getAllWidgets();
        setWidgetList(widgets);
        const entries = await Promise.all(
          widgets.map(async (w) => {
            try {
              const perms = await api.getWidgetPermissionMatrix(w.id);
              return [w.id, perms] as [string, WidgetPermissionEntry[]];
            } catch {
              return [w.id, []] as [string, WidgetPermissionEntry[]];
            }
          })
        );
        setWidgetPermissions(Object.fromEntries(entries));
      } catch {
        setWidgetList([]);
        setWidgetPermissions({});
      }
    };
    void loadWidgetPermissions();
  }, [excludeTimelens, setIdleTimePolicy, setIgnoreSystemProcesses, setTrackWindowTitles]);

  useEffect(() => {
    let disposed = false;
    api.getLaunchPrivilege()
      .then((privilege) => {
        if (disposed) return;
        setLaunchPrivilege(privilege);
        setLaunchPrivilegeError(null);
      })
      .catch(() => {
        if (!disposed) setLaunchPrivilegeError(t("startup.adminStatusFailed"));
      });
    return () => { disposed = true; };
  }, [t]);

  // Load per-widget auto-blur preferences when the widget list is known.
  useEffect(() => {
    const next: Record<string, boolean> = {};
    widgetList.forEach((w) => {
      try {
        next[w.id] = localStorage.getItem(`${w.id}-auto-blur`) === "1";
      } catch {
        next[w.id] = false;
      }
    });
    setWidgetAutoBlur(next);
  }, [widgetList]);

  const setShortcut = (key: keyof ShortcutSettings, value: string) => {
    setShortcutState((prev) => ({ ...prev, [key]: value }));
  };

  const normalizeExePath = (p: string) => p.trim().replace(/\//g, "\\").toLowerCase();

  const toggleIgnoredApp = (exePath: string) => {
    const normalized = normalizeExePath(exePath);
    setIgnoredAppsState((prev) =>
      prev.includes(normalized)
        ? prev.filter((p) => p !== normalized)
        : [...prev, normalized]
    );
  };

  const addPickedExcludedApp = (appName: string, exePath: string) => {
    if (!exePath) return;
    const normalized = normalizeExePath(exePath);
    setIgnoredAppsState((prev) => (prev.includes(normalized) ? prev : [...prev, normalized]));
    setExecutableOptions((prev) => {
      if (prev.some((x) => normalizeExePath(x.exe_path) === normalized)) return prev;
      return [{ app_name: appName, exe_path: exePath }, ...prev];
    });
    setExcludePickerValue("");
  };

  const refreshReliabilityPanels = async () => {
    try {
      const [health, retention, transparency, migration, archiveSettings] = await Promise.all([
        api.getDataHealthSummary(),
        api.getRetentionPolicyInfo(),
        api.getTrackingTransparency(),
        api.getMigrationStatus(),
        api.getArchiveSchedulerSettings(),
      ]);
      setDataHealth(health);
      setRetentionInfo(retention);
      setTrackingTransparency(transparency);
      setMigrationStatus(migration);
      setArchiveSchedulerSettingsState(archiveSettings);
    } catch {
      // keep silent to preserve current settings behavior
    }
  };

  const refreshApiGovernancePanels = async () => {
    setApiGovernanceBusy("refresh");
    try {
      const [settings, allowlist, tokens, logs] = await Promise.all([
        api.getLocalApiSecuritySettings(),
        api.getApiClientAllowlist(),
        api.listApiTokens(),
        api.getApiAuditLog(40, 0),
      ]);
      setLocalApiSecurity(settings);
      setApiAllowlistText(allowlist.join("\n"));
      setApiTokens(tokens);
      setApiAuditLogs(logs);
      setApiGovernanceMessage(t("apiSecurity.msgRefreshed"));
    } catch (error) {
      setApiGovernanceMessage(error instanceof Error ? error.message : t("apiSecurity.msgRefreshFailed"));
    } finally {
      setApiGovernanceBusy(null);
    }
  };

  const loadExtensionBridgeKey = useCallback(async () => {
    setExtensionBridgeBusy("load");
    setExtensionBridgeMessage(null);
    try {
      setExtensionBridgeKey(await api.getExtensionBridgeKey());
    } catch (error) {
      setExtensionBridgeMessage(error instanceof Error ? error.message : t("extensionBridge.loadFailed"));
    } finally {
      setExtensionBridgeBusy(null);
    }
  }, [t]);

  const rotateExtensionBridgeKey = useCallback(async () => {
    try {
      if (!await tauriConfirm(t("extensionBridge.confirmRotateKey"), t("extensionBridge.rotateKey"))) return;
      setExtensionBridgeBusy("rotate");
      setExtensionBridgeMessage(null);
      setExtensionBridgeKey(await api.rotateExtensionBridgeKey());
      setExtensionBridgeMessage(t("extensionBridge.rotated"));
    } catch (error) {
      setExtensionBridgeMessage(error instanceof Error ? error.message : t("extensionBridge.rotateFailed"));
    } finally {
      setExtensionBridgeBusy(null);
    }
  }, [t, tauriConfirm]);

  useEffect(() => {
    if (activeSection === "extensionBridge" && extensionBridgeKey === null) {
      void loadExtensionBridgeKey();
    }
  }, [activeSection, extensionBridgeKey, loadExtensionBridgeKey]);

  const saveApiSecuritySettings = async (patch: Partial<LocalApiSecuritySettings>) => {
    setApiGovernanceBusy("settings");
    setApiGovernanceMessage(null);
    try {
      await api.setLocalApiSecuritySettings(patch);
      const next = { ...localApiSecurity, ...patch };
      setLocalApiSecurity(next);
      setApiGovernanceMessage(t("apiSecurity.msgSettingsUpdated"));
    } catch (error) {
      setApiGovernanceMessage(error instanceof Error ? error.message : t("apiSecurity.msgSettingsFailed"));
    } finally {
      setApiGovernanceBusy(null);
    }
  };

  const issueScopedToken = async () => {
    setApiGovernanceBusy("issue");
    setApiGovernanceMessage(null);
    try {
      const issued = await api.issueApiToken(
        newTokenLabel.trim(),
        newTokenDataScopes,
        newTokenOperationScopes
      );
      setLastIssuedToken(issued.token);
      const tokens = await api.listApiTokens();
      setApiTokens(tokens);
      setApiGovernanceMessage(t("apiSecurity.msgTokenIssued"));
    } catch (error) {
      setApiGovernanceMessage(error instanceof Error ? error.message : t("apiSecurity.msgTokenIssueFailed"));
    } finally {
      setApiGovernanceBusy(null);
    }
  };

  const persistAllowlist = async () => {
    setApiGovernanceBusy("allowlist");
    setApiGovernanceMessage(null);
    try {
      const list = apiAllowlistText
        .split(/\r?\n/)
        .map((s) => s.trim())
        .filter(Boolean);
      await api.setApiClientAllowlist(list);
      setApiGovernanceMessage(t("apiSecurity.msgAllowlistSaved", { count: list.length }));
    } catch (error) {
      setApiGovernanceMessage(error instanceof Error ? error.message : t("apiSecurity.msgAllowlistFailed"));
    } finally {
      setApiGovernanceBusy(null);
    }
  };

  const previewRepairAssistant = async () => {
    setRepairError(null);
    try {
      const preview = await api.repairDataIssues(true);
      setRepairPreview(preview);
      setRepairRunMode("preview");
    } catch (error) {
      setRepairError(error instanceof Error ? error.message : t("dataHealth.repairFailed"));
    }
  };

  const applyRepairAssistant = async () => {
    setRepairing(true);
    setRepairError(null);
    try {
      const result = await Promise.race([
        api.repairDataIssues(false),
        new Promise<never>((_, reject) => {
          setTimeout(() => reject(new Error(t("dataHealth.repairTimeout"))), 30000);
        }),
      ]);
      setRepairPreview(result);
      setRepairRunMode("apply");
      await refreshReliabilityPanels();
    } catch (error) {
      setRepairError(error instanceof Error ? error.message : t("dataHealth.repairFailed"));
    } finally {
      setRepairing(false);
    }
  };

  const formatBytes = (bytes: number) => {
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
    return `${(bytes / 1024 / 1024 / 1024).toFixed(1)} GB`;
  };

  const runRetentionArchive = async () => {
    setRetentionRunning(true);
    try {
      const result = await api.runLocalArchiveNow();
      setRetentionRunResult(result);
      await refreshReliabilityPanels();
    } finally {
      setRetentionRunning(false);
    }
  };

  const checkForUpdatesNow = async () => {
    setCheckingUpdate(true);
    setUpdateCheckResult(null);
    setUpdateFlow({ phase: "checking" });
    try {
      const update = await checkUpdater();
      if (update) {
        setPendingUpdate(update);
        setUpdateFlow(transitionUpdateFlow({ phase: "checking" }, { type: "available", version: update.version }));
        setUpdateCheckResult({ status: "available", version: update.version });
      } else {
        setUpdateFlow(transitionUpdateFlow({ phase: "checking" }, { type: "none" }));
        setUpdateCheckResult({ status: "upToDate" });
      }
    } catch (error) {
      setUpdateFlow({ phase: "error", message: error instanceof Error ? error.message : t("about.checkFailed") });
      setUpdateCheckResult({
        status: "error",
        message: error instanceof Error ? error.message : t("about.checkFailed"),
      });
    } finally {
      setCheckingUpdate(false);
    }
  };

  const downloadUpdate = async () => {
    if (!pendingUpdate || updateFlow.phase !== "download-confirmation") return;
    if (!(await tauriConfirm(t("about.downloadConfirm", { version: pendingUpdate.version }), t("about.updateTitle")))) return;
    setUpdateFlow(transitionUpdateFlow(updateFlow, { type: "download-confirmed" }));
    try {
      await pendingUpdate.download((event) => {
        if (event.event === "Progress") {
          setUpdateFlow((current) => transitionUpdateFlow(current, { type: "download-progress", progress: null }));
        }
      });
      setUpdateFlow((current) => transitionUpdateFlow(current, { type: "downloaded" }));
    } catch (error) {
      setUpdateFlow({ phase: "error", message: error instanceof Error ? error.message : t("about.checkFailed") });
    }
  };

  const installUpdate = async () => {
    if (!pendingUpdate || updateFlow.phase !== "install-confirmation") return;
    if (!(await tauriConfirm(t("about.installConfirm", { version: pendingUpdate.version }), t("about.updateTitle")))) return;
    setUpdateFlow(transitionUpdateFlow(updateFlow, { type: "install-confirmed" }));
    await pendingUpdate.install();
  };

  // v2.0.0 data health actions
  const runCheckDataIntegrity = async () => {
    setDataHealthActionError(null);
    try {
      const result = await api.checkDataIntegrity();
      setIntegrityResult(result);
    } catch (error) {
      setDataHealthActionError(error instanceof Error ? error.message : t("dataHealth.actionFailed"));
    }
  };

  const runScanDataGaps = async () => {
    setDataHealthActionError(null);
    try {
      const result = await api.scanDataGaps();
      setGapResult(result);
    } catch (error) {
      setDataHealthActionError(error instanceof Error ? error.message : t("dataHealth.actionFailed"));
    }
  };

  const runCheckOrphanRows = async () => {
    setDataHealthActionError(null);
    try {
      const result = await api.checkOrphanRows();
      setOrphanRows(result);
    } catch (error) {
      setDataHealthActionError(error instanceof Error ? error.message : t("dataHealth.actionFailed"));
    }
  };

  const runMigrationRehearsalNow = async () => {
    setMigrationBusy(true);
    setDataHealthActionError(null);
    try {
      const report = await api.runMigrationRehearsal();
      setMigrationRehearsal(report);
    } catch (error) {
      setDataHealthActionError(error instanceof Error ? error.message : t("dataHealth.rehearsalFailed"));
    } finally {
      setMigrationBusy(false);
    }
  };

  const refreshMigrationStatusNow = async () => {
    try {
      const status = await api.getMigrationStatus();
      setMigrationStatus(status);
    } catch {
      // keep silent
    }
  };

  // v2.0.0 archive scheduler
  const saveArchiveSchedulerSettings = async (patch: Partial<ArchiveSchedulerSettings>) => {
    const next = { ...archiveSchedulerSettings, ...patch };
    setArchiveSchedulerSettingsState(next);
    setArchiveSettingsLoading(true);
    try {
      await api.setArchiveSchedulerSettings(next);
    } catch (error) {
      setDataHealthActionError(error instanceof Error ? error.message : t("retention.schedulerSaveFailed"));
    } finally {
      setArchiveSettingsLoading(false);
    }
  };

  const runCompressArchives = async () => {
    setCompressBusy(true);
    setDataHealthActionError(null);
    try {
      const result = await api.compressArchiveOlderThanDays(compressDays);
      setCompressionResult(result);
    } catch (error) {
      setDataHealthActionError(error instanceof Error ? error.message : t("retention.compressFailed"));
    } finally {
      setCompressBusy(false);
    }
  };

  // v2.0.0 profiles
  const refreshProfiles = async () => {
    try {
      const [list, current] = await Promise.all([api.listProfiles(), api.getCurrentProfile()]);
      setProfiles(list);
      setCurrentProfile(current);
    } catch {
      // keep silent
    }
  };

  const handleImportLegacyData = useCallback(async () => {
    if (!legacyDataInfo?.can_import) return;
    if (!(await tauriConfirm(t("profiles.importLegacyConfirm", { path: legacyDataInfo.source_path ?? "" }), t("profiles.title")))) {
      return;
    }
    setLegacyImportBusy(true);
    setDataHealthActionError(null);
    try {
      await api.importLegacyData();
    } catch (error) {
      setDataHealthActionError(
        error instanceof Error ? error.message : t("profiles.importLegacyFailed")
      );
      setLegacyImportBusy(false);
    }
  }, [legacyDataInfo, t, tauriConfirm]);

  // Prompt once to import legacy 1.x data when the default profile is empty.
  useEffect(() => {
    if (!legacyDataInfo?.can_import) return;
    const flagKey = "timelens-legacy-import-prompt-shown";
    if (localStorage.getItem(flagKey)) return;
    localStorage.setItem(flagKey, "1");

    void (async () => {
      const confirmed = await tauriConfirm(t("profiles.importLegacyPrompt"), t("profiles.title"));
      if (confirmed) {
        void handleImportLegacyData();
      }
    })();
  }, [legacyDataInfo, t, handleImportLegacyData, tauriConfirm]);

  async function handleCreateProfile() {
    const name = newProfileName.trim();
    if (!name) return;
    setProfilesBusy(true);
    try {
      await api.createProfile(name);
      setNewProfileName("");
      setProfileDialogOpen(false);
      await refreshProfiles();
    } catch (error) {
      setDataHealthActionError(error instanceof Error ? error.message : t("profiles.createFailed"));
    } finally {
      setProfilesBusy(false);
    }
  }

  // v2.0.0 encryption
  const refreshEncryptionStatus = async () => {
    try {
      const status = await api.getDatabaseEncryptionStatus();
      setEncryptionStatus(status);
    } catch {
      // keep silent
    }
  };

  const handleEnableEncryption = async () => {
    const pass = encryptionPassphrase.trim();
    if (!pass) {
      setDataHealthActionError(t("encryption.passphraseRequired"));
      return;
    }
    if (!(await tauriConfirm(t("encryption.enableConfirm"), t("encryption.title")))) return;
    setEncryptionBusy(true);
    setDataHealthActionError(null);
    try {
      await api.enableDatabaseEncryption(pass);
    } catch (error) {
      setDataHealthActionError(error instanceof Error ? error.message : t("encryption.enableFailed"));
      setEncryptionBusy(false);
    }
  };

  const handleDisableEncryption = async () => {
    const pass = encryptionPassphrase.trim();
    if (!pass) {
      setDataHealthActionError(t("encryption.passphraseRequired"));
      return;
    }
    if (!(await tauriConfirm(t("encryption.disableConfirm"), t("encryption.title")))) return;
    setEncryptionBusy(true);
    setDataHealthActionError(null);
    try {
      await api.disableDatabaseEncryption(pass);
    } catch (error) {
      setDataHealthActionError(error instanceof Error ? error.message : t("encryption.disableFailed"));
      setEncryptionBusy(false);
    }
  };

  const showStartupSettings =
    installChannelInfo?.platform === "windows" || installChannelInfo?.platform === "macos";
  const activeApiTokenCount = apiTokens.filter((token) => !token.revoked_at).length;
  const sectionCards: Array<{
    key: NonNullable<typeof activeSection>;
    title: string;
    description: string;
    icon: React.ElementType;
    keywords: string[];
  }> = [
    { key: "general", title: t("general"), description: t("generalDesc"), icon: Sun, keywords: [t("language")] },
    { key: "appearance", title: t("appearance"), description: t("appearanceDesc"), icon: Moon, keywords: [t("theme.label"), t("skin.appBackground"), t("skin.widgetBackground"), t("animation.title"), "motion", "animation"] },
    { key: "aiAssistant", title: t("aiAssistant.title"), description: t("aiAssistant.description"), icon: Sparkles, keywords: [t("aiAssistant.provider"), t("aiAssistant.apiKey"), "llm", "ai"] },
    { key: "trayIcon", title: t("trayIconStyle.label"), description: t("trayIconDesc"), icon: PanelsTopLeft, keywords: [t("trayIconStyle.auto"), t("trayIconStyle.color"), t("trayIconStyle.black"), t("trayIconStyle.white")] },
    { key: "privacyCenter", title: t("privacyCenter.title"), description: t("privacyCenterDesc"), icon: Lock, keywords: [t("privacyCenter.subtitle"), t("apiSecurity.title"), t("backup.title"), t("transparency.title")] },
    { key: "tracking", title: t("tracking.title"), description: t("trackingDesc"), icon: Activity, keywords: [t("tracking.active"), t("tracking.samplingInterval"), t("tracking.idleTimePolicy")] },
    { key: "startup", title: t("startup.title"), description: t("startupDesc"), icon: Rocket, keywords: [t("startup.launchAtStartup"), t("startup.silentStartup"), t("startup.autoOpenWidgets")] },
    { key: "widgets", title: t("widgets.title"), description: t("widgetsDesc"), icon: PanelsTopLeft, keywords: [t("widgets.fadeOnBlur")] },
    { key: "shortcuts", title: t("shortcuts.title"), description: t("shortcutsDesc"), icon: Keyboard, keywords: [t("shortcuts.openWidgetCenter"), t("shortcuts.toggleWidgetVisibility")] },
    { key: "data", title: t("data.title"), description: t("dataDesc"), icon: Database, keywords: [t("data.excludeApps")] },
    { key: "dataHealth", title: t("dataHealth.title"), description: t("dataHealthDesc"), icon: Database, keywords: [t("dataHealth.integrity"), t("dataHealth.applyRepair")] },
    { key: "backup", title: t("backup.title"), description: t("backupDesc"), icon: Database, keywords: [t("backup.exportAction"), t("backup.applyAction")] },
    { key: "retention", title: t("retention.title"), description: t("retentionDesc"), icon: Rocket, keywords: [t("retention.current"), t("retention.runNow")] },
    { key: "encryption", title: t("encryption.title"), description: t("encryptionDesc"), icon: Shield, keywords: [t("encryption.status"), t("encryption.enable")] },
    { key: "transparency", title: t("transparency.title"), description: t("transparencyDesc"), icon: Info, keywords: [t("transparency.active"), t("transparency.fields")] },
    { key: "extensionBridge", title: t("extensionBridge.title"), description: t("extensionBridgeDesc"), icon: Lock, keywords: [t("extensionBridge.key"), "bridge", "extension"] },
    { key: "about", title: t("about.title"), description: t("aboutDesc"), icon: Info, keywords: [t("about.version"), "github"] },
  ];
  const settingSearchLower = settingSearch.trim().toLowerCase();
  const filteredSectionCards = sectionCards.filter((section) => {
    if (!settingSearchLower) return true;
    const haystacks = [section.title, ...section.keywords].map((item) => item.toLowerCase());
    return haystacks.some((item) => item.includes(settingSearchLower));
  });

  return (
    <div className="p-6 space-y-5 animate-fade-in">
      {/* Header */}
      <div>
        <h1 className="text-xl font-bold text-text-primary">{t("title")}</h1>
        <p className="text-text-muted text-xs mt-0.5">
          {activeSection ? t("subtitle") : t("subtitle")}
        </p>
      </div>

      {!activeSection && (
        <>
        <div className="relative">
          <Search size={14} className="absolute left-3 top-1/2 -translate-y-1/2 text-text-muted pointer-events-none" />
          <input
            type="text"
            value={settingSearch}
            onChange={(e) => setSettingSearch(e.target.value)}
            placeholder={t("searchPlaceholder")}
            className="w-full pl-8 pr-3 py-2 bg-surface-hover border border-surface-border rounded-xl text-sm text-text-primary placeholder:text-text-muted outline-none focus:border-accent-blue transition-colors"
          />
        </div>
        <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3">
          {filteredSectionCards.map(({ key, title, description, icon: Icon }) => (
            <SettingsCard
              key={key}
              icon={Icon}
              title={title}
              description={description}
              onClick={() => setActiveSection(key)}
            />
          ))}
        </div>
        {filteredSectionCards.length === 0 && (
          <p className="text-xs text-text-muted text-center">{t("searchNoResult")}</p>
        )}
        </>
      )}

      {activeSection && (
        <button
          onClick={() => setActiveSection(null)}
          className="inline-flex items-center gap-1.5 text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-accent-blue/10 hover:text-accent-blue transition-colors"
        >
          <ArrowLeft size={13} />
          {t("common:previous")}
        </button>
      )}

      {/* General */}
      {activeSection === "general" && (
      <SettingsCard icon={Sun} title={t("general")} description={t("generalDesc")}>
        <SettingsRow label={t("language")}>
          <LanguageSwitcher />
        </SettingsRow>
      </SettingsCard>
      )}

      {/* Appearance */}
      {activeSection === "appearance" && (
      <SettingsCard icon={Moon} title={t("appearance")} description={t("appearanceDesc")}>
        <VisualStudio />
        <NavigationStudio />
        <SettingsRow label={t("theme.label")}>
          <div className="flex gap-2">
            {(["dark", "light", "system"] as const).map((th) => (
              <button
                key={th}
                onClick={() => {
                  setTheme(th);
                  void emit("timelens-theme-changed", th).catch((error) => {
                    console.error("Failed to synchronize theme", error);
                  });
                }}
                className={clsx(
                  "px-3 py-1.5 rounded-lg text-xs border transition-colors",
                  theme === th
                    ? "border-accent-blue bg-accent-blue/15 text-accent-blue font-medium"
                    : "border-surface-border text-text-muted hover:text-accent-blue hover:bg-accent-blue/10"
                )}
              >
                {t(`theme.${th}`)}
              </button>
            ))}
          </div>
        </SettingsRow>
        <SettingsRow label={t("skin.palette")}>
          <div className="flex flex-wrap justify-end gap-2">
            {SKIN_PALETTES.map((palette) => (
              <button
                key={palette.id}
                onClick={() => updatePalette(palette.id)}
                title={t(`skin.palettes.${palette.id}`)}
                aria-label={t(`skin.palettes.${palette.id}`)}
                className={clsx(
                  "flex items-center gap-1.5 rounded-lg border px-2 py-1.5 text-xs transition-colors",
                  skinPalette === palette.id ? "border-accent-blue bg-accent-blue/15 text-accent-blue font-medium" : "border-surface-border text-text-muted hover:text-accent-blue hover:bg-accent-blue/10"
                )}
              >
                <Palette size={12} />
                <span>{t(`skin.palettes.${palette.id}`)}</span>
                <span className="flex gap-0.5" aria-hidden="true">
                  {[palette.accentBlue, palette.accentTeal, palette.accentOrange].map((color) => <span key={color} className="h-2.5 w-2.5 rounded-full" style={{ backgroundColor: color }} />)}
                </span>
              </button>
            ))}
          </div>
        </SettingsRow>
        <SettingsRow label={t("accessibility.compactWidgets")}>
          <input type="checkbox" className="ui-checkbox" checked={compactWidgets} onChange={(event) => setCompactWidgets(event.target.checked)} aria-label={t("accessibility.compactWidgets")} />
        </SettingsRow>

        {/* Animation & Motion Controls */}
        <div className="pt-3 border-t border-surface-border/60 space-y-3">
          <div className="flex items-center gap-2">
            <Zap size={15} className="text-accent-blue shrink-0" />
            <div>
              <h4 className="text-xs font-semibold text-text-primary">{t("animation.title")}</h4>
              <p className="text-[11px] text-text-muted">{t("animation.description")}</p>
            </div>
          </div>

          <SettingsRow label={t("animation.mode")}>
            <div className="flex flex-wrap gap-1.5 justify-end">
              {(["full", "reduced", "disabled"] as const).map((m) => (
                <button
                  key={m}
                  type="button"
                  onClick={() => setAnimationMode(m)}
                  className={clsx(
                    "px-2.5 py-1 rounded-lg text-xs border transition-colors",
                    animationMode === m
                      ? "border-accent-blue bg-accent-blue/15 text-accent-blue font-medium"
                      : "border-surface-border text-text-muted hover:text-accent-blue hover:bg-accent-blue/10"
                  )}
                >
                  {t(m === "full" ? "animation.modeFull" : m === "reduced" ? "animation.modeReduced" : "animation.modeDisabled")}
                </button>
              ))}
            </div>
          </SettingsRow>

          {/* Animation Control List (Flat SettingsRows, no grey container background) */}
          {[
            { key: "pageTransitions", titleKey: "animation.pageTransitions", hintKey: "animation.pageTransitionsHint" },
            { key: "cardHover", titleKey: "animation.cardHover", hintKey: "animation.cardHoverHint" },
            { key: "modalAnimations", titleKey: "animation.modalAnimations", hintKey: "animation.modalAnimationsHint" },
            { key: "widgetAnimations", titleKey: "animation.widgetAnimations", hintKey: "animation.widgetAnimationsHint" },
            { key: "chartAnimations", titleKey: "animation.chartAnimations", hintKey: "animation.chartAnimationsHint" },
            { key: "pulseEffects", titleKey: "animation.pulseEffects", hintKey: "animation.pulseEffectsHint" },
          ].map((opt) => {
            const k = opt.key as keyof typeof animationConfig;
            const isChecked = animationMode !== "disabled" && (animationConfig ? animationConfig[k] : true);
            return (
              <SettingsRow key={opt.key} label={t(opt.titleKey)}>
                <input
                  type="checkbox"
                  className="ui-checkbox shrink-0"
                  disabled={animationMode === "disabled"}
                  checked={isChecked}
                  onChange={(e) => setAnimationConfig({ [k]: e.target.checked })}
                  aria-label={t(opt.titleKey)}
                />
              </SettingsRow>
            );
          })}
        </div>
        <div className="flex flex-wrap justify-end gap-2">
          <button
            onClick={() => {
              const styles = getComputedStyle(document.documentElement);
              const foreground = parseColor(styles.getPropertyValue("--text-primary"));
              const background = parseColor(styles.getPropertyValue("--surface"));
              const ratio = foreground && background ? (Math.max(relativeLuminance(foreground), relativeLuminance(background)) + 0.05) / (Math.min(relativeLuminance(foreground), relativeLuminance(background)) + 0.05) : null;
              setContrastMessage(ratio === null ? t("skin.contrastUnavailable") : t(ratio >= 4.5 ? "skin.contrastPass" : "skin.contrastFail", { ratio: ratio.toFixed(2) }));
            }}
            className="text-xs border border-surface-border rounded-lg px-2.5 py-1.5 text-text-secondary"
          >{t("skin.checkContrast")}</button>
          <button
            onClick={() => {
              const diagnostic = { version: 1, theme, appearance: { appBackground: !!appBackgroundImage, widgetBackground: !!widgetBackgroundImage, appFit: appBackgroundFit, widgetFit: widgetBackgroundFit, appOverlay: appBackgroundOverlay, widgetOverlay: widgetBackgroundOverlay, appBlur: appBackgroundBlur, widgetBlur: widgetBackgroundBlur, reducedMotion, compactWidgets } };
              const stamp = new Date().toISOString().slice(0, 19).replace(/[:T]/g, "-");
              const blob = new Blob([JSON.stringify(diagnostic, null, 2)], { type: "application/json" });
              const url = URL.createObjectURL(blob);
              const link = document.createElement("a"); link.href = url; link.download = `timelens-skin-diagnostic-${stamp}.json`; link.click(); URL.revokeObjectURL(url);
            }}
            className="text-xs border border-surface-border rounded-lg px-2.5 py-1.5 text-text-secondary"
          >{t("skin.exportDiagnostic")}</button>
        </div>
        {contrastMessage && <p className="text-xs text-text-muted text-right">{contrastMessage}</p>}
        <SettingsRow label={t("skin.appBackground")}>
          <div className="flex items-center gap-2 min-w-0">
            <span className="text-[11px] text-text-muted truncate max-w-48" title={appBackgroundImage || t("skin.none")}>
              {appBackgroundImage || t("skin.none")}
            </span>
            <button
              onClick={() => void chooseSkinImage("app")}
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs border border-surface-border text-text-secondary hover:text-text-primary transition-colors"
            >
              <Image size={12} /> {t("skin.choose")}
            </button>
            {appBackgroundImage && (
              <button
                onClick={() => updateSkin("app", "")}
                className="text-xs text-accent-red hover:underline"
              >
                {t("skin.clear")}
              </button>
            )}
          </div>
        </SettingsRow>
        <SettingsRow label={t("skin.widgetBackground")}>
          <div className="flex items-center gap-2 min-w-0">
            <span className="text-[11px] text-text-muted truncate max-w-48" title={widgetBackgroundImage || t("skin.none")}>
              {widgetBackgroundImage || t("skin.none")}
            </span>
            <button
              onClick={() => void chooseSkinImage("widget")}
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs border border-surface-border text-text-secondary hover:text-text-primary transition-colors"
            >
              <Image size={12} /> {t("skin.choose")}
            </button>
            {widgetBackgroundImage && (
              <button
                onClick={() => updateSkin("widget", "")}
                className="text-xs text-accent-red hover:underline"
              >
                {t("skin.clear")}
              </button>
            )}
          </div>
        </SettingsRow>
        <div className="grid gap-3 rounded-xl border border-surface-border bg-surface-hover/30 p-3 sm:grid-cols-2">
          {([
            ["app", t("skin.appBackground"), appBackgroundFit, appBackgroundOverlay, appBackgroundBlur],
            ["widget", t("skin.widgetBackground"), widgetBackgroundFit, widgetBackgroundOverlay, widgetBackgroundBlur],
          ] as const).map(([kind, label, fit, overlay, blur]) => (
            <div key={kind} className="space-y-2">
              <p className="text-xs font-medium text-text-secondary">{label}</p>
              <label className="flex items-center justify-between gap-2 text-[11px] text-text-muted">
                <span>{t("skin.fit")}</span>
                <select
                  value={fit}
                  onChange={(event) => updateSkinOptions(kind, event.target.value as "cover" | "contain" | "stretch", overlay, blur)}
                  className="ui-select text-xs"
                >
                  <option value="cover">{t("skin.cover")}</option>
                  <option value="contain">{t("skin.contain")}</option>
                  <option value="stretch">{t("skin.stretch")}</option>
                </select>
              </label>
              <label className="flex items-center justify-between gap-2 text-[11px] text-text-muted">
                <span>{t("skin.overlay")}</span>
                <input
                  type="range"
                  min={0}
                  max={90}
                  step={1}
                  value={overlay}
                  onChange={(event) => updateSkinOptions(kind, fit, Number(event.target.value), blur)}
                  className="ui-range max-w-32"
                />
                <span className="w-8 text-right">{overlay}%</span>
              </label>
              <label className="flex items-center justify-between gap-2 text-[11px] text-text-muted">
                <span>{t("skin.blur")}</span>
                <input
                  type="range"
                  min={0}
                  max={100}
                  step={1}
                  value={blur}
                  onChange={(event) => updateSkinOptions(kind, fit, overlay, Number(event.target.value))}
                  className="ui-range max-w-32"
                />
                <span className="w-8 text-right">{blur}%</span>
              </label>
            </div>
          ))}
        </div>
        <div className="grid gap-3 sm:grid-cols-2">
          {([
            ["app", t("skin.appPreview"), appBackgroundImage, appBackgroundFit, appBackgroundOverlay],
            ["widget", t("skin.widgetPreview"), widgetBackgroundImage, widgetBackgroundFit, widgetBackgroundOverlay],
          ] as const).map(([kind, label, image, fit, overlay]) => (
            <div key={kind} className="space-y-1.5">
              <p className="text-[11px] text-text-muted">{label}</p>
              <div
                className="h-24 rounded-xl border border-surface-border overflow-hidden bg-surface-card"
                style={{
                  backgroundImage: image
                    ? `linear-gradient(rgb(var(--app-overlay-rgb) / ${overlay / 100}), rgb(var(--app-overlay-rgb) / ${overlay / 100})), url("${convertFileSrc(image)}")`
                    : undefined,
                  backgroundSize: image ? (fit === "stretch" ? "100% 100%" : fit) : undefined,
                  backgroundPosition: "center",
                  backgroundRepeat: fit === "stretch" ? "no-repeat" : "no-repeat",
                }}
              >
                {!image && <span className="grid h-full place-items-center text-xs text-text-muted">{t("skin.none")}</span>}
              </div>
            </div>
          ))}
        </div>
      </SettingsCard>
      )}

      {/* Tray Icon */}
      {activeSection === "trayIcon" && (
      <SettingsCard icon={PanelsTopLeft} title={t("trayIconStyle.label")} description={t("trayIconDesc")}>
        <SettingsRow label={t("trayIconStyle.label")}>
          <div className="flex gap-2">
            {(["auto", "color", "black", "white"] as const).map((style) => (
              <button
                key={style}
                onClick={async () => {
                  const prev = trayIconStyle;
                  setTrayIconStyleState(style);
                  await api.setTrayIconStyle(style).catch(() => setTrayIconStyleState(prev));
                }}
                className={clsx(
                  "px-3 py-1.5 rounded-lg text-xs border transition-colors",
                  trayIconStyle === style
                    ? "border-accent-blue bg-accent-blue/15 text-accent-blue"
                    : "border-surface-border text-text-muted hover:text-text-secondary"
                )}
              >
                {t(`trayIconStyle.${style}`)}
              </button>
            ))}
          </div>
        </SettingsRow>
      </SettingsCard>
      )}

      {/* Tracking */}
      {activeSection === "privacyCenter" && (
      <SettingsCard icon={Lock} title={t("privacyCenter.title")} description={t("privacyCenterDesc")}>
        <p className="text-xs text-text-muted">{t("privacyCenter.subtitle")}</p>
        <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
            <p className="text-[11px] text-text-muted">{t("privacyCenter.localOnlyLabel")}</p>
            <p className="text-sm font-semibold text-accent-green">{t("privacyCenter.localOnlyValue")}</p>
          </div>
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
            <p className="text-[11px] text-text-muted">{t("privacyCenter.monitoringLabel")}</p>
            <p className={clsx("text-sm font-semibold", monitoringActive ? "text-accent-green" : "text-yellow-300")}>
              {monitoringActive ? t("privacyCenter.monitoringOn") : t("privacyCenter.monitoringOff")}
            </p>
          </div>
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
            <p className="text-[11px] text-text-muted">{t("privacyCenter.quietHoursLabel")}</p>
            <p className="text-sm font-semibold text-text-primary">
              {notificationQuietHoursEnabled
                ? t("privacyCenter.quietHoursOnRange", { start: notificationQuietStart, end: notificationQuietEnd })
                : t("privacyCenter.quietHoursOff")}
            </p>
          </div>
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
            <p className="text-[11px] text-text-muted">{t("privacyCenter.apiTokenLabel")}</p>
            <p className={clsx("text-sm font-semibold", localApiSecurity.token_required ? "text-accent-green" : "text-yellow-300")}>
              {localApiSecurity.token_required ? t("privacyCenter.enabled") : t("privacyCenter.disabled")}
            </p>
          </div>
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
            <p className="text-[11px] text-text-muted">{t("privacyCenter.allowlistLabel")}</p>
            <p className={clsx("text-sm font-semibold", localApiSecurity.allowlist_enforced ? "text-accent-green" : "text-yellow-300")}>
              {localApiSecurity.allowlist_enforced ? t("privacyCenter.enabled") : t("privacyCenter.disabled")}
            </p>
          </div>
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
            <p className="text-[11px] text-text-muted">{t("privacyCenter.activeTokensLabel")}</p>
            <p className="text-sm font-semibold text-text-primary">{activeApiTokenCount}</p>
          </div>
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
            <p className="text-[11px] text-text-muted">{t("privacyCenter.auditLogLabel")}</p>
            <p className="text-sm font-semibold text-text-primary">{apiAuditLogs.length}</p>
          </div>
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
            <p className="text-[11px] text-text-muted">{t("privacyCenter.dataHealthLabel")}</p>
            <p className={clsx("text-sm font-semibold", dataHealth?.integrity_ok ? "text-accent-green" : "text-yellow-300")}>
              {dataHealth?.integrity_ok ? t("privacyCenter.healthy") : t("privacyCenter.risk")}
            </p>
          </div>
        </div>

        <div className="space-y-2">
          <p className="text-xs text-text-secondary">{t("privacyCenter.quickActions")}</p>
          <div className="flex flex-wrap gap-2 justify-end">
            <button
              onClick={() => setActiveSection("tracking")}
              className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-accent-blue/10 hover:text-accent-blue transition-colors"
            >
              {t("privacyCenter.openTracking")}
            </button>
            <button
              onClick={() => setActiveSection("extensionBridge")}
              className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-accent-blue/10 hover:text-accent-blue transition-colors"
            >
              {t("privacyCenter.openApiSecurity")}
            </button>
            <button
              onClick={() => setActiveSection("backup")}
              className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-accent-blue/10 hover:text-accent-blue transition-colors"
            >
              {t("privacyCenter.openBackup")}
            </button>
            <button
              onClick={() => setActiveSection("dataHealth")}
              className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-accent-blue/10 hover:text-accent-blue transition-colors"
            >
              {t("privacyCenter.openDataHealth")}
            </button>
            <button
              onClick={() => setActiveSection("encryption")}
              className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-accent-blue/10 hover:text-accent-blue transition-colors"
            >
              {t("privacyCenter.openEncryption")}
            </button>
            <button
              onClick={() => {
                void refreshReliabilityPanels();
                void refreshApiGovernancePanels();
                void refreshProfiles();
                void refreshEncryptionStatus();
              }}
              className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
            >
              {t("privacyCenter.refresh")}
            </button>
          </div>
        </div>
      </SettingsCard>
      )}

      {/* Tracking */}
      {activeSection === "tracking" && (
      <SettingsCard icon={Activity} title={t("tracking.title")} description={t("trackingDesc")}>
        <SettingsRow label={t("tracking.active")}>
          <button
            onClick={async () => {
              await setMonitoringActive(!monitoringActive);
              await refreshReliabilityPanels();
            }}
            title={t("tracking.active")}
            className={clsx(
              "relative inline-flex h-6 w-11 items-center rounded-full transition-colors",
              monitoringActive ? "bg-accent-blue" : "bg-surface-hover"
            )}
          >
            <span
              className={clsx(
                "inline-block h-4 w-4 rounded-full bg-white shadow transition-transform",
                monitoringActive ? "translate-x-6" : "translate-x-1"
              )}
            />
          </button>
        </SettingsRow>
        <SettingsRow label={t("tracking.samplingInterval")}>
          <div className="flex items-center gap-2">
            <input
              type="range"
              min={500}
              max={5000}
              step={500}
              value={samplingIntervalMs}
              onChange={(e) => setSamplingInterval(Number(e.target.value))}
              className="ui-range"
              title={t("tracking.samplingInterval")}
              aria-label={t("tracking.samplingInterval")}
            />
            <span className="text-xs text-text-secondary w-16 text-right">
              {samplingIntervalMs}ms
            </span>
          </div>
        </SettingsRow>
        <SettingsRow label={t("tracking.debounce")}>
          <div className="flex items-center gap-2">
            <input
              type="range"
              min={200}
              max={2000}
              step={100}
              value={debounceMs}
              onChange={(e) => setDebounce(Number(e.target.value))}
              className="ui-range"
              title={t("tracking.debounce")}
              aria-label={t("tracking.debounce")}
            />
            <span className="text-xs text-text-secondary w-16 text-right">
              {debounceMs}ms
            </span>
          </div>
        </SettingsRow>
        <SettingsRow label={t("tracking.weekStartDay")}>
          <div className="flex gap-2">
            {([1, 0] as const).map((d) => (
              <button
                key={d}
                onClick={() => setWeekStartDay(d)}
                className={clsx(
                  "px-3 py-1.5 rounded-lg text-xs border transition-colors",
                  weekStartDay === d
                    ? "border-accent-blue bg-accent-blue/15 text-accent-blue"
                    : "border-surface-border text-text-muted hover:text-text-secondary"
                )}
              >
                {d === 1 ? t("tracking.weekStartMonday") : t("tracking.weekStartSunday")}
              </button>
            ))}
          </div>
        </SettingsRow>
        <SettingsRow label={t("tracking.excludeTimelens")}>
          <button
            onClick={() => {
              const next = !excludeTimelens;
              setExcludeTimelens(next);
              // Add/remove TimeLens exes from ignored list
              const tlExes = executableOptions
                .filter((x) => normalizeExePath(x.exe_path).includes("timelens"))
                .map((x) => normalizeExePath(x.exe_path));
              if (next) {
                const merged = Array.from(new Set([...ignoredApps, ...tlExes]));
                setIgnoredAppsState(merged);
                api.setIgnoredApps(merged).catch(() => {});
              } else {
                const filtered = ignoredApps.filter(
                  (p) => !normalizeExePath(p).includes("timelens")
                );
                setIgnoredAppsState(filtered);
                api.setIgnoredApps(filtered).catch(() => {});
              }
            }}
            title={t("tracking.excludeTimelens")}
            className={clsx(
              "relative inline-flex h-6 w-11 items-center rounded-full transition-colors",
              excludeTimelens ? "bg-accent-blue" : "bg-surface-hover"
            )}
          >
            <span
              className={clsx(
                "inline-block h-4 w-4 rounded-full bg-white shadow transition-transform",
                excludeTimelens ? "translate-x-6" : "translate-x-1"
              )}
            />
          </button>
        </SettingsRow>
        <p className="text-xs text-text-muted text-right">{t("tracking.excludeTimelensHint")}</p>
        <SettingsRow label={t("tracking.ignoreSystemProcesses")}>
          <button
            onClick={() => {
              const next = !ignoreSystemProcesses;
              setIgnoreSystemProcesses(next);
            }}
            title={t("tracking.ignoreSystemProcesses")}
            className={clsx(
              "relative inline-flex h-6 w-11 items-center rounded-full transition-colors",
              ignoreSystemProcesses ? "bg-accent-blue" : "bg-surface-hover"
            )}
          >
            <span
              className={clsx(
                "inline-block h-4 w-4 rounded-full bg-white shadow transition-transform",
                ignoreSystemProcesses ? "translate-x-6" : "translate-x-1"
              )}
            />
          </button>
        </SettingsRow>
        <p className="text-xs text-text-muted text-right">{t("tracking.ignoreSystemProcessesHint")}</p>
        <SettingsRow label={t("tracking.trackWindowTitles")}>
          <button
            onClick={() => {
              const next = !trackWindowTitles;
              setTrackWindowTitles(next);
            }}
            title={t("tracking.trackWindowTitles")}
            className={clsx(
              "relative inline-flex h-6 w-11 items-center rounded-full transition-colors",
              trackWindowTitles ? "bg-accent-blue" : "bg-surface-hover"
            )}
          >
            <span
              className={clsx(
                "inline-block h-4 w-4 rounded-full bg-white shadow transition-transform",
                trackWindowTitles ? "translate-x-6" : "translate-x-1"
              )}
            />
          </button>
        </SettingsRow>
        <p className="text-xs text-text-muted text-right">{t("tracking.trackWindowTitlesHint")}</p>
        <SettingsRow label={t("tracking.idleTimePolicy")}> 
          <div className="flex gap-2">
            {([
              ["count", t("tracking.idleCount")],
              ["exclude", t("tracking.idleExclude")],
            ] as const).map(([val, label]) => (
              <button
                key={val}
                onClick={() => setIdleTimePolicy(val)}
                className={clsx(
                  "px-3 py-1.5 rounded-lg text-xs border transition-colors",
                  idleTimePolicy === val
                    ? "border-accent-blue bg-accent-blue/15 text-accent-blue"
                    : "border-surface-border text-text-muted hover:text-text-secondary"
                )}
              >
                {label}
              </button>
            ))}
          </div>
        </SettingsRow>
        <p className="text-xs text-text-muted text-right">{t("tracking.idleTimePolicyHint")}</p>

        <SettingsRow label={t("tracking.quietHoursEnabled")}>
          <button
            onClick={() => setNotificationQuietHoursEnabled(!notificationQuietHoursEnabled)}
            title={t("tracking.quietHoursEnabled")}
            className={clsx(
              "relative inline-flex h-6 w-11 items-center rounded-full transition-colors",
              notificationQuietHoursEnabled ? "bg-accent-blue" : "bg-surface-hover"
            )}
          >
            <span
              className={clsx(
                "inline-block h-4 w-4 rounded-full bg-white shadow transition-transform",
                notificationQuietHoursEnabled ? "translate-x-6" : "translate-x-1"
              )}
            />
          </button>
        </SettingsRow>

        {notificationQuietHoursEnabled && (
          <SettingsRow label={t("tracking.quietHoursRange")}>
            <div className="flex items-center gap-2">
              <input
                type="time"
                value={notificationQuietStart}
                onChange={(e) => setNotificationQuietStart(e.target.value)}
                className="ui-field !w-28"
              />
              <span className="text-xs text-text-muted">-</span>
              <input
                type="time"
                value={notificationQuietEnd}
                onChange={(e) => setNotificationQuietEnd(e.target.value)}
                className="ui-field !w-28"
              />
            </div>
          </SettingsRow>
        )}
        <p className="text-xs text-text-muted text-right">{t("tracking.quietHoursHint")}</p>

        <SettingsRow label={t("tracking.notificationCooldown")}>
          <div className="flex items-center gap-2">
            <input
              type="range"
              min={0}
              max={120}
              step={5}
              value={notificationCooldownMin}
              onChange={(e) => setNotificationCooldownMin(Number(e.target.value))}
              className="ui-range"
              title={t("tracking.notificationCooldown")}
              aria-label={t("tracking.notificationCooldown")}
            />
            <span className="text-xs text-text-secondary w-16 text-right">
              {notificationCooldownMin}{t("tracking.minuteUnit")}
            </span>
          </div>
        </SettingsRow>
        <p className="text-xs text-text-muted text-right">{t("tracking.notificationCooldownHint")}</p>

    </SettingsCard>
      )}

  {/* Startup */}
      {activeSection === "startup" && (
      <SettingsCard icon={Rocket} title={t("startup.title")} description={t("startupDesc")}>
        {installChannelInfo?.platform === "windows" && (
          <div className="space-y-2 rounded-xl border border-surface-border p-3">
            <SettingsRow label={t("startup.adminTitle")}>
              <button
                type="button"
                disabled={!launchPrivilege?.supported || launchPrivilege.elevated || launchPrivilegeBusy}
                onClick={async () => {
                  try {
                    if (!await tauriConfirm(t("startup.adminConfirm"), t("startup.adminTitle"))) return;
                    setLaunchPrivilegeBusy(true);
                    setLaunchPrivilegeError(null);
                    await api.relaunchAsAdministrator();
                  } catch (error) {
                    setLaunchPrivilegeError(error instanceof Error ? error.message : String(error));
                  } finally {
                    setLaunchPrivilegeBusy(false);
                  }
                }}
                className="ui-btn-secondary !text-xs disabled:opacity-50"
              >
                {launchPrivilege?.elevated ? t("startup.adminActive") : t("startup.adminRestart")}
              </button>
            </SettingsRow>
            <p className="text-xs text-text-muted">
              {launchPrivilege && !launchPrivilege.supported ? t("startup.adminUnavailable") : t("startup.adminHint")}
            </p>
            {launchPrivilegeError && <p role="alert" className="text-xs text-accent-red">{launchPrivilegeError}</p>}
          </div>
        )}
        {showStartupSettings && (
          <>
            <SettingsRow label={t("startup.launchAtStartup")}>
              <button
                onClick={async () => {
                  const next = !launchAtStartup;
                  setLaunchAtStartup(next);
                  await api.setLaunchAtStartup(next).catch(() => setLaunchAtStartup(!next));
                }}
                title={t("startup.launchAtStartup")}
                className={clsx(
                  "ui-toggle relative inline-flex h-6 w-11 items-center rounded-full transition-colors",
                  launchAtStartup ? "bg-accent-blue" : "bg-surface-hover"
                )}
              >
                <span
                  className={clsx(
                    "ui-toggle-thumb inline-block h-4 w-4 rounded-full shadow transition-transform",
                    launchAtStartup ? "translate-x-6" : "translate-x-1"
                  )}
                />
              </button>
            </SettingsRow>
            <SettingsRow label={t("startup.silentStartup")}>
              <button
                onClick={async () => {
                  const next = !silentStartup;
                  setSilentStartup(next);
                  await api.setSilentStartup(next).catch(() => setSilentStartup(!next));
                }}
                title={t("startup.silentStartup")}
                className={clsx(
                  "ui-toggle relative inline-flex h-6 w-11 items-center rounded-full transition-colors",
                  silentStartup ? "bg-accent-blue" : "bg-surface-hover"
                )}
              >
                <span
                  className={clsx(
                    "ui-toggle-thumb inline-block h-4 w-4 rounded-full shadow transition-transform",
                    silentStartup ? "translate-x-6" : "translate-x-1"
                  )}
                />
              </button>
            </SettingsRow>
          </>
        )}
        <SettingsRow label={t("startup.autoOpenWidgets")}>
          <button
            onClick={async () => {
              const next = !autoOpenWidgets;
              setAutoOpenWidgets(next);
              setStoreAutoOpenWidgets(next);
            }}
            title={t("startup.autoOpenWidgets")}
            className={clsx(
              "ui-toggle relative inline-flex h-6 w-11 items-center rounded-full transition-colors",
              autoOpenWidgets ? "bg-accent-blue" : "bg-surface-hover"
            )}
          >
            <span
              className={clsx(
                "ui-toggle-thumb inline-block h-4 w-4 rounded-full shadow transition-transform",
                autoOpenWidgets ? "translate-x-6" : "translate-x-1"
              )}
            />
          </button>
        </SettingsRow>
        {showStartupSettings && (
          <p className="text-xs text-text-muted text-right">{t("startup.silentHint")}</p>
        )}
      </SettingsCard>
      )}

      {/* Widgets */}
      {activeSection === "widgets" && (
      <SettingsCard icon={PanelsTopLeft} title={t("widgets.title")} description={t("widgetsDesc")}>
        <SettingsRow label={t("widgets.fadeOnBlur")}>
          <button
            onClick={() => {
              const next = !fadeOnBlur;
              setFadeOnBlur(next);
              localStorage.setItem("timelens-widget-fade-on-blur", next ? "1" : "0");
              if (next && widgetList.length > 0) {
                setAutoBlurDialogOpen(true);
              }
            }}
            title={t("widgets.fadeOnBlur")}
            className={clsx(
              "relative inline-flex h-6 w-11 items-center rounded-full transition-colors",
              fadeOnBlur ? "bg-accent-blue" : "bg-surface-hover"
            )}
          >
            <span
              className={clsx(
                "inline-block h-4 w-4 rounded-full bg-white shadow transition-transform",
                fadeOnBlur ? "translate-x-6" : "translate-x-1"
              )}
            />
          </button>
        </SettingsRow>
        <p className="text-xs text-text-muted text-right">{t("widgets.fadeHint")}</p>

        {autoBlurDialogOpen && (
          <div className="fixed inset-0 z-[200] flex items-center justify-center p-4 bg-black/40 backdrop-blur-sm">
            <div className="w-full max-w-md rounded-2xl border border-surface-border bg-surface-card shadow-2xl p-5 space-y-4">
              <div className="flex items-center gap-2">
                <Droplet size={18} className="text-accent-blue" />
                <h3 className="text-base font-semibold text-text-primary">{t("widgets.autoBlurTitle")}</h3>
              </div>
              <p className="text-xs text-text-muted">{t("widgets.autoBlurDesc")}</p>
              <div className="space-y-1.5 max-h-72 overflow-y-auto pr-1">
                {widgetList.map((w) => (
                  <label
                    key={w.id}
                    className="flex items-center justify-between gap-3 px-3 py-2.5 rounded-xl border border-surface-border bg-surface-hover/20 cursor-pointer hover:border-accent-blue/30 transition-colors"
                  >
                    <span className="text-sm text-text-secondary truncate">
                      {w.widget_type} <span className="text-text-muted font-mono text-xs">({w.id})</span>
                    </span>
                    <input
                      type="checkbox"
                      className="ui-checkbox flex-shrink-0"
                      checked={widgetAutoBlur[w.id] ?? false}
                      onChange={(e) => {
                        const next = e.target.checked;
                        try {
                          localStorage.setItem(`${w.id}-auto-blur`, next ? "1" : "0");
                        } catch {
                          // ignore
                        }
                        void emit("timelens-widget-auto-blur-changed", {
                          widgetId: w.id,
                          enabled: next,
                        });
                        setWidgetAutoBlur((prev) => ({ ...prev, [w.id]: next }));
                      }}
                    />
                  </label>
                ))}
              </div>
              <div className="flex justify-end">
                <button
                  onClick={() => setAutoBlurDialogOpen(false)}
                  className="btn-primary"
                >
                  {t("common:confirm")}
                </button>
              </div>
            </div>
          </div>
        )}

        {fadeOnBlur && widgetList.length > 0 && (
          <div className="mt-4 rounded-xl border border-surface-border bg-surface-hover/20 p-3 space-y-2">
            <div className="flex items-center justify-between">
              <h4 className="text-sm font-medium text-text-primary flex items-center gap-2">
                <Droplet size={14} className="text-accent-blue" />
                {t("widgets.autoBlurTitle")}
              </h4>
              <button
                onClick={() => setAutoBlurDialogOpen(true)}
                className="text-xs px-2 py-1 rounded-lg border border-surface-border text-text-secondary hover:text-text-primary transition-colors"
              >
                {t("common:edit")}
              </button>
            </div>
            <p className="text-[11px] text-text-muted">{t("widgets.autoBlurDesc")}</p>
            <div className="text-xs text-text-secondary">
              {Object.entries(widgetAutoBlur).filter(([, v]) => v).length} / {widgetList.length}{" "}
              {t("widgets.autoBlurEnabledCount")}
            </div>
          </div>
        )}

        {/* Widget permission review */}
        <div className="mt-5 pt-4 border-t border-surface-border">
          <h4 className="text-sm font-medium text-text-primary mb-2 flex items-center gap-2">
            <Shield size={14} className="text-accent-blue" />
            {t("widgets.permissionsTitle")}
          </h4>
          {widgetList.length === 0 ? (
            <p className="text-xs text-text-muted">{t("widgets.noWidgetsForPermissions")}</p>
          ) : (
            <div className="space-y-3">
              {widgetList.map((w) => {
                const perms = widgetPermissions[w.id] ?? [];
                return (
                  <div key={w.id} className="rounded-lg border border-surface-border bg-surface-hover/20 p-3">
                    <div className="flex items-center justify-between gap-2 mb-1.5">
                      <span className="text-xs font-medium text-text-primary">{w.widget_type}</span>
                      <span className="text-[10px] font-mono text-text-muted">{w.id}</span>
                    </div>
                    {perms.length === 0 ? (
                      <p className="text-[11px] text-text-muted">{t("widgets.noPermissions")}</p>
                    ) : (
                      <div className="space-y-1.5">
                        {perms.map((p) => (
                          <div key={p.permission} className="text-[11px] text-text-secondary flex items-center justify-between gap-2">
                            <span className="truncate">{p.permission}</span>
                            <span className="text-text-muted whitespace-nowrap">
                              {p.last_access_at
                                ? new Date(p.last_access_at).toLocaleString()
                                : t("widgets.neverAccessed")}
                            </span>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </SettingsCard>
      )}

      {/* Shortcuts */}
      {activeSection === "shortcuts" && (
      <SettingsCard icon={Keyboard} title={t("shortcuts.title")} description={t("shortcutsDesc")}>
        <SettingsRow label={t("shortcuts.openWidgetCenter")}>
          <input
            value={shortcuts.open_widget_center}
            onChange={(e) => setShortcut("open_widget_center", e.target.value)}
            className="ui-field max-w-44"
            title={t("shortcuts.openWidgetCenter")}
            aria-label={t("shortcuts.openWidgetCenter")}
          />
        </SettingsRow>
        <SettingsRow label={t("shortcuts.toggleWidgetVisibility")}>
          <input
            value={shortcuts.toggle_widget_visibility}
            onChange={(e) => setShortcut("toggle_widget_visibility", e.target.value)}
            className="ui-field max-w-44"
            title={t("shortcuts.toggleWidgetVisibility")}
            aria-label={t("shortcuts.toggleWidgetVisibility")}
          />
        </SettingsRow>
        <SettingsRow label={t("shortcuts.startRecording")}>
          <input
            value={shortcuts.start_recording}
            onChange={(e) => setShortcut("start_recording", e.target.value)}
            className="ui-field max-w-44"
            title={t("shortcuts.startRecording")}
            aria-label={t("shortcuts.startRecording")}
          />
        </SettingsRow>
        <SettingsRow label={t("shortcuts.pauseRecording")}>
          <input
            value={shortcuts.pause_recording}
            onChange={(e) => setShortcut("pause_recording", e.target.value)}
            className="ui-field max-w-44"
            title={t("shortcuts.pauseRecording")}
            aria-label={t("shortcuts.pauseRecording")}
          />
        </SettingsRow>
        <div className="flex justify-end">
          <button
            onClick={async () => {
              await api.setShortcuts(shortcuts);
              window.dispatchEvent(
                new CustomEvent("timelens-shortcuts-changed", { detail: shortcuts })
              );
            }}
            className="text-xs px-3 py-1.5 rounded-lg border border-accent-blue/50
                       text-accent-blue hover:bg-accent-blue/10 transition-colors"
            title={t("shortcuts.save")}
          >
            {t("shortcuts.save")}
          </button>
        </div>
      </SettingsCard>
      )}

      {/* Data */}
      {activeSection === "data" && (
      <SettingsCard icon={Database} title={t("data.title")} description={t("dataDesc")}>
        <div className="space-y-2">
          <div className="text-sm text-text-secondary">{t("data.excludeApps")}</div>
          <ExePickerInput
            options={executableOptions}
            placeholder={t("data.searchExe")}
            value={excludePickerValue}
            excludePaths={new Set(
              executableOptions
                .filter((x) => ignoredApps.includes(normalizeExePath(x.exe_path)))
                .map((x) => x.exe_path)
            )}
            onChange={(appName, exePath) => {
              if (exePath) { addPickedExcludedApp(appName, exePath); }
              else { setExcludePickerValue(appName); }
            }}
          />
          <div className="max-h-48 overflow-y-auto rounded-lg border border-surface-border divide-y divide-surface-border">
            {ignoredApps.map((path) => {
              const option = executableOptions.find(
                (x) => normalizeExePath(x.exe_path) === path
              );
              const appName =
                option?.app_name ??
                path.split(/[\\/]/).pop()?.replace(/\.exe$/i, "") ??
                path;
              const exePath = option?.exe_path ?? path;
              return (
                <label
                  key={path}
                  className="flex items-start gap-2 px-3 py-2 text-xs text-text-secondary hover:bg-accent-blue/10 cursor-pointer"
                >
                  <input
                    type="checkbox"
                    className="ui-checkbox mt-0.5"
                    checked={true}
                    onChange={() => toggleIgnoredApp(path)}
                  />
                  <span className="min-w-0">
                    <span className="block text-text-primary truncate">{appName}</span>
                    <span className="block text-text-muted truncate" title={exePath}>
                      {exePath}
                    </span>
                  </span>
                </label>
              );
            })}
            {ignoredApps.length === 0 && (
              <p className="px-3 py-3 text-xs text-text-muted">{t("data.noExcludedApps")}</p>
            )}
          </div>
          <div className="flex justify-end">
            <button
              onClick={async () => {
                await api.setIgnoredApps(ignoredApps);
              }}
              className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
            >
              {t("data.saveExcludedApps")}
            </button>
          </div>
        </div>
      </SettingsCard>
      )}

      {activeSection === "dataHealth" && (
      <SettingsCard icon={Database} title={t("dataHealth.title")} description={t("dataHealthDesc")}>
        <div className="grid gap-2 sm:grid-cols-3">
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
            <div className="text-[11px] text-text-muted">{t("dataHealth.integrity")}</div>
            <div className={clsx("text-sm font-semibold", dataHealth?.integrity_ok ? "text-accent-green" : "text-red-400")}>{dataHealth?.integrity_ok ? t("dataHealth.ok") : t("dataHealth.fail")}</div>
          </div>
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
            <div className="text-[11px] text-text-muted">{t("dataHealth.indexes")}</div>
            <div className={clsx("text-sm font-semibold", dataHealth?.index_ok ? "text-accent-green" : "text-yellow-400")}>{dataHealth?.index_ok ? t("dataHealth.ok") : t("dataHealth.warn")}</div>
          </div>
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
            <div className="text-[11px] text-text-muted">{t("dataHealth.timeline")}</div>
            <div className="text-sm font-semibold text-text-primary">{(dataHealth?.missing_days?.length ?? 0) + (dataHealth?.zero_usage_days?.length ?? 0)}</div>
          </div>
        </div>
        <div className="grid gap-2 sm:grid-cols-3 text-xs text-text-muted">
          <div className="rounded-lg border border-surface-border px-3 py-2">{t("dataHealth.schema", { version: dataHealth?.schema_version ?? t("backup.none") })}</div>
          <div className="rounded-lg border border-surface-border px-3 py-2">{t("dataHealth.appRows", { count: dataHealth?.app_usage_rows ?? 0 })}</div>
          <div className="rounded-lg border border-surface-border px-3 py-2">{t("dataHealth.archiveRows", { count: dataHealth?.archive_rows ?? 0 })}</div>
        </div>
        <div className="space-y-2">
          {(dataHealth?.issues ?? []).map((issue) => (
            <div key={issue.code} className="rounded-lg border border-surface-border bg-surface-hover/40 px-3 py-2 text-xs">
              <div className="flex items-center justify-between gap-2">
                <span className="text-text-primary font-medium">{issue.title}</span>
                <span className={clsx("px-2 py-0.5 rounded-full border", issue.severity === "error" ? "border-red-400/40 text-red-300" : issue.severity === "warning" ? "border-yellow-400/40 text-yellow-300" : "border-accent-blue/40 text-accent-blue")}>{issue.severity}</span>
              </div>
              <p className="text-text-muted mt-1">{issue.detail}{issue.count ? ` (${issue.count})` : ""}</p>
            </div>
          ))}
          {(dataHealth?.issues ?? []).length === 0 && (
            <p className="text-xs text-text-muted">{t("dataHealth.noIssues")}</p>
          )}
        </div>
        <div className="flex justify-end gap-2">
          <button
            onClick={previewRepairAssistant}
            disabled={repairing}
            className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-accent-blue/10 hover:text-accent-blue transition-colors"
          >
            {t("dataHealth.previewRepair")}
          </button>
          <button
            onClick={applyRepairAssistant}
            disabled={repairing}
            className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
          >
            {repairing ? t("dataHealth.repairing") : t("dataHealth.applyRepair")}
          </button>
        </div>
        {repairError && (
          <div className="rounded-lg border border-red-400/40 bg-red-500/10 p-3 text-xs text-red-200">
            {repairError}
          </div>
        )}
        {repairPreview && (
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3 text-xs text-text-muted space-y-2">
            <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
              <div className="rounded-md border border-surface-border px-2 py-1.5">
                <p className="text-[11px] text-text-muted">{t("dataHealth.lastAction")}</p>
                <p className="text-text-primary font-medium">{repairRunMode === "apply" ? t("dataHealth.applyRepair") : t("dataHealth.previewRepair")}</p>
              </div>
              <div className="rounded-md border border-surface-border px-2 py-1.5">
                <p className="text-[11px] text-text-muted">{t("dataHealth.repairedRows")}</p>
                <p className="text-text-primary font-medium">{repairPreview.rebuilt_daily_rows}</p>
              </div>
              <div className="rounded-md border border-surface-border px-2 py-1.5">
                <p className="text-[11px] text-text-muted">{t("dataHealth.actionCount")}</p>
                <p className="text-text-primary font-medium">{repairPreview.actions.length}</p>
              </div>
            </div>
            <p>{t("dataHealth.repairRows", { count: repairPreview.rebuilt_daily_rows })}</p>
            {repairPreview.actions.map((action) => (
              <p key={action.code}>{action.description}</p>
            ))}
          </div>
        )}

        <div className="space-y-2">
          <p className="text-xs text-text-secondary">{t("dataHealth.advancedChecks")}</p>
          <div className="flex flex-wrap justify-end gap-2">
            <button
              onClick={runCheckDataIntegrity}
              disabled={repairing}
              className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-accent-blue/10 hover:text-accent-blue transition-colors"
            >
              {t("dataHealth.checkIntegrity")}
            </button>
            <button
              onClick={runScanDataGaps}
              disabled={repairing}
              className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-accent-blue/10 hover:text-accent-blue transition-colors"
            >
              {t("dataHealth.scanGaps")}
            </button>
            <button
              onClick={runCheckOrphanRows}
              disabled={repairing}
              className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-accent-blue/10 hover:text-accent-blue transition-colors"
            >
              {t("dataHealth.checkOrphanRows")}
            </button>
          </div>
          {integrityResult && (
            <div className="grid gap-2 sm:grid-cols-3 text-xs text-text-muted">
              <div className="rounded-md border border-surface-border px-2 py-1.5">
                <p className="text-[11px] text-text-muted">{t("dataHealth.integrity")}</p>
                <p className={clsx("font-medium", integrityResult.integrity_ok ? "text-accent-green" : "text-red-300")}>
                  {integrityResult.integrity_ok ? t("dataHealth.ok") : t("dataHealth.fail")}
                </p>
                <p className="text-[11px]">{integrityResult.integrity_message}</p>
              </div>
              <div className="rounded-md border border-surface-border px-2 py-1.5">
                <p className="text-[11px] text-text-muted">{t("dataHealth.foreignKeys")}</p>
                <p className={clsx("font-medium", integrityResult.foreign_key_ok ? "text-accent-green" : "text-yellow-300")}>
                  {integrityResult.foreign_key_ok ? t("dataHealth.ok") : t("dataHealth.warn")}
                </p>
                <p className="text-[11px]">{integrityResult.foreign_key_message}</p>
              </div>
              <div className="rounded-md border border-surface-border px-2 py-1.5">
                <p className="text-[11px] text-text-muted">{t("dataHealth.indexes")}</p>
                <p className={clsx("font-medium", integrityResult.index_ok ? "text-accent-green" : "text-yellow-300")}>
                  {integrityResult.index_ok ? t("dataHealth.ok") : t("dataHealth.warn")}
                </p>
              </div>
            </div>
          )}
          {gapResult && (
            <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3 text-xs text-text-muted space-y-1">
              <p>{t("dataHealth.earliestDate", { date: gapResult.earliest_date ?? t("backup.none") })}</p>
              <p>{t("dataHealth.latestDate", { date: gapResult.latest_date ?? t("backup.none") })}</p>
              <p>{t("dataHealth.missingDays", { count: gapResult.missing_days.length })}</p>
              {gapResult.missing_days.length > 0 && (
                <p className="text-text-secondary">{gapResult.missing_days.join(", ")}</p>
              )}
              <p>{t("dataHealth.zeroUsageDays", { count: gapResult.zero_usage_days.length })}</p>
            </div>
          )}
          {orphanRows && (
            <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3 text-xs text-text-muted space-y-1">
              {orphanRows.length === 0 ? (
                <p>{t("dataHealth.noOrphans")}</p>
              ) : (
                orphanRows.map((row) => (
                  <div key={row.table} className="flex items-center justify-between gap-2">
                    <span className="text-text-secondary">{row.table}</span>
                    <span className="text-text-primary">{row.description} ({row.count})</span>
                  </div>
                ))
              )}
            </div>
          )}
        </div>

        <div className="space-y-2">
          <p className="text-xs text-text-secondary">{t("dataHealth.migrationStatus")}</p>
          <div className="grid gap-2 sm:grid-cols-3 text-xs text-text-muted">
            <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
              <p className="text-[11px] text-text-muted">{t("dataHealth.currentVersion")}</p>
              <p className="text-text-primary font-medium">{migrationStatus?.current_version ?? t("backup.none")}</p>
            </div>
            <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
              <p className="text-[11px] text-text-muted">{t("dataHealth.latestVersion")}</p>
              <p className="text-text-primary font-medium">{migrationStatus?.latest_version ?? t("backup.none")}</p>
            </div>
            <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
              <p className="text-[11px] text-text-muted">{t("dataHealth.pendingMigrations")}</p>
              <p className={clsx("text-text-primary font-medium", (migrationStatus?.pending ?? 0) > 0 ? "text-yellow-300" : "text-accent-green")}>{migrationStatus?.pending ?? 0}</p>
            </div>
          </div>
          <div className="flex justify-end gap-2">
            <button
              onClick={refreshMigrationStatusNow}
              disabled={migrationBusy}
              className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-accent-blue/10 hover:text-accent-blue transition-colors"
            >
              {t("dataHealth.refresh")}
            </button>
            <button
              onClick={runMigrationRehearsalNow}
              disabled={migrationBusy}
              className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
            >
              {migrationBusy ? t("dataHealth.rehearsing") : t("dataHealth.runRehearsal")}
            </button>
          </div>
          {migrationRehearsal && (
            <div className={clsx("rounded-lg border p-3 text-xs space-y-1", migrationRehearsal.success ? "border-accent-green/40 bg-accent-green/10 text-text-secondary" : "border-red-400/40 bg-red-500/10 text-red-200")}>
              <p>
                {migrationRehearsal.success
                  ? t("dataHealth.rehearsalSuccess", { from: migrationRehearsal.start_version, to: migrationRehearsal.end_version })
                  : t("dataHealth.rehearsalFailed")}
              </p>
              {migrationRehearsal.error && <p>{migrationRehearsal.error}</p>}
              {migrationRehearsal.success && (
                <>
                  <p>{t("dataHealth.rehearsalIntegrity", { result: migrationRehearsal.integrity_check })}</p>
                  <p className="text-text-secondary">{t("dataHealth.rehearsalLog")}</p>
                  <div className="max-h-32 overflow-y-auto space-y-0.5">
                    {migrationRehearsal.migration_log.map((entry) => (
                      <p key={entry.version}>{entry.version} - {entry.name} ({new Date(entry.applied_at).toLocaleString()})</p>
                    ))}
                  </div>
                </>
              )}
            </div>
          )}
        </div>

        {dataHealthActionError && (
          <div className="rounded-lg border border-red-400/40 bg-red-500/10 p-3 text-xs text-red-200">
            {dataHealthActionError}
          </div>
        )}
        <div className="flex justify-end">
          <button
            onClick={refreshReliabilityPanels}
            className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
          >
            {t("dataHealth.refresh")}
          </button>
        </div>
      </SettingsCard>
      )}

      {activeSection === "backup" && (
      <SettingsCard icon={Database} title={t("backup.title")} description={t("backupDesc")}>
        <BackupSection />
      </SettingsCard>
      )}

      {activeSection === "retention" && (
      <SettingsCard icon={Rocket} title={t("retention.title")} description={t("retentionDesc")}>
        <SettingsRow label={t("retention.current")}>
          <div className="flex gap-2 flex-wrap justify-end">
            {(["keep_all", "3m", "6m", "12m"] as const).map((policy) => (
              <button
                key={policy}
                onClick={async () => {
                  await api.setRetentionPolicy(policy);
                  await refreshReliabilityPanels();
                }}
                className={clsx(
                  "px-3 py-1.5 rounded-lg text-xs border transition-colors",
                  retentionInfo?.policy === policy
                    ? "border-accent-blue bg-accent-blue/15 text-accent-blue"
                    : "border-surface-border text-text-muted hover:text-accent-blue hover:bg-accent-blue/10"
                )}
              >
                {t(`retention.${policy}`)}
              </button>
            ))}
          </div>
        </SettingsRow>
        <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3 text-xs text-text-muted space-y-1">
          <p>{t("retention.preview", { label: retentionInfo?.label ?? t("backup.none") })}</p>
          <p>{t("retention.cutoff", { date: retentionInfo?.cutoff_date ?? t("backup.none") })}</p>
          <p>{t("retention.impact", { rows: retentionInfo?.estimated_rows ?? 0, size: formatBytes(retentionInfo?.estimated_storage_bytes ?? 0) })}</p>
        </div>
        <div className="flex justify-end">
          <button
            onClick={runRetentionArchive}
            disabled={retentionRunning}
            className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
          >
            {retentionRunning ? t("retention.running") : t("retention.runNow")}
          </button>
        </div>
        {retentionRunResult && (
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3 text-xs text-text-muted space-y-1">
            <p>{t("retention.lastRunPolicy", { policy: retentionRunResult.policy })}</p>
            <p>{t("retention.lastRunAppRows", { count: retentionRunResult.archived_app_usage_rows })}</p>
            <p>{t("retention.lastRunDailyRows", { count: retentionRunResult.archived_daily_rows })}</p>
            {(retentionRunResult.warm_rows !== undefined || retentionRunResult.archive_rows !== undefined) && (
              <>
                <p>{t("retention.warmRows", { count: retentionRunResult.warm_rows ?? 0 })}</p>
                <p>{t("retention.archiveRows", { count: retentionRunResult.archive_rows ?? 0 })}</p>
              </>
            )}
          </div>
        )}

        <div className="space-y-2">
          <p className="text-xs text-text-secondary">{t("retention.schedulerTitle")}</p>
          <div className="grid gap-2 sm:grid-cols-3 text-xs text-text-muted">
            <label className="rounded-lg border border-surface-border px-3 py-2 flex items-center justify-between">
              <span>{t("retention.schedulerEnabled")}</span>
              <input
                type="checkbox"
                className="ui-checkbox"
                checked={archiveSchedulerSettings.enabled}
                disabled={archiveSettingsLoading}
                onChange={(e) => saveArchiveSchedulerSettings({ enabled: e.target.checked })}
              />
            </label>
            <label className="rounded-lg border border-surface-border px-3 py-2 flex items-center justify-between gap-2">
              <span>{t("retention.schedulerHour")}</span>
              <input
                type="number"
                min={0}
                max={23}
                value={archiveSchedulerSettings.daily_run_hour}
                disabled={archiveSettingsLoading}
                onChange={(e) => {
                  const hour = Math.max(0, Math.min(23, Number(e.target.value || "0")));
                  saveArchiveSchedulerSettings({ daily_run_hour: hour });
                }}
                className="ui-field w-16"
              />
            </label>
            <label className="rounded-lg border border-surface-border px-3 py-2 flex items-center justify-between">
              <span>{t("retention.schedulerRunOnBattery")}</span>
              <input
                type="checkbox"
                className="ui-checkbox"
                checked={archiveSchedulerSettings.run_on_battery}
                disabled={archiveSettingsLoading}
                onChange={(e) => saveArchiveSchedulerSettings({ run_on_battery: e.target.checked })}
              />
            </label>
          </div>
        </div>

        <div className="space-y-2">
          <p className="text-xs text-text-secondary">{t("retention.compressTitle")}</p>
          <div className="flex items-center justify-end gap-2">
            <input
              type="number"
              min={1}
              value={compressDays}
              onChange={(e) => setCompressDays(Math.max(1, Number(e.target.value || "1")))}
              className="ui-field w-20"
            />
            <button
              onClick={runCompressArchives}
              disabled={compressBusy}
              className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
            >
              {compressBusy ? t("retention.compressing") : t("retention.compressAction")}
            </button>
          </div>
          {compressionResult && (
            <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3 text-xs text-text-muted space-y-1">
              <p>{t("retention.compressResult", { groups: compressionResult.compressed_groups, rows: compressionResult.original_rows, saved: formatBytes(compressionResult.saved_bytes) })}</p>
            </div>
          )}
        </div>
      </SettingsCard>
      )}

      {activeSection === "profiles" && (
      <SettingsCard icon={User} title={t("profiles.title")} description={t("profilesDesc")}>
        <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3 text-xs text-text-muted space-y-2">
          <p>{t("profiles.current", { profile: currentProfile })}</p>
          {legacyDataInfo?.can_import && (
            <div className="flex justify-end">
              <button
                onClick={handleImportLegacyData}
                disabled={legacyImportBusy}
                className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
              >
                {legacyImportBusy ? t("profiles.importLegacyBusy") : t("profiles.importLegacy")}
              </button>
            </div>
          )}
        </div>
        <div className="space-y-2">
          <p className="text-xs text-text-secondary">{t("profiles.listTitle")}</p>
          <div className="space-y-1 max-h-56 overflow-y-auto">
            {profiles.map((profile) => (
              <div
                key={profile.id}
                className={clsx(
                  "flex items-center justify-between gap-2 rounded-lg border px-3 py-2 text-xs",
                  profile.is_current
                    ? "border-accent-blue/40 bg-accent-blue/10"
                    : "border-surface-border bg-surface-hover/40"
                )}
              >
                <div className="min-w-0">
                  <p className="text-text-primary font-medium truncate">{profile.name}</p>
                  <p className="text-text-muted truncate">{profile.id}{profile.is_default ? ` · ${t("profiles.default")}` : ""}</p>
                </div>
              </div>
            ))}
            {profiles.length === 0 && <p className="text-xs text-text-muted">{t("profiles.noProfiles")}</p>}
          </div>
        </div>
        <div className="flex justify-end">
          <button
            onClick={() => setProfileDialogOpen(true)}
            disabled={true}
            className="text-xs px-3 py-1.5 rounded-lg border border-surface-border text-text-muted bg-surface-hover/40 opacity-60 cursor-not-allowed transition-colors"
          >
            {t("profiles.create")}
          </button>
        </div>
        {/* eslint-disable-next-line no-constant-binary-expression -- Profile creation is deliberately disabled. */}
        {profileDialogOpen && false && (
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3 space-y-2">
            <p className="text-xs text-text-secondary">{t("profiles.createTitle")}</p>
            <input
              type="text"
              value={newProfileName}
              onChange={(e) => setNewProfileName(e.target.value)}
              placeholder={t("profiles.createPlaceholder")}
              className="ui-field w-full"
            />
            <div className="flex justify-end gap-2">
              <button
                onClick={() => { setProfileDialogOpen(false); setNewProfileName(""); }}
                className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-accent-blue/10 hover:text-accent-blue transition-colors"
              >
                {t("profiles.cancel")}
              </button>
              <button
                onClick={handleCreateProfile}
                disabled={profilesBusy || !newProfileName.trim()}
                className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
              >
                {profilesBusy ? t("profiles.creating") : t("profiles.createConfirm")}
              </button>
            </div>
          </div>
        )}
        {dataHealthActionError && (
          <div className="rounded-lg border border-red-400/40 bg-red-500/10 p-3 text-xs text-red-200">
            {dataHealthActionError}
          </div>
        )}
      </SettingsCard>
      )}

      {activeSection === "encryption" && (
      <SettingsCard icon={Shield} title={t("encryption.title")} description={t("encryptionDesc")}>
        <div className="grid gap-2 sm:grid-cols-2">
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
            <p className="text-[11px] text-text-muted">{t("encryption.status")}</p>
            <p className={clsx("text-sm font-semibold", encryptionStatus?.enabled ? "text-accent-green" : "text-text-primary")}>
              {encryptionStatus?.enabled ? t("encryption.enabled") : t("encryption.disabled")}
            </p>
          </div>
          <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3">
            <p className="text-[11px] text-text-muted">{t("encryption.restartWarning")}</p>
            <p className="text-sm font-semibold text-yellow-300">{t("encryption.restartRequired")}</p>
          </div>
        </div>
        <SettingsRow label={t("encryption.passphrase")}>
          <input
            type="password"
            value={encryptionPassphrase}
            onChange={(e) => setEncryptionPassphrase(e.target.value)}
            placeholder={t("encryption.passphrase")}
            className="ui-field max-w-44"
          />
        </SettingsRow>
        <div className="flex justify-end gap-2">
          <button
            onClick={handleDisableEncryption}
            disabled={encryptionBusy || !encryptionStatus?.enabled}
            className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-accent-blue/10 hover:text-accent-blue transition-colors"
          >
            {encryptionBusy ? t("encryption.working") : t("encryption.disable")}
          </button>
          <button
            onClick={handleEnableEncryption}
            disabled={encryptionBusy || encryptionStatus?.enabled}
            className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
          >
            {encryptionBusy ? t("encryption.working") : t("encryption.enable")}
          </button>
        </div>
        {dataHealthActionError && (
          <div className="rounded-lg border border-red-400/40 bg-red-500/10 p-3 text-xs text-red-200">
            {dataHealthActionError}
          </div>
        )}
      </SettingsCard>
      )}

      {activeSection === "transparency" && (
      <SettingsCard icon={Info} title={t("transparency.title")} description={t("transparencyDesc")}>
        <SettingsRow label={t("transparency.active")}>
          <button
            onClick={async () => {
              await setMonitoringActive(!monitoringActive);
              await refreshReliabilityPanels();
            }}
            title={t("transparency.active")}
            className={clsx(
              "relative inline-flex h-6 w-11 items-center rounded-full transition-colors",
              monitoringActive ? "bg-accent-blue" : "bg-surface-hover"
            )}
          >
            <span
              className={clsx(
                "inline-block h-4 w-4 rounded-full bg-white shadow transition-transform",
                monitoringActive ? "translate-x-6" : "translate-x-1"
              )}
            />
          </button>
        </SettingsRow>
        <div className="rounded-lg border border-surface-border bg-surface-hover/40 p-3 text-xs text-text-muted space-y-1">
          <p>{t("transparency.pausedAt", { value: trackingTransparency?.paused_at ?? t("backup.none") })}</p>
          <p>{t("transparency.pausedBy", { value: trackingTransparency?.paused_by ?? t("backup.none") })}</p>
          <p>{t("transparency.pauseReason", { value: trackingTransparency?.pause_reason ?? t("backup.none") })}</p>
          <p>{t("transparency.writeFrequency", { day: trackingTransparency?.writes_last_24h ?? 0, week: trackingTransparency?.writes_last_7d ?? 0 })}</p>
        </div>
        <div className="space-y-2">
          <div className="text-xs text-text-secondary">{t("transparency.fields")}</div>
          <div className="flex flex-wrap gap-2">
            {(trackingTransparency?.tracked_fields ?? []).map((field) => (
              <span key={field.field} className="px-2 py-1 rounded-full bg-surface-hover text-[11px] text-text-secondary border border-surface-border" title={field.description}>
                {field.field}
              </span>
            ))}
          </div>
        </div>
        <div className="space-y-2 max-h-56 overflow-y-auto">
          {(trackingTransparency?.recent_writes ?? []).map((entry, index) => (
            <div key={`${entry.first_seen_at}-${entry.exe_path}-${index}`} className="rounded-lg border border-surface-border px-3 py-2 text-xs">
              <div className="flex items-center justify-between gap-2">
                <span className="text-text-primary truncate">{entry.app_name}</span>
                <span className="text-text-muted">{entry.active_seconds}s</span>
              </div>
              <div className="text-text-muted truncate">{entry.exe_path || entry.window_title || entry.date}</div>
            </div>
          ))}
          {(trackingTransparency?.recent_writes ?? []).length === 0 && (
            <p className="text-xs text-text-muted">{t("transparency.noWrites")}</p>
          )}
        </div>
      </SettingsCard>
      )}

      {/* Extension Bridge */}
      {activeSection === "extensionBridge" && (
      <SettingsCard icon={Lock} title={t("extensionBridge.title")} description={t("extensionBridgeDesc")}>
        <div className="rounded-lg border border-surface-border p-3 space-y-3">
          <div className="text-xs font-semibold text-text-primary">{t("extensionBridge.key")}</div>
          <p className="text-xs text-text-secondary">{t("extensionBridge.description")}</p>
          <div className="flex flex-wrap items-center gap-2">
            <code className="min-w-0 flex-1 break-all rounded-lg bg-surface-hover px-3 py-2 text-xs">
              {extensionBridgeKey ?? (extensionBridgeBusy === "load" ? t("apiSecurity.refreshing") : t("extensionBridge.none"))}
            </code>
            <button
              onClick={() => void loadExtensionBridgeKey()}
              disabled={extensionBridgeBusy !== null}
              className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-surface-hover disabled:opacity-50"
            >
              {t("extensionBridge.refreshKey")}
            </button>
            <button
              onClick={async () => {
                if (!extensionBridgeKey) return;
                try {
                  await navigator.clipboard.writeText(extensionBridgeKey);
                  setExtensionBridgeMessage(t("extensionBridge.copied"));
                } catch (error) {
                  setExtensionBridgeMessage(error instanceof Error ? error.message : t("extensionBridge.copyFailed"));
                }
              }}
              disabled={!extensionBridgeKey || extensionBridgeBusy !== null}
              className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-surface-hover disabled:opacity-50"
            >
              {t("extensionBridge.copyKey")}
            </button>
            <button
              onClick={() => void rotateExtensionBridgeKey()}
              disabled={extensionBridgeBusy !== null}
              className="text-xs px-3 py-1.5 rounded-xl border border-red-300/40 text-red-300 hover:bg-red-300/10 disabled:opacity-50"
            >
              {extensionBridgeBusy === "rotate" ? t("apiSecurity.saving") : t("extensionBridge.rotateKey")}
            </button>
          </div>
          {extensionBridgeMessage && <p className="text-xs text-accent-blue">{extensionBridgeMessage}</p>}
        </div>
        <div className="rounded-lg border border-surface-border p-3 space-y-3">
          <div className="text-xs font-semibold text-text-primary">{t("apiSecurity.title")}</div>
          <div className="grid gap-2 sm:grid-cols-3">
            <label className="text-xs text-text-secondary rounded-lg border border-surface-border px-3 py-2 flex items-center justify-between">
              <span>{t("apiSecurity.requireToken")}</span>
              <input
                type="checkbox"
                className="ui-checkbox"
                checked={localApiSecurity.token_required}
                onChange={(e) => {
                  const next = e.target.checked;
                  setLocalApiSecurity((prev) => ({ ...prev, token_required: next }));
                  void saveApiSecuritySettings({ token_required: next });
                }}
              />
            </label>
            <label className="text-xs text-text-secondary rounded-lg border border-surface-border px-3 py-2 flex items-center justify-between">
              <span>{t("apiSecurity.enforceAllowlist")}</span>
              <input
                type="checkbox"
                className="ui-checkbox"
                checked={localApiSecurity.allowlist_enforced}
                onChange={(e) => {
                  const next = e.target.checked;
                  setLocalApiSecurity((prev) => ({ ...prev, allowlist_enforced: next }));
                  void saveApiSecuritySettings({ allowlist_enforced: next });
                }}
              />
            </label>
            <label className="text-xs text-text-secondary rounded-lg border border-surface-border px-3 py-2 space-y-1">
              <span className="block">{t("apiSecurity.rateLimitPerMin")}</span>
              <input
                type="number"
                min={10}
                max={10000}
                value={localApiSecurity.rate_limit_per_min}
                onChange={(e) => {
                  const next = Number(e.target.value || "0");
                  setLocalApiSecurity((prev) => ({ ...prev, rate_limit_per_min: next }));
                }}
                onBlur={() => {
                  void saveApiSecuritySettings({ rate_limit_per_min: localApiSecurity.rate_limit_per_min });
                }}
                className="ui-field w-full"
              />
            </label>
          </div>

          <div className="grid gap-2 sm:grid-cols-2">
            <label className="text-xs text-text-secondary space-y-1">
              <span>{t("apiSecurity.newTokenLabel")}</span>
              <input
                value={newTokenLabel}
                onChange={(e) => setNewTokenLabel(e.target.value)}
                className="ui-field w-full"
                placeholder="vscode-local-client"
              />
            </label>
            <div className="text-xs text-text-secondary space-y-2">
              <span className="block">{t("apiSecurity.dataScopes")}</span>
              <div className="grid grid-cols-2 gap-1.5">
                {[
                  ["screen-time:read", t("apiSecurity.scopeScreenTimeRead")],
                  ["browser:read", t("apiSecurity.scopeBrowserRead")],
                  ["vscode:read", t("apiSecurity.scopeVsCodeRead")],
                  ["active-window:subscribe", t("apiSecurity.scopeActiveWindow")],
                ].map(([scope, label]) => (
                  <label key={scope} className="flex items-center gap-2 rounded-lg border border-surface-border px-2 py-1.5 cursor-pointer hover:bg-surface-hover/50">
                    <input
                      type="checkbox"
                      className="ui-checkbox !h-4 !w-7"
                      checked={newTokenDataScopes.includes(scope)}
                      onChange={() => setNewTokenDataScopes((current) => current.includes(scope)
                        ? current.filter((item) => item !== scope)
                        : [...current, scope])}
                    />
                    <span className="truncate">{label}</span>
                  </label>
                ))}
              </div>
              <span className="block pt-1">{t("apiSecurity.operationScopes")}</span>
              <div className="grid grid-cols-2 gap-1.5">
                {[
                  ["browser:write", t("apiSecurity.scopeBrowserWrite")],
                  ["vscode:write", t("apiSecurity.scopeVsCodeWrite")],
                ].map(([scope, label]) => (
                  <label key={scope} className="flex items-center gap-2 rounded-lg border border-surface-border px-2 py-1.5 cursor-pointer hover:bg-surface-hover/50">
                    <input
                      type="checkbox"
                      className="ui-checkbox !h-4 !w-7"
                      checked={newTokenOperationScopes.includes(scope)}
                      onChange={() => setNewTokenOperationScopes((current) => current.includes(scope)
                        ? current.filter((item) => item !== scope)
                        : [...current, scope])}
                    />
                    <span className="truncate">{label}</span>
                  </label>
                ))}
              </div>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2 justify-end">
            <button
              onClick={() => void issueScopedToken()}
              disabled={apiGovernanceBusy !== null}
              className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
            >
              {apiGovernanceBusy === "issue" ? t("apiSecurity.issuing") : t("apiSecurity.issueToken")}
            </button>
            <button
              onClick={() => void refreshApiGovernancePanels()}
              disabled={apiGovernanceBusy !== null}
              className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-surface-hover transition-colors"
            >
              {apiGovernanceBusy === "refresh" ? t("apiSecurity.refreshing") : t("apiSecurity.refreshGovernance")}
            </button>
          </div>

          {lastIssuedToken && (
            <div className="rounded-lg border border-accent-blue/30 bg-accent-blue/10 px-3 py-2 text-xs text-text-secondary">
              <div className="flex items-center justify-between gap-2">
                <span className="text-text-primary">{t("apiSecurity.lastIssuedToken")}</span>
                <button
                  onClick={() => {
                    navigator.clipboard.writeText(lastIssuedToken);
                    setApiGovernanceMessage(t("apiSecurity.msgTokenCopied"));
                  }}
                  className="p-1 rounded hover:bg-surface-hover"
                  title={t("apiSecurity.copyToken")}
                >
                  <Copy size={12} className="text-accent-blue" />
                </button>
              </div>
              <p className="font-mono break-all mt-1">{lastIssuedToken}</p>
            </div>
          )}

          <div className="space-y-2">
            <p className="text-xs text-text-secondary">{t("apiSecurity.allowlistHint")}</p>
            <textarea
              value={apiAllowlistText}
              onChange={(e) => setApiAllowlistText(e.target.value)}
              className="ui-field w-full min-h-20"
                placeholder={t("apiSecurity.allowlistPlaceholder")}
            />
            <div className="flex justify-end">
              <button
                onClick={() => void persistAllowlist()}
                disabled={apiGovernanceBusy !== null}
                className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
              >
                {apiGovernanceBusy === "allowlist" ? t("apiSecurity.saving") : t("apiSecurity.saveAllowlist")}
              </button>
            </div>
          </div>

          <div className="space-y-2">
            <p className="text-xs text-text-secondary">{t("apiSecurity.issuedTokens")}</p>
            <div className="max-h-44 overflow-y-auto space-y-1">
              {apiTokens.map((token) => (
                <div key={token.id} className="rounded-lg border border-surface-border px-3 py-2 text-xs text-text-muted">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-text-primary truncate">{token.label}</span>
                    <div className="flex items-center gap-2">
                      <span className={clsx("px-1.5 py-0.5 rounded-full border", token.revoked_at ? "border-red-300/40 text-red-300" : "border-accent-green/40 text-accent-green")}>
                        {token.revoked_at ? t("apiSecurity.revoked") : t("apiSecurity.active")}
                      </span>
                      {!token.revoked_at && (
                        <button
                          onClick={async () => {
                            await api.revokeApiToken(token.id);
                            await refreshApiGovernancePanels();
                          }}
                          className="text-xs px-2 py-0.5 rounded border border-surface-border hover:bg-surface-hover"
                        >
                          {t("apiSecurity.revoke")}
                        </button>
                      )}
                    </div>
                  </div>
                  <p className="mt-1">{t("apiSecurity.scopesLabel", { scopes: [...token.data_scopes, ...token.operation_scopes].join(", ") || t("apiSecurity.none") })}</p>
                  {token.nickname && <p className="mt-1 text-[10px] text-text-muted">nickname: {token.nickname}</p>}
                  <p>{t("apiSecurity.createdAt", { value: new Date(token.created_at).toLocaleString() })}</p>
                  {token.last_used_at && <p>{t("apiSecurity.lastUsedAt", { value: new Date(token.last_used_at).toLocaleString() })}</p>}
                </div>
              ))}
              {apiTokens.length === 0 && <p className="text-xs text-text-muted">{t("apiSecurity.noTokens")}</p>}
            </div>
          </div>

          <div className="space-y-2">
            <p className="text-xs text-text-secondary">{t("apiSecurity.auditLog")}</p>
            <div className="max-h-48 overflow-y-auto space-y-1">
              {apiAuditLogs.map((entry) => (
                <div key={entry.id} className="rounded-lg border border-surface-border px-3 py-2 text-xs text-text-muted">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-text-primary">{entry.method} {entry.endpoint}</span>
                    <span className={clsx(
                      "px-1.5 py-0.5 rounded-full border",
                      entry.status_code >= 400 ? "border-red-300/40 text-red-300" : "border-accent-green/40 text-accent-green"
                    )}>
                      {entry.status_code}
                    </span>
                  </div>
                  <p>{t("apiSecurity.client", { value: entry.client_id || t("apiSecurity.none") })}</p>
                  <p>{t("apiSecurity.time", { value: new Date(entry.occurred_at).toLocaleString() })}</p>
                  <p>{t("apiSecurity.detail", { value: entry.detail })}</p>
                </div>
              ))}
              {apiAuditLogs.length === 0 && <p className="text-xs text-text-muted">{t("apiSecurity.noAuditLogs")}</p>}
            </div>
          </div>

          {apiGovernanceMessage && (
            <p className="text-xs text-accent-blue">{apiGovernanceMessage}</p>
          )}
        </div>
      </SettingsCard>
      )}

      {/* AI Assistant */}
      {activeSection === "aiAssistant" && (
      <SettingsCard icon={Sparkles} title={t("aiAssistant.title")} description={t("aiAssistant.description")}>
        <LlmSettings />
      </SettingsCard>
      )}

      {/* About */}
      {activeSection === "about" && (
      <SettingsCard icon={Info} title={t("about.title")} description={t("aboutDesc")}>
        <SettingsRow label={t("about.version")}>
          <span className="text-xs font-mono text-text-secondary">v{APP_VERSION}</span>
        </SettingsRow>
        <SettingsRow label={t("about.logs")}>
          <button
            onClick={async () => {
              await api.openLogDirectory().catch((err) => {
                console.error("Failed to open log directory:", err);
              });
            }}
            className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
          >
            {t("about.openLogFolder")}
          </button>
        </SettingsRow>
        <SettingsRow label={t("about.updateMode")}>
          <select
            value={updateMode}
            onChange={(e) => setUpdateMode(e.target.value as "off" | "notify" | "auto")}
            title={t("about.updateMode")}
            className="bg-surface-hover border border-surface-border rounded-lg px-3 py-2 text-sm text-text-primary outline-none focus:border-accent-blue"
          >
            <option value="off">{t("about.updateModeOff")}</option>
            <option value="notify">{t("about.updateModeNotify")}</option>
            <option value="auto">{t("about.updateModeAuto")}</option>
          </select>
        </SettingsRow>
        <SettingsRow label={t("about.checkUpdate")}>
          <div className="flex items-center gap-2">
            <button
              onClick={checkForUpdatesNow}
              disabled={checkingUpdate}
              className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue hover:bg-accent-blue/10 transition-colors"
            >
              {checkingUpdate ? t("about.checking") : t("about.checkUpdate")}
            </button>
            {updateCheckResult?.status === "available" && updateCheckResult.url && (
              <a
                href={updateCheckResult.url}
                target="_blank"
                rel="noopener noreferrer"
                className="text-xs px-3 py-1.5 rounded-xl border border-surface-border text-text-secondary hover:bg-surface-hover transition-colors"
              >
                {t("about.viewRelease")}
              </a>
            )}
            {updateFlow.phase === "download-confirmation" && (
              <button onClick={() => void downloadUpdate()} className="text-xs px-3 py-1.5 rounded-xl border border-accent-blue/50 text-accent-blue">
                {t("about.downloadUpdate")}
              </button>
            )}
            {updateFlow.phase === "install-confirmation" && (
              <button onClick={() => void installUpdate()} className="text-xs px-3 py-1.5 rounded-xl border border-accent-green/50 text-accent-green">
                {t("about.installUpdate")}
              </button>
            )}
          </div>
        </SettingsRow>
        {updateCheckResult?.status === "upToDate" && (
          <p className="text-xs text-accent-green text-right">{t("about.upToDate")}</p>
        )}
        {updateCheckResult?.status === "available" && (
          <p className="text-xs text-accent-blue text-right">{t("about.updateAvailable", { version: updateCheckResult.version })}</p>
        )}
        {updateCheckResult?.status === "error" && (
          <p className="text-xs text-red-300 text-right">{updateCheckResult.message || t("about.checkFailed")}</p>
        )}
        {updateFlow.phase === "downloading" && (
          <p className="text-xs text-accent-blue text-right">{t("about.downloading")}</p>
        )}
        {updateFlow.phase === "installing" && (
          <p className="text-xs text-accent-green text-right">{t("about.installing")}</p>
        )}
        <SettingsRow label="GitHub">
          <a
            href="https://github.com/PythonSmall-Q/TimeLens"
            target="_blank"
            rel="noopener noreferrer"
            className="text-xs text-accent-blue hover:underline"
          >
            github.com/PythonSmall-Q/TimeLens
          </a>
        </SettingsRow>
      </SettingsCard>
      )}
    </div>
  );
}
