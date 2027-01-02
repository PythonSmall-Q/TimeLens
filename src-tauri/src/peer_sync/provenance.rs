//! Origin signatures for forwarded change records.
//!
//! A valid signature proves possession of the key identified by the record; it
//! does not establish membership, permission to make the change, or revocation
//! status. Pairing and membership must separately bind and authorize that key
//! before a verified record is trusted or applied. In particular, authorization
//! must cover deletion targets. Private-key storage is not implemented here.
//! Signed storage persists envelopes for forwarding. Signature verification
//! alone does not prevent replay or conflicting sequences.
//!
//! Version 1 signs the domain bytes below followed by compact `serde_json`
//! serialization of the complete `ChangeRecord`. This schema contains only
//! ordered struct fields, enum variants, strings, and integers, with no maps or
//! floating-point values. The schema and its JSON encoding are protocol inputs:
//! dated activity records use a distinct version 2 domain. Existing version 1
//! records retain their original encoding and remain verifiable.
//! Untrusted input must be size-limited before deserialization.

use std::fmt;

use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::storage::{ActivityPayload, Change, ChangeRecord, EventKey};

const DOMAIN_V1: &[u8] = b"TimeLens peer sync change provenance v1\0";
const DOMAIN_V2: &[u8] = b"TimeLens peer sync change provenance v2\0";
const ID_PREFIX: &str = "ed25519-sha256:";
const PUBLIC_KEY_LEN: usize = 32;
const SIGNATURE_LEN: usize = 64;

/// A record and its origin's raw Ed25519 public key and signature.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedChangeRecord {
    pub record: ChangeRecord,
    pub public_key: Vec<u8>,
    pub signature: Vec<u8>,
}

#[derive(Debug)]
pub enum ProvenanceError {
    InvalidPublicKey,
    InvalidSignature,
    OriginMismatch,
    Serialization(serde_json::Error),
}

impl fmt::Display for ProvenanceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPublicKey => f.write_str("invalid Ed25519 public key"),
            Self::InvalidSignature => f.write_str("invalid Ed25519 signature"),
            Self::OriginMismatch => f.write_str("record origin does not match signing key"),
            Self::Serialization(error) => write!(f, "record serialization failed: {error}"),
        }
    }
}

impl std::error::Error for ProvenanceError {}

/// Derives the device ID format required for signed records from a raw public key.
///
/// This derivation alone does not validate or authorize the key.
pub fn origin_id(public_key: &[u8]) -> Result<String, ProvenanceError> {
    if public_key.len() != PUBLIC_KEY_LEN {
        return Err(ProvenanceError::InvalidPublicKey);
    }
    Ok(format!(
        "{ID_PREFIX}{}",
        hex::encode(Sha256::digest(public_key))
    ))
}

fn signing_bytes(record: &ChangeRecord) -> Result<Vec<u8>, ProvenanceError> {
    // Exhaustive patterns force an explicit protocol review if the record schema changes.
    let ChangeRecord {
        device_id: _,
        sequence: _,
        change,
    } = record;
    let domain = match change {
        Change::ActivityCreated {
            payload:
                ActivityPayload {
                    app_id: _,
                    started_at_ms: _,
                    duration_seconds: _,
                },
        } => DOMAIN_V1,
        Change::ActivityCreatedOnDate {
            payload:
                ActivityPayload {
                    app_id: _,
                    started_at_ms: _,
                    duration_seconds: _,
                },
            local_date: _,
            utc_offset_seconds: _,
        } => DOMAIN_V2,
        Change::ActivityDeleted {
            target:
                EventKey {
                    device_id: _,
                    sequence: _,
                },
        } => DOMAIN_V1,
    };
    let json = serde_json::to_vec(record).map_err(ProvenanceError::Serialization)?;
    let mut message = Vec::with_capacity(domain.len() + json.len());
    message.extend_from_slice(domain);
    message.extend_from_slice(&json);
    Ok(message)
}

