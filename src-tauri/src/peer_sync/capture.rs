//! Atomic local usage and replication-event writes.

use chrono::{FixedOffset, NaiveDate, NaiveDateTime, TimeZone};
use ring::signature::{Ed25519KeyPair, KeyPair};
use rusqlite::{Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, io::Read};

use crate::db;

use super::{
    provenance,
    recovery::RecoveryGuard,
    storage::{self, ActivityPayload, EventKey, SignedChangeAuthorizer},
};

const CLOCK_TOLERANCE_MS: i64 = 5_000;
const MAX_EVENTS_PER_SEGMENT: usize = 1024;

pub struct UsageSegment<'a> {
    pub date: &'a str,
    pub app_name: &'a str,
    pub exe_path: &'a str,
    pub window_title: &'a str,
    pub seconds: i64,
    pub first_seen: &'a str,
    pub last_seen: &'a str,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    pub utc_offset_seconds: i32,
    pub end_utc_offset_seconds: i32,
}

struct LocalOrigin<'a> {
    key: &'a [u8],
}

impl SignedChangeAuthorizer for LocalOrigin<'_> {
    fn is_origin_approved(&self, _origin: &str, public_key: &[u8]) -> Result<bool, String> {
        Ok(public_key == self.key)
    }

    fn may_delete(
        &self,
        origin: &str,
        public_key: &[u8],
        target: &EventKey,
    ) -> Result<bool, String> {
        Ok(public_key == self.key && origin == target.device_id)
    }
}

fn app_identifier(name: &str) -> String {
    if !name.trim().is_empty()
        && name.len() <= 256
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
    {
        name.to_owned()
    } else {
        format!("app-{}", hex::encode(Sha256::digest(name.as_bytes())))
    }
}

struct DatedActivity {
    payload: ActivityPayload,
    local_date: String,
}

fn dated_activities(segment: &UsageSegment<'_>) -> Result<Vec<DatedActivity>, String> {
    if segment.seconds < 0 {
        return Err("invalid usage duration".into());
    }
    if segment.seconds == 0 {
        return Ok(Vec::new());
    }
    let expected_end = segment
        .seconds
        .checked_mul(1000)
        .and_then(|duration| segment.started_at_ms.checked_add(duration))
        .ok_or_else(|| "usage timestamp overflow".to_string())?;
    if segment.started_at_ms < 0
        || segment.ended_at_ms.abs_diff(expected_end) > CLOCK_TOLERANCE_MS as u64
    {
        return Err("system clock changed during a usage segment".into());
    }
    if segment.utc_offset_seconds != segment.end_utc_offset_seconds {
        return Err("local time-zone offset changed during a usage segment".into());
    }
    let offset = FixedOffset::east_opt(segment.utc_offset_seconds)
        .ok_or_else(|| "invalid local time-zone offset".to_string())?;
    let mut remaining =
        u64::try_from(segment.seconds).map_err(|_| "invalid usage duration".to_string())?;
    // Durations are whole seconds; align the start to the same precision so
    // local-midnight boundaries can be represented without overlapping events.
    let mut started_at_ms = segment.started_at_ms.div_euclid(1000) * 1000;
    let app_id = app_identifier(segment.app_name);
    let mut result = Vec::new();
    while remaining > 0 {
        if result.len() == MAX_EVENTS_PER_SEGMENT {
            return Err("usage segment spans too many local dates".into());
        }
        let start = offset
            .timestamp_millis_opt(started_at_ms)
            .single()
            .ok_or_else(|| "invalid usage timestamp".to_string())?;
        let next_date = start
            .date_naive()
            .succ_opt()
            .ok_or_else(|| "usage date is out of range".to_string())?;
        let next_midnight = next_date
            .and_hms_opt(0, 0, 0)
            .and_then(|time| offset.from_local_datetime(&time).single())
            .ok_or_else(|| "invalid local date boundary".to_string())?
            .timestamp_millis();
        let seconds_to_midnight = u64::try_from((next_midnight - started_at_ms) / 1000)
            .map_err(|_| "invalid local date boundary".to_string())?;
        if seconds_to_midnight == 0 {
            return Err("invalid local date boundary".into());
        }
        let seconds = remaining
            .min(seconds_to_midnight)
            .min(u64::from(storage::MAX_ACTIVITY_SECONDS)) as u32;
        result.push(DatedActivity {
            payload: ActivityPayload {
                app_id: app_id.clone(),
                started_at_ms,
                duration_seconds: seconds,
            },
            local_date: start.date_naive().format("%Y-%m-%d").to_string(),
        });
        remaining -= u64::from(seconds);
        started_at_ms = started_at_ms
            .checked_add(i64::from(seconds) * 1000)
            .ok_or_else(|| "usage timestamp overflow".to_string())?;
    }
    Ok(result)
}

