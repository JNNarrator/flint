//! Sign a release's `update.json`, or print the public key for it.
//!
//! ```sh
//! # 1. Generate a release key (32-byte scalar, hex).
//! openssl rand -hex 32
//!
//! # 2. Print the public key to embed in `UPDATE_PUBKEY_X963`.
//! cargo run -p flint-host --example sign-release -- <private-key-hex> --pubkey
//!
//! # 3. Sign the payload (see docs/更新签名.md for its shape).
//! cargo run -p flint-host --example sign-release -- <private-key-hex> payload.json 12 > update.json
//! ```
//!
//! The output is the envelope the app verifies. The private key must never be
//! committed; in CI it belongs in a repository secret.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(private_hex) = args.next() else {
        eprintln!("usage: sign-release <private-key-hex> <payload.json> <seq> | --pubkey");
        std::process::exit(2);
    };
    let bytes = match hex::decode(private_hex.trim()) {
        Ok(bytes) if bytes.len() == 32 => bytes,
        _ => {
            eprintln!("the private key must be 32 bytes of hex");
            std::process::exit(2);
        }
    };
    let key = SigningKey::from_slice(&bytes).unwrap_or_else(|_| {
        eprintln!("that scalar is not a valid P-256 private key");
        std::process::exit(2);
    });

    match args.next().as_deref() {
        Some("--pubkey") => {
            let public = key.verifying_key().to_encoded_point(false);
            println!("{}", hex::encode(public.as_bytes()));
        }
        Some(path) => {
            let payload = std::fs::read(path).unwrap_or_else(|error| {
                eprintln!("could not read {path}: {error}");
                std::process::exit(2);
            });
            let seq: u64 = args
                .next()
                .and_then(|text| text.parse().ok())
                .unwrap_or_else(|| {
                    eprintln!("the sequence number must be an integer");
                    std::process::exit(2);
                });
            let signature: Signature = key.sign(&payload);
            let envelope = serde_json::json!({
                "schema": flint_host::update_envelope::SCHEMA,
                "seq": seq,
                "payload_b64": STANDARD.encode(&payload),
                "sig_p256_b64": STANDARD.encode(signature.to_bytes()),
            });

            // Read the envelope back through the verifier, so a broken shape
            // fails here rather than on a user's machine.
            let checked: flint_host::update_envelope::Envelope =
                serde_json::from_value(envelope.clone()).expect("the envelope it just wrote");
            let public = key.verifying_key().to_encoded_point(false);
            match flint_host::update_envelope::verify(&checked, public.as_bytes(), 0) {
                Ok(parsed) => {
                    eprintln!("signed and verified: version {}, seq {seq}", parsed.version)
                }
                Err(error) => {
                    eprintln!("the envelope it just wrote does not verify: {error}");
                    std::process::exit(1);
                }
            }
            println!("{}", serde_json::to_string_pretty(&envelope).unwrap());
        }
        None => {
            eprintln!("expected a payload path or --pubkey");
            std::process::exit(2);
        }
    }
}
