//! Device-time aggregation over authenticated replicated activities.

use std::collections::BTreeMap;

use chrono::{LocalResult, NaiveDate, TimeZone};
use rusqlite::{params, Connection};
use serde::Serialize;

use super::storage::MAX_ACTIVITY_SECONDS;

#[derive(Debug, PartialEq, Serialize)]
pub struct DeviceUsage {
    pub device_id: String,
    pub device_name: String,
    pub total_seconds: f64,
    pub apps: Vec<DeviceAppUsage>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct DeviceAppUsage {
    pub app_id: String,
    pub total_seconds: f64,
}

/// Returns usage for each device's recorded local date. Legacy events without
/// source-date metadata use the supplied viewer timezone as a best effort.
pub fn for_date<Tz: TimeZone>(
    conn: &Connection,
    date: &str,
    timezone: &Tz,
) -> Result<Vec<DeviceUsage>, String> {
    let date = NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map_err(|_| "invalid usage date; expected YYYY-MM-DD".to_string())?;
    let intervals = date_intervals(date, timezone)?;
    let start = intervals.first().map_or(0, |interval| interval.0);
    let end = intervals.last().map_or(0, |interval| interval.1);
    let earliest = start.saturating_sub(i64::from(MAX_ACTIVITY_SECONDS) * 1000);
    let mut statement = conn
        .prepare(
            "SELECT a.device_id, a.app_id, a.started_at_ms, a.duration_seconds, d.local_date
             FROM peer_sync_activities a
             LEFT JOIN peer_sync_activity_dates d
               ON d.device_id = a.device_id AND d.sequence = a.sequence
             WHERE (d.local_date = ?3 OR
                   (d.local_date IS NULL AND a.started_at_ms < ?1 AND a.started_at_ms >= ?2))
               AND NOT EXISTS (
                   SELECT 1 FROM peer_sync_tombstones t
                   WHERE t.target_device_id = a.device_id
                     AND t.target_sequence = a.sequence
               )",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![end, earliest, date.to_string()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })
        .map_err(|error| error.to_string())?;
    let mut totals: BTreeMap<String, i64> = BTreeMap::new();
    let mut app_totals: BTreeMap<String, BTreeMap<String, i64>> = BTreeMap::new();
    for row in rows {
        let (device_id, app_id, started_at, seconds, local_date) =
            row.map_err(|error| error.to_string())?;
        let duration = seconds
            .checked_mul(1000)
            .ok_or_else(|| "invalid activity duration".to_string())?;
        let ended_at = started_at
            .checked_add(duration)
            .ok_or_else(|| "invalid activity timestamp".to_string())?;
        let overlaps: Vec<i64> = if local_date.is_some() {
            vec![duration]
        } else {
            intervals
                .iter()
                .map(|&(interval_start, interval_end)| {
                    ended_at
                        .min(interval_end)
                        .saturating_sub(started_at.max(interval_start))
                })
                .collect()
        };
        for overlap in overlaps {
            if overlap > 0 {
                let total = totals.entry(device_id.clone()).or_default();
                *total = total
                    .checked_add(overlap)
                    .ok_or_else(|| "device usage total overflowed".to_string())?;
                let apps = app_totals.entry(device_id.clone()).or_default();
                let app_total = apps.entry(app_id.clone()).or_default();
                *app_total = app_total
                    .checked_add(overlap)
                    .ok_or_else(|| "app usage total overflowed".to_string())?;
            }
        }
    }
    let mut devices: BTreeMap<String, (String, f64, Vec<DeviceAppUsage>)> = BTreeMap::new();
    let mut statement = conn
        .prepare("SELECT device_id, device_name FROM peer_sync_devices ORDER BY device_id")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| error.to_string())?;
    for row in rows {
        let (device_id, device_name) = row.map_err(|error| error.to_string())?;
        devices.insert(device_id.clone(), (device_name, 0.0, Vec::new()));
    }
    for (device_id, milliseconds) in totals {
        let device_name = devices
            .get(&device_id)
            .map(|value| value.0.clone())
            .unwrap_or_else(|| device_id.clone());
        let apps = app_totals
            .remove(&device_id)
            .unwrap_or_default()
            .into_iter()
            .map(|(app_id, milliseconds)| DeviceAppUsage {
                app_id,
                total_seconds: milliseconds as f64 / 1000.0,
            })
            .collect();
        devices.insert(
            device_id.clone(),
            (device_name, milliseconds as f64 / 1000.0, apps),
        );
    }
    Ok(devices
        .into_iter()
        .map(
            |(device_id, (device_name, total_seconds, apps))| DeviceUsage {
                device_id,
                device_name,
                total_seconds,
                apps,
            },
        )
        .collect())
}

/// Uses the local database's own date buckets for this device, including legacy
/// and archived usage. Local timestamps do not contain a historical UTC offset,
/// so they must not be reconstructed as replicated UTC activities.
pub fn for_date_with_local<Tz: TimeZone>(
    conn: &Connection,
    date: &str,
    timezone: &Tz,
    local_device_id: &str,
    local_device_name: &str,
) -> Result<Vec<DeviceUsage>, String> {
    let mut devices = for_date(conn, date, timezone)?;
    let mut statement = conn
        .prepare(
            "SELECT app_name, SUM(total_seconds) FROM (
                SELECT app_name, total_seconds FROM daily_app_usage WHERE date = ?1
                UNION ALL
                SELECT app_name, total_seconds FROM daily_app_usage_archive WHERE date = ?1
             ) GROUP BY app_name ORDER BY app_name",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![date], |row| {
            Ok(DeviceAppUsage {
                app_id: row.get(0)?,
                total_seconds: row.get::<_, i64>(1)? as f64,
            })
        })
        .map_err(|error| error.to_string())?;
    let apps = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    let total_seconds = apps.iter().map(|app| app.total_seconds).sum();
    devices.retain(|device| device.device_id != local_device_id);
    devices.push(DeviceUsage {
        device_id: local_device_id.to_string(),
        device_name: local_device_name.to_string(),
        total_seconds,
        apps,
    });
    devices.sort_by(|a, b| a.device_id.cmp(&b.device_id));
    Ok(devices)
}