/// Number of contiguous event sequences needed for the atomic write.
pub fn event_count(segment: &UsageSegment<'_>) -> Result<usize, String> {
    Ok(dated_activities(segment)?.len())
}

#[derive(Debug)]
pub enum GuardedCaptureError {
    NotCommitted(String),
    Committed(String),
}

impl std::fmt::Display for GuardedCaptureError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotCommitted(error) => write!(formatter, "change was not committed: {error}"),
            Self::Committed(error) => write!(
                formatter,
                "change was committed but sync is blocked pending recovery: {error}"
            ),
        }
    }
}

/// The caller must exclusively serialize local writes and all sync database
/// operations until this function returns. A committed error must not be retried.
pub fn record_guarded(
    conn: &Connection,
    segment: &UsageSegment<'_>,
    key: &Ed25519KeyPair,
    guard: &RecoveryGuard,
) -> Result<(), GuardedCaptureError> {
    let not_committed = |error: String| GuardedCaptureError::NotCommitted(error);
    let id = provenance::origin_id(key.public_key().as_ref())
        .map_err(|error| not_committed(error.to_string()))?;
    let count = event_count(segment).map_err(not_committed)?;
    guard
        .check(conn, &id)
        .map_err(|error| GuardedCaptureError::NotCommitted(error.to_string()))?;
    if count > 0 {
        guard
            .reserve_sequences(conn, &id, count as u64)
            .map_err(|error| GuardedCaptureError::NotCommitted(error.to_string()))?;
    }
    record(conn, segment, Some(key)).map_err(|error| {
        GuardedCaptureError::NotCommitted(if count > 0 {
            format!("{error}; sequence reservation remains pending and synchronization is blocked pending recovery")
        } else {
            error
        })
    })?;
    if count > 0 {
        guard
            .check(conn, &id)
            .map_err(|error| GuardedCaptureError::Committed(error.to_string()))?;
    }
    Ok(())
}

enum UsageLocation {
    Active,
    Archive,
    Compressed {
        group_id: i64,
        records: Vec<serde_json::Value>,
        index: usize,
    },
}

struct LocalUsage {
    row_id: i64,
    date: String,
    app: String,
    exe: String,
    seconds: i64,
    location: UsageLocation,
}

fn decode_archive(payload: &[u8]) -> Result<Vec<serde_json::Value>, String> {
    const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
    let decoder = zstd::stream::read::Decoder::new(payload).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    decoder
        .take((MAX_ARCHIVE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_ARCHIVE_BYTES {
        return Err("compressed usage archive exceeds the safety limit".into());
    }
    serde_json::from_slice(&bytes).map_err(|error| error.to_string())
}

#[derive(serde::Serialize)]
pub struct BackfillReport {
    pub added: usize,
    pub already_mapped: usize,
    pub ambiguous: usize,
    pub remaining: usize,
    pub unrepresented_seconds: i64,
    pub summary_mismatch: bool,
    #[serde(skip)]
    scanned_seconds: i64,
}

struct HistoricalRow {
    id: i64,
    app: String,
    seconds: i64,
    first: String,
    last: String,
}

fn historical_activity(
    row: &HistoricalRow,
    date: &str,
    offset: FixedOffset,
) -> Option<DatedActivity> {
    let first = NaiveDateTime::parse_from_str(&row.first, "%Y-%m-%dT%H:%M:%S").ok()?;
    let last = NaiveDateTime::parse_from_str(&row.last, "%Y-%m-%dT%H:%M:%S").ok()?;
    if first.date().format("%Y-%m-%d").to_string() != date || last < first || row.seconds <= 0 {
        return None;
    }
    let started_at_ms = offset
        .from_local_datetime(&first)
        .single()?
        .timestamp_millis();
    let ended_at_ms = offset
        .from_local_datetime(&last)
        .single()?
        .timestamp_millis();
    let segment = UsageSegment {
        date,
        app_name: &row.app,
        exe_path: "",
        window_title: "",
        seconds: row.seconds,
        first_seen: &row.first,
        last_seen: &row.last,
        started_at_ms,
        ended_at_ms,
        utc_offset_seconds: offset.local_minus_utc(),
        end_utc_offset_seconds: offset.local_minus_utc(),
    };
    let mut activities = dated_activities(&segment).ok()?;
    if activities.len() != 1 || activities[0].local_date != date {
        return None;
    }
    activities.pop()
}

fn collect_historical_row(
    conn: &Connection,
    row: HistoricalRow,
    date: &str,
    offset: FixedOffset,
    seen: &mut HashSet<i64>,
    selected: &mut Vec<(i64, DatedActivity)>,
    report: &mut BackfillReport,
) -> Result<(), String> {
    if row.id <= 0 || !seen.insert(row.id) {
        return Err("historical usage contains invalid or duplicate row IDs".into());
    }
    if seen.len() > 200_000 {
        return Err("too many historical records on this date".into());
    }
    if row.seconds > 0 {
        report.scanned_seconds = report
            .scanned_seconds
            .checked_add(row.seconds)
            .ok_or("historical usage duration overflow")?;
    }
    let mapped: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM peer_sync_local_activity_rows WHERE usage_row_id = ?1)",
            [row.id],
            |result| result.get(0),
        )
        .map_err(|error| error.to_string())?;
    if mapped {
        report.already_mapped += 1;
    } else if let Some(activity) = historical_activity(&row, date, offset) {
        if selected.len() < 1024 {
            selected.push((row.id, activity));
        } else {
            report.remaining += 1;
        }
    } else {
        report.ambiguous += 1;
    }
    Ok(())
}

