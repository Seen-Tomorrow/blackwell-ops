//! Verified streaming downloader and portable archive/MSI extractor.
//!
//! All blocking subprocesses (`7z.exe`, `msiexec.exe`) run via
//! `crate::archive_util::command_no_window` (`CREATE_NO_WINDOW`, null stdio)
//! inside `spawn_blocking`.

use futures_util::StreamExt;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::io::AsyncWriteExt;

#[derive(Debug, Clone, Serialize)]
pub struct ProvisionProgress {
    pub stage: String,
    pub item_id: String,
    pub completed_items: usize,
    pub total_items: usize,
    pub bytes_downloaded: u64,
    pub bytes_total: u64,
}

pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(path)
        .map_err(|e| format!("Failed to open {} for hashing: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn validate_sha256_hex(expected: &str) -> Result<String, String> {
    let norm = expected.trim().to_ascii_lowercase();
    if norm.len() != 64 || !norm.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!(
            "Refusing unverified download: invalid SHA-256 '{expected}'"
        ));
    }
    Ok(norm)
}

/// Append `.part` to `path` without replacing its existing extension
/// (matches `download_manager::partial_download_path`, avoiding stem collisions).
pub fn part_path_for(dest_path: &Path) -> std::path::PathBuf {
    let mut os = dest_path.as_os_str().to_os_string();
    os.push(".part");
    std::path::PathBuf::from(os)
}

/// True for errors that will never succeed on an immediate retry (cancellation,
/// integrity mismatch, non-retryable HTTP 4xx, or local disk I/O errors).
fn is_non_retryable_download_error(err: &str) -> bool {
    if err == "Cancelled"
        || err.contains("SHA-256 mismatch")
        || err.starts_with("Failed to create ")
        || err.starts_with("Write failed for ")
        || err.starts_with("Flush failed for ")
        || err.starts_with("Failed to finalize ")
    {
        return true;
    }
    if let Some(rest) = err.strip_prefix("HTTP ") {
        if let Some(code) = rest.split_whitespace().next().and_then(|s| s.parse::<u16>().ok()) {
            // Retry 408 Request Timeout, 429 Too Many Requests, and 5xx; fail fast on other 4xx.
            if (400..500).contains(&code) && code != 408 && code != 429 {
                return true;
            }
        }
    }
    false
}

/// Sleep for `total` while polling `cancel` every 100ms so user cancellation responds promptly.
async fn sleep_cancellable(total: std::time::Duration, cancel: Option<&AtomicBool>) -> bool {
    let deadline = std::time::Instant::now() + total;
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return true;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return false;
        }
        let step = (deadline - now).min(std::time::Duration::from_millis(100));
        tokio::time::sleep(step).await;
    }
}

/// Download `url` to `dest_path`, verifying SHA-256 against `expected_sha256` before renaming.
///
/// Retries transient failures up to 3 attempts with a 2s/4s backoff. Cancellation,
/// SHA-256 mismatch, non-retryable HTTP 4xx, and local I/O errors are never retried.
pub async fn download_verified_cancellable(
    client: &reqwest::Client,
    url: &str,
    expected_sha256: &str,
    dest_path: &Path,
    cancel: Option<&AtomicBool>,
    on_bytes: Option<&(dyn Fn(u64) + Send + Sync)>,
) -> Result<u64, String> {
    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        return Err("Cancelled".to_string());
    }
    let expected = validate_sha256_hex(expected_sha256)?;
    if dest_path.is_file() {
        if let Ok(existing) = sha256_file_hex(dest_path) {
            if existing == expected {
                let len = std::fs::metadata(dest_path).map(|m| m.len()).unwrap_or(0);
                if let Some(cb) = on_bytes {
                    cb(len);
                }
                return Ok(len);
            }
        }
    }

    if let Some(parent) = dest_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create {}: {e}", parent.display()))?;
    }

    const MAX_ATTEMPTS: u32 = 3;
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        match download_verified_once(client, url, &expected, dest_path, cancel, on_bytes).await {
            Ok(len) => return Ok(len),
            Err(err) => {
                if attempt >= MAX_ATTEMPTS || is_non_retryable_download_error(&err) {
                    return Err(err);
                }
                log::warn!(
                    "[downloader] attempt {attempt}/{MAX_ATTEMPTS} failed for {url}: {err} - retrying"
                );
                if sleep_cancellable(
                    std::time::Duration::from_secs(2 * attempt as u64),
                    cancel,
                )
                .await
                {
                    return Err("Cancelled".to_string());
                }
            }
        }
    }
}

