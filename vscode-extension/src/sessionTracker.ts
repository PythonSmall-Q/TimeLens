import * as path from "node:path";
import { randomUUID } from "node:crypto";
import * as vscode from "vscode";
import {
  postVsCodeSession,
  type VsCodeSessionPayload,
  type VsCodeLanguageDuration,
} from "./api/timelensApi";
import { t } from "./i18n";

interface SessionDraft {
  sessionId: string;
  startedAt: Date;
  endedAt: Date;
  durationSeconds: number;
  projectName: string;
  projectPath: string;
  languageDurations: Map<string, number>;
}

export class SessionTracker {
  private readonly pendingQueue: VsCodeSessionPayload[] = [];
  private currentSession: SessionDraft | null = null;
  private tickTimer: NodeJS.Timeout | null = null;
  private flushTimer: NodeJS.Timeout | null = null;
  private flushInFlight: Promise<void> | null = null;
  private lastActiveAt: Date | null = null;

  constructor(
    private readonly context: vscode.ExtensionContext,
    private readonly log?: vscode.OutputChannel,
  ) {}

  private appendLog(msg: string): void {
    const line = `[${new Date().toISOString()}] ${msg}`;
    this.log?.appendLine(line);
  }

  start(): void {
    this.stop();
    this.tickTimer = setInterval(() => this.onTick(), 1000);
    this.flushTimer = setInterval(() => this.flushPending(), this.flushIntervalMs());
  }

  stop(): void {
    if (this.tickTimer) {
      clearInterval(this.tickTimer);
      this.tickTimer = null;
    }
    if (this.flushTimer) {
      clearInterval(this.flushTimer);
      this.flushTimer = null;
    }
    this.finalizeCurrentSession(new Date());
    void this.flushPending();
  }

  async flushNow(): Promise<void> {
    this.finalizeCurrentSession(new Date());
    await this.flushPending();
  }

  /**
   * Send the latest in-progress session data to the backend WITHOUT ending
   * the session. Use this before querying stats so the UI shows up-to-date
   * numbers without fragmenting the active session.
   */
  async snapshotAndFlush(): Promise<void> {
    this.enqueueCurrentSessionSnapshot();
    await this.flushPending();
  }

  getQueueSize(): number {
    return this.pendingQueue.length;
  }

  private onTick(): void {
    const now = new Date();
    const enabled = this.enabled();
    if (!enabled) {
      this.finalizeCurrentSession(now);
      return;
    }

    if (!vscode.window.state.focused) {
      if (this.lastActiveAt && this.secondsSince(this.lastActiveAt, now) >= this.idleThresholdSeconds()) {
        this.finalizeCurrentSession(this.lastActiveAt);
      }
      return;
    }

    const editor = vscode.window.activeTextEditor;
    const workspaceFolder = editor
      ? vscode.workspace.getWorkspaceFolder(editor.document.uri)
      : vscode.workspace.workspaceFolders?.[0];

    if (!workspaceFolder) {
      if (this.lastActiveAt && this.secondsSince(this.lastActiveAt, now) >= this.idleThresholdSeconds()) {
        this.finalizeCurrentSession(this.lastActiveAt);
      }
      return;
    }

    this.lastActiveAt = now;
    const projectPath = workspaceFolder.uri.fsPath;
    const projectName = path.basename(projectPath) || projectPath;
    const language = editor?.document.languageId || "unknown";

    if (!this.currentSession) {
      this.currentSession = this.createSession(now, projectName, projectPath);
    }

    if (this.currentSession.projectPath !== projectPath) {
      this.finalizeCurrentSession(now);
      this.currentSession = this.createSession(now, projectName, projectPath);
    }

    this.currentSession.endedAt = now;
    this.currentSession.durationSeconds += 1;
    if (this.trackingLevel() !== "basic") {
      const current = this.currentSession.languageDurations.get(language) ?? 0;
      this.currentSession.languageDurations.set(language, current + 1);
    }

    // Push in-progress snapshots so app UI can show live stats without waiting for session finalization.
    if (this.currentSession.durationSeconds > 0 && this.currentSession.durationSeconds % this.liveSyncIntervalSeconds() === 0) {
      this.enqueueCurrentSessionSnapshot();
    }
  }

  private createSession(now: Date, projectName: string, projectPath: string): SessionDraft {
    return {
      sessionId: randomUUID(),
      startedAt: now,
      endedAt: now,
      durationSeconds: 0,
      projectName,
      projectPath,
      languageDurations: new Map<string, number>(),
    };
  }

  private finalizeCurrentSession(endedAt: Date): void {
    if (!this.currentSession) {
      return;
    }

    this.currentSession.endedAt = endedAt;
    if (this.currentSession.durationSeconds <= 0) {
      this.currentSession = null;
      return;
    }

    const level = this.trackingLevel();

    const payload: VsCodeSessionPayload = {
      session_id: this.currentSession.sessionId,
      started_at: this.currentSession.startedAt.toISOString(),
      ended_at: this.currentSession.endedAt.toISOString(),
      duration_seconds: this.currentSession.durationSeconds,
    };

    if (level === "standard" || level === "detailed") {
      const languageDurations: VsCodeLanguageDuration[] = Array.from(
        this.currentSession.languageDurations.entries()
      )
        .map(([language, seconds]) => ({ language, seconds }))
        .filter((item) => item.seconds > 0);
      if (languageDurations.length > 0) {
        payload.language_durations = languageDurations;
      }
    }

    if (level === "detailed") {
      payload.project_name = this.currentSession.projectName;
      payload.project_path = this.currentSession.projectPath;
    }

    this.enqueueOrReplacePayload(payload);
    this.currentSession = null;
  }

