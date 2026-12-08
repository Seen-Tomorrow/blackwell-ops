//! Offline Ed25519 keygen, signer, and verifier for `channel.json` release manifests.
//!
//! Private key format (stored offline, gitignored): JSON file containing PKCS#8 v2 Ed25519 bytes
//! encoded in standard base64 alongside `keyId` and `publicKey`.
//! Signature format (`channel.json.sig`): JSON file verified over the exact raw UTF-8 bytes of
//! `channel.json` by `blackwell-ops` (`src-tauri/src/release_channels.rs`).

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrivateKeyFile {
    schema_version: u32,
    algorithm: String,
    key_id: String,
    public_key: String,
    pkcs8_private_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PubkeyEntry {
    key_id: String,
    public_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PubkeysFile {
    schema_version: u32,
    keys: Vec<PubkeyEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SignatureFile {
    schema_version: u32,
    algorithm: String,
    key_id: String,
    signature: String,
}

fn compute_key_id(pub_bytes: &[u8]) -> String {
    let digest = Sha256::digest(pub_bytes);
    hex::encode(&digest[..8])
}

fn arg_value(args: &[String], flag: &str) -> Result<String, String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
        .ok_or_else(|| format!("missing required flag {flag}"))
}

fn opt_arg_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn cmd_init(args: &[String]) -> Result<(), String> {
    let key_out = PathBuf::from(arg_value(args, "--key-out")?);
    let pub_out = PathBuf::from(arg_value(args, "--pub-out")?);
    let label = opt_arg_value(args, "--label").or_else(|| Some("primary".to_string()));
    let force = args.iter().any(|a| a == "--force");

    if key_out.exists() && !force {
        return Err(format!(
            "refusing to overwrite existing private key at {} (pass --force to replace)",
            key_out.display()
        ));
    }

    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
        .map_err(|_| "Ed25519 key generation failed".to_string())?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .map_err(|_| "generated PKCS#8 failed to reload".to_string())?;
    let pub_bytes = pair.public_key().as_ref();
    let key_id = compute_key_id(pub_bytes);
    let pub_b64 = B64.encode(pub_bytes);

    let priv_doc = PrivateKeyFile {
        schema_version: 1,
        algorithm: "ed25519".to_string(),
        key_id: key_id.clone(),
        public_key: pub_b64.clone(),
        pkcs8_private_key: B64.encode(pkcs8.as_ref()),
        label: label.clone(),
    };
    if let Some(parent) = key_out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create key dir: {e}"))?;
    }
    let priv_json = serde_json::to_string_pretty(&priv_doc).map_err(|e| e.to_string())? + "\n";
    std::fs::write(&key_out, priv_json).map_err(|e| format!("write {}: {e}", key_out.display()))?;

    // Merge into existing pubkeys file so key rotation keeps previous keys until retired.
    let mut pub_doc = if pub_out.is_file() {
        let raw = std::fs::read_to_string(&pub_out)
            .map_err(|e| format!("read {}: {e}", pub_out.display()))?;
        serde_json::from_str::<PubkeysFile>(&raw).unwrap_or(PubkeysFile {
            schema_version: 1,
            keys: Vec::new(),
        })
    } else {
        PubkeysFile {
            schema_version: 1,
            keys: Vec::new(),
        }
    };
    pub_doc.schema_version = 1;
    pub_doc.keys.retain(|k| !k.key_id.eq_ignore_ascii_case(&key_id));
    pub_doc.keys.insert(
        0,
        PubkeyEntry {
            key_id: key_id.clone(),
            public_key: pub_b64.clone(),
            label,
        },
    );
    if let Some(parent) = pub_out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create pub dir: {e}"))?;
    }
    let pub_json = serde_json::to_string_pretty(&pub_doc).map_err(|e| e.to_string())? + "\n";
    std::fs::write(&pub_out, pub_json).map_err(|e| format!("write {}: {e}", pub_out.display()))?;

    println!("Generated Ed25519 channel signing key:");
    println!("  keyId:       {key_id}");
    println!("  publicKey:   {pub_b64}");
    println!("  privateKey:  {} (KEEP OFFLINE / BACKED UP)", key_out.display());
    println!("  pubkeysFile: {}", pub_out.display());
    Ok(())
}

