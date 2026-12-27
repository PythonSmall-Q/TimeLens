use std::process::Command;

use tauri::{AppHandle, Manager, State};
use tauri_plugin_autostart::ManagerExt;

use crate::commands::storage_cmd::DbState;
use crate::models::BrowserExtensionStatus;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct ShortcutSettings {
    pub open_widget_center: String,
    pub toggle_widget_visibility: String,
    pub start_recording: String,
    pub pause_recording: String,
}

#[derive(serde::Serialize)]
pub struct AppSettingsPayload {
    pub launch_at_startup: bool,
    pub silent_startup: bool,
    pub auto_open_widgets: bool,
    pub ignore_system_processes: bool,
    pub idle_time_policy: String,
    pub track_window_titles: bool,
    pub browser_extension_enabled: bool,
    pub shortcuts: ShortcutSettings,
}

#[derive(serde::Serialize)]
pub struct InstallChannelInfo {
    pub platform: String,
    pub channel: String,
    pub should_trigger_update: bool,
    pub update_url: Option<String>,
}

#[cfg(target_os = "windows")]
fn is_microsoft_store_install() -> bool {
    if std::env::var("APPX_PACKAGE_FAMILY_NAME").is_ok() {
        return true;
    }

    if let Ok(exe) = std::env::current_exe() {
        let p = exe.to_string_lossy().to_ascii_lowercase();
        if p.contains("\\windowsapps\\") {
            return true;
        }
    }

    false
}

#[tauri::command]
pub fn get_install_channel_info() -> InstallChannelInfo {
    #[cfg(target_os = "windows")]
    {
        let is_store = is_microsoft_store_install();
        return InstallChannelInfo {
            platform: "windows".to_string(),
            channel: if is_store {
                "microsoft-store".to_string()
            } else {
                "direct".to_string()
            },
            should_trigger_update: !is_store,
            update_url: if is_store {
                Some("ms-windows-store://downloadsandupdates".to_string())
            } else {
                None
            },
        };
    }

    #[cfg(target_os = "macos")]
    {
        return InstallChannelInfo {
            platform: "macos".to_string(),
            channel: "direct".to_string(),
            should_trigger_update: true,
            update_url: None,
        };
    }

    #[cfg(target_os = "linux")]
    {
        return InstallChannelInfo {
            platform: "linux".to_string(),
            channel: "direct".to_string(),
            should_trigger_update: true,
            update_url: None,
        };
    }

    #[allow(unreachable_code)]
    InstallChannelInfo {
        platform: "unknown".to_string(),
        channel: "direct".to_string(),
        should_trigger_update: true,
        update_url: None,
    }
}

#[tauri::command]
pub fn relaunch_app(app: AppHandle) {
    app.restart();
}

#[derive(serde::Serialize)]
pub struct LaunchPrivilege {
    pub supported: bool,
    pub elevated: bool,
}

#[tauri::command]
pub fn get_launch_privilege() -> LaunchPrivilege {
    #[cfg(target_os = "windows")]
    {
        return LaunchPrivilege {
            supported: !is_microsoft_store_install(),
            elevated: unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() },
        };
    }

    #[cfg(not(target_os = "windows"))]
    LaunchPrivilege { supported: false, elevated: false }
}

#[tauri::command]
pub fn relaunch_as_administrator(app: AppHandle, window: tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Administrator restart is available only from the main window".into());
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        if is_microsoft_store_install() {
            return Err("Administrator restart is unavailable for Microsoft Store installations".into());
        }
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        let path: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
        let verb: Vec<u16> = "runas".encode_utf16().chain(Some(0)).collect();
        let parameters: Vec<u16> = format!("--wait-for-parent {}", std::process::id())
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let result = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(verb.as_ptr()),
                PCWSTR(path.as_ptr()),
                PCWSTR(parameters.as_ptr()),
                None,
                SW_SHOWNORMAL,
            )
        };
        if result.0 as isize <= 32 {
            return Err(format!("Administrator restart failed or was cancelled ({})", result.0 as isize));
        }
        app.exit(0);
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
        Err("Administrator restart is supported only on Windows".into())
    }
}

fn default_shortcuts() -> ShortcutSettings {
    ShortcutSettings {
        open_widget_center: "Alt+W".to_string(),
        toggle_widget_visibility: "Alt+Shift+W".to_string(),
        start_recording: "Alt+R".to_string(),
        pause_recording: "Alt+P".to_string(),
    }
}

