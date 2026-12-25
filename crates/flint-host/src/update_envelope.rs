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
//! [`UPDATE_PUBKEY_X963`] is `None` until a release key is generated and
//! embedded (see `docs/更新签名.md`). A build without a key ignores envelopes
//! and falls back to `SHA256SUMS`, which is the pre-signing behaviour: this is
//! a transition, not a silent downgrade - a release that publishes an envelope
//! to a keyless build is logged.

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
/// `None` means this build does not verify signatures yet.
pub const UPDATE_PUBKEY_X963: Option<[u8; 65]> = None;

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
