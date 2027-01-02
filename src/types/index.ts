// Global type definitions shared across the app
export interface PeerSyncStatus {
  enabled: boolean;
  locked: boolean;
  discovery_only?: boolean;
  account_name: string | null;
  device_name: string | null;
  device_id: string | null;
  listen_address: string | null;
  peers: Array<{ device_id: string; device_name: string; address: string; connected: boolean }>;
  invalid_peer_count?: number;
  invalid_address_count?: number;
  certificate_needs_rotation?: boolean;
  pending: Array<{
    id: string;
    device_name: string;
    local_fingerprints?: PeerSyncFingerprints | null;
    remote_fingerprints?: PeerSyncFingerprints | null;
    expires_at: string;
  }>;
  error: string | null;
}

export interface PeerSyncFingerprints {
  ca: string;
  leaf: string;
  origin: string;
}

export interface PeerSyncDiscovery {
  instance: string;
  addresses: string[];
}

export interface PeerSyncUsage {
  device_id: string;
  device_name: string;
  total_seconds: number;
  apps?: Array<{ app_id: string; total_seconds: number }>;
  last_sync_at?: string | null;
  connected?: boolean;
}

export interface PeerSyncLocalActivityPage {
  items: Array<{
    sequence: string;
    app_name: string;
    started_at_ms: number;
    duration_seconds: number;
  }>;
  next_cursor: string | null;
}

export interface PeerSyncBackfillReport {
  added: number;
  already_mapped: number;
  ambiguous: number;
  remaining: number;
  unrepresented_seconds: number;
  summary_mismatch: boolean;
}

export interface AppUsageSummary {
  app_name: string;
  exe_path: string;
  total_seconds: number;
}

export interface AppUsageComparison {
  app_name: string;
  exe_path: string;
  current_seconds: number;
  previous_seconds: number;
  delta_seconds: number;
  delta_ratio: number;
}

export interface ExecutableOption {
  app_name: string;
  exe_path: string;
}

export interface HourlyDistribution {
  hour: number;
  seconds: number;
}

export interface DailyUsage {
  date: string;
  total_seconds: number;
}

export interface CategoryUsageSummary {
  category: string;
  total_seconds: number;
}

export interface CategoryDailyUsage {
  date: string;
  category: string;
  total_seconds: number;
}

export interface AppCategoryRule {
  app_name: string;
  exe_path: string;
  category: string;
  source: string;
  updated_at: string;
}

export interface CategorySuggestion {
  category: string;
  confidence: number;
  reason: string;
}

export interface UsageGoal {
  id?: number;
  scope_type: "category" | "app";
  scope_value: string;
  period: "daily" | "weekly";
  operator: "at_least" | "at_most";
  target_seconds: number;
  enabled: boolean;
}

export interface GoalProgress {
  goal: UsageGoal;
  used_seconds: number;
  progress_ratio: number;
  is_completed: boolean;
}

export interface FocusSession {
  id?: number;
  started_at: string;
  ended_at: string | null;
  trigger_type: string;
  reason: string;
}

export interface AppUsageRow {
  id?: number;
  date: string;
  app_name: string;
  exe_path: string;
  window_title: string;
  active_seconds: number;
  first_seen_at: string;
  last_seen_at: string;
}

export interface AppUsagePage {
  rows: AppUsageRow[];
  total: number;
  next_offset: number | null;
}

export interface TodoItem {
  id: number;
  content: string;
  done: boolean;
  created_at: string;
  order_index: number;
}

export interface WidgetConfig {
  id: string;
  widget_type: string;
  monitor_index: number;
  x: number;
  y: number;
  width: number;
  height: number;
  opacity: number;
  always_on_top_mode: "always" | "focus" | "never";
  pinned: boolean;
  start_on_launch: boolean;
  data_json?: string | null;
  paused?: boolean;
  consecutive_failures?: number;
  suspended_until?: string | null;
}

export interface WidgetRegistryRuntimeInfo {
  language: string;
  version: string;
  entry?: string | null;
  memory_budget_mb?: number | null;
  cpu_budget_ms?: number | null;
}