fn date_intervals<Tz: TimeZone>(date: NaiveDate, timezone: &Tz) -> Result<Vec<(i64, i64)>, String> {
    let tomorrow = date
        .succ_opt()
        .ok_or_else(|| "usage date is out of range".to_string())?;
    let local_midnight = |day: NaiveDate| {
        day.and_hms_opt(0, 0, 0)
            .ok_or_else(|| "usage date is out of range".to_string())
    };
    let first = timezone.from_local_datetime(&local_midnight(date)?);
    let next = timezone.from_local_datetime(&local_midnight(tomorrow)?);
    if let (LocalResult::Single(first), LocalResult::Single(next)) = (first, next) {
        let start = first.timestamp_millis();
        let end = next.timestamp_millis();
        if end > start {
            return Ok(vec![(start, end)]);
        }
    }

    // Midnight can be skipped or repeated during a time-zone transition.
    // Scan UTC seconds only for those unusual dates, preserving disjoint intervals.
    let nominal = local_midnight(date)?.and_utc().timestamp();
    let lower = nominal
        .checked_sub(48 * 3600)
        .ok_or_else(|| "usage date is out of range".to_string())?;
    let upper = nominal
        .checked_add(72 * 3600)
        .ok_or_else(|| "usage date is out of range".to_string())?;
    let mut intervals = Vec::new();
    let mut start = None;
    for second in lower..=upper {
        let local = timezone
            .timestamp_opt(second, 0)
            .single()
            .ok_or_else(|| "could not resolve local usage time".to_string())?;
        let is_date = local.date_naive() == date;
        if is_date && start.is_none() {
            if second == lower {
                return Err("usage date exceeds supported time-zone range".into());
            }
            start = Some(second * 1000);
        } else if !is_date {
            if let Some(first) = start.take() {
                intervals.push((first, second * 1000));
            }
        }
    }
    if start.is_some() {
        return Err("usage date exceeds supported time-zone range".into());
    }
    Ok(intervals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, NaiveDateTime, Utc};

    use crate::peer_sync::storage::{create_local_activity, create_local_delete, ActivityPayload};

    fn test_database() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::initialize(&conn).unwrap();
        conn
    }

    #[test]
    fn splits_at_local_midnight_and_keeps_each_device_separate() {
        let conn = test_database();
        let midnight = Utc
            .with_ymd_and_hms(2027, 1, 1, 18, 30, 0)
            .single()
            .unwrap()
            .timestamp_millis();
        let payload = |started_at_ms, duration_seconds| ActivityPayload {
            app_id: "editor".into(),
            started_at_ms,
            duration_seconds,
        };
        create_local_activity(&conn, "a", payload(midnight - 30_000, 90)).unwrap();
        create_local_activity(&conn, "b", payload(midnight + 10_000, 60)).unwrap();
        let deleted = create_local_activity(&conn, "a", payload(midnight + 10_000, 100)).unwrap();
        create_local_delete(&conn, "a", deleted.key()).unwrap();

        let timezone = FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap();
        let result = for_date(&conn, "2027-01-02", &timezone).unwrap();
        assert_eq!(
            result,
            vec![
                DeviceUsage {
                    device_id: "a".into(),
                    device_name: "a".into(),
                    total_seconds: 60.0,
                    apps: vec![DeviceAppUsage {
                        app_id: "editor".into(),
                        total_seconds: 60.0
                    }],
                },
                DeviceUsage {
                    device_id: "b".into(),
                    device_name: "b".into(),
                    total_seconds: 60.0,
                    apps: vec![DeviceAppUsage {
                        app_id: "editor".into(),
                        total_seconds: 60.0
                    }],
                },
            ]
        );
    }

    #[test]
    fn rejects_invalid_dates_and_propagates_database_errors() {
        let conn = Connection::open_in_memory().unwrap();
        let timezone = FixedOffset::east_opt(0).unwrap();
        assert!(for_date(&conn, "not-a-date", &timezone).is_err());
        assert!(for_date(&conn, "2027-01-02", &timezone).is_err());
    }

    #[test]
    fn preserves_fractional_seconds_across_midnight() {
        let conn = test_database();
        let midnight = Utc
            .with_ymd_and_hms(2027, 1, 2, 0, 0, 0)
            .single()
            .unwrap()
            .timestamp_millis();
        create_local_activity(
            &conn,
            "a",
            ActivityPayload {
                app_id: "editor".into(),
                started_at_ms: midnight - 500,
                duration_seconds: 1,
            },
        )
        .unwrap();
        let timezone = FixedOffset::east_opt(0).unwrap();
        assert_eq!(
            for_date(&conn, "2027-01-01", &timezone).unwrap()[0].total_seconds,
            0.5
        );
        assert_eq!(
            for_date(&conn, "2027-01-02", &timezone).unwrap()[0].total_seconds,
            0.5
        );
    }

    #[derive(Clone)]
    struct SkippedMidnight;

    impl TimeZone for SkippedMidnight {
        type Offset = FixedOffset;

        fn from_offset(_: &Self::Offset) -> Self {
            Self
        }

        fn offset_from_local_date(&self, date: &NaiveDate) -> LocalResult<Self::Offset> {
            self.offset_from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
        }

        fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> LocalResult<Self::Offset> {
            let transition = NaiveDate::from_ymd_opt(2027, 1, 2)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap();
            if *local < transition {
                LocalResult::Single(FixedOffset::east_opt(0).unwrap())
            } else if *local < transition + chrono::Duration::hours(1) {
                LocalResult::None
            } else {
                LocalResult::Single(FixedOffset::east_opt(3600).unwrap())
            }
        }

        fn offset_from_utc_date(&self, date: &NaiveDate) -> Self::Offset {
            self.offset_from_utc_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
        }

        fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> Self::Offset {
            let transition = NaiveDate::from_ymd_opt(2027, 1, 2)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap();
            FixedOffset::east_opt(if *utc < transition { 0 } else { 3600 }).unwrap()
        }
    }

    #[test]
    fn handles_a_date_with_a_skipped_midnight() {
        let intervals = date_intervals(
            NaiveDate::from_ymd_opt(2027, 1, 2).unwrap(),
            &SkippedMidnight,
        )
        .unwrap();
        assert_eq!(intervals.len(), 1);
        assert_eq!(intervals[0].1 - intervals[0].0, 23 * 60 * 60 * 1000);
    }

    #[test]
    fn includes_named_devices_without_activity_and_aggregates_apps() {
        let conn = test_database();
        conn.execute(
            "INSERT INTO peer_sync_devices (device_id, device_name, updated_at) VALUES (?1, ?2, ?3)",
            params!["a", "Laptop", "2027-01-02"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO peer_sync_devices (device_id, device_name, updated_at) VALUES (?1, ?2, ?3)",
            params!["b", "Desktop", "2027-01-02"],
        )
        .unwrap();
        let start = Utc
            .with_ymd_and_hms(2027, 1, 2, 0, 0, 0)
            .unwrap()
            .timestamp_millis();
        for app_id in ["editor", "browser", "editor"] {
            create_local_activity(
                &conn,
                "a",
                ActivityPayload {
                    app_id: app_id.into(),
                    started_at_ms: start,
                    duration_seconds: 10,
                },
            )
            .unwrap();
        }
        let usage = for_date(&conn, "2027-01-02", &Utc).unwrap();
        assert_eq!(usage[0].device_name, "Laptop");
        assert_eq!(usage[0].total_seconds, 30.0);
        assert_eq!(
            usage[0]
                .apps
                .iter()
                .map(|app| (app.app_id.as_str(), app.total_seconds))
                .collect::<Vec<_>>(),
            vec![("browser", 10.0), ("editor", 20.0)]
        );
        assert_eq!(usage[1].device_name, "Desktop");
        assert_eq!(usage[1].total_seconds, 0.0);
        assert!(usage[1].apps.is_empty());
    }

    #[test]
    fn local_totals_include_archives_without_double_counting_replicated_events() {
        let conn = test_database();
        crate::db::insert_app_usage(
            &conn,
            "2027-01-02",
            "editor",
            "",
            "",
            20,
            "2027-01-01T23:59:50",
            "2027-01-02T00:00:10",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO daily_app_usage_archive
             (date, app_name, exe_path, total_seconds, first_seen_at, last_seen_at, archived_at)
             VALUES ('2027-01-02', 'browser', '', 30, '', '', '')",
            [],
        )
        .unwrap();
        create_local_activity(
            &conn,
            "a",
            ActivityPayload {
                app_id: "editor".into(),
                started_at_ms: Utc
                    .with_ymd_and_hms(2027, 1, 2, 0, 0, 0)
                    .unwrap()
                    .timestamp_millis(),
                duration_seconds: 20,
            },
        )
        .unwrap();
        let devices = for_date_with_local(&conn, "2027-01-02", &Utc, "a", "Laptop").unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].device_name, "Laptop");
        assert_eq!(devices[0].total_seconds, 50.0);
        assert_eq!(devices[0].apps.len(), 2);
    }
}