  private enqueueCurrentSessionSnapshot(): void {
    if (!this.currentSession || this.currentSession.durationSeconds <= 0) {
      return;
    }

    const level = this.trackingLevel();
    const payload: VsCodeSessionPayload = {
      session_id: this.currentSession.sessionId,
      started_at: this.currentSession.startedAt.toISOString(),
      ended_at: this.currentSession.endedAt.toISOString(),
      duration_seconds: this.currentSession.durationSeconds,
    };

    if (level === "standard" || level === "detailed") {
      const languageDurations: VsCodeLanguageDuration[] = Array.from(this.currentSession.languageDurations.entries())
        .map(([language, seconds]) => ({ language, seconds }))
        .filter((item) => item.seconds > 0);
      if (languageDurations.length > 0) {
        payload.language_durations = languageDurations;
      }
    }

    if (level === "detailed") {
      payload.project_name = this.currentSession.projectName;
      payload.project_path = this.currentSession.projectPath;
    }

    this.enqueueOrReplacePayload(payload);
  }

  private enqueueOrReplacePayload(payload: VsCodeSessionPayload): void {
    const idx = this.pendingQueue.findIndex((p) => p.session_id === payload.session_id);
    if (idx >= 0) {
      this.pendingQueue[idx] = payload;
      return;
    }
    this.pendingQueue.push(payload);
  }

  private flushPending(): Promise<void> {
    if (!this.enabled()) {
      this.pendingQueue.length = 0;
      return this.flushInFlight ?? Promise.resolve();
    }
    if (!this.flushInFlight) {
      this.flushInFlight = this.drainPending().finally(() => {
        this.flushInFlight = null;
      });
    }
    return this.flushInFlight;
  }

  private async drainPending(): Promise<void> {
    if (!this.enabled()) {
      this.pendingQueue.length = 0;
      return;
    }

    const apiBaseUrl = this.apiBaseUrl();
    const bridgeKey = this.getBridgeKey();
    
    if (this.pendingQueue.length > 0) {
      this.appendLog(`Flushing ${this.pendingQueue.length} pending session(s) to ${apiBaseUrl}`);
      this.appendLog(`Bridge key configured: ${bridgeKey ? "yes" : "NO"}`);
    }

    while (this.pendingQueue.length > 0 && this.enabled()) {
      const head = this.pendingQueue[0];
      try {
        this.appendLog(`POST /api/vscode/sessions  session_id=${head.session_id}  duration=${head.duration_seconds}s`);
        await postVsCodeSession(apiBaseUrl, head, bridgeKey);
        this.appendLog(`  → OK`);
        if (this.pendingQueue[0] === head) {
          this.pendingQueue.shift();
        }
      } catch (err) {
        const errorMsg = err instanceof Error ? err.message : String(err);
        this.appendLog(`  → ERROR: ${errorMsg}`);

        const isAuthError = errorMsg.includes("401") || errorMsg.includes("403") || errorMsg.includes("authentication");
        
        if (isAuthError) {
          const bridgeKeySet = !!bridgeKey;
          const message = bridgeKeySet 
            ? t().authFailedKeySet
            : t().authFailedNoKey;
          this.appendLog(`AUTH FAILURE — bridgeKey set: ${bridgeKeySet}. Prompting user.`);
          
          // Only show error notification once per minute
          const lastAuthErrorTime = (this.context.globalState.get<number>("lastAuthErrorTime") ?? 0);
          const now = Date.now();
          if (now - lastAuthErrorTime > 60000) {
            void this.context.globalState.update("lastAuthErrorTime", now);
            void vscode.window
              .showErrorMessage(message, t().configureKeyBtn, t().showLogBtn)
              .then((picked) => {
                if (picked === t().configureKeyBtn) {
                  void vscode.commands.executeCommand("timelens.setExtensionBridgeKey");
                } else if (picked === t().showLogBtn) {
                  this.log?.show(true);
                }
              });
          }
        } else {
          this.appendLog(`Network/server error — will retry next cycle`);
        }
        break;
      }
    }
  }

  private enabled(): boolean {
    return vscode.workspace.getConfiguration("timelens").get<boolean>("enabled", true);
  }

  private apiBaseUrl(): string {
    return vscode.workspace
      .getConfiguration("timelens")
      .get<string>("apiBaseUrl", "http://127.0.0.1:49152");
  }

  private getBridgeKey(): string | undefined {
    const value = vscode.workspace
      .getConfiguration("timelens")
      .get<string>("bridgeKey", "")
      .trim();
    return value || undefined;
  }

  private flushIntervalMs(): number {
    const seconds = vscode.workspace
      .getConfiguration("timelens")
      .get<number>("flushIntervalSeconds", 30);
    return Math.max(5, seconds) * 1000;
  }

  private liveSyncIntervalSeconds(): number {
    return 10;
  }

  private trackingLevel(): "basic" | "standard" | "detailed" {
    return vscode.workspace
      .getConfiguration("timelens")
      .get<"basic" | "standard" | "detailed">("trackingLevel", "standard");
  }

  private idleThresholdSeconds(): number {
    return Math.max(
      30,
      vscode.workspace.getConfiguration("timelens").get<number>("idleThresholdSeconds", 120)
    );
  }

  private secondsSince(start: Date, end: Date): number {
    return Math.floor((end.getTime() - start.getTime()) / 1000);
  }
}
