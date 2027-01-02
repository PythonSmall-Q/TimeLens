use chrono::Local;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::time::{interval, MissedTickBehavior};

use crate::models::ActiveWindowInfo;

/// Snapshot of what was being tracked in the previous poll cycle.
#[derive(Debug, Clone)]
struct Segment {
    app_name: String,
    exe_path: String,
    window_title: String,
    start: Instant,
    first_seen_at: String,
    started_at_ms: i64,
    utc_offset_seconds: i32,
    sync_enabled: bool,
}

struct PendingSegment {
    segment: Segment,
    seconds: i64,
    date: String,
    last_seen_at: String,
    ended_at_ms: i64,
    end_utc_offset_seconds: i32,
    next_app: Option<(String, String)>,
}

impl PendingSegment {
    fn new(
        segment: Segment,
        now: chrono::DateTime<Local>,
        next_app: Option<(String, String)>,
    ) -> Self {
        Self {
            seconds: segment.start.elapsed().as_secs() as i64,
            date: now.format("%Y-%m-%d").to_string(),
            last_seen_at: now.format("%Y-%m-%dT%H:%M:%S").to_string(),
            ended_at_ms: now.timestamp_millis(),
            end_utc_offset_seconds: now.offset().local_minus_utc(),
            segment,
            next_app,
        }
    }

    fn usage(&self) -> crate::peer_sync::capture::UsageSegment<'_> {
        crate::peer_sync::capture::UsageSegment {
            date: &self.date,
            app_name: &self.segment.app_name,
            exe_path: &self.segment.exe_path,
            window_title: &self.segment.window_title,
            seconds: self.seconds,
            first_seen: &self.segment.first_seen_at,
            last_seen: &self.last_seen_at,
            started_at_ms: self.segment.started_at_ms,
            ended_at_ms: self.ended_at_ms,
            utc_offset_seconds: self.segment.utc_offset_seconds,
            end_utc_offset_seconds: self.end_utc_offset_seconds,
        }
    }
}

fn new_segment(
    app_name: String,
    exe_path: String,
    window_title: String,
    now: chrono::DateTime<Local>,
    sync_enabled: bool,
) -> Segment {
    Segment {
        app_name,
        exe_path,
        window_title,
        start: Instant::now(),
        first_seen_at: now.format("%Y-%m-%dT%H:%M:%S").to_string(),
        started_at_ms: now.timestamp_millis(),
        utc_offset_seconds: now.offset().local_minus_utc(),
        sync_enabled,
    }
}

fn continuing_segment(
    previous: &Segment,
    app_name: String,
    exe_path: String,
    window_title: String,
    now: chrono::DateTime<Local>,
    seconds: i64,
) -> Segment {
    let elapsed = previous.start.elapsed();
    let accounted = Duration::from_secs(seconds as u64);
    let remainder = elapsed.saturating_sub(accounted);
    let boundary = now - chrono::Duration::milliseconds(remainder.as_millis() as i64);
    let mut next = new_segment(
        app_name,
        exe_path,
        window_title,
        boundary,
        previous.sync_enabled,
    );
    next.start = previous.start + accounted;
    next
}

fn flush_pending(
    app_handle: &AppHandle,
    db: &Arc<Mutex<rusqlite::Connection>>,
    runtime: &Arc<Mutex<crate::peer_sync::runtime::Runtime>>,
    status: &SharedMonitorStatus,
    pending: &mut VecDeque<PendingSegment>,
    last_error: &mut Option<String>,
) {
    use crate::peer_sync::capture::GuardedCaptureError;

    while let Some(segment) = pending.front() {
        let result = runtime
            .lock()
            .map_err(|_| GuardedCaptureError::NotCommitted("peer sync state mutex poisoned".into()))
            .and_then(|mut runtime| {
                runtime.record_local_segment(&segment.usage(), segment.segment.sync_enabled)
            });
        match result {
            Ok(()) => {
                if let Some((app_name, title)) = &segment.next_app {
                    match db.lock() {
                        Ok(conn) => {
                            if let Err(error) = crate::db::update_derived_metrics_for_switch(
                                &conn,
                                Some(&segment.segment.app_name),
                                Some(&segment.segment.window_title),
                                app_name,
                                title,
                                &segment.last_seen_at,
                            ) {
                                log::warn!("Failed to update monitor metrics: {error}");
                            }
                        }
                        Err(_) => {
                            log::warn!("Monitor database mutex poisoned while updating metrics")
                        }
                    }
                }
                pending.pop_front();
                if pending.is_empty() {
                    let had_status_error = status
                        .lock()
                        .map(|mut status| status.recording_error.take().is_some())
                        .unwrap_or(false);
                    let had_error = last_error.take().is_some() || had_status_error;
                    if had_error {
                        let _ = app_handle.emit("monitor-recording-recovered", ());
                    }
                }
            }
            Err(error) => {
                let committed = matches!(&error, GuardedCaptureError::Committed(_));
                let message = error.to_string();
                if let Ok(mut status) = status.lock() {
                    status.recording_error = Some(message.clone());
                }
                if last_error.as_ref() != Some(&message) {
                    log::error!("Monitor recording failed: {message}");
                    let _ = app_handle.emit("monitor-recording-error", &message);
                    *last_error = Some(message);
                }
                if committed {
                    pending.pop_front();
                }
                break;
            }
        }
    }
}