/// Backfills one local day under an explicitly chosen fixed UTC offset.
/// Ambiguous rows are reported rather than assigned an invented timezone.
pub fn backfill_guarded(
    conn: &Connection,
    date: &str,
    offset_seconds: i32,
    key: &Ed25519KeyPair,
    guard: &RecoveryGuard,
) -> Result<BackfillReport, GuardedCaptureError> {
    let not_committed = |error: String| GuardedCaptureError::NotCommitted(error);
    NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map_err(|_| not_committed("invalid historical usage date".into()))?;
    if offset_seconds % 60 != 0 || !(-18 * 3600..=18 * 3600).contains(&offset_seconds) {
        return Err(not_committed("invalid historical UTC offset".into()));
    }
    let offset = FixedOffset::east_opt(offset_seconds)
        .ok_or_else(|| not_committed("invalid historical UTC offset".into()))?;
    let device_id = provenance::origin_id(key.public_key().as_ref())
        .map_err(|error| not_committed(error.to_string()))?;
    guard
        .check(conn, &device_id)
        .map_err(|error| not_committed(error.to_string()))?;
    let unmapped: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM peer_sync_activities a
             LEFT JOIN peer_sync_local_activity_rows m
               ON m.device_id = a.device_id AND m.sequence = a.sequence
             WHERE a.device_id = ?1 AND m.sequence IS NULL)",
            [&device_id],
            |row| row.get(0),
        )
        .map_err(|error| not_committed(error.to_string()))?;
    if unmapped {
        return Err(not_committed("existing local signed activity has no usage mapping; recovery is required before backfill".into()));
    }
    let mut report = BackfillReport {
        added: 0,
        already_mapped: 0,
        ambiguous: 0,
        remaining: 0,
        unrepresented_seconds: 0,
        summary_mismatch: false,
        scanned_seconds: 0,
    };
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    {
        let mut statement = conn
            .prepare(
                "SELECT id, app_name, active_seconds, first_seen_at, last_seen_at
                 FROM app_usage WHERE date = ?1
                 UNION ALL
                 SELECT id, app_name, active_seconds, first_seen_at, last_seen_at
                 FROM app_usage_archive WHERE date = ?1 ORDER BY id",
            )
            .map_err(|error| not_committed(error.to_string()))?;
        let rows = statement
            .query_map([date], |row| {
                Ok(HistoricalRow {
                    id: row.get(0)?,
                    app: row.get(1)?,
                    seconds: row.get(2)?,
                    first: row.get(3)?,
                    last: row.get(4)?,
                })
            })
            .map_err(|error| not_committed(error.to_string()))?;
        for row in rows {
            collect_historical_row(
                conn,
                row.map_err(|error| not_committed(error.to_string()))?,
                date,
                offset,
                &mut seen,
                &mut selected,
                &mut report,
            )
            .map_err(&not_committed)?;
        }
    }
    {
        let mut statement = conn
            .prepare("SELECT app_name, exe_path, compression, payload FROM app_usage_archive_compressed WHERE date = ?1")
            .map_err(|error| not_committed(error.to_string()))?;
        let mut rows = statement
            .query([date])
            .map_err(|error| not_committed(error.to_string()))?;
        while let Some(row) = rows
            .next()
            .map_err(|error| not_committed(error.to_string()))?
        {
            let app: String = row
                .get(0)
                .map_err(|error| not_committed(error.to_string()))?;
            let exe: String = row
                .get(1)
                .map_err(|error| not_committed(error.to_string()))?;
            let compression: String = row
                .get(2)
                .map_err(|error| not_committed(error.to_string()))?;
            let payload: Vec<u8> = row
                .get(3)
                .map_err(|error| not_committed(error.to_string()))?;
            if compression != "zstd" {
                return Err(not_committed("unsupported archive compression".into()));
            }
            for record in decode_archive(&payload).map_err(&not_committed)? {
                if record.get("date").and_then(|value| value.as_str()) != Some(date)
                    || record.get("app_name").and_then(|value| value.as_str()) != Some(app.as_str())
                    || record.get("exe_path").and_then(|value| value.as_str()) != Some(exe.as_str())
                {
                    return Err(not_committed(
                        "compressed usage archive is inconsistent".into(),
                    ));
                }
                let invalid = || not_committed("compressed usage archive is invalid".into());
                let row = HistoricalRow {
                    id: record
                        .get("id")
                        .and_then(|value| value.as_i64())
                        .ok_or_else(invalid)?,
                    app: app.clone(),
                    seconds: record
                        .get("active_seconds")
                        .and_then(|value| value.as_i64())
                        .ok_or_else(invalid)?,
                    first: record
                        .get("first_seen_at")
                        .and_then(|value| value.as_str())
                        .ok_or_else(invalid)?
                        .to_string(),
                    last: record
                        .get("last_seen_at")
                        .and_then(|value| value.as_str())
                        .ok_or_else(invalid)?
                        .to_string(),
                };
                collect_historical_row(
                    conn,
                    row,
                    date,
                    offset,
                    &mut seen,
                    &mut selected,
                    &mut report,
                )
                .map_err(&not_committed)?;
            }
        }
    }
    let summarized_seconds: i64 = conn.query_row(
        "SELECT COALESCE((SELECT SUM(total_seconds) FROM daily_app_usage WHERE date = ?1), 0)
              + COALESCE((SELECT SUM(total_seconds) FROM daily_app_usage_archive WHERE date = ?1), 0)",
        [date],
        |row| row.get(0),
    ).map_err(|error| not_committed(error.to_string()))?;
    report.summary_mismatch = summarized_seconds != report.scanned_seconds;
    report.unrepresented_seconds = summarized_seconds
        .saturating_sub(report.scanned_seconds)
        .max(0);
    if selected.is_empty() {
        return Ok(report);
    }
    guard
        .reserve_sequences(conn, &device_id, selected.len() as u64)
        .map_err(|error| not_committed(error.to_string()))?;
    let result = (|| -> Result<(), String> {
        let tx = conn.unchecked_transaction().map_err(|error| error.to_string())?;
        let authorizer = LocalOrigin { key: key.public_key().as_ref() };
        for (row_id, activity) in selected {
            let signed = storage::create_local_signed_dated_activity_in_transaction(
                &tx, key, activity.payload, activity.local_date, offset_seconds, &authorizer,
            ).map_err(|error| error.to_string())?;
            tx.execute(
                "INSERT INTO peer_sync_local_activity_rows (device_id, sequence, usage_row_id)
                 VALUES (?1, ?2, ?3)",
                rusqlite::params![signed.record.device_id, signed.record.sequence as i64, row_id],
            ).map_err(|error| error.to_string())?;
            report.added += 1;
        }
        tx.commit().map_err(|error| error.to_string())
    })();
    result.map_err(|error| not_committed(format!(
        "{error}; sequence reservation remains pending and synchronization is blocked pending recovery"
    )))?;
    guard
        .check(conn, &device_id)
        .map_err(|error| GuardedCaptureError::Committed(error.to_string()))?;
    Ok(report)
}

