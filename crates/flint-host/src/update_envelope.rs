//! Signed release metadata.
//!
//! A `SHA256SUMS` file next to an installer only proves the two were published
//! together: whoever can replace one can replace the other. The envelope is an
//! ECDSA P-256 signature over the release metadata - version plus the hash of
//! every installer - verified with a key compiled into the app, plus a
//! monotonic sequence number so an old, validly signed release cannot be
//! replayed.
//!
//! # Shape
//!
//! ```json
//! {
//!   "schema": 1,
//!   "seq": 12,
//!   "payload_b64": "<base64 of the payload JSON>",
//!   "sig_p256_b64": "<base64 of the 64-byte r||s signature>"
//! }
//! ```
//!
//! The payload is signed **as bytes**, not as parsed JSON: a verifier must
//! check exactly what was signed, never a re-serialisation that may differ in
//! key order or whitespace.
//!
//! # Key management
//!
//! [`UPDATE_PUBKEY_X963`] embeds the release key (see `docs/更新签名.md`), so a
//! release that publishes an `update.json` is verified before it is offered. A
//! build without a key would ignore envelopes and fall back to `SHA256SUMS`
//! (the pre-signing behaviour); that path is kept for keyless forks and logged
//! when an envelope reaches a keyless build, but the shipped builds now have a
//! key.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
use serde::{Deserialize, Serialize};

/// Supported envelope schema.
pub const SCHEMA: u32 = 1;
/// Asset name a release publishes the envelope under.
pub const ENVELOPE_ASSET: &str = "update.json";
/// A ceiling, so a hostile feed cannot make the verifier allocate freely.
pub const MAX_ENVELOPE_BYTES: usize = 256 * 1024;

/// The release signing key, uncompressed X9.63 (65 bytes).
///
/// Generated 2026-12-28. The matching private key is **not** in this repository
/// (see `docs/更新签名.md`): it lives in the maintainer's password manager and
/// in the `UPDATE_SIGNING_KEY` GitHub Actions secret. Losing it means no further
/// signed releases except a one-time "trust restart"; leaking it means rotating
/// the key with a new build.
pub const UPDATE_PUBKEY_X963: Option<[u8; 65]> = Some([
    0x04, 0x9d, 0x56, 0xc7, 0x64, 0x0e, 0x1d, 0x9b, 0xc2, 0xde, 0xa1, 0xb0, 0x4d, 0x04, 0x9f, 0x57,
    0x6c, 0xd1, 0xed, 0x7b, 0xad, 0x20, 0x85, 0xcb, 0x44, 0xa2, 0xaf, 0x9a, 0x8d, 0x3d, 0xd5, 0x23,
    0xb2, 0xa1, 0xfe, 0x48, 0x30, 0xbb, 0xdb, 0xfc, 0x27, 0x7f, 0x51, 0x4c, 0xe8, 0x61, 0xed, 0x1a,
    0xb6, 0x5e, 0x74, 0x7d, 0xc9, 0x5f, 0xf1, 0xbc, 0x7f, 0x1e, 0xdc, 0xfd, 0x8b, 0x6e, 0x7d, 0x60,
    0xbc,
]);