/// One download attempt: stream into `<dest>.part`, verify SHA-256, then rename into place.
///
/// The `.part` file is removed on every failure path, so a cancelled or crashed
/// run never leaves a partial download behind.
async fn download_verified_once(
    client: &reqwest::Client,
    url: &str,
    expected: &str,
    dest_path: &Path,
    cancel: Option<&AtomicBool>,
    on_bytes: Option<&(dyn Fn(u64) + Send + Sync)>,
) -> Result<u64, String> {
    let part_path = part_path_for(dest_path);
    let (total, actual) = download_to_part(client, url, &part_path, cancel, on_bytes)
        .await
        .map_err(|e| {
            let _ = std::fs::remove_file(&part_path);
            e
        })?;

    if actual != expected {
        let _ = std::fs::remove_file(&part_path);
        return Err(format!(
            "SHA-256 mismatch for {url}: expected {expected}, got {actual}"
        ));
    }

    crate::fs_util::retry_fs_op(|| std::fs::rename(&part_path, dest_path)).map_err(|e| {
        let _ = std::fs::remove_file(&part_path);
        format!("Failed to finalize {}: {e}", dest_path.display())
    })?;
    Ok(total)
}

/// Stream `url` into `part_path`, returning `(bytes, sha256_hex)`.
///
/// On any error the caller owns removing `part_path`.
async fn download_to_part(
    client: &reqwest::Client,
    url: &str,
    part_path: &Path,
    cancel: Option<&AtomicBool>,
    on_bytes: Option<&(dyn Fn(u64) + Send + Sync)>,
) -> Result<(u64, String), String> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Download failed for {url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {} downloading {url}", resp.status()));
    }

    let mut file = tokio::fs::File::create(part_path)
        .await
        .map_err(|e| format!("Failed to create {}: {e}", part_path.display()))?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut last_emit = std::time::Instant::now();
    let mut stream = resp.bytes_stream();

    while let Some(chunk) = stream.next().await {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            drop(file);
            return Err("Cancelled".to_string());
        }
        let bytes = chunk.map_err(|e| format!("Stream error downloading {url}: {e}"))?;
        hasher.update(&bytes);
        total += bytes.len() as u64;
        file.write_all(&bytes)
            .await
            .map_err(|e| format!("Write failed for {}: {e}", part_path.display()))?;
        if let Some(cb) = on_bytes {
            if last_emit.elapsed() >= std::time::Duration::from_millis(150) {
                cb(total);
                last_emit = std::time::Instant::now();
            }
        }
    }
    if let Some(cb) = on_bytes {
        cb(total);
    }
    file.flush()
        .await
        .map_err(|e| format!("Flush failed for {}: {e}", part_path.display()))?;
    drop(file);

    Ok((total, hex::encode(hasher.finalize())))
}

/// Extract a `.zip` or `.vsix` archive into `dest_dir` via bundled `7z.exe`.
pub async fn extract_zip_or_vsix(
    archive_path: &Path,
    dest_dir: &Path,
    strip_top_dir: bool,
    is_vsix: bool,
) -> Result<(), String> {
    let archive = archive_path.to_path_buf();
    let dest = dest_dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        // Stage beside the downloaded archive (inside `.cache/` or `.sccache-stage/`),
        // never beside `dest`, so crashed extractions are cleaned up by cache pruning
        // and never leave stray `.vt-stage-*` dirs inside `sdk/host/` or `sdk/`.
        let stage_parent = archive
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| dest.parent())
            .unwrap_or_else(|| Path::new("."));
        let stage = stage_parent.join(format!(
            ".vt-stage-{}",
            archive
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("archive")
        ));
        if stage.exists() {
            let _ = std::fs::remove_dir_all(&stage);
        }
        crate::archive_util::extract_7z_archive(&archive, &stage).map_err(|e| {
            let _ = std::fs::remove_dir_all(&stage);
            e
        })?;

        let source_dir = if is_vsix && stage.join("Contents").is_dir() {
            stage.join("Contents")
        } else if strip_top_dir {
            let entries: Vec<_> = std::fs::read_dir(&stage)
                .map_err(|e| format!("read_dir {}: {e}", stage.display()))?
                .flatten()
                .collect();
            if entries.len() == 1 && entries[0].path().is_dir() {
                entries[0].path()
            } else {
                stage.clone()
            }
        } else {
            stage.clone()
        };

        let res = crate::archive_util::copy_dir_merge(&source_dir, &dest);
        let _ = std::fs::remove_dir_all(&stage);
        res
    })
    .await
    .map_err(|e| format!("Extract task panicked: {e}"))?
}

