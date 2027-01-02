pub(crate) fn is_peer_sync_setting(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.starts_with("peer_sync_") || key.starts_with("peer_pairing_")
}

pub(crate) fn has_peer_sync_state(conn: &rusqlite::Connection) -> Result<bool, String> {
    let settings_exist: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM app_settings
             WHERE substr(lower(key), 1, 10) = 'peer_sync_'
                OR substr(lower(key), 1, 13) = 'peer_pairing_')",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT name FROM sqlite_schema WHERE type = 'table'
             AND (substr(lower(name), 1, 10) = 'peer_sync_'
                  OR substr(lower(name), 1, 13) = 'peer_pairing_')",
        )
        .map_err(|e| e.to_string())?;
    let names = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let mut has_sync_state = settings_exist;
    for name in names {
        // Pairing initialization creates a default rate-limit row even without an account.
        if name == "peer_pairing_auth" {
            continue;
        }
        let query = format!(
            "SELECT EXISTS(SELECT 1 FROM \"{}\")",
            name.replace('"', "\"\"")
        );
        let exists: bool = conn
            .query_row(&query, [], |row| row.get(0))
            .map_err(|e| e.to_string())?;
        has_sync_state |= exists;
    }
    Ok(has_sync_state)
}

pub(crate) fn ensure_backup_overwrite_safe(conn: &rusqlite::Connection) -> Result<(), String> {
    if has_peer_sync_state(conn)? {
        return Err("Cannot overwrite a database containing peer sync state: restore into a new profile instead. Sync identity and event history cannot safely be reconciled by this restore.".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_setting_prefixes_are_filtered() {
        assert!(is_peer_sync_setting("peer_sync_device_id"));
        assert!(is_peer_sync_setting("PEER_PAIRING_future"));
        assert!(!is_peer_sync_setting("theme"));
    }

    #[test]
    fn overwrite_requires_no_sync_state_or_settings() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE app_settings (key TEXT, value TEXT);
             CREATE TABLE peer_pairing_auth (id INTEGER);
             INSERT INTO peer_pairing_auth VALUES (1);
             CREATE TABLE peer_sync_identity (id INTEGER);
             CREATE TABLE peer_sync_future_state (id INTEGER);",
        )
        .unwrap();
        assert!(ensure_backup_overwrite_safe(&conn).is_ok());
        conn.execute("INSERT INTO peer_sync_identity VALUES (1)", [])
            .unwrap();
        assert!(ensure_backup_overwrite_safe(&conn).is_err());
        conn.execute("DELETE FROM peer_sync_identity", []).unwrap();
        conn.execute("INSERT INTO peer_sync_future_state VALUES (1)", [])
            .unwrap();
        assert!(ensure_backup_overwrite_safe(&conn).is_err());
        conn.execute("DELETE FROM peer_sync_future_state", [])
            .unwrap();
        conn.execute(
            "INSERT INTO app_settings VALUES ('peer_sync_enabled', 'false')",
            [],
        )
        .unwrap();
        assert!(ensure_backup_overwrite_safe(&conn).is_err());
    }
}