export interface WidgetRegistryUiInfo {
  model: "web-sandbox" | "host-block" | string;
}

export interface WidgetRegistryItem {
  widget_type: string;
  display_name: string;
  source: "official" | "third-party";
  description: string | null;
  entry: string | null;
  icon: string | null;
  default_width: number;
  default_height: number;
  permissions: string[];
  manifest_version: string;
  capabilities: string[];
  sdk_version?: string | null;
  csp?: string | null;
  // v4 runtime rewrite fields
  runtime_language?: string | null;
  runtime_version?: string | null;
  runtime_entry?: string | null;
  runtime_memory_budget_mb?: number | null;
  runtime_cpu_budget_ms?: number | null;
  ui_model?: string | null;
  capability_justifications?: Record<string, string> | null;
  network_domains_requested?: string[];
  media_sources_requested?: string[];
  publisher_verification?: string | null;
}

export interface WidgetRegistryLoadError {
  path: string;
  message: string;
}

export interface WidgetRegistryResponse {
  items: WidgetRegistryItem[];
  errors: WidgetRegistryLoadError[];
}

export interface WidgetPermissionEntry {
  permission: string;
  capability: "read_metrics" | "write_data" | "automation_trigger" | "local_api_call" | string;
  risk_label: "low" | "medium" | "high" | string;
  granted_at: string;
  last_access_at: string | null;
}

export interface WidgetPermissionAuditEntry {
  id: number;
  widget_id: string;
  permission: string;
  action: "grant" | "revoke" | string;
  actor: string;
  occurred_at: string;
  detail: string;
}

export type WidgetQueryNamespace =
  | "metrics"
  | "sessions"
  | "session-count"
  | "categories"
  | "projects"
  | "tags"
  | "goals"
  | "rules"
  | "focus"
  | "todos"
  | "browser"
  | "interruptions"
  | "hourly"
  | "health";

export interface WidgetQueryRequest {
  widget_id: string;
  namespace: WidgetQueryNamespace;
  payload?: Record<string, unknown>;
}

export interface WidgetErrorLogEntry {
  id: number;
  widget_id: string;
  occurred_at: string;
  error: string;
  recovery_hint: string;
}

export interface WidgetLifecycleEvent {
  widget_id: string;
  event: "mount" | "foreground" | "background" | "suspend" | "resume" | "uninstall";
}

export type WidgetGatewayStatus =
  | "success"
  | "denied"
  | "revoked"
  | "throttled"
  | "timed_out"
  | "degraded"
  | "error";

export type WidgetGatewayRequestType =
  | "query"
  | "subscribe"
  | "unsubscribe"
  | "state_read"
  | "state_write"
  | "state_delete"
  | "media_load"
  | "network_fetch"
  | "local_api_call"
  | "notification_send"
  | "focus_mode_write"
  | "todo_write"
  | "focus_session_write"
  | "runtime_info";

export interface WidgetGatewayRequest {
  widget_id: string;
  request_id: string;
  scope: string;
  request_type: WidgetGatewayRequestType;
  payload?: unknown;
  resource_hint?: string;
  occurred_at?: string;
}

export interface WidgetGatewayError {
  code: string;
  message: string;
  scope?: string;
  recoverable?: boolean;
}

export interface WidgetGatewayResponse {
  request_id: string;
  status: WidgetGatewayStatus;
  payload?: unknown;
  error?: WidgetGatewayError;
}

export interface WidgetConsentDecision {
  id?: number;
  widget_id: string;
  scope: string;
  decision: "granted" | "denied" | string;
  remembered: boolean;
  risk_level: "low" | "medium" | "high" | string;
  source: string;
  granted_at?: string | null;
  revoked_at?: string | null;
}

export interface WidgetNetworkDomainRule {
  id?: number;
  widget_id: string;
  domain_pattern: string;
  decision: "allow" | "deny" | string;
  policy_source: string;
  created_at: string;
}