fn update_archive_summary_bounds(
    conn: &Connection,
    date: &str,
    app: &str,
    exe: &str,
    update: bool,
) -> Result<(), String> {
    let (mut seconds, mut first, mut last): (i64, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT COALESCE(SUM(active_seconds), 0), MIN(first_seen_at), MAX(last_seen_at)
             FROM app_usage_archive WHERE date = ?1 AND app_name = ?2 AND exe_path = ?3",
            rusqlite::params![date, app, exe],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|error| error.to_string())?;
    let mut statement = conn
        .prepare(
            "SELECT compression, payload FROM app_usage_archive_compressed
             WHERE date = ?1 AND app_name = ?2 AND exe_path = ?3",
        )
        .map_err(|error| error.to_string())?;
    let mut rows = statement
        .query(rusqlite::params![date, app, exe])
        .map_err(|error| error.to_string())?;
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let compression: String = row.get(0).map_err(|error| error.to_string())?;
        if compression != "zstd" {
            return Err("unsupported archive compression".into());
        }
        let payload: Vec<u8> = row.get(1).map_err(|error| error.to_string())?;
        for record in decode_archive(&payload)? {
            if record.get("date").and_then(|value| value.as_str()) != Some(date)
                || record.get("app_name").and_then(|value| value.as_str()) != Some(app)
                || record.get("exe_path").and_then(|value| value.as_str()) != Some(exe)
            {
                return Err("compressed usage archive is inconsistent".into());
            }
            let duration = record
                .get("active_seconds")
                .and_then(|value| value.as_i64())
                .filter(|value| *value >= 0)
                .ok_or("invalid compressed usage duration")?;
            seconds = seconds
                .checked_add(duration)
                .ok_or("archive duration overflow")?;
            let record_first = record
                .get("first_seen_at")
                .and_then(|value| value.as_str())
                .ok_or("invalid compressed usage start")?;
            let record_last = record
                .get("last_seen_at")
                .and_then(|value| value.as_str())
                .ok_or("invalid compressed usage end")?;
            if first.as_deref().map_or(true, |value| record_first < value) {
                first = Some(record_first.to_owned());
            }
            if last.as_deref().map_or(true, |value| record_last > value) {
                last = Some(record_last.to_owned());
            }
        }
    }
    let summary_seconds: i64 = conn.query_row(
        "SELECT total_seconds FROM daily_app_usage_archive WHERE date = ?1 AND app_name = ?2 AND exe_path = ?3",
        rusqlite::params![date, app, exe],
        |row| row.get(0),
    ).map_err(|error| error.to_string())?;
    if seconds != summary_seconds {
        return Err("archived daily usage does not match its records".into());
    }
    if seconds > 0 && update {
        conn.execute(
            "UPDATE daily_app_usage_archive SET first_seen_at = ?1, last_seen_at = ?2
             WHERE date = ?3 AND app_name = ?4 AND exe_path = ?5",
            rusqlite::params![
                first.ok_or("missing archive start")?,
                last.ok_or("missing archive end")?,
                date,
                app,
                exe
            ],
        )
        .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn find_local_usage(conn: &Connection, target: &EventKey) -> Result<Option<LocalUsage>, String> {
    let mapping: Option<(i64, String, i64, String)> = conn
        .query_row(
            "SELECT m.usage_row_id, d.local_date, a.duration_seconds, a.app_id
             FROM peer_sync_local_activity_rows m
             JOIN peer_sync_activity_dates d ON d.device_id = m.device_id AND d.sequence = m.sequence
             JOIN peer_sync_activities a ON a.device_id = m.device_id AND a.sequence = m.sequence
             WHERE m.device_id = ?1 AND m.sequence = ?2 AND NOT EXISTS (
               SELECT 1 FROM peer_sync_tombstones t
               WHERE t.target_device_id = m.device_id AND t.target_sequence = m.sequence
             )",
            rusqlite::params![target.device_id, target.sequence as i64],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    let Some((row_id, date, expected_seconds, expected_app)) = mapping else {
        return Ok(None);
    };
    let mut found = None;
    for (table, location) in [
        ("app_usage", UsageLocation::Active),
        ("app_usage_archive", UsageLocation::Archive),
    ] {
        let row: Option<(String, String, String, i64)> = conn
            .query_row(
                &format!(
                    "SELECT date, app_name, exe_path, active_seconds FROM {table} WHERE id = ?1"
                ),
                [row_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(|error| error.to_string())?;
        if let Some((stored_date, app, exe, seconds)) = row {
            if found.is_some() || stored_date != date {
                return Err("local usage row is duplicated or has an invalid date".into());
            }
            found = Some(LocalUsage {
                row_id,
                date: date.clone(),
                app,
                exe,
                seconds,
                location,
            });
        }
    }

    let mut statement = conn
        .prepare(
            "SELECT id, app_name, exe_path, compression, payload FROM app_usage_archive_compressed
             WHERE date = ?1",
        )
        .map_err(|error| error.to_string())?;
    let mut rows = statement
        .query([&date])
        .map_err(|error| error.to_string())?;
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let group_id: i64 = row.get(0).map_err(|error| error.to_string())?;
        let app: String = row.get(1).map_err(|error| error.to_string())?;
        let exe: String = row.get(2).map_err(|error| error.to_string())?;
        let compression: String = row.get(3).map_err(|error| error.to_string())?;
        let payload: Vec<u8> = row.get(4).map_err(|error| error.to_string())?;
        if compression != "zstd" {
            return Err("unsupported archive compression".into());
        }
        let records = decode_archive(&payload)?;
        let mut matched = None;
        for (index, record) in records.iter().enumerate() {
            if record.get("id").and_then(|value| value.as_i64()) != Some(row_id) {
                continue;
            }
            if found.is_some()
                || matched.is_some()
                || record.get("date").and_then(|value| value.as_str()) != Some(date.as_str())
                || record.get("app_name").and_then(|value| value.as_str()) != Some(app.as_str())
                || record.get("exe_path").and_then(|value| value.as_str()) != Some(exe.as_str())
            {
                return Err("compressed usage row is duplicated or inconsistent".into());
            }
            let seconds = record
                .get("active_seconds")
                .and_then(|value| value.as_i64())
                .ok_or("invalid compressed usage duration")?;
            matched = Some((index, seconds));
        }
        if let Some((index, seconds)) = matched {
            found = Some(LocalUsage {
                row_id,
                date: date.clone(),
                app: app.clone(),
                exe: exe.clone(),
                seconds,
                location: UsageLocation::Compressed {
                    group_id,
                    records,
                    index,
                },
            });
        }
    }
    if let Some(usage) = &found {
        if usage.seconds != expected_seconds || app_identifier(&usage.app) != expected_app {
            return Err("local usage row does not match its signed event".into());
        }
    }
    Ok(found)
}

/// Deletes a local activity and signs its tombstone atomically.
/// The caller must serialize this with all local writes and sync operations.
pub fn delete_local_activity_guarded(
    conn: &Connection,
    key: &Ed25519KeyPair,
    guard: &RecoveryGuard,
    target: &EventKey,
) -> Result<(), GuardedCaptureError> {
    let not_committed = |error: String| GuardedCaptureError::NotCommitted(error);
    let device_id = provenance::origin_id(key.public_key().as_ref())
        .map_err(|error| not_committed(error.to_string()))?;
    if target.device_id != device_id || target.sequence == 0 || target.sequence > i64::MAX as u64 {
        return Err(not_committed(
            "only this device's own activity can be deleted".into(),
        ));
    }
    guard
        .check(conn, &device_id)
        .map_err(|error| not_committed(error.to_string()))?;
    let existing = find_local_usage(conn, target)
        .map_err(&not_committed)?
        .ok_or_else(|| not_committed("activity is missing or already deleted".into()))?;
    if !matches!(&existing.location, UsageLocation::Active) {
        update_archive_summary_bounds(conn, &existing.date, &existing.app, &existing.exe, false)
            .map_err(&not_committed)?;
    }
    guard
        .reserve_next_sequence(conn, &device_id)
        .map_err(|error| not_committed(error.to_string()))?;
    let result = (|| -> Result<(), String> {
        let tx = conn
            .unchecked_transaction()
            .map_err(|error| error.to_string())?;
        let usage = find_local_usage(&tx, target)?
            .ok_or_else(|| "activity changed before deletion".to_string())?;
        let LocalUsage {
            row_id,
            date,
            app,
            exe,
            seconds,
            location,
        } = usage;
        if seconds < 0 {
            return Err("invalid local usage duration".into());
        }
        let archived = !matches!(&location, UsageLocation::Active);
        let summary_table = if archived {
            "daily_app_usage_archive"
        } else {
            "daily_app_usage"
        };
        let updated = tx
            .execute(
                &format!(
                    "UPDATE {summary_table} SET total_seconds = total_seconds - ?1
                 WHERE date = ?2 AND app_name = ?3 AND exe_path = ?4 AND total_seconds >= ?1"
                ),
                rusqlite::params![seconds, date, app, exe],
            )
            .map_err(|error| error.to_string())?;
        if updated != 1 {
            return Err("local daily usage is inconsistent".into());
        }
        match location {
            UsageLocation::Active | UsageLocation::Archive => {
                let table = if archived {
                    "app_usage_archive"
                } else {
                    "app_usage"
                };
                tx.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [row_id])
                    .map_err(|error| error.to_string())?;
            }
            UsageLocation::Compressed {
                group_id,
                mut records,
                index,
            } => {
                records.remove(index);
                if records.is_empty() {
                    tx.execute(
                        "DELETE FROM app_usage_archive_compressed WHERE id = ?1",
                        [group_id],
                    )
                    .map_err(|error| error.to_string())?;
                } else {
                    let json = serde_json::to_vec(&records).map_err(|error| error.to_string())?;
                    let payload =
                        zstd::encode_all(json.as_slice(), 3).map_err(|error| error.to_string())?;
                    tx.execute(
                        "UPDATE app_usage_archive_compressed SET payload = ?1, compressed_bytes = ?2 WHERE id = ?3",
                        rusqlite::params![payload, payload.len() as i64, group_id],
                    )
                    .map_err(|error| error.to_string())?;
                }
            }
        }
        if archived {
            update_archive_summary_bounds(&tx, &date, &app, &exe, true)?;
        }
        tx.execute(
            &format!(
                "DELETE FROM {summary_table} WHERE date = ?1 AND app_name = ?2
             AND exe_path = ?3 AND total_seconds = 0"
            ),
            rusqlite::params![date, app, exe],
        )
        .map_err(|error| error.to_string())?;
        if !archived {
            tx.execute(
                "UPDATE daily_app_usage SET
               first_seen_at = COALESCE((SELECT MIN(first_seen_at) FROM app_usage
                 WHERE date = ?1 AND app_name = ?2 AND exe_path = ?3), first_seen_at),
               last_seen_at = COALESCE((SELECT MAX(last_seen_at) FROM app_usage
                 WHERE date = ?1 AND app_name = ?2 AND exe_path = ?3), last_seen_at)
             WHERE date = ?1 AND app_name = ?2 AND exe_path = ?3",
                rusqlite::params![date, app, exe],
            )
            .map_err(|error| error.to_string())?;
        }
        let authorizer = LocalOrigin {
            key: key.public_key().as_ref(),
        };
        storage::create_local_signed_delete_in_transaction(&tx, key, target.clone(), &authorizer)
            .map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())
    })();
    result.map_err(|error| GuardedCaptureError::NotCommitted(format!(
        "{error}; sequence reservation remains pending and synchronization is blocked pending recovery"
    )))?;
    guard
        .check(conn, &device_id)
        .map_err(|error| GuardedCaptureError::Committed(error.to_string()))?;
    Ok(())
}

/// When `key` is present the caller must first verify the device's recovery
/// guard and hold the synchronization lifecycle lock until the write completes.
pub fn record(
    conn: &Connection,
    segment: &UsageSegment<'_>,
    key: Option<&Ed25519KeyPair>,
) -> Result<(), String> {
    let events = if key.is_some() {
        dated_activities(segment)?
    } else {
        Vec::new()
    };

    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    if let Some(key) = key {
        let authorizer = LocalOrigin {
            key: key.public_key().as_ref(),
        };
        let offset = FixedOffset::east_opt(segment.utc_offset_seconds)
            .ok_or_else(|| "invalid local time-zone offset".to_string())?;
        if events.is_empty() {
            db::insert_app_usage(
                &tx,
                segment.date,
                segment.app_name,
                segment.exe_path,
                segment.window_title,
                segment.seconds,
                segment.first_seen,
                segment.last_seen,
            )
            .map_err(|e| e.to_string())?;
        }
        for event in events {
            let first = offset
                .timestamp_millis_opt(event.payload.started_at_ms)
                .single()
                .ok_or_else(|| "invalid usage timestamp".to_string())?;
            let last = offset
                .timestamp_millis_opt(
                    event.payload.started_at_ms + i64::from(event.payload.duration_seconds) * 1000,
                )
                .single()
                .ok_or_else(|| "invalid usage timestamp".to_string())?;
            let usage_row_id = db::insert_app_usage(
                &tx,
                &event.local_date,
                segment.app_name,
                segment.exe_path,
                segment.window_title,
                i64::from(event.payload.duration_seconds),
                &first.format("%Y-%m-%dT%H:%M:%S").to_string(),
                &last.format("%Y-%m-%dT%H:%M:%S").to_string(),
            )
            .map_err(|e| e.to_string())?;
            let signed = storage::create_local_signed_dated_activity_in_transaction(
                &tx,
                key,
                event.payload,
                event.local_date,
                segment.utc_offset_seconds,
                &authorizer,
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO peer_sync_local_activity_rows (device_id, sequence, usage_row_id)
                 VALUES (?1, ?2, ?3)",
                rusqlite::params![
                    signed.record.device_id,
                    signed.record.sequence as i64,
                    usage_row_id
                ],
            )
            .map_err(|e| e.to_string())?;
        }
    } else {
        db::insert_app_usage(
            &tx,
            segment.date,
            segment.app_name,
            segment.exe_path,
            segment.window_title,
            segment.seconds,
            segment.first_seen,
            segment.last_seen,
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;

    fn key() -> Ed25519KeyPair {
        let bytes = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Ed25519KeyPair::from_pkcs8(bytes.as_ref()).unwrap()
    }

    fn segment<'a>(app_name: &'a str) -> UsageSegment<'a> {
        UsageSegment {
            date: "2027-01-02",
            app_name,
            exe_path: "/private/path",
            window_title: "private title",
            seconds: 2,
            first_seen: "2027-01-02T00:00:00",
            last_seen: "2027-01-02T00:00:02",
            started_at_ms: 1_798_848_000_000,
            ended_at_ms: 1_798_848_002_000,
            utc_offset_seconds: 0,
            end_utc_offset_seconds: 0,
        }
    }

    fn database() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        db::initialize(&conn).unwrap();
        conn
    }

    #[test]
    fn commits_local_usage_and_signed_event_together() {
        let conn = database();
        record(&conn, &segment("Editor"), Some(&key())).unwrap();
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM app_usage", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        let events = storage::activities(&conn, false).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].payload.app_id, "Editor");
        assert_eq!(events[0].payload.started_at_ms, 1_798_848_000_000);
    }

    #[cfg(unix)]
    #[test]
    fn recovery_guard_reserves_and_confirms_midnight_batch() {
        use super::super::{provenance, recovery::RecoveryGuard};

        let conn = database();
        let key = key();
        let device_id = provenance::origin_id(key.public_key().as_ref()).unwrap();
        let marker = std::env::temp_dir().join(format!(
            "timelens-capture-test-{}.json",
            uuid::Uuid::new_v4()
        ));
        let guard = RecoveryGuard::initialize(&conn, &marker, &device_id).unwrap();
        let mut segment = segment("Editor");
        segment.started_at_ms -= 1_000;
        segment.ended_at_ms -= 1_000;
        let count = event_count(&segment).unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            guard
                .reserve_sequences(&conn, &device_id, count as u64)
                .unwrap(),
            1..=2
        );
        record(&conn, &segment, Some(&key)).unwrap();
        guard.check(&conn, &device_id).unwrap();
        assert_eq!(storage::activities(&conn, false).unwrap().len(), 2);
        std::fs::remove_file(marker).unwrap();
    }

    #[test]
    fn failed_event_write_rolls_back_both_local_tables() {
        let conn = database();
        conn.execute_batch(
            "CREATE TRIGGER reject_signed BEFORE INSERT ON peer_sync_signed_changes
             BEGIN SELECT RAISE(ABORT, 'disk write failed'); END;",
        )
        .unwrap();
        assert!(record(&conn, &segment("Editor"), Some(&key())).is_err());
        for table in ["app_usage", "daily_app_usage", "peer_sync_changes"] {
            let count: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 0, "{table}");
        }
    }

    #[test]
    fn clock_changes_fail_closed_and_paths_are_not_replicated() {
        let conn = database();
        let mut value = segment("/private/account/editor");
        value.ended_at_ms += 10_000;
        assert!(record(&conn, &value, Some(&key())).is_err());
        assert!(storage::activities(&conn, false).unwrap().is_empty());
        value.ended_at_ms -= 10_000;
        record(&conn, &value, Some(&key())).unwrap();
        let events = storage::activities(&conn, false).unwrap();
        assert!(events[0].payload.app_id.starts_with("app-"));
        assert!(!events[0].payload.app_id.contains("private"));
    }

    #[test]
    fn disabled_mode_preserves_zero_second_local_usage() {
        let conn = database();
        let mut value = segment("Editor");
        value.seconds = 0;
        record(&conn, &value, None).unwrap();
        assert_eq!(
            conn.query_row("SELECT active_seconds FROM app_usage", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert!(storage::activities(&conn, false).unwrap().is_empty());
    }

    #[test]
    fn splits_at_origin_midnight_independently_of_viewer_timezone() {
        let conn = database();
        let mut value = segment("Editor");
        value.started_at_ms = 1_798_819_199_000;
        value.ended_at_ms = value.started_at_ms + 2_000;
        value.utc_offset_seconds = 8 * 3600;
        value.end_utc_offset_seconds = 8 * 3600;
        assert_eq!(event_count(&value).unwrap(), 2);
        record(&conn, &value, Some(&key())).unwrap();

        let viewer_zone = FixedOffset::west_opt(8 * 3600).unwrap();
        let first = super::super::usage::for_date(&conn, "2027-01-01", &viewer_zone).unwrap();
        let second = super::super::usage::for_date(&conn, "2027-01-02", &viewer_zone).unwrap();
        assert_eq!(first[0].total_seconds, 1.0);
        assert_eq!(second[0].total_seconds, 1.0);
        let local: Vec<(String, i64)> = conn
            .prepare("SELECT date, total_seconds FROM daily_app_usage ORDER BY date")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(local, [("2027-01-01".into(), 1), ("2027-01-02".into(), 1)]);
    }

    #[test]
    fn changed_time_zone_requires_a_new_segment() {
        let conn = database();
        let mut value = segment("Editor");
        value.end_utc_offset_seconds = 3600;
        assert!(record(&conn, &value, Some(&key()))
            .unwrap_err()
            .contains("time-zone offset changed"));
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM app_usage", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}
