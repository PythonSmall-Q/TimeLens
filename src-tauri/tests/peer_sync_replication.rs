use rusqlite::Connection;
use timelens_lib::peer_sync::storage::{
    activities, apply_change, create_local_activity, create_local_delete, device_cursor,
    export_changes, init, ActivityPayload, ChangeRecord, DeviceCursor,
};
use timelens_lib::peer_sync::transport::{accept, connect, DeviceIdentity};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn memory_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    init(&conn).unwrap();
    conn
}

fn activity(app_id: &str, seconds: u32) -> ActivityPayload {
    ActivityPayload {
        app_id: app_id.to_string(),
        started_at_ms: 1_700_000_000_000,
        duration_seconds: seconds,
    }
}

fn transfer(source: &Connection, target: &Connection, origins: &[&str]) {
    let cursors: Vec<DeviceCursor> = origins
        .iter()
        .map(|origin| device_cursor(target, origin).unwrap())
        .collect();
    for change in export_changes(source, &cursors, 100).unwrap() {
        apply_change(target, &change).unwrap();
        apply_change(target, &change).unwrap();
    }
}

#[test]
fn offline_peer_converges_through_an_intermediary_without_double_counting() {
    let a = memory_db();
    let b = memory_db();
    let c = memory_db();
    let first = create_local_activity(&a, "a", activity("browser", 60)).unwrap();
    create_local_activity(&b, "b", activity("editor", 120)).unwrap();

    transfer(&a, &b, &["a", "b"]);
    transfer(&b, &c, &["a", "b"]);

    create_local_delete(&a, "a", first.key()).unwrap();
    transfer(&a, &b, &["a", "b"]);
    transfer(&b, &c, &["a", "b"]);
    transfer(&b, &a, &["a", "b"]);

    let expected = activities(&a, false).unwrap();
    assert_eq!(expected.len(), 1);
    assert_eq!(expected[0].payload.app_id, "editor");
    assert_eq!(expected[0].payload.duration_seconds, 120);
    assert_eq!(activities(&b, false).unwrap(), expected);
    assert_eq!(activities(&c, false).unwrap(), expected);
    assert_eq!(activities(&c, true).unwrap().len(), 2);
}

#[test]
fn committed_changes_and_deletions_survive_reopening_the_database() {
    let path = std::env::temp_dir().join(format!(
        "timelens-peer-sync-{}.sqlite",
        uuid::Uuid::new_v4()
    ));
    {
        let conn = Connection::open(&path).unwrap();
        init(&conn).unwrap();
        let record = create_local_activity(&conn, "a", activity("browser", 60)).unwrap();
        create_local_delete(&conn, "a", record.key()).unwrap();
    }

    {
        let conn = Connection::open(&path).unwrap();
        init(&conn).unwrap();
        assert_eq!(device_cursor(&conn, "a").unwrap().contiguous_sequence, 2);
        assert!(activities(&conn, false).unwrap().is_empty());
        assert!(activities(&conn, true).unwrap()[0].deleted);
    }
    std::fs::remove_file(path).unwrap();
}

#[tokio::test]
async fn authenticated_local_connection_transfers_bytes() {
    let sender = memory_db();
    let record = create_local_activity(&sender, "a", activity("browser", 60)).unwrap();
    let encoded = serde_json::to_vec(&record).unwrap();
    let alice = DeviceIdentity::generate().unwrap();
    let bob = DeviceIdentity::generate().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(
            async {
                let socket = TcpStream::connect(address).await.unwrap();
                let mut stream = connect(socket, &alice, &bob.public_identity())
                    .await
                    .unwrap();
                stream.write_u32(encoded.len() as u32).await.unwrap();
                stream.write_all(&encoded).await.unwrap();
                assert_eq!(stream.read_u8().await.unwrap(), 1);
            },
            async {
                let (socket, _) = listener.accept().await.unwrap();
                let mut stream = accept(socket, &bob, &alice.public_identity())
                    .await
                    .unwrap();
                let size = stream.read_u32().await.unwrap();
                assert!(size <= 4096);
                let mut bytes = vec![0; size as usize];
                stream.read_exact(&mut bytes).await.unwrap();
                let received: ChangeRecord = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(received, record);
                stream.write_u8(1).await.unwrap();
            }
        );
    })
    .await
    .unwrap();
}