export interface WidgetAccessAuditEntry {
  id?: number;
  widget_id: string;
  scope: string;
  request_type: string;
  decision: string;
  resource_hint: string;
  payload_class: string;
  occurred_at: string;
}

export interface WidgetRuntimeHealth {
  widget_id: string;
  host_id?: string | null;
  memory_used_mb: number;
  cpu_used_ms: number;
  last_heartbeat_at?: string | null;
  status: string;
}

export interface WidgetRuntimeCrash {
  id?: number;
  widget_id: string;
  host_id?: string | null;
  error: string;
  stack_hint: string;
  occurred_at: string;
}

export interface WidgetStreamSession {
  id?: number;
  widget_id: string;
  stream_type: string;
  resource_hint: string;
  started_at: string;
  ended_at?: string | null;
  status: string;
}

export type DesktopPetStateKey = "idle" | "focus" | "rest";

export type WidgetType = string;

export interface DesktopPetPackState {
  label: string;
  messages: string[];
  accent_color?: string;
  avatar_emoji?: string;
  avatar_image?: string;
}

export interface DesktopPetPackManifest {
  manifest_version: string;
  pack_id: string;
  name: string;
  description?: string;
  character_name: string;
  default_avatar_emoji: string;
  states: Record<DesktopPetStateKey, DesktopPetPackState>;
  interactions?: {
    tap_messages?: string[];
  };
}

export interface MonitorStatus {
  active: boolean;
  current_app: string;
  current_exe_path: string;
  current_title: string;
  recording_error?: string | null;
}

export interface ActiveWindowInfo {
  app_name: string;
  exe_path: string;
  window_title: string;
  timestamp: string;
}

export interface ShortcutSettings {
  open_widget_center: string;
  toggle_widget_visibility: string;
  start_recording: string;
  pause_recording: string;
}

export interface AppSettingsPayload {
  launch_at_startup: boolean;
  silent_startup: boolean;
  auto_open_widgets: boolean;
  ignore_system_processes: boolean;
  idle_time_policy: "count" | "exclude";
  track_window_titles: boolean;
  browser_extension_enabled: boolean;
  shortcuts: ShortcutSettings;
}

export interface BrowserSession {
  id?: number;
  browser_name: string;
  tab_url: string;
  host: string;
  title: string;
  started_at: string;
  ended_at: string;
  duration_seconds: number;
  locale: string;
  synced_at: string;
}

export interface BrowserExtensionStatus {
  enabled: boolean;
  api_base_url: string;
  connected: boolean;
  last_sync_at: string | null;
  last_browser_name: string | null;
  last_locale: string | null;
  recent_session_count: number;
  recent_sessions: BrowserSession[];
}

export interface BrowserHourDomainStats {
  browser_name: string;
  host: string;
  total_seconds: number;
  visit_count: number;
  last_visited_at: string;
}

export interface InstallChannelInfo {
  platform: "windows" | "macos" | "linux" | "unknown";
  channel: "microsoft-store" | "direct";
  should_trigger_update: boolean;
  update_url?: string | null;
}

export interface BackupBundleCounts {
  app_usage: number;
  browser_sessions: number;
  todos: number;
  widget_configs: number;
  ignored_apps: number;
  app_settings: number;
  app_categories?: number;
  usage_goals?: number;
  focus_sessions?: number;
  focus_rules?: number;
  browser_ignored_domains?: number;
  browser_domain_limits?: number;
  widget_permissions?: number;
  widget_permission_audit_log?: number;
  vscode_sessions?: number;
  api_tokens?: number;
  api_client_allowlist?: number;
}

export interface BackupManifest {
  version: string;
  app_version: string;
  schema_version: string;
  locale: string;
  created_at: string;
  checksum: string;
  counts: BackupBundleCounts;
  encrypted?: boolean;
}

export interface DataHealthIssue {
  code: string;
  severity: "info" | "warning" | "error";
  title: string;
  detail: string;
  count: number;
}

