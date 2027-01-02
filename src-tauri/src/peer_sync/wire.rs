//! Bounded message framing for an already authenticated peer connection.
//!
//! This module does not authenticate peers or authorize changes. Callers must
//! enforce those checks before processing any received message.

use std::io::{self, Write};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::provenance::SignedChangeRecord;
use super::storage::DeviceCursor;

const VERSION: u32 = 3;
const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_ORIGINS: usize = 1024;
pub const MAX_BATCH: usize = 128;
const IO_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Message {
    Request {
        cursors: Vec<DeviceCursor>,
        accepted_origins: Option<Vec<String>>,
    },
    Batch {
        changes: Vec<SignedChangeRecord>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u32,
    message: Message,
}

impl Envelope {
    fn validate(&self) -> io::Result<()> {
        if self.version != VERSION {
            return Err(invalid_data("unsupported synchronization protocol version"));
        }
        match &self.message {
            Message::Request {
                cursors,
                accepted_origins,
            } if cursors.len() > MAX_ORIGINS
                || accepted_origins
                    .as_ref()
                    .is_some_and(|origins| origins.len() > MAX_ORIGINS) =>
            {
                Err(invalid_data("too many synchronization origins"))
            }
            Message::Batch { changes } if changes.len() > MAX_BATCH => {
                Err(invalid_data("too many synchronization changes"))
            }
            _ => Ok(()),
        }
    }
}

fn invalid_data(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

struct BoundedBuffer(Vec<u8>);

impl Write for BoundedBuffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > MAX_FRAME_BYTES - self.0.len() {
            return Err(invalid_data("synchronization message is too large"));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Writes one bounded frame. The stream must already be mutually authenticated.
pub async fn write_message<W: AsyncWrite + Unpin>(
    stream: &mut W,
    message: Message,
) -> io::Result<()> {
    let envelope = Envelope {
        version: VERSION,
        message,
    };
    envelope.validate()?;
    let mut buffer = BoundedBuffer(Vec::new());
    serde_json::to_writer(&mut buffer, &envelope).map_err(invalid_data)?;
    tokio::time::timeout(IO_TIMEOUT, async {
        stream.write_u32(buffer.0.len() as u32).await?;
        stream.write_all(&buffer.0).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "synchronization write timed out"))?
}

/// Reads one bounded frame. A successful read does not authorize its contents.
pub async fn read_message<R: AsyncRead + Unpin>(stream: &mut R) -> io::Result<Message> {
    tokio::time::timeout(IO_TIMEOUT, async {
        let length = stream.read_u32().await? as usize;
        if length == 0 || length > MAX_FRAME_BYTES {
            return Err(invalid_data("invalid synchronization frame size"));
        }
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes).await?;
        let envelope: Envelope = serde_json::from_slice(&bytes).map_err(invalid_data)?;
        envelope.validate()?;
        Ok(envelope.message)
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "synchronization read timed out"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer_sync::provenance;
    use crate::peer_sync::storage::{ActivityPayload, Change, ChangeRecord};
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use tokio::io::duplex;

    #[tokio::test]
    async fn request_roundtrips_with_cursor() {
        let (mut writer, mut reader) = duplex(4096);
        let message = Message::Request {
            cursors: vec![DeviceCursor {
                device_id: "device".into(),
                contiguous_sequence: 42,
            }],
            accepted_origins: None,
        };
        let (sent, received) = tokio::join!(
            write_message(&mut writer, message),
            read_message(&mut reader)
        );
        sent.unwrap();
        match received.unwrap() {
            Message::Request { cursors, .. } => {
                assert_eq!(cursors[0].device_id, "device");
                assert_eq!(cursors[0].contiguous_sequence, 42);
            }
            _ => panic!("unexpected message"),
        }
    }

    #[tokio::test]
    async fn signed_batch_roundtrips_without_losing_provenance() {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let key = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let record = ChangeRecord {
            device_id: provenance::origin_id(key.public_key().as_ref()).unwrap(),
            sequence: 1,
            change: Change::ActivityCreated {
                payload: ActivityPayload {
                    app_id: "editor".into(),
                    started_at_ms: 1_700_000_000_000,
                    duration_seconds: 30,
                },
            },
        };
        let signed = provenance::sign(&record, &key).unwrap();
        let (mut writer, mut reader) = duplex(4096);
        let (sent, received) = tokio::join!(
            write_message(
                &mut writer,
                Message::Batch {
                    changes: vec![signed]
                }
            ),
            read_message(&mut reader)
        );
        sent.unwrap();
        match received.unwrap() {
            Message::Batch { changes } => {
                assert_eq!(changes.len(), 1);
                assert_eq!(provenance::verify(&changes[0]).unwrap().record(), &record);
            }
            _ => panic!("unexpected message"),
        }
    }

    #[tokio::test]
    async fn rejects_invalid_lengths_without_reading_payload() {
        for size in [0, (MAX_FRAME_BYTES + 1) as u32] {
            let (mut writer, mut reader) = duplex(32);
            writer.write_u32(size).await.unwrap();
            let error = read_message(&mut reader).await.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[tokio::test]
    async fn rejects_truncated_and_invalid_messages() {
        for bytes in [
            b"not-json".as_slice(),
            br#"{"version":1,"message":{"type":"request","cursors":[]}}"#.as_slice(),
            br#"{"version":1,"message":{"type":"unknown"}}"#.as_slice(),
        ] {
            let (mut writer, mut reader) = duplex(1024);
            writer.write_u32(bytes.len() as u32).await.unwrap();
            writer.write_all(bytes).await.unwrap();
            assert_eq!(
                read_message(&mut reader).await.unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        let (mut writer, mut reader) = duplex(32);
        writer.write_u32(10).await.unwrap();
        writer.write_all(b"short").await.unwrap();
        drop(writer);
        assert_eq!(
            read_message(&mut reader).await.unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[tokio::test]
    async fn rejects_unbounded_cursor_lists() {
        let cursors = (0..MAX_ORIGINS + 1)
            .map(|index| DeviceCursor {
                device_id: index.to_string(),
                contiguous_sequence: 0,
            })
            .collect();
        let (mut writer, _) = duplex(32);
        assert_eq!(
            write_message(
                &mut writer,
                Message::Request {
                    cursors,
                    accepted_origins: None
                }
            )
            .await
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[tokio::test]
    async fn rejects_messages_larger_than_the_frame_limit() {
        let (mut writer, _) = duplex(32);
        let cursors = vec![DeviceCursor {
            device_id: "a".repeat(MAX_FRAME_BYTES),
            contiguous_sequence: 0,
        }];
        assert_eq!(
            write_message(
                &mut writer,
                Message::Request {
                    cursors,
                    accepted_origins: None
                }
            )
            .await
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidData
        );
    }
}