/// Signs a complete record whose device ID already matches the signing key.
pub fn sign(
    record: &ChangeRecord,
    key_pair: &Ed25519KeyPair,
) -> Result<SignedChangeRecord, ProvenanceError> {
    let public_key = key_pair.public_key().as_ref();
    if record.device_id != origin_id(public_key)? {
        return Err(ProvenanceError::OriginMismatch);
    }
    let signature = key_pair.sign(&signing_bytes(record)?);
    Ok(SignedChangeRecord {
        record: record.clone(),
        public_key: public_key.to_vec(),
        signature: signature.as_ref().to_vec(),
    })
}

/// A signature-verified record, not yet authorized for storage or replication.
pub struct VerifiedChange<'a> {
    signed: &'a SignedChangeRecord,
    origin: String,
}

impl<'a> VerifiedChange<'a> {
    pub fn record(&self) -> &'a ChangeRecord {
        &self.signed.record
    }

    pub fn public_key(&self) -> &'a [u8] {
        &self.signed.public_key
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }
}

/// Verifies the signature and checks that the claimed device ID derives from
/// the verified public key. This does not authorize or semantically validate it.
pub fn verify(signed: &SignedChangeRecord) -> Result<VerifiedChange<'_>, ProvenanceError> {
    if signed.public_key.len() != PUBLIC_KEY_LEN {
        return Err(ProvenanceError::InvalidPublicKey);
    }
    if signed.signature.len() != SIGNATURE_LEN {
        return Err(ProvenanceError::InvalidSignature);
    }
    UnparsedPublicKey::new(&ED25519, &signed.public_key)
        .verify(&signing_bytes(&signed.record)?, &signed.signature)
        .map_err(|_| ProvenanceError::InvalidSignature)?;
    let origin = origin_id(&signed.public_key)?;
    if signed.record.device_id != origin {
        return Err(ProvenanceError::OriginMismatch);
    }
    Ok(VerifiedChange { signed, origin })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;

    fn key_pair() -> Ed25519KeyPair {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
    }

    fn activity(pair: &Ed25519KeyPair) -> ChangeRecord {
        ChangeRecord {
            device_id: origin_id(pair.public_key().as_ref()).unwrap(),
            sequence: 7,
            change: Change::ActivityCreated {
                payload: ActivityPayload {
                    app_id: "editor".into(),
                    started_at_ms: 12345,
                    duration_seconds: 30,
                },
            },
        }
    }

    #[test]
    fn verifies_forwarded_create_and_delete_records() {
        let pair = key_pair();
        let created = activity(&pair);
        let deleted = ChangeRecord {
            device_id: created.device_id.clone(),
            sequence: 8,
            change: Change::ActivityDeleted {
                target: created.key(),
            },
        };
        for record in [created, deleted] {
            let signed = sign(&record, &pair).unwrap();
            let wire = serde_json::to_vec(&signed).unwrap();
            let forwarded: SignedChangeRecord = serde_json::from_slice(&wire).unwrap();
            let verified = verify(&forwarded).unwrap();
            assert_eq!(verified.record(), &record);
            assert_eq!(verified.origin(), record.device_id);
            assert_eq!(verified.public_key(), pair.public_key().as_ref());
        }
    }

    #[test]
    fn signed_origin_is_compatible_with_storage_records() {
        let pair = key_pair();
        let origin = origin_id(pair.public_key().as_ref()).unwrap();
        let source = rusqlite::Connection::open_in_memory().unwrap();
        let destination = rusqlite::Connection::open_in_memory().unwrap();
        super::super::storage::init(&source).unwrap();
        super::super::storage::init(&destination).unwrap();
        let original = super::super::storage::create_local_activity(
            &source,
            &origin,
            ActivityPayload {
                app_id: "editor".into(),
                started_at_ms: 12345,
                duration_seconds: 30,
            },
        )
        .unwrap();
        let signed = sign(&original, &pair).unwrap();
        let verified = verify(&signed).unwrap();
        super::super::storage::apply_change(&destination, verified.record()).unwrap();
        let stored =
            super::super::storage::changes_for_device(&destination, &origin, 0, 10).unwrap();
        assert_eq!(stored, vec![original]);
    }

    #[test]
    fn rejects_wrong_key_and_claimed_origin() {
        let alice = key_pair();
        let bob = key_pair();
        let record = activity(&alice);
        assert!(matches!(
            sign(&record, &bob),
            Err(ProvenanceError::OriginMismatch)
        ));
        let mut wrong_key = sign(&record, &alice).unwrap();
        wrong_key.public_key = bob.public_key().as_ref().to_vec();
        assert!(verify(&wrong_key).is_err());

        let mut forged = record.clone();
        forged.device_id = origin_id(bob.public_key().as_ref()).unwrap();
        let forged_signature = alice.sign(&signing_bytes(&forged).unwrap());
        let signed = SignedChangeRecord {
            record: forged,
            public_key: alice.public_key().as_ref().to_vec(),
            signature: forged_signature.as_ref().to_vec(),
        };
        assert!(matches!(
            verify(&signed),
            Err(ProvenanceError::OriginMismatch)
        ));
    }

    #[test]
    fn rejects_modified_complete_record() {
        let pair = key_pair();
        let signed = sign(&activity(&pair), &pair).unwrap();
        let mut mutations = Vec::new();
        let mut changed = signed.clone();
        changed.record.device_id.push('x');
        mutations.push(changed);
        let mut changed = signed.clone();
        changed.record.sequence += 1;
        mutations.push(changed);
        for index in 0..3 {
            let mut changed = signed.clone();
            if let Change::ActivityCreated { payload } = &mut changed.record.change {
                match index {
                    0 => payload.app_id.push('x'),
                    1 => payload.started_at_ms += 1,
                    _ => payload.duration_seconds += 1,
                }
            }
            mutations.push(changed);
        }
        let mut changed = signed.clone();
        changed.record.change = Change::ActivityDeleted {
            target: signed.record.key(),
        };
        mutations.push(changed);
        for changed in mutations {
            assert!(verify(&changed).is_err());
        }

        let deletion = ChangeRecord {
            device_id: signed.record.device_id.clone(),
            sequence: 8,
            change: Change::ActivityDeleted {
                target: signed.record.key(),
            },
        };
        let deletion = sign(&deletion, &pair).unwrap();
        for index in 0..2 {
            let mut changed = deletion.clone();
            if let Change::ActivityDeleted { target } = &mut changed.record.change {
                if index == 0 {
                    target.device_id.push('x');
                } else {
                    target.sequence += 1;
                }
            }
            assert!(verify(&changed).is_err());
        }
    }

    #[test]
    fn rejects_malformed_signatures_keys_and_wrong_domain() {
        let pair = key_pair();
        let signed = sign(&activity(&pair), &pair).unwrap();
        for length in [0, 63, 65] {
            let mut invalid = signed.clone();
            invalid.signature.resize(length, 0);
            assert!(matches!(
                verify(&invalid),
                Err(ProvenanceError::InvalidSignature)
            ));
        }
        let mut invalid = signed.clone();
        invalid.signature[0] ^= 1;
        assert!(matches!(
            verify(&invalid),
            Err(ProvenanceError::InvalidSignature)
        ));
        let mut invalid = signed.clone();
        invalid.public_key.pop();
        assert!(matches!(
            verify(&invalid),
            Err(ProvenanceError::InvalidPublicKey)
        ));
        let mut invalid = signed;
        invalid.signature = pair.sign(b"other protocol").as_ref().to_vec();
        assert!(matches!(
            verify(&invalid),
            Err(ProvenanceError::InvalidSignature)
        ));
    }

    #[test]
    fn version_one_serialization_is_stable() {
        let record = ChangeRecord {
            device_id: "device".into(),
            sequence: 3,
            change: Change::ActivityCreated {
                payload: ActivityPayload {
                    app_id: "é\"\n".into(),
                    started_at_ms: 123,
                    duration_seconds: 4,
                },
            },
        };
        let bytes = signing_bytes(&record).unwrap();
        let expected = concat!(
            "TimeLens peer sync change provenance v1\0",
            "{\"device_id\":\"device\",\"sequence\":3,\"change\":",
            "{\"type\":\"activity_created\",\"data\":{\"payload\":",
            "{\"app_id\":\"é\\\"\\n\",\"started_at_ms\":123,\"duration_seconds\":4}}}}"
        );
        assert_eq!(bytes, expected.as_bytes());
    }
}