fn enqueue_segment(
    app_handle: &AppHandle,
    status: &SharedMonitorStatus,
    pending: &mut VecDeque<PendingSegment>,
    segment: PendingSegment,
) -> bool {
    const MAX_PENDING: usize = 1024;
    pending.push_back(segment);
    if pending.len() < MAX_PENDING {
        return true;
    }
    if let Ok(mut status) = status.lock() {
        status.active = false;
        status.recording_error =
            Some("monitoring paused because usage records could not be saved".into());
    }
    let message = "monitoring paused because usage records could not be saved";
    log::error!("{message}");
    let _ = app_handle.emit("monitor-recording-error", message);
    let _ = app_handle.emit("monitoring-changed", false);
    false
}

/// Shared state readable from Tauri commands.
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct MonitorStatus {
    pub active: bool,
    pub current_app: String,
    pub current_exe_path: String,
    pub current_title: String,
    pub recording_error: Option<String>,
}

pub type SharedMonitorStatus = Arc<Mutex<MonitorStatus>>;

// ── Platform-specific active-window detection ─────────────────

#[cfg(target_os = "windows")]
fn friendly_windows_app_name(process_stem: &str, window_title: &str) -> String {
    let key = process_stem.trim().to_ascii_lowercase();

    if window_title.contains("腾讯会议") {
        return "腾讯会议".to_string();
    }

    if let Some(name) = match key.as_str() {
        "wemeet" => Some("WeMeet"),
        "wechat" => Some("WeChat"),
        "qq" => Some("QQ"),
        "feishu" => Some("Feishu"),
        "dingtalk" => Some("DingTalk"),
        "code" => Some("Visual Studio Code"),
        "msedge" => Some("Microsoft Edge"),
        "chrome" => Some("Google Chrome"),
        "firefox" => Some("Mozilla Firefox"),
        "teams" => Some("Microsoft Teams"),
        "notepad" => Some("NotePad"),
        "explorer" => Some("File Explorer"),
        _ => None,
    } {
        return name.to_string();
    }

    let cleaned = process_stem.trim().trim_end_matches(".exe");
    if cleaned.is_empty() {
        return "Unknown".to_string();
    }

    cleaned
        .split(|c: char| c == '_' || c == '-' || c == '.')
        .filter(|s| !s.is_empty())
        .map(|segment| {
            let mut chars = segment.chars();
            match chars.next() {
                Some(first) => {
                    first.to_uppercase().collect::<String>() + &chars.as_str().to_ascii_lowercase()
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(target_os = "windows")]
fn get_process_exe_path(pid: u32) -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut path_buf = [0u16; 1024];
        let mut len: u32 = path_buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(path_buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&path_buf[..len as usize]))
    }
}

#[cfg(target_os = "windows")]
fn resolve_uwp_real_pid(
    frame_hwnd: windows::Win32::Foundation::HWND,
    host_pid: u32,
) -> Option<u32> {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetWindowThreadProcessId};

    struct Probe {
        host_pid: u32,
        target_pid: u32,
    }

    unsafe extern "system" fn enum_child(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let probe = &mut *(lparam.0 as *mut Probe);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != 0 && pid != probe.host_pid {
            probe.target_pid = pid;
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut probe = Probe {
        host_pid,
        target_pid: 0,
    };

    unsafe {
        let _ = EnumChildWindows(
            frame_hwnd,
            Some(enum_child),
            LPARAM(&mut probe as *mut Probe as isize),
        );
    }

    (probe.target_pid != 0).then_some(probe.target_pid)
}

#[cfg(target_os = "windows")]
fn get_foreground_window_info() -> Option<(String, String, String)> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
    };

    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }

        // Window title
        let mut title_buf = [0u16; 512];
        let title_len = GetWindowTextW(hwnd, &mut title_buf);
        let title = if title_len > 0 {
            String::from_utf16_lossy(&title_buf[..title_len as usize])
        } else {
            String::new()
        };

        // Process name
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return Some(("Unknown".into(), title, String::new()));
        }

        let mut resolved_pid = pid;
        if let Some(host_exe) = get_process_exe_path(pid) {
            let is_app_frame_host = std::path::Path::new(&host_exe)
                .file_stem()
                .map(|s| {
                    s.to_string_lossy()
                        .eq_ignore_ascii_case("ApplicationFrameHost")
                })
                .unwrap_or(false);
            if is_app_frame_host {
                if let Some(uwp_pid) = resolve_uwp_real_pid(hwnd, pid) {
                    resolved_pid = uwp_pid;
                }
            }
        }

        let Some(exe_path) = get_process_exe_path(resolved_pid) else {
            return Some(("Unknown".into(), title, String::new()));
        };
        let app_name = {
            let stem = std::path::Path::new(&exe_path)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "Unknown".into());
            friendly_windows_app_name(&stem, &title)
        };

        Some((app_name, title, exe_path))
    }
}