fn cmd_sign(args: &[String]) -> Result<(), String> {
    let key_path = PathBuf::from(arg_value(args, "--key")?);
    let in_path = PathBuf::from(arg_value(args, "--in")?);
    let out_path = PathBuf::from(arg_value(args, "--out")?);

    let key_raw = std::fs::read_to_string(&key_path)
        .map_err(|e| format!("read private key {}: {e}", key_path.display()))?;
    let key_doc: PrivateKeyFile = serde_json::from_str(&key_raw)
        .map_err(|e| format!("parse private key {}: {e}", key_path.display()))?;
    if key_doc.schema_version != 1 || key_doc.algorithm != "ed25519" {
        return Err("unsupported private key schema or algorithm".to_string());
    }
    let pkcs8 = B64
        .decode(key_doc.pkcs8_private_key.trim())
        .map_err(|e| format!("decode pkcs8_private_key: {e}"))?;
    let pair = Ed25519KeyPair::from_pkcs8(&pkcs8)
        .map_err(|_| "invalid Ed25519 PKCS#8 private key".to_string())?;
    let actual_id = compute_key_id(pair.public_key().as_ref());
    if !actual_id.eq_ignore_ascii_case(&key_doc.key_id) {
        return Err(format!(
            "private key keyId mismatch (file says {}, derived {})",
            key_doc.key_id, actual_id
        ));
    }

    let payload =
        std::fs::read(&in_path).map_err(|e| format!("read {}: {e}", in_path.display()))?;
    let sig = pair.sign(&payload);
    let sig_doc = SignatureFile {
        schema_version: 1,
        algorithm: "ed25519".to_string(),
        key_id: actual_id,
        signature: B64.encode(sig.as_ref()),
    };
    let sig_json = serde_json::to_string_pretty(&sig_doc).map_err(|e| e.to_string())? + "\n";
    std::fs::write(&out_path, sig_json)
        .map_err(|e| format!("write {}: {e}", out_path.display()))?;
    println!("Signed {} -> {}", in_path.display(), out_path.display());
    Ok(())
}

fn cmd_verify(args: &[String]) -> Result<(), String> {
    let pub_path = PathBuf::from(arg_value(args, "--pubkeys")?);
    let in_path = PathBuf::from(arg_value(args, "--in")?);
    let sig_path = PathBuf::from(arg_value(args, "--sig")?);

    let pub_raw = std::fs::read_to_string(&pub_path)
        .map_err(|e| format!("read pubkeys {}: {e}", pub_path.display()))?;
    let pub_doc: PubkeysFile = serde_json::from_str(&pub_raw)
        .map_err(|e| format!("parse pubkeys {}: {e}", pub_path.display()))?;
    let sig_raw = std::fs::read_to_string(&sig_path)
        .map_err(|e| format!("read signature {}: {e}", sig_path.display()))?;
    let sig_doc: SignatureFile = serde_json::from_str(&sig_raw)
        .map_err(|e| format!("parse signature {}: {e}", sig_path.display()))?;
    if sig_doc.schema_version != 1 || sig_doc.algorithm != "ed25519" {
        return Err("unsupported signature schema or algorithm".to_string());
    }

    let entry = pub_doc
        .keys
        .iter()
        .find(|k| k.key_id.eq_ignore_ascii_case(&sig_doc.key_id))
        .ok_or_else(|| format!("unknown signing keyId '{}'", sig_doc.key_id))?;
    let pub_bytes = B64
        .decode(entry.public_key.trim())
        .map_err(|e| format!("decode public key: {e}"))?;
    let sig_bytes = B64
        .decode(sig_doc.signature.trim())
        .map_err(|e| format!("decode signature: {e}"))?;
    let payload =
        std::fs::read(&in_path).map_err(|e| format!("read {}: {e}", in_path.display()))?;

    UnparsedPublicKey::new(&ED25519, &pub_bytes)
        .verify(&payload, &sig_bytes)
        .map_err(|_| "Ed25519 signature verification failed".to_string())?;
    println!(
        "OK: {} verified against keyId {}",
        in_path.display(),
        entry.key_id
    );
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let res = match args.first().map(String::as_str) {
        Some("init") => cmd_init(&args[1..]),
        Some("sign") => cmd_sign(&args[1..]),
        Some("verify") => cmd_verify(&args[1..]),
        _ => Err(
            "usage: channel-sign <init|sign|verify> [flags]\n  \
             init   --key-out <file> --pub-out <file> [--label <name>] [--force]\n  \
             sign   --key <file> --in <channel.json> --out <channel.json.sig>\n  \
             verify --pubkeys <file> --in <channel.json> --sig <channel.json.sig>"
                .to_string(),
        ),
    };
    if let Err(err) = res {
        eprintln!("channel-sign error: {err}");
        std::process::exit(1);
    }
}