/// Run non-elevated `msiexec /a <msi> /qn TARGETDIR=<stage>` with `CREATE_NO_WINDOW`.
#[cfg(windows)]
pub async fn extract_msi_admin(msi_path: &Path, stage_dir: &Path) -> Result<(), String> {
    let msi = msi_path.to_path_buf();
    let stage = stage_dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;

        std::fs::create_dir_all(&stage)
            .map_err(|e| format!("Failed to create {}: {e}", stage.display()))?;
        let cwd = std::env::current_dir()
            .map_err(|e| format!("Failed to get current_dir: {e}"))?;
        let msi_abs = if msi.is_absolute() { msi.clone() } else { cwd.join(&msi) };
        let stage_abs = if stage.is_absolute() { stage.clone() } else { cwd.join(&stage) };
        let msi_str = msi_abs.to_string_lossy().replace('/', "\\");
        let stage_str = stage_abs.to_string_lossy().replace('/', "\\");
        let raw = format!("/a \"{msi_str}\" /qn TARGETDIR=\"{stage_str}\"");
        let status = crate::archive_util::command_no_window(std::path::Path::new("msiexec.exe"))
            .raw_arg(&raw)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("Failed to launch msiexec.exe: {e}"))?;

        if !status.success() {
            return Err(format!(
                "msiexec /a failed (exit {:?}) for {}",
                status.code(),
                msi.display()
            ));
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("MSI extract task panicked: {e}"))?
}

#[cfg(not(windows))]
pub async fn extract_msi_admin(_msi_path: &Path, _stage_dir: &Path) -> Result<(), String> {
    Err("msiexec admin extraction is Windows-only".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn download_verified_cancellable_reports_cached_bytes_and_cleans_part_on_cancel() {
        let dir = std::env::temp_dir().join(format!("vt-dl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let dest = dir.join("cached.bin");
        std::fs::write(&dest, b"hello-world").unwrap();
        let hash = sha256_file_hex(&dest).unwrap();

        let observed = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let obs_clone = std::sync::Arc::clone(&observed);
        let client = reqwest::Client::new();
        let cb = move |b: u64| {
            obs_clone.store(b, Ordering::Relaxed);
        };
        let n = download_verified_cancellable(&client, "http://invalid", &hash, &dest, None, Some(&cb))
            .await
            .unwrap();
        assert_eq!(n, 11);
        assert_eq!(observed.load(Ordering::Relaxed), 11);

        let cancel = AtomicBool::new(true);
        let err = download_verified_cancellable(
            &client,
            "http://invalid",
            &hash,
            &dir.join("uncached.bin"),
            Some(&cancel),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err, "Cancelled");
        assert!(!dir.join("uncached.bin.part").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_retryable_error_classification_keeps_transient_network_errors_retryable() {
        assert!(is_non_retryable_download_error("Cancelled"));
        assert!(is_non_retryable_download_error("SHA-256 mismatch for https://x: expected a, got b"));
        assert!(is_non_retryable_download_error("HTTP 404 Not Found downloading https://x"));
        assert!(is_non_retryable_download_error("HTTP 403 Forbidden downloading https://x"));
        assert!(is_non_retryable_download_error("Failed to create C:/x: denied"));
        assert!(!is_non_retryable_download_error("HTTP 429 Too Many Requests downloading https://x"));
        assert!(!is_non_retryable_download_error("HTTP 503 Service Unavailable downloading https://x"));
        assert!(!is_non_retryable_download_error("Stream error downloading https://x: reset"));
        assert!(!is_non_retryable_download_error("Download failed for https://x: timed out"));
    }
}