export interface DataHealthSummary {
  schema_version: string;
  integrity_ok: boolean;
  foreign_key_ok: boolean;
  index_ok: boolean;
  app_usage_rows: number;
  daily_app_usage_rows: number;
  archive_rows: number;
  missing_days: string[];
  zero_usage_days: string[];
  issues: DataHealthIssue[];
}

export interface RepairActionPreview {
  code: string;
  description: string;
}

export interface RepairAssistantResult {
  dry_run: boolean;
  actions: RepairActionPreview[];
  rebuilt_daily_rows: number;
}

export interface TableDiffCounts {
  backup_rows: number;
  current_rows: number;
  to_add: number;
  to_update: number;
  conflicts: number;
}

export interface BackupDiffSummary {
  table_counts: Record<string, TableDiffCounts>;
  settings_conflicts: string[];
}

export interface BackupPreview {
  manifest: BackupManifest;
  compatible: boolean;
  supported_strategies: Array<"overwrite" | "merge" | "new_profile">;
  warnings: string[];
  diff?: BackupDiffSummary;
}

export interface BackupApplyResult {
  manifest: BackupManifest;
  strategy: "overwrite" | "merge" | "new_profile";
  imported_rows: number;
  warnings: string[];
  new_profile_id?: string | null;
  layout_presets?: unknown;
}

export interface RetentionPolicyInfo {
  policy: "keep_all" | "3m" | "6m" | "12m";
  label: string;
  cutoff_date: string | null;
  estimated_rows: number;
  estimated_storage_bytes: number;
}

export interface RetentionRunResult {
  policy: "keep_all" | "3m" | "6m" | "12m";
  cutoff_date: string | null;
  archived_app_usage_rows: number;
  archived_daily_rows: number;
  warm_rows?: number;
  archive_rows?: number;
}

export interface TrackingFieldInfo {
  field: string;
  description: string;
}

export interface TrackingWriteEntry {
  date: string;
  app_name: string;
  exe_path: string;
  window_title: string;
  active_seconds: number;
  first_seen_at: string;
  last_seen_at: string;
}

export interface TrackingTransparencyReport {
  status: MonitorStatus;
  paused_at: string | null;
  paused_by: string | null;
  pause_reason: string | null;
  tracked_fields: TrackingFieldInfo[];
  writes_last_24h: number;
  writes_last_7d: number;
  recent_writes: TrackingWriteEntry[];
}

export interface AppLimit {
  exePath: string;
  appName: string;
  dailyLimitSeconds: number;
  enabled: boolean;
}

export interface LimitToast {
  id: number;
  appName: string;
  level: 80 | 90;
  used: number;
  limit: number;
}

export interface BrowserDomainStats {
  browser_name: string;
  host: string;
  total_seconds: number;
  visit_count: number;
  last_visited_at: string;
}

export interface BrowserDomainLimit {
  host: string;
  daily_limit_seconds: number;
  enabled: boolean;
  updated_at: string;
}

export interface VsCodeStatsSummary {
  total_seconds: number;
  session_count: number;
}

export interface VsCodeTrackingStatus {
  enabled: boolean;
  tracking_level?: string;
}

export interface VsCodeLanguageStats {
  language: string;
  total_seconds: number;
}

export interface VsCodeProjectStats {
  project_name: string;
  project_path: string;
  total_seconds: number;
  session_count: number;
}

export interface VsCodeLanguageDuration {
  language: string;
  seconds: number;
}

export interface VsCodeSessionPayload {
  session_id: string;
  started_at: string;
  ended_at: string;
  duration_seconds: number;
  project_name?: string;
  project_path?: string;
  language_durations?: VsCodeLanguageDuration[];
}

export interface ProductivityScore {
  date: string;
  total_seconds: number;
  focus_seconds: number;
  switch_count: number;
  score: number;
}

export interface InterruptionPeriod {
  hour: number;
  switch_count: number;
  fragment_score: number;
}

export interface FocusWindowSuggestion {
  start_hour: number;
  end_hour: number;
  confidence: number;
  reason: string;
}