#[cfg(target_os = "macos")]
fn get_foreground_window_info() -> Option<(String, String, String)> {
    use std::process::Command;

    let script = r#"
        tell application "System Events"
            set frontApp to first application process whose frontmost is true
            set appName to name of frontApp
            set winTitle to ""
            try
                set winTitle to name of front window of frontApp
            end try
            return appName & "|" & winTitle
        end tell
    "#;

    let output = Command::new("osascript")
        .arg("-e")
        .arg(script)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let text = text.trim();
    let mut parts = text.splitn(2, '|');
    let app_name = parts.next()?.trim().to_string();
    let window_title = parts.next().unwrap_or("").trim().to_string();
    if app_name.is_empty() {
        return None;
    }
    Some((app_name.clone(), window_title, app_name))
}

#[cfg(target_os = "linux")]
fn get_foreground_window_info() -> Option<(String, String, String)> {
    if std::env::var("WAYLAND_DISPLAY").is_ok() {
        if let Some(v) = get_wayland_foreground_window_info() {
            return Some(v);
        }
    }

    get_x11_foreground_window_info()
}

#[cfg(target_os = "linux")]
fn get_wayland_foreground_window_info() -> Option<(String, String, String)> {
    use zbus::blocking::{Connection, Proxy};

    let conn = Connection::session().ok()?;
    let proxy = Proxy::new(
        &conn,
        "org.gnome.Shell",
        "/org/gnome/Shell",
        "org.gnome.Shell",
    )
    .ok()?;

    let script = r#"
        const focus = global.display.get_focus_window();
        if (!focus) {
            '';
        } else {
            const tracker = Shell.WindowTracker.get_default();
            const app = tracker.get_window_app(focus);
            const appName = app ? app.get_name() : 'Unknown';
            const title = focus.get_title() || '';
            appName + '|' + title;
        }
    "#;

    let (ok, result): (bool, String) = proxy.call("Eval", &(script)).ok()?;
    if !ok {
        return None;
    }

    let text = result.trim().trim_matches('"');
    if text.is_empty() {
        return None;
    }

    let mut parts = text.splitn(2, '|');
    let app_name = parts.next().unwrap_or("Unknown").trim().to_string();
    let window_title = parts.next().unwrap_or("").trim().to_string();
    let exe_path = app_name.clone();

    if app_name.is_empty() {
        return None;
    }

    Some((app_name, window_title, exe_path))
}