#[tauri::command]
pub fn get_app_settings(app: AppHandle, db: State<DbState>) -> Result<AppSettingsPayload, String> {
    let conn = db.lock().map_err(|e| e.to_string())?;

    // Use the actual OS autostart state as the source of truth so the UI stays
    // in sync even if the local DB is reset (e.g. after a reinstall).
    let os_autostart_enabled = app.autolaunch().is_enabled().unwrap_or(false);
    let db_autostart = crate::db::get_bool_setting(&conn, "launch_at_startup", false).unwrap_or(false);
    let launch_at_startup = os_autostart_enabled || db_autostart;
    if os_autostart_enabled != db_autostart {
        let _ = crate::db::set_bool_setting(&conn, "launch_at_startup", os_autostart_enabled);
    }
    let silent_startup =
        crate::db::get_bool_setting(&conn, "silent_startup", true).map_err(|e| e.to_string())?;
    let auto_open_widgets =
        crate::db::get_bool_setting(&conn, "auto_open_widgets", true).map_err(|e| e.to_string())?;
    let ignore_system_processes =
        crate::db::get_bool_setting(&conn, "ignore_system_processes", false)
            .map_err(|e| e.to_string())?;
    let idle_time_policy = crate::db::get_setting(&conn, "idle_time_policy")
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| "count".to_string());
    let track_window_titles = crate::db::get_bool_setting(&conn, "track_window_titles", true)
        .map_err(|e| e.to_string())?;
    let browser_extension_enabled =
        crate::db::get_bool_setting(&conn, "browser_extension_enabled", true)
            .map_err(|e| e.to_string())?;

    let mut shortcuts = default_shortcuts();
    if let Some(v) =
        crate::db::get_setting(&conn, "shortcut_open_widget_center").map_err(|e| e.to_string())?
    {
        shortcuts.open_widget_center = v;
    }
    if let Some(v) = crate::db::get_setting(&conn, "shortcut_toggle_widget_visibility")
        .map_err(|e| e.to_string())?
    {
        shortcuts.toggle_widget_visibility = v;
    }
    if let Some(v) =
        crate::db::get_setting(&conn, "shortcut_start_recording").map_err(|e| e.to_string())?
    {
        shortcuts.start_recording = v;
    }
    if let Some(v) =
        crate::db::get_setting(&conn, "shortcut_pause_recording").map_err(|e| e.to_string())?
    {
        shortcuts.pause_recording = v;
    }

    Ok(AppSettingsPayload {
        launch_at_startup,
        silent_startup,
        auto_open_widgets,
        ignore_system_processes,
        idle_time_policy,
        track_window_titles,
        browser_extension_enabled,
        shortcuts,
    })
}

#[tauri::command]
pub fn get_browser_extension_status(db: State<DbState>) -> Result<BrowserExtensionStatus, String> {
    let conn = db.lock().map_err(|e| e.to_string())?;
    let enabled = crate::db::get_bool_setting(&conn, "browser_extension_enabled", true)
        .map_err(|e| e.to_string())?;
    let last_sync_at = crate::db::get_setting(&conn, "browser_extension_last_sync_at")
        .map_err(|e| e.to_string())?;
    let last_browser_name = crate::db::get_setting(&conn, "browser_extension_last_browser_name")
        .map_err(|e| e.to_string())?;
    let last_locale = crate::db::get_setting(&conn, "browser_extension_last_locale")
        .map_err(|e| e.to_string())?;
    let recent_sessions =
        crate::db::get_recent_browser_sessions(&conn, 6).map_err(|e| e.to_string())?;
    let recent_session_count =
        crate::db::count_browser_sessions(&conn).map_err(|e| e.to_string())?;

    Ok(BrowserExtensionStatus {
        enabled,
        api_base_url: crate::api_server::local_api_base_url(),
        connected: last_sync_at.is_some(),
        last_sync_at,
        last_browser_name,
        last_locale,
        recent_session_count,
        recent_sessions,
    })
}

#[tauri::command]
pub fn get_local_api_base_url() -> String {
    crate::api_server::local_api_base_url()
}