#[derive(Debug, Clone, Deserialize)]
pub struct Envelope {
    pub schema: u32,
    pub seq: u64,
    pub payload_b64: String,
    pub sig_p256_b64: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Payload {
    /// Must equal the release tag's version.
    pub version: String,
    #[serde(default)]
    pub assets: Vec<PayloadAsset>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PayloadAsset {
    pub name: String,
    pub sha256: String,
}

impl Payload {
    /// The signed hash for one asset, if the payload lists it.
    pub fn sha256_for(&self, name: &str) -> Option<&str> {
        self.assets
            .iter()
            .find(|asset| asset.name == name)
            .map(|asset| asset.sha256.as_str())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("unsupported envelope schema {0}")]
    Schema(u32),
    #[error("envelope is too large ({0} bytes)")]
    TooLarge(usize),
    #[error("envelope field {0} is not valid base64")]
    Base64(&'static str),
    #[error("signature must be 64 bytes, got {0}")]
    SignatureLength(usize),
    #[error("payload is not valid JSON: {0}")]
    Payload(String),
    #[error("public key is not a P-256 point")]
    PublicKey,
    #[error("signature verification failed")]
    Verify,
    #[error("envelope sequence {seq} is not newer than the stored {stored}")]
    Rollback { seq: u64, stored: u64 },
    #[error("payload version {0:?} is not a version")]
    Version(String),
}

/// Verify an envelope and return what it signed.
///
/// `stored_seq` is the newest sequence this machine has accepted; a lower or
/// equal sequence is a rollback.
pub fn verify(envelope: &Envelope, pubkey: &[u8], stored_seq: u64) -> Result<Payload, Error> {
    if envelope.schema != SCHEMA {
        return Err(Error::Schema(envelope.schema));
    }
    if envelope.payload_b64.len() + envelope.sig_p256_b64.len() > MAX_ENVELOPE_BYTES {
        return Err(Error::TooLarge(
            envelope.payload_b64.len() + envelope.sig_p256_b64.len(),
        ));
    }
    if envelope.seq <= stored_seq {
        return Err(Error::Rollback {
            seq: envelope.seq,
            stored: stored_seq,
        });
    }

    let payload_bytes = decode(&envelope.payload_b64, "payload_b64")?;
    let signature_bytes = decode(&envelope.sig_p256_b64, "sig_p256_b64")?;
    if signature_bytes.len() != 64 {
        return Err(Error::SignatureLength(signature_bytes.len()));
    }

    let key = VerifyingKey::from_sec1_bytes(pubkey).map_err(|_| Error::PublicKey)?;
    let signature = Signature::from_slice(&signature_bytes).map_err(|_| Error::Verify)?;
    key.verify(&payload_bytes, &signature)
        .map_err(|_| Error::Verify)?;

    let payload: Payload = serde_json::from_slice(&payload_bytes)
        .map_err(|error| Error::Payload(error.to_string()))?;
    if payload.version.trim().is_empty() {
        return Err(Error::Version(payload.version));
    }
    Ok(payload)
}

fn decode(text: &str, field: &'static str) -> Result<Vec<u8>, Error> {
    STANDARD
        .decode(text.trim())
        .map_err(|_| Error::Base64(field))
}

fn seq_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("update-seq")
}

/// The newest sequence this machine has accepted.
pub fn stored_seq(data_dir: &std::path::Path) -> u64 {
    std::fs::read_to_string(seq_path(data_dir))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// Remember a sequence, never moving backwards.
pub fn remember_seq(data_dir: &std::path::Path, seq: u64) -> std::io::Result<()> {
    let stored = stored_seq(data_dir);
    if seq <= stored {
        return Ok(());
    }
    std::fs::create_dir_all(data_dir)?;
    std::fs::write(seq_path(data_dir), seq.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    use p256::ecdsa::{SigningKey, signature::Signer};

    /// A fixed key so tests are deterministic; never used to sign a release.
    fn signing_key() -> SigningKey {
        SigningKey::from_slice(&[7u8; 32]).expect("a valid scalar")
    }

    fn envelope(seq: u64, payload: &str) -> Envelope {
        let signature: Signature = signing_key().sign(payload.as_bytes());
        Envelope {
            schema: SCHEMA,
            seq,
            payload_b64: STANDARD.encode(payload.as_bytes()),
            sig_p256_b64: STANDARD.encode(signature.to_bytes()),
        }
    }

    fn pubkey() -> Vec<u8> {
        signing_key()
            .verifying_key()
            .to_encoded_point(false)
            .as_bytes()
            .to_vec()
    }

    const PAYLOAD: &str =
        r#"{"version":"1.4.0","assets":[{"name":"Flint-1.4.0.dmg","sha256":"abc"}]}"#;

    #[test]
    fn a_valid_envelope_verifies() {
        let payload = verify(&envelope(3, PAYLOAD), &pubkey(), 2).unwrap();
        assert_eq!(payload.version, "1.4.0");
        assert_eq!(payload.sha256_for("Flint-1.4.0.dmg"), Some("abc"));
    }

    #[test]
    fn a_tampered_payload_is_rejected() {
        let mut envelope = envelope(3, PAYLOAD);
        envelope.payload_b64 = STANDARD.encode(PAYLOAD.replace("1.4.0", "9.9.9"));
        assert!(matches!(
            verify(&envelope, &pubkey(), 0),
            Err(Error::Verify)
        ));
    }

    #[test]
    fn a_tampered_signature_is_rejected() {
        let mut envelope = envelope(3, PAYLOAD);
        let mut bytes = STANDARD.decode(&envelope.sig_p256_b64).unwrap();
        bytes[0] ^= 0xFF;
        envelope.sig_p256_b64 = STANDARD.encode(bytes);
        assert!(matches!(
            verify(&envelope, &pubkey(), 0),
            Err(Error::Verify)
        ));
    }

    #[test]
    fn a_rollback_is_rejected() {
        let error = verify(&envelope(3, PAYLOAD), &pubkey(), 3).unwrap_err();
        assert!(matches!(error, Error::Rollback { seq: 3, stored: 3 }));
    }

    #[test]
    fn an_unknown_schema_is_rejected() {
        let mut envelope = envelope(3, PAYLOAD);
        envelope.schema = 99;
        assert!(matches!(
            verify(&envelope, &pubkey(), 0),
            Err(Error::Schema(99))
        ));
    }

    #[test]
    fn a_bad_base64_field_is_rejected() {
        let mut envelope = envelope(3, PAYLOAD);
        envelope.sig_p256_b64 = "not base64!!".into();
        assert!(matches!(
            verify(&envelope, &pubkey(), 0),
            Err(Error::Base64("sig_p256_b64"))
        ));
    }

    #[test]
    fn a_short_signature_is_rejected() {
        let mut envelope = envelope(3, PAYLOAD);
        envelope.sig_p256_b64 = STANDARD.encode([0u8; 32]);
        assert!(matches!(
            verify(&envelope, &pubkey(), 0),
            Err(Error::SignatureLength(32))
        ));
    }

    #[test]
    fn the_sequence_only_moves_forward() {
        let dir = std::env::temp_dir().join(format!("flint-seq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        remember_seq(&dir, 5).unwrap();
        assert_eq!(stored_seq(&dir), 5);
        remember_seq(&dir, 4).unwrap();
        assert_eq!(stored_seq(&dir), 5, "a replay must not rewind the mark");
        remember_seq(&dir, 6).unwrap();
        assert_eq!(stored_seq(&dir), 6);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_sequence_file_means_zero() {
        assert_eq!(stored_seq(std::path::Path::new("/nonexistent/flint")), 0);
    }
}
