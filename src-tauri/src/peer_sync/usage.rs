//! Device-time aggregation over authenticated replicated activities.

use std::collections::BTreeMap;

use chrono::{LocalResult, NaiveDate, TimeZone};
use rusqlite::{params, Connection};
use serde::Serialize;

use super::storage::MAX_ACTIVITY_SECONDS;

#[derive(Debug, PartialEq, Serialize)]
pub struct DeviceUsage {
    pub device_id: String,
    pub total_seconds: f64,
}

/// Returns each device's elapsed usage overlapping the requested local date.
/// Concurrent activity on different devices is intentionally not deduplicated.
pub fn for_date<Tz: TimeZone>(
    conn: &Connection,
    date: &str,
    timezone: &Tz,
) -> Result<Vec<DeviceUsage>, String> {
    let date = NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map_err(|_| "invalid usage date; expected YYYY-MM-DD".to_string())?;
    let intervals = date_intervals(date, timezone)?;
    let Some(&(start, _)) = intervals.first() else {
        return Ok(Vec::new());
    };
    let end = intervals
        .last()
        .map(|interval| interval.1)
        .ok_or_else(|| "usage date has no time boundaries".to_string())?;
    let earliest = start.saturating_sub(i64::from(MAX_ACTIVITY_SECONDS) * 1000);
    let mut statement = conn
        .prepare(
            "SELECT a.device_id, a.started_at_ms, a.duration_seconds
             FROM peer_sync_activities a
             WHERE a.started_at_ms < ?1 AND a.started_at_ms >= ?2
               AND NOT EXISTS (
                   SELECT 1 FROM peer_sync_tombstones t
                   WHERE t.target_device_id = a.device_id
                     AND t.target_sequence = a.sequence
               )",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(params![end, earliest], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .map_err(|error| error.to_string())?;
    let mut totals: BTreeMap<String, i64> = BTreeMap::new();
    for row in rows {
        let (device_id, started_at, seconds) = row.map_err(|error| error.to_string())?;
        let duration = seconds
            .checked_mul(1000)
            .ok_or_else(|| "invalid activity duration".to_string())?;
        let ended_at = started_at
            .checked_add(duration)
            .ok_or_else(|| "invalid activity timestamp".to_string())?;
        for &(interval_start, interval_end) in &intervals {
            let overlap = ended_at
                .min(interval_end)
                .saturating_sub(started_at.max(interval_start));
            if overlap > 0 {
                let total = totals.entry(device_id.clone()).or_default();
                *total = total
                    .checked_add(overlap)
                    .ok_or_else(|| "device usage total overflowed".to_string())?;
            }
        }
    }
    Ok(totals
        .into_iter()
        .map(|(device_id, milliseconds)| DeviceUsage {
            device_id,
            total_seconds: milliseconds as f64 / 1000.0,
        })
        .collect())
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

    use crate::peer_sync::storage::{
        create_local_activity, create_local_delete, init, ActivityPayload,
    };

    #[test]
    fn splits_at_local_midnight_and_keeps_each_device_separate() {
        let conn = Connection::open_in_memory().unwrap();
        init(&conn).unwrap();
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
                    total_seconds: 60.0,
                },
                DeviceUsage {
                    device_id: "b".into(),
                    total_seconds: 60.0,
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
        let conn = Connection::open_in_memory().unwrap();
        init(&conn).unwrap();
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
}