#[tauri::command]
pub fn set_browser_extension_enabled(enabled: bool, db: State<DbState>) -> Result<(), String> {
    let conn = db.lock().map_err(|e| e.to_string())?;
    crate::db::set_bool_setting(&conn, "browser_extension_enabled", enabled)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_launch_at_startup(
    app: AppHandle,
    enabled: bool,
    db: State<DbState>,
) -> Result<(), String> {
    if enabled {
        app.autolaunch().enable().map_err(|e| e.to_string())?;
    } else {
        app.autolaunch().disable().map_err(|e| e.to_string())?;
    }

    let conn = db.lock().map_err(|e| e.to_string())?;
    crate::db::set_bool_setting(&conn, "launch_at_startup", enabled).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_silent_startup(enabled: bool, db: State<DbState>) -> Result<(), String> {
    let conn = db.lock().map_err(|e| e.to_string())?;
    crate::db::set_bool_setting(&conn, "silent_startup", enabled).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_auto_open_widgets(enabled: bool, db: State<DbState>) -> Result<(), String> {
    let conn = db.lock().map_err(|e| e.to_string())?;
    crate::db::set_bool_setting(&conn, "auto_open_widgets", enabled).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_ignore_system_processes(enabled: bool, db: State<DbState>) -> Result<(), String> {
    let conn = db.lock().map_err(|e| e.to_string())?;
    crate::db::set_bool_setting(&conn, "ignore_system_processes", enabled)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_idle_time_policy(policy: String, db: State<DbState>) -> Result<(), String> {
    let normalized = match policy.as_str() {
        "count" | "exclude" => policy,
        _ => return Err("idle_time_policy must be 'count' or 'exclude'".to_string()),
    };
    let conn = db.lock().map_err(|e| e.to_string())?;
    crate::db::set_setting(&conn, "idle_time_policy", &normalized).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_track_window_titles(enabled: bool, db: State<DbState>) -> Result<(), String> {
    let conn = db.lock().map_err(|e| e.to_string())?;
    crate::db::set_bool_setting(&conn, "track_window_titles", enabled).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_shortcuts(shortcuts: ShortcutSettings, db: State<DbState>) -> Result<(), String> {
    let conn = db.lock().map_err(|e| e.to_string())?;
    crate::db::set_setting(
        &conn,
        "shortcut_open_widget_center",
        &shortcuts.open_widget_center,
    )
    .map_err(|e| e.to_string())?;
    crate::db::set_setting(
        &conn,
        "shortcut_toggle_widget_visibility",
        &shortcuts.toggle_widget_visibility,
    )
    .map_err(|e| e.to_string())?;
    crate::db::set_setting(
        &conn,
        "shortcut_start_recording",
        &shortcuts.start_recording,
    )
    .map_err(|e| e.to_string())?;
    crate::db::set_setting(
        &conn,
        "shortcut_pause_recording",
        &shortcuts.pause_recording,
    )
    .map_err(|e| e.to_string())?;

    Ok(())
}

#[cfg(target_os = "windows")]
fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(target_os = "windows")]
fn send_windows_toast(title: &str, body: &str, alarm: bool) -> Result<(), String> {
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

    let scenario = if alarm { " scenario=\"alarm\"" } else { "" };
    let audio = if alarm {
        "<audio src=\"ms-winsoundevent:Notification.Looping.Alarm2\" loop=\"true\"/>"
    } else {
        ""
    };

    let xml = format!(
        "<toast{scenario}><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual>{audio}</toast>",
        xml_escape(title),
        xml_escape(body)
    );

    let doc = XmlDocument::new().map_err(|e| format!("xml document create failed: {e}"))?;
    doc.LoadXml(&xml.into())
        .map_err(|e| format!("toast xml load failed: {e}"))?;

    let toast = ToastNotification::CreateToastNotification(&doc)
        .map_err(|e| format!("create toast failed: {e}"))?;

    let app_id = "ShanWenxiao.TimeLens-TimeManagementAppwithWidgets";
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&app_id.into())
        .or_else(|_| ToastNotificationManager::CreateToastNotifier())
        .map_err(|e| format!("create notifier failed: {e}"))?;

    notifier
        .Show(&toast)
        .map_err(|e| format!("show toast failed: {e}"))
}

#[tauri::command]
pub fn send_native_notification(
    app: AppHandle,
    title: String,
    body: String,
    alarm: Option<bool>,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let _ = app;
        return send_windows_toast(&title, &body, alarm.unwrap_or(false));
    }

    #[cfg(not(target_os = "windows"))]
    {
        use tauri_plugin_notification::NotificationExt;
        app.notification()
            .builder()
            .title(&title)
            .body(&body)
            .show()
            .map_err(|e| format!("show notification failed: {e}"))
    }
}

#[tauri::command]
pub fn open_log_directory(app: AppHandle) -> Result<String, String> {
    let log_dir = app
        .path()
        .app_log_dir()
        .map_err(|e| format!("resolve log dir failed: {e}"))?;

    std::fs::create_dir_all(&log_dir).map_err(|e| format!("create log dir failed: {e}"))?;

    #[cfg(target_os = "windows")]
    {
        Command::new("explorer")
            .arg(&log_dir)
            .spawn()
            .map_err(|e| format!("open log dir failed: {e}"))?;
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(&log_dir)
            .spawn()
            .map_err(|e| format!("open log dir failed: {e}"))?;
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(&log_dir)
            .spawn()
            .map_err(|e| format!("open log dir failed: {e}"))?;
    }

    Ok(log_dir.to_string_lossy().to_string())
}

// ── Tray icon style ───────────────────────────────────────────

#[tauri::command]
pub fn get_tray_icon_style(db: State<DbState>) -> Result<String, String> {
    let conn = db.lock().map_err(|e| e.to_string())?;
    let style = crate::db::get_setting(&conn, "tray_icon_style")
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| "auto".to_string());
    Ok(style)
}

#[tauri::command]
pub fn set_tray_icon_style(
    app: AppHandle,
    style: String,
    db: State<DbState>,
) -> Result<(), String> {
    let normalized = match style.as_str() {
        "auto" | "color" | "black" | "white" => style.clone(),
        _ => {
            return Err("tray_icon_style must be 'auto', 'color', 'black', or 'white'".to_string())
        }
    };

    // Persist to DB
    {
        let conn = db.lock().map_err(|e| e.to_string())?;
        crate::db::set_setting(&conn, "tray_icon_style", &normalized).map_err(|e| e.to_string())?;
    }

    // Update tray icon immediately
    crate::apply_tray_icon_style(&app, &normalized)?;

    Ok(())
}