export interface GoalAdjustmentSuggestion {
  goal_id: number;
  scope_type: string;
  scope_value: string;
  recommendation: "increase_target" | "decrease_target" | "keep_target" | string;
  reason: string;
}

export interface UsageAnomalyMarker {
  date: string;
  current_seconds: number;
  baseline_seconds: number;
  delta_seconds: number;
  delta_ratio: number;
  direction: "spike" | "drop" | string;
  reason: string;
}

export interface ApiTokenMetadata {
  id: string;
  nickname: string;
  label: string;
  scopes: string[];
  data_scopes: string[];
  operation_scopes: string[];
  created_at: string;
  expires_at: string | null;
  revoked_at: string | null;
  last_used_at: string | null;
  last_client_id: string | null;
}

export interface IssuedApiToken {
  id: string;
  token: string;
  nickname: string;
  label: string;
  scopes: string[];
  data_scopes: string[];
  operation_scopes: string[];
  created_at: string;
  expires_at: string | null;
}

export interface ApiAuditLogEntry {
  id: number;
  occurred_at: string;
  client_id: string;
  endpoint: string;
  method: string;
  status_code: number;
  detail: string;
}

export interface LocalApiSecuritySettings {
  token_required: boolean;
  allowlist_enforced: boolean;
  rate_limit_per_min: number;
}

// ── v2.0.0 data reliability extensions ─────────────────────────

export interface DataIntegrityResult {
  integrity_ok: boolean;
  foreign_key_ok: boolean;
  index_ok: boolean;
  integrity_message: string;
  foreign_key_message: string;
}

export interface DataGapResult {
  missing_days: string[];
  zero_usage_days: string[];
  earliest_date: string | null;
  latest_date: string | null;
}

export interface OrphanRowResult {
  table: string;
  description: string;
  count: number;
}

export interface MigrationLogEntry {
  version: number;
  name: string;
  applied_at: string;
}

export interface MigrationRehearsalReport {
  source_path: string;
  temp_path: string;
  start_version: number;
  end_version: number;
  success: boolean;
  error: string | null;
  migration_log: MigrationLogEntry[];
  integrity_check: string;
}

export interface MigrationStatus {
  current_version: number;
  latest_version: number;
  pending: number;
  is_bootstrapped: boolean;
}

export interface ArchiveSchedulerSettings {
  enabled: boolean;
  daily_run_hour: number;
  run_on_battery: boolean;
}

export interface CompressionResult {
  compressed_groups: number;
  original_rows: number;
  saved_bytes: number;
}

export interface ProfileInfo {
  id: string;
  name: string;
  is_current: boolean;
  is_default: boolean;
  created_at: string;
}

export interface LegacyDataInfo {
  available: boolean;
  source_path: string | null;
  default_profile_empty: boolean;
  current_profile_is_default: boolean;
  can_import: boolean;
}

export interface EncryptionStatus {
  enabled: boolean;
}

// ── Phase 4: intelligence + focus rules ───────────────────────

export interface DistractionHotspot {
  app_name: string;
  exe_path: string;
  switch_count: number;
  short_session_ratio: number;
  fragment_score: number;
  reason: string;
}

export interface CategoryComparison {
  category: string;
  current_seconds: number;
  previous_seconds: number;
  delta_seconds: number;
  delta_ratio: number;
}

export interface ProjectComparison {
  project_name: string;
  project_path: string;
  current_seconds: number;
  previous_seconds: number;
  delta_seconds: number;
  delta_ratio: number;
}

export interface GoalRiskAlert {
  goal_id: number;
  scope_value: string;
  message: string;
  severity: "info" | "warning" | "critical" | string;
}

export interface FocusRule {
  id?: number;
  name: string;
  enabled: boolean;
  rule_type: "keyword" | "time_window" | "app";
  condition_json: string;
  action: "enter_focus" | "leave_focus";
  auto_start: boolean;
  quiet_hours_respect: boolean;
}

export interface FocusRuleMatch {
  rule_id: number;
  matched: boolean;
  reason: string;
  action?: "enter_focus" | "leave_focus" | string;
}