#[cfg(target_os = "linux")]
fn get_x11_foreground_window_info() -> Option<(String, String, String)> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};

    let (conn, screen_num) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots.get(screen_num)?.root;

    let atom_active = conn
        .intern_atom(false, b"_NET_ACTIVE_WINDOW")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let active_reply = conn
        .get_property(false, root, atom_active, AtomEnum::WINDOW, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    let active_window = active_reply.value32()?.next()?;

    let atom_pid = conn
        .intern_atom(false, b"_NET_WM_PID")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let pid_reply = conn
        .get_property(false, active_window, atom_pid, AtomEnum::CARDINAL, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    let pid = pid_reply.value32()?.next()?;

    let atom_utf8 = conn
        .intern_atom(false, b"UTF8_STRING")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let atom_name = conn
        .intern_atom(false, b"_NET_WM_NAME")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let title_reply = conn
        .get_property(false, active_window, atom_name, atom_utf8, 0, 4096)
        .ok()?
        .reply()
        .ok()?;
    let window_title = String::from_utf8_lossy(&title_reply.value)
        .trim_matches(char::from(0))
        .to_string();

    let exe_path = std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let app_name = std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::path::Path::new(&exe_path)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| "Unknown".to_string());

    Some((app_name, window_title, exe_path))
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn get_foreground_window_info() -> Option<(String, String, String)> {
    // Linux / other platforms: not supported in MVP
    None
}

// ── Idle detection ────────────────────────────────────────────

/// Returns seconds since the last keyboard/mouse input event.
/// Returns 0 on platforms where detection is not implemented.
#[cfg(target_os = "windows")]
fn get_idle_seconds() -> u64 {
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    unsafe {
        let mut lii = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if GetLastInputInfo(&mut lii).as_bool() {
            let now_tick = GetTickCount();
            let diff = now_tick.wrapping_sub(lii.dwTime);
            (diff as u64) / 1000
        } else {
            0
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn get_idle_seconds() -> u64 {
    0
}

// ── Background monitor task ───────────────────────────────────

/// Spawn a background task that polls every `interval_ms` milliseconds.
/// Each time the active window changes (and the previous segment lasted ≥ `debounce_ms`),
/// it writes the segment to SQLite and emits an event to the frontend.
pub fn start_monitor_task(
    app_handle: AppHandle,
    db: Arc<Mutex<rusqlite::Connection>>,
    peer_sync: Arc<Mutex<crate::peer_sync::runtime::Runtime>>,
    status: SharedMonitorStatus,
    interval_ms: u64,
    debounce_ms: u64,
) {
    tauri::async_runtime::spawn(async move {
        let mut current: Option<Segment> = None;
        let mut pending = VecDeque::new();
        let mut last_error = None;
        let mut ticker = interval(Duration::from_millis(interval_ms));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let debounce = Duration::from_millis(debounce_ms);

        // ── Cached settings (refreshed every 30 ticks) ─────
        let mut settings_tick: u32 = 0;
        let settings_refresh: u32 = 30;
        let mut track_window_titles: bool = true;
        let mut idle_time_policy: String = "count".to_string();
        let idle_threshold_secs: u64 = 300; // 5-minute idle threshold
        let mut was_idle: bool = false;

        // ── Interruption detection (last 60 seconds) ───────
        let mut recent_switches: Vec<std::time::Instant> = Vec::new();
        let interruption_window = Duration::from_secs(60);
        let interruption_threshold: usize = 5;

        loop {
            ticker.tick().await;
            flush_pending(
                &app_handle,
                &db,
                &peer_sync,
                &status,
                &mut pending,
                &mut last_error,
            );

            // Check if monitoring is paused
            let active = {
                let s = status.lock().unwrap();
                s.active
            };
            if active && pending.len() >= 1024 {
                if let Ok(mut status) = status.lock() {
                    status.active = false;
                }
                let _ = app_handle.emit("monitoring-changed", false);
                continue;
            }
            if !active {
                if let Some(segment) = current.take() {
                    if segment.start.elapsed() >= debounce {
                        enqueue_segment(
                            &app_handle,
                            &status,
                            &mut pending,
                            PendingSegment::new(segment, Local::now(), None),
                        );
                    }
                }
                was_idle = false;
                recent_switches.clear();
                continue;
            }

            // Refresh settings periodically
            settings_tick += 1;
            if settings_tick >= settings_refresh {
                settings_tick = 0;
                if let Ok(conn) = db.lock() {
                    track_window_titles =
                        crate::db::get_bool_setting(&conn, "track_window_titles", true)
                            .unwrap_or(true);
                    idle_time_policy = crate::db::get_setting(&conn, "idle_time_policy")
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "count".to_string());
                }
            }

            // Idle detection
            let idle_secs = get_idle_seconds();
            let is_idle = idle_secs >= idle_threshold_secs;

            if is_idle && idle_time_policy == "exclude" {
                // Flush the current segment before the idle gap, then stop accumulating
                if let Some(seg) = current.take() {
                    let elapsed = seg.start.elapsed();
                    if elapsed >= debounce {
                        enqueue_segment(
                            &app_handle,
                            &status,
                            &mut pending,
                            PendingSegment::new(seg, Local::now(), None),
                        );
                    }
                }
                was_idle = true;
                recent_switches.clear();
                continue;
            }

            // Detect return from idle
            if was_idle && !is_idle {
                was_idle = false;
                crate::commands::widget_runtime_cmd::broadcast_widget_event(
                    &app_handle,
                    "idle-return",
                    serde_json::json!({ "idle_seconds": idle_secs }),
                );
            }

            let now = Local::now();
            let now_ts = now.format("%Y-%m-%dT%H:%M:%S").to_string();
            let sync_enabled = match peer_sync.lock() {
                Ok(runtime) => runtime.capture_enabled(),
                Err(_) => {
                    let message = "peer sync state mutex poisoned";
                    log::error!("{message}");
                    let _ = app_handle.emit("monitor-recording-error", message);
                    continue;
                }
            };

            match get_foreground_window_info() {
                None => {
                    // Nothing to track
                }
                Some((app_name, raw_title, exe_path)) => {
                    // Respect track_window_titles setting
                    let window_title = if track_window_titles {
                        raw_title.clone()
                    } else {
                        String::new()
                    };

                    // Update status for frontend queries
                    {
                        let mut s = status.lock().unwrap();
                        s.current_app = app_name.clone();
                        s.current_exe_path = exe_path.clone();
                        s.current_title = raw_title.clone();
                    }

                    // Emit event so the frontend can show live "current app"
                    let _ = app_handle.emit(
                        "active-window-changed",
                        ActiveWindowInfo {
                            app_name: app_name.clone(),
                            exe_path: exe_path.clone(),
                            window_title: raw_title.clone(),
                            timestamp: now_ts.clone(),
                        },
                    );

                    match &current {
                        None => {
                            // Start a new segment
                            current = Some(new_segment(
                                app_name,
                                exe_path,
                                window_title,
                                now,
                                sync_enabled,
                            ));
                        }
                        Some(seg)
                            if seg.app_name == app_name && seg.sync_enabled != sync_enabled =>
                        {
                            let queued = if seg.start.elapsed() >= debounce {
                                enqueue_segment(
                                    &app_handle,
                                    &status,
                                    &mut pending,
                                    PendingSegment::new(seg.clone(), now, None),
                                )
                            } else {
                                true
                            };
                            current = queued.then(|| {
                                new_segment(app_name, exe_path, window_title, now, sync_enabled)
                            });
                        }
                        Some(seg) if seg.app_name == app_name => {
                            if seg.start.elapsed() >= Duration::from_secs(30) {
                                let completed = PendingSegment::new(seg.clone(), now, None);
                                let next = continuing_segment(
                                    seg,
                                    app_name,
                                    exe_path,
                                    window_title,
                                    now,
                                    completed.seconds,
                                );
                                let queued =
                                    enqueue_segment(&app_handle, &status, &mut pending, completed);
                                current = queued.then_some(next);
                            }
                        }
                        Some(seg) => {
                            // App switched – flush segment if it lasted long enough
                            let elapsed = seg.start.elapsed();
                            let mut queued = true;
                            if elapsed >= debounce {
                                queued = enqueue_segment(
                                    &app_handle,
                                    &status,
                                    &mut pending,
                                    PendingSegment::new(
                                        seg.clone(),
                                        now,
                                        Some((app_name.clone(), window_title.clone())),
                                    ),
                                );
                            }

                            // Track recent switches for interruption signal
                            let now_instant = std::time::Instant::now();
                            recent_switches
                                .retain(|&t| now_instant.duration_since(t) <= interruption_window);
                            recent_switches.push(now_instant);
                            if recent_switches.len() >= interruption_threshold {
                                recent_switches.clear();
                                crate::commands::widget_runtime_cmd::broadcast_widget_event(
                                    &app_handle,
                                    "interruption-signal",
                                    serde_json::json!({
                                        "previous_app": seg.app_name,
                                        "current_app": app_name,
                                        "switches_in_window": interruption_threshold,
                                    }),
                                );
                            }

                            // Start fresh segment
                            current = queued.then(|| {
                                new_segment(app_name, exe_path, window_title, now, sync_enabled)
                            });
                        }
                    }
                }
            }
        }
    });
}
