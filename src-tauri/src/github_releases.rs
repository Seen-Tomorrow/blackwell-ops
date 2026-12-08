//! Shared GitHub Releases API — channel manifests, App `.7z`, Full NSIS, and engine packs.
//!
//! Layout is frozen in `docs/RELEASE-CHANNELS.md`: rolling channel tags (`app`, `full`,
//! `engines`) whose `channel.json` manifest is the only client interface. Asset
//! filenames are cosmetic — nothing in this module parses them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use parking_lot::Mutex as PlMutex;
use std::time::{Duration, Instant};

use reqwest::RequestBuilder;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::release_channels::{
    EngineChannelManifest, ProductChannelManifest, MANIFEST_ASSET, MANIFEST_SIG_ASSET, TAG_APP,
    TAG_ENGINES, TAG_FULL,
};

pub const GITHUB_REPO: &str = "Seen-Tomorrow/blackwell-ops";

pub const CHANNEL_APP_ONLY: &str = "app_only";
pub const CHANNEL_FULL_BUNDLE: &str = "full_bundle";

/// NSIS core engine provider(s) — the seeded engine, overlaid by catalog packs.
pub fn is_core_engine_provider(provider_id: &str) -> bool {
    provider_id == crate::config::DEFAULT_PROVIDER_ID
}

pub fn channel_asset_url(tag: &str, asset: &str) -> String {
    format!("https://github.com/{GITHUB_REPO}/releases/download/{tag}/{asset}")
}

/// A release asset selected for download, flattened out of its release.
///
/// Carries `digest` alongside the bytes so the download path can verify what it
/// fetched without a second round-trip (the digest already arrived in the same
/// cached release JSON).
#[derive(Debug, Clone)]
pub struct ResolvedAsset {
    pub download_url: String,
    pub name: String,
    pub release_tag: String,
    pub size: u64,
    pub digest: Option<String>,
    /// Channel version/build the asset belongs to (app semver, engine build id).
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateChannelOffering {
    pub channel: String,
    pub available: bool,
    pub version: String,
    pub tag: String,
    pub size_bytes: u64,
    pub label: String,
    pub summary: String,
    pub release_notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateOfferings {
    pub current_version: String,
    pub engines_available: bool,
    pub app_only: UpdateChannelOffering,
    pub full_bundle: UpdateChannelOffering,
    /// `app_only` | `full_bundle` | `none`
    pub recommended: String,
    /// True when either channel has something to offer.
    pub any_available: bool,
}

pub fn apply_github_auth(req: RequestBuilder) -> RequestBuilder {
    if let Ok(Some(pat)) = crate::secrets::get_secret("github_pat") {
        let trimmed = pat.trim();
        if !trimmed.is_empty() {
            return req.header("Authorization", format!("Bearer {trimmed}"));
        }
    }
    req
}

fn github_pat_present() -> bool {
    crate::secrets::get_secret("github_pat")
        .ok()
        .flatten()
        .map(|p| !p.trim().is_empty())
        .unwrap_or(false)
}

// ── Single GitHub REST gateway ─────────────────────────────────────────────
// Every api.github.com call goes through `github_get_json_cached`: persistent
// disk cache (survives rebuilds/restarts) + ETag/304 + per-URL single-flight +
// a short force-dedup window + an hourly budget. This is what keeps call volume
// sane — the old in-memory-only cache was wiped on every restart, so 100 rebuilds
// per day re-hit the API 100 times.

/// `channel.json` content cache. Fetched directly from `releases/download/<tag>/channel.json`
/// (unauthenticated, zero `api.github.com` rate-limit usage).
const CHANNEL_MANIFEST_TTL: Duration = Duration::from_secs(5 * 60);
const LATEST_TAG_CACHE_TTL: Duration = Duration::from_secs(6 * 60 * 60);
/// Concrete commit SHAs and `base...head` ranges are immutable; cache for 7 days on disk.
const COMMIT_LOG_CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// `force` re-fetches issued within this window share one round-trip (the Updates tab
/// fires 3 parallel force calls; without this they'd be 3 separate fetches).
const FORCE_DEDUP_WINDOW: Duration = Duration::from_secs(10);
/// Hard hourly cap on real API calls. Background (non-force) fetches serve stale cache
/// once we're within 2 of the cap; user-initiated force fetches always proceed.
const BUDGET_MAX_PER_HOUR: usize = 45;
/// A failed fetch is not cached by GitHub, so without this every poll (5-15 s) retried it.
/// Ordinary failures back off 10 minutes; 403/429 rate limits back off 15 minutes.
const FAILURE_BACKOFF: Duration = Duration::from_secs(10 * 60);
const RATE_LIMIT_BACKOFF: Duration = Duration::from_secs(15 * 60);

fn github_cache_dir() -> PathBuf {
    crate::config::cache_dir().join("github")
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Sanitize a URL into a stable on-disk cache filename.
fn github_cache_file(url: &str) -> PathBuf {
    let key: String = url
        .chars()
        .map(|c| match c {
            '/' | '?' | '&' | '=' | ':' | '{' | '}' | ' ' | '#' => '_',
            c => c,
        })
        .collect();
    github_cache_dir().join(format!("gh_{key}.json"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GitHubCacheEntry {
    fetched_at: u64,
    etag: Option<String>,
    body: serde_json::Value,
    /// Exact UTF-8 raw bytes and detached `channel.json.sig` when manifest signing is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    raw_body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    raw_sig: Option<String>,
}

fn read_github_cache(url: &str) -> Option<GitHubCacheEntry> {
    let s = std::fs::read_to_string(github_cache_file(url)).ok()?;
    serde_json::from_str(&s).ok()
}

fn write_github_cache(url: &str, entry: &GitHubCacheEntry) {
    let _ = crate::fs_util::write_json_atomic(&github_cache_file(url), entry);
}

fn cache_age(e: &GitHubCacheEntry) -> Duration {
    Duration::from_secs(now_unix_secs().saturating_sub(e.fetched_at))
}

/// In-memory single-flight locks (per URL) + recent-fetch dedup window + hourly budget.
struct GatewayMem {
    locks: HashMap<String, Arc<Mutex<()>>>,
    recent: HashMap<String, (Instant, serde_json::Value)>,
    budget: Vec<Instant>,
    /// url -> (failed_at, cooldown, message): suppress retries of a known-bad endpoint.
    failures: HashMap<String, (Instant, Duration, String)>,
}

static GATEWAY_MEM: LazyLock<PlMutex<GatewayMem>> = LazyLock::new(|| {
    PlMutex::new(GatewayMem {
        locks: HashMap::new(),
        recent: HashMap::new(),
        budget: Vec::new(),
        failures: HashMap::new(),
    })
});

/// Shared HTTP client (connection pooling — the old code built a new client per call).
static GITHUB_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
});

fn budget_remaining() -> usize {
    let mut g = GATEWAY_MEM.lock();
    // Windows Instant is boot-relative: `now - 1h` panics when uptime < 1h
    // ("overflow when subtracting duration from instant") and REL aborts (panic=abort).
    let now = Instant::now();
    let window = Duration::from_secs(3600);
    g.budget
        .retain(|t| now.saturating_duration_since(*t) < window);
    BUDGET_MAX_PER_HOUR.saturating_sub(g.budget.len())
}

fn budget_record() {
    let mut g = GATEWAY_MEM.lock();
    g.budget.push(Instant::now());
}

fn dev_github_log(msg: &str) {
    // DEV terminal (env_logger). Always info in debug so live vs cache is visible
    // before rate-limit 403s show up in the webview.
    if cfg!(debug_assertions) {
        log::info!("{msg}");
    } else {
        log::debug!("{msg}");
    }
}

/// The single chokepoint for api.github.com. `force` = revalidate (bypass TTL) but still
/// dedups within `FORCE_DEDUP_WINDOW` and yields to stale cache when the hourly budget
/// is nearly exhausted (background calls only).
async fn github_get_json_cached(
    url: &str,
    ttl: Duration,
    force: bool,
) -> Result<serde_json::Value, String> {
    let url = url.to_string();

    // 1. Fresh disk cache (non-force) → 0 API calls. Survives rebuilds/restarts.
    if !force {
        if let Some(e) = read_github_cache(&url) {
            if cache_age(&e) < ttl {
                dev_github_log(&format!(
                    "[github] DISK CACHE HIT (age {}s < ttl {}s)",
                    cache_age(&e).as_secs(),
                    ttl.as_secs()
                ));
                return Ok(e.body);
            }
        }
    }

    // 2. Force-dedup window: a fetch for this URL finished recently → share it.
    {
        let g = GATEWAY_MEM.lock();
        if let Some((at, body)) = g.recent.get(&url) {
            if at.elapsed() < FORCE_DEDUP_WINDOW {
                dev_github_log(&format!(
                    "[github] DEDUP HIT (age {}s < {}s)",
                    at.elapsed().as_secs(),
                    FORCE_DEDUP_WINDOW.as_secs()
                ));
                return Ok(body.clone());
            }
        }
    }

    // 3. Single-flight per URL: waiters re-check after the winner finishes.
    let lock = {
        let mut g = GATEWAY_MEM.lock();
        g.locks.entry(url.clone()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    };
    let _guard = lock.lock().await;

    // Re-check disk cache + dedup after waiting (another caller may have fetched).
    if !force {
        if let Some(e) = read_github_cache(&url) {
            if cache_age(&e) < ttl {
                return Ok(e.body);
            }
        }
    }
    if let Some((at, body)) = GATEWAY_MEM.lock().recent.get(&url) {
        if at.elapsed() < FORCE_DEDUP_WINDOW {
            return Ok(body.clone());
        }
    }

    // 3b. Failure cooldown: a URL that just failed (offline, 403, 429) must not be retried
    // at poll rate. Serve stale cache when we have one; otherwise fail fast.
    {
        let g = GATEWAY_MEM.lock();
        if let Some((at, cooldown, msg)) = g.failures.get(&url) {
            if at.elapsed() < *cooldown {
                if let Some(e) = read_github_cache(&url) {
                    dev_github_log("[github] FAILURE COOLDOWN — serving stale cache");
                    return Ok(e.body);
                }
                return Err(format!("{msg} (retry later)"));
            }
        }
    }

    // 4. Budget: background (non-force) calls yield to stale cache when near the cap.
    if !force && budget_remaining() <= 2 {
        if let Some(e) = read_github_cache(&url) {
            dev_github_log("[github] BUDGET LOW — serving stale cache");
            return Ok(e.body);
        }
    }

    // 5. Conditional GET (ETag): 304 refreshes TTL cheaply, 200 stores the new body.
    let prior = read_github_cache(&url);
    let (body, new_etag) =
        match github_get_json_conditional(&url, prior.as_ref().and_then(|e| e.etag.clone())).await {
            Ok(v) => v,
            Err(e) => {
                let lower = e.to_ascii_lowercase();
                let cooldown = if e.contains("403")
                    || e.contains("429")
                    || lower.contains("rate limit")
                {
                    RATE_LIMIT_BACKOFF
                } else {
                    FAILURE_BACKOFF
                };
                {
                    let mut g = GATEWAY_MEM.lock();
                    g.failures.insert(url.clone(), (Instant::now(), cooldown, e.clone()));
                }
                if let Some(entry) = prior {
                    dev_github_log(&format!(
                        "[github] LIVE FAILED ({e}) — serving stale cache"
                    ));
                    return Ok(entry.body);
                }
                return Err(e);
            }
        };

    // 6. Persist: 200 → new body+etag; 304 → prior body, refreshed TTL.
    let entry = GitHubCacheEntry {
        fetched_at: now_unix_secs(),
        etag: new_etag.or_else(|| prior.and_then(|e| e.etag)),
        body: body.clone(),
        raw_body: None,
        raw_sig: None,
    };
    write_github_cache(&url, &entry);
    {
        let mut g = GATEWAY_MEM.lock();
        g.failures.remove(&url);
        g.recent.insert(url.clone(), (Instant::now(), body.clone()));
    }

    Ok(body)
}

/// Conditional GET with ETag + PAT (401/403 → anon retry). Returns (body, etag). On 304
/// the body is the prior cached body. Records against the hourly budget (304s count too).
async fn github_get_json_conditional(
    url: &str,
    etag: Option<String>,
) -> Result<(serde_json::Value, Option<String>), String> {
    let mut attempt_auth = github_pat_present();

    loop {
        let mut req = GITHUB_CLIENT
            .get(url)
            .header("User-Agent", "Blackwell-Ops")
            .header("Accept", "application/vnd.github+json");
        if attempt_auth {
            req = apply_github_auth(req);
        }
        if let Some(tag) = &etag {
            req = req.header("If-None-Match", tag.clone());
        }

        dev_github_log(&format!(
            "[github] LIVE GET {url}{}",
            if attempt_auth { " (auth)" } else { " (anon)" }
        ));

        let resp = req
            .send()
            .await
            .map_err(|e| format!("GitHub request failed: {e}"))?;

        let status = resp.status();

        if status.as_u16() == 304 {
            let prior_body = read_github_cache(url)
                .map(|e| e.body)
                .ok_or_else(|| "GitHub 304 but no prior cache body".to_string())?;
            let new_etag = resp
                .headers()
                .get("ETag")
                .and_then(|v| v.to_str().ok())
                .map(String::from);
            budget_record();
            return Ok((prior_body, new_etag));
        }

        if (status.as_u16() == 401 || status.as_u16() == 403) && attempt_auth {
            log::warn!(
                "[github] PAT rejected ({status}) for {url} — retrying anonymous once"
            );
            attempt_auth = false;
            continue;
        }
        if !status.is_success() {
            return Err(format!("GitHub API returned {status} for {url}"));
        }

        let new_etag = resp
            .headers()
            .get("ETag")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let body = resp
            .json()
            .await
            .map_err(|e| format!("Failed to parse GitHub response: {e}"))?;
        budget_record();
        return Ok((body, new_etag));
    }
}

/// Fetch and parse `<tag>/channel.json` — the only way the client learns about artifacts.
/// Uses direct `releases/download/<tag>/channel.json` (zero `api.github.com` calls).
/// When Ed25519 keys are pinned in `src-tauri/channel-pubkeys.json`, also fetches
/// `<tag>/channel.json.sig` and verifies the exact manifest bytes before trusting or caching.
async fn fetch_channel_manifest_value(
    tag: &str,
    force: bool,
) -> Result<serde_json::Value, String> {
    if !crate::release_channels::has_tag(tag) {
        return Err(format!(
            "'{tag}' is not a release channel — see src-tauri/release-channels.json"
        ));
    }
    let url = channel_asset_url(tag, MANIFEST_ASSET);
    let sig_url = if crate::release_channels::signature_verification_required() {
        Some(channel_asset_url(tag, MANIFEST_SIG_ASSET))
    } else {
        None
    };
    fetch_asset_json(&url, sig_url.as_deref(), force).await
}

pub async fn fetch_product_manifest(
    tag: &str,
    force: bool,
) -> Result<ProductChannelManifest, String> {
    let body = fetch_channel_manifest_value(tag, force).await?;
    let manifest: ProductChannelManifest = serde_json::from_value(body)
        .map_err(|e| format!("Channel '{tag}': invalid {MANIFEST_ASSET}: {e}"))?;
    manifest.validate(tag)?;
    Ok(manifest)
}

pub async fn fetch_engine_manifest(force: bool) -> Result<EngineChannelManifest, String> {
    let body = fetch_channel_manifest_value(TAG_ENGINES, force).await?;
    let manifest: EngineChannelManifest = serde_json::from_value(body)
        .map_err(|e| format!("Channel '{TAG_ENGINES}': invalid {MANIFEST_ASSET}: {e}"))?;
    manifest.validate(TAG_ENGINES)?;
    Ok(manifest)
}

fn cached_entry_if_verified(entry: &GitHubCacheEntry, require_sig: bool) -> Option<serde_json::Value> {
    if !require_sig {
        return Some(entry.body.clone());
    }
    let raw = entry.raw_body.as_deref()?;
    let sig = entry.raw_sig.as_deref()?;
    crate::release_channels::verify_manifest_signature(raw.as_bytes(), sig.as_bytes()).ok()?;
    serde_json::from_str(raw).ok()
}

/// Fetch a release-asset JSON. Deliberately unauthenticated: release downloads redirect to a
/// signed object URL, and an Authorization header there is rejected. Disk-cached + single-flight
/// + failure cooldown; `force` bypasses the TTL (with a short dedup window).
async fn fetch_asset_json(
    url: &str,
    sig_url: Option<&str>,
    force: bool,
) -> Result<serde_json::Value, String> {
    let require_sig = sig_url.is_some();
    if !force {
        if let Some(entry) = read_github_cache(url) {
            if cache_age(&entry) < CHANNEL_MANIFEST_TTL {
                if let Some(body) = cached_entry_if_verified(&entry, require_sig) {
                    return Ok(body);
                }
            }
        }
    }
    {
        let g = GATEWAY_MEM.lock();
        if let Some((at, body)) = g.recent.get(url) {
            if at.elapsed() < FORCE_DEDUP_WINDOW {
                return Ok(body.clone());
            }
        }
    }
    let lock = {
        let mut g = GATEWAY_MEM.lock();
        g.locks
            .entry(url.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    };
    let _guard = lock.lock().await;

    if !force {
        if let Some(entry) = read_github_cache(url) {
            if cache_age(&entry) < CHANNEL_MANIFEST_TTL {
                if let Some(body) = cached_entry_if_verified(&entry, require_sig) {
                    return Ok(body);
                }
            }
        }
    }
    if let Some((at, body)) = GATEWAY_MEM.lock().recent.get(url) {
        if at.elapsed() < FORCE_DEDUP_WINDOW {
            return Ok(body.clone());
        }
    }
    {
        let g = GATEWAY_MEM.lock();
        if let Some((at, cooldown, msg)) = g.failures.get(url) {
            if at.elapsed() < *cooldown {
                if let Some(e) = read_github_cache(url) {
                    if let Some(body) = cached_entry_if_verified(&e, require_sig) {
                        return Ok(body);
                    }
                }
                return Err(format!("{msg} (retry later)"));
            }
        }
    }

    let prior = read_github_cache(url);
    let prior_verified = prior
        .as_ref()
        .and_then(|e| cached_entry_if_verified(e, require_sig));
    let mut req = GITHUB_CLIENT.get(url).header("User-Agent", "Blackwell-Ops");
    if prior_verified.is_some() {
        if let Some(tag) = prior.as_ref().and_then(|e| e.etag.as_deref()) {
            req = req.header("If-None-Match", tag);
        }
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let msg = format!("Failed to download {url}: {e}");
            GATEWAY_MEM
                .lock()
                .failures
                .insert(url.to_string(), (Instant::now(), FAILURE_BACKOFF, msg.clone()));
            if let Some(body) = prior_verified {
                return Ok(body);
            }
            return Err(msg);
        }
    };
    let status = resp.status();
    if status.as_u16() == 304 {
        if let (Some(mut entry), Some(body)) = (prior.clone(), prior_verified.clone()) {
            entry.fetched_at = now_unix_secs();
            write_github_cache(url, &entry);
            let mut g = GATEWAY_MEM.lock();
            g.failures.remove(url);
            g.recent.insert(url.to_string(), (Instant::now(), body.clone()));
            return Ok(body);
        }
    }
    if !status.is_success() {
        let msg = format!("Download returned {status} for {url}");
        GATEWAY_MEM
            .lock()
            .failures
            .insert(url.to_string(), (Instant::now(), FAILURE_BACKOFF, msg.clone()));
        if let Some(body) = prior_verified {
            return Ok(body);
        }
        return Err(msg);
    }
    let new_etag = resp
        .headers()
        .get("ETag")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let raw_bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Failed to read {url}: {e}"))?;

    let raw_sig_text = if let Some(s_url) = sig_url {
        let sig_resp = GITHUB_CLIENT
            .get(s_url)
            .header("User-Agent", "Blackwell-Ops")
            .send()
            .await
            .map_err(|e| format!("Failed to download {s_url}: {e}"))?;
        if !sig_resp.status().is_success() {
            return Err(format!(
                "Manifest signature missing or unreadable ({}) at {s_url}",
                sig_resp.status()
            ));
        }
        let sig_bytes = sig_resp
            .bytes()
            .await
            .map_err(|e| format!("Failed to read {s_url}: {e}"))?;
        crate::release_channels::verify_manifest_signature(&raw_bytes, &sig_bytes)?;
        Some(
            String::from_utf8(sig_bytes.to_vec())
                .map_err(|e| format!("Invalid UTF-8 in {s_url}: {e}"))?,
        )
    } else {
        None
    };

    let raw_body_text = if require_sig {
        Some(
            String::from_utf8(raw_bytes.to_vec())
                .map_err(|e| format!("Invalid UTF-8 in {url}: {e}"))?,
        )
    } else {
        None
    };

    let body: serde_json::Value = serde_json::from_slice(&raw_bytes)
        .map_err(|e| format!("Failed to parse {url}: {e}"))?;
    write_github_cache(
        url,
        &GitHubCacheEntry {
            fetched_at: now_unix_secs(),
            etag: new_etag,
            body: body.clone(),
            raw_body: raw_body_text,
            raw_sig: raw_sig_text,
        },
    );
    {
        let mut g = GATEWAY_MEM.lock();
        g.failures.remove(url);
        g.recent.insert(url.to_string(), (Instant::now(), body.clone()));
    }
    Ok(body)
}

/// Latest published release notes for a provider's upstream repo (FOUNDRY changelog).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoReleaseNotes {
    pub repo: String,
    pub tag: String,
    pub name: String,
    pub html_url: String,
    pub body: String,
    pub published_at: String,
}

/// Latest release (tag/name/Markdown body/html_url) for an arbitrary GitHub repo.
/// Shares the cached api.github.com gateway; no token is required for public repos.
pub async fn fetch_repo_latest_release(repo: &str) -> Result<RepoReleaseNotes, String> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let body = github_get_json_cached(&url, LATEST_TAG_CACHE_TTL, false).await?;
    let tag = body
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("No tag_name in latest release for {repo}"))?
        .to_string();
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&tag)
        .to_string();
    let html_url = body
        .get("html_url")
        .and_then(|v| v.as_str())
        .map(String::from)
        .unwrap_or_else(|| format!("https://github.com/{repo}/releases"));
    let release_body = body
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let published_at = body
        .get("published_at")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    Ok(RepoReleaseNotes {
        repo: repo.to_string(),
        tag,
        name,
        html_url,
        body: release_body,
        published_at,
    })
}

/// Single commit entry for the FOUNDRY per-commit changelog.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoCommitEntry {
    pub sha: String,
    pub short_sha: String,
    pub subject: String,
    /// Commit description up to (and excluding) any `Requirements` section.
    pub body: String,
    pub author: String,
    pub date: String,
    pub html_url: String,
}

/// Per-commit changelog for a provider's upstream repo: every commit in `base..head`
/// (newest first, capped) or the single `head_commit` when up to date.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoCommitChangelog {
    pub repo: String,
    pub base_commit: Option<String>,
    pub head_commit: String,
    pub total_commits: usize,
    pub compare_url: String,
    pub commits: Vec<RepoCommitEntry>,
}

fn is_requirements_heading(line: &str, next_line: Option<&str>) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Markdown ATX heading: `# Requirements`, `## Requirements`, etc.
    let stripped_hashes = trimmed.trim_start_matches('#');
    if stripped_hashes.len() < trimmed.len()
        && stripped_hashes.starts_with(char::is_whitespace)
    {
        let label = stripped_hashes.trim().trim_end_matches('#').trim().trim_end_matches(':').trim();
        if label.eq_ignore_ascii_case("requirements") {
            return true;
        }
    }
    // Bold or plain label: `**Requirements**`, `**Requirements:**`, `Requirements:`
    let unbolded = trimmed.trim_matches('*').trim_matches('_').trim();
    if unbolded.eq_ignore_ascii_case("requirements:") {
        return true;
    }
    if (trimmed.starts_with("**") && trimmed.ends_with("**"))
        && unbolded.trim_end_matches(':').trim().eq_ignore_ascii_case("requirements")
    {
        return true;
    }
    // Setext heading: `Requirements` underlined with `---` or `===`
    if trimmed.trim_end_matches(':').trim().eq_ignore_ascii_case("requirements") {
        if let Some(next) = next_line {
            let n = next.trim();
            if n.len() >= 2 && (n.chars().all(|c| c == '-') || n.chars().all(|c| c == '=')) {
                return true;
            }
        }
    }
    false
}

/// Split a git commit message into `(subject, body)` and cut `body` before any
/// `Requirements` section (the llama.cpp PR checklist boilerplate).
pub fn split_and_trim_commit_message(raw: &str) -> (String, String) {
    let lines: Vec<&str> = raw.lines().collect();
    let Some(first_idx) = lines.iter().position(|l| !l.trim().is_empty()) else {
        return (String::new(), String::new());
    };
    let subject = lines[first_idx].trim().to_string();
    let rest = &lines[first_idx + 1..];

    let mut kept: Vec<&str> = Vec::with_capacity(rest.len());
    for (i, line) in rest.iter().enumerate() {
        let next = rest.get(i + 1).copied();
        if is_requirements_heading(line, next) {
            break;
        }
        kept.push(*line);
    }

    // Trim leading/trailing blank lines.
    while kept.first().map(|l| l.trim().is_empty()).unwrap_or(false) {
        kept.remove(0);
    }
    while kept.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        kept.pop();
    }

    (subject, kept.join("\n"))
}

fn parse_commit_entry(repo: &str, item: &serde_json::Value) -> RepoCommitEntry {
    let sha = item
        .get("sha")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let short_sha: String = sha.chars().take(8).collect();
    let commit = item.get("commit");
    let raw_msg = commit
        .and_then(|c| c.get("message"))
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let (subject, body) = split_and_trim_commit_message(raw_msg);
    let author = item
        .get("author")
        .and_then(|a| a.get("login"))
        .and_then(|v| v.as_str())
        .or_else(|| {
            commit
                .and_then(|c| c.get("author"))
                .and_then(|a| a.get("name"))
                .and_then(|v| v.as_str())
        })
        .unwrap_or_default()
        .to_string();
    let date = commit
        .and_then(|c| c.get("committer"))
        .and_then(|a| a.get("date"))
        .and_then(|v| v.as_str())
        .or_else(|| {
            commit
                .and_then(|c| c.get("author"))
                .and_then(|a| a.get("date"))
                .and_then(|v| v.as_str())
        })
        .unwrap_or_default()
        .to_string();
    let html_url = item
        .get("html_url")
        .and_then(|v| v.as_str())
        .map(String::from)
        .unwrap_or_else(|| format!("https://github.com/{repo}/commit/{sha}"));

    RepoCommitEntry {
        sha,
        short_sha,
        subject,
        body,
        author,
        date,
        html_url,
    }
}

/// Fetch every commit between `base_commit` and `head_commit` (newest first, capped at 30)
/// via a single cached GitHub compare call, or the single `head_commit` when up to date.
pub async fn fetch_repo_commit_changelog(
    repo: &str,
    base_commit: Option<&str>,
    head_commit: &str,
) -> Result<RepoCommitChangelog, String> {
    const MAX_COMMITS: usize = 30;
    let head = head_commit.trim();
    if head.is_empty() {
        return Err("No commit hash available yet.".to_string());
    }
    let base = base_commit.map(str::trim).filter(|s| !s.is_empty());

    let same_commit = base
        .map(|b| {
            b.eq_ignore_ascii_case(head)
                || head.to_ascii_lowercase().starts_with(&b.to_ascii_lowercase())
                || b.to_ascii_lowercase().starts_with(&head.to_ascii_lowercase())
        })
        .unwrap_or(false);

    if let Some(b) = base.filter(|_| !same_commit) {
        let url = format!("https://api.github.com/repos/{repo}/compare/{b}...{head}");
        if let Ok(val) = github_get_json_cached(&url, COMMIT_LOG_CACHE_TTL, false).await {
            if let Some(arr) = val.get("commits").and_then(|v| v.as_array()) {
                if !arr.is_empty() {
                    let total_commits = val
                        .get("total_commits")
                        .and_then(|v| v.as_u64())
                        .map(|n| n as usize)
                        .unwrap_or(arr.len());
                    let commits: Vec<RepoCommitEntry> = arr
                        .iter()
                        .rev()
                        .take(MAX_COMMITS)
                        .map(|item| parse_commit_entry(repo, item))
                        .collect();
                    let compare_url = val
                        .get("html_url")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                        .unwrap_or_else(|| format!("https://github.com/{repo}/compare/{b}...{head}"));
                    return Ok(RepoCommitChangelog {
                        repo: repo.to_string(),
                        base_commit: Some(b.to_string()),
                        head_commit: head.to_string(),
                        total_commits,
                        compare_url,
                        commits,
                    });
                }
            }
        }
    }

    let url = format!("https://api.github.com/repos/{repo}/commits/{head}");
    let val = github_get_json_cached(&url, COMMIT_LOG_CACHE_TTL, false).await?;
    let entry = parse_commit_entry(repo, &val);
    let compare_url = entry.html_url.clone();
    let resolved_head = if entry.sha.is_empty() {
        head.to_string()
    } else {
        entry.sha.clone()
    };
    Ok(RepoCommitChangelog {
        repo: repo.to_string(),
        base_commit: None,
        head_commit: resolved_head,
        total_commits: 1,
        compare_url,
        commits: vec![entry],
    })
}

/// Compare dotted numeric versions (handles patch 10+).
pub fn version_gt(a: &str, b: &str) -> bool {
    let parts_a: Vec<u32> = a.split('.').filter_map(|s| s.parse().ok()).collect();
    let parts_b: Vec<u32> = b.split('.').filter_map(|s| s.parse().ok()).collect();
    let max_len = std::cmp::max(parts_a.len(), parts_b.len());
    for i in 0..max_len {
        let va = *parts_a.get(i).unwrap_or(&0);
        let vb = *parts_b.get(i).unwrap_or(&0);
        if va > vb {
            return true;
        }
        if va < vb {
            return false;
        }
    }
    false
}

fn offering_text(channel: &str) -> (&'static str, &'static str) {
    match channel {
        CHANNEL_APP_ONLY => (
            "App update",
            "Portable UI + templates (~few MB) - keeps your engines",
        ),
        _ => (
            "Full install",
            "Setup: app + pre-built CUDA engines — first install or engine refresh",
        ),
    }
}

fn empty_offering(channel: &str) -> UpdateChannelOffering {
    let (label, summary) = offering_text(channel);
    UpdateChannelOffering {
        channel: channel.to_string(),
        available: false,
        version: String::new(),
        tag: String::new(),
        size_bytes: 0,
        label: label.to_string(),
        summary: summary.to_string(),
        release_notes: None,
    }
}

/// Collect markdown "What's new" notes from a channel manifest.
///
/// - When an update is available (`latest > current`), combines notes across every retained
///   version strictly newer than `current` (newest first, with `### vX.Y.Z` headers when
///   multiple releases are spanned) so users jumping several versions see the full changelog.
/// - When already up to date, keeps `latest.notes` so users can still inspect what changed
///   in their installed release.
fn collect_changelog_notes(
    manifest: &ProductChannelManifest,
    current_version: &str,
) -> Option<String> {
    let latest_notes = manifest
        .latest
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if !version_gt(&manifest.latest.version, current_version) {
        return latest_notes.map(str::to_string);
    }

    let mut entries: Vec<(&str, &str)> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    if let Some(n) = latest_notes {
        entries.push((manifest.latest.version.as_str(), n));
        seen.push(manifest.latest.version.as_str());
    }
    for rel in &manifest.releases {
        if seen.contains(&rel.version.as_str()) {
            continue;
        }
        if !version_gt(&rel.version, current_version) {
            continue;
        }
        if let Some(n) = rel.notes.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            entries.push((rel.version.as_str(), n));
            seen.push(rel.version.as_str());
        }
    }

    match entries.len() {
        0 => None,
        1 => Some(entries[0].1.to_string()),
        _ => Some(
            entries
                .into_iter()
                .map(|(v, n)| format!("### v{v}\n{n}"))
                .collect::<Vec<_>>()
                .join("\n\n"),
        ),
    }
}

/// Build an offering from a channel manifest. Only a strictly newer version is marked
/// `available: true`; up-to-date manifests still carry `version` and `release_notes` so the
/// UI can show "What's new" for the current release.
fn offering_from_manifest(
    channel: &str,
    tag: &str,
    manifest: &ProductChannelManifest,
    current_version: &str,
) -> UpdateChannelOffering {
    let latest = &manifest.latest;
    let available = version_gt(&latest.version, current_version);
    let (label, summary) = offering_text(channel);
    UpdateChannelOffering {
        channel: channel.to_string(),
        available,
        version: latest.version.clone(),
        tag: tag.to_string(),
        size_bytes: latest.size_bytes,
        label: label.to_string(),
        summary: summary.to_string(),
        release_notes: collect_changelog_notes(manifest, current_version),
    }
}

/// Read the `app` and `full` manifests and build the two update offerings.
pub async fn fetch_update_offerings(current_version: &str) -> Result<UpdateOfferings, String> {
    fetch_update_offerings_ex(current_version, false).await
}

pub async fn fetch_update_offerings_ex(
    current_version: &str,
    force: bool,
) -> Result<UpdateOfferings, String> {
    let app_manifest = fetch_product_manifest(TAG_APP, force).await;
    let full_manifest = fetch_product_manifest(TAG_FULL, force).await;
    if let (Err(app_err), Err(_)) = (&app_manifest, &full_manifest) {
        return Err(app_err.clone());
    }

    let app_only = match &app_manifest {
        Ok(m) => offering_from_manifest(CHANNEL_APP_ONLY, TAG_APP, m, current_version),
        Err(e) => {
            log::warn!("[app-update] app channel unavailable: {e}");
            empty_offering(CHANNEL_APP_ONLY)
        }
    };
    let full_bundle = match &full_manifest {
        Ok(m) => offering_from_manifest(CHANNEL_FULL_BUNDLE, TAG_FULL, m, current_version),
        Err(e) => {
            log::warn!("[app-update] full channel unavailable: {e}");
            empty_offering(CHANNEL_FULL_BUNDLE)
        }
    };

    let recommended = if app_only.available {
        CHANNEL_APP_ONLY.to_string()
    } else if full_bundle.available {
        CHANNEL_FULL_BUNDLE.to_string()
    } else {
        "none".to_string()
    };

    let any_available = app_only.available || full_bundle.available;
    Ok(UpdateOfferings {
        current_version: current_version.to_string(),
        engines_available: crate::profile_binaries::launch_engines_available(),
        app_only,
        full_bundle,
        recommended,
        any_available,
    })
}

fn channel_tag_for(channel: &str) -> Result<&'static str, String> {
    match channel {
        CHANNEL_APP_ONLY => Ok(TAG_APP),
        CHANNEL_FULL_BUNDLE => Ok(TAG_FULL),
        other => Err(format!("Unknown update channel: {other}")),
    }
}

/// Resolve the installer named by a channel manifest to a download URL + pinned digest.
pub async fn resolve_installer_asset_for_version(
    channel: &str,
    _current_version: &str,
) -> Result<ResolvedAsset, String> {
    let tag = channel_tag_for(channel)?;
    let manifest = fetch_product_manifest(tag, false).await?;
    let latest = &manifest.latest;

    Ok(ResolvedAsset {
        download_url: channel_asset_url(tag, &latest.asset),
        name: latest.asset.clone(),
        release_tag: tag.to_string(),
        size: latest.size_bytes,
        digest: Some(latest.sha256.clone()),
        version: Some(latest.version.clone()),
    })
}

/// Resolve an engine pack.
///
/// The `engines` channel manifest is authoritative: an engine can be published at any time,
/// independent of an app build. The embedded `engines.json` is the build-time record and the
/// **offline/repair fallback** — if the channel cannot be read, the pack this build pins by
/// name and digest is still installable.
pub async fn resolve_provider_pack_asset(
    provider_id: &str,
    profile: &str,
) -> Result<ResolvedAsset, String> {
    if let Ok(manifest) = fetch_engine_manifest(false).await {
        let entry = manifest.entry(provider_id, profile).ok_or_else(|| {
            format!(
                "Engine {provider_id}/{profile} is not published on the '{TAG_ENGINES}' channel."
            )
        })?;
        if let Some(def) = crate::engine_packs::engine_pack(provider_id, profile) {
            if def.asset != entry.asset {
                log::info!(
                    "[engine-pack] {provider_id}/{profile}: channel has {} (build {}), \
                     build-time record has {} — using the channel",
                    entry.asset,
                    entry.build,
                    def.asset
                );
            }
        }
        return Ok(ResolvedAsset {
            download_url: channel_asset_url(TAG_ENGINES, &entry.asset),
            name: entry.asset.clone(),
            release_tag: TAG_ENGINES.to_string(),
            size: entry.size_bytes,
            digest: Some(entry.sha256.clone()),
            version: Some(entry.build.clone()),
        });
    }

    // Offline / repair fallback: the digests compiled into this build.
    let def = crate::engine_packs::engine_pack(provider_id, profile).ok_or_else(|| {
        format!(
            "Engine {provider_id}/{profile}: the '{TAG_ENGINES}' channel is unavailable and this \
             build pins no pack for it."
        )
    })?;
    log::info!(
        "[engine-pack] fallback to build-time pin {} ({}) for {provider_id}/{profile}",
        def.asset,
        def.label
    );

    Ok(ResolvedAsset {
        download_url: channel_asset_url(TAG_ENGINES, &def.asset),
        name: def.asset.clone(),
        release_tag: TAG_ENGINES.to_string(),
        size: def.size_bytes,
        digest: Some(def.sha256.clone()),
        version: Some(def.build.clone()),
    })
}

/// Directory for cached app update downloads (resume-capable via download manager).
pub fn app_update_cache_dir() -> PathBuf {
    crate::config::cache_dir().join("app-updates")
}

pub fn provider_pack_cache_dir() -> PathBuf {
    crate::config::cache_dir().join("provider-packs")
}

/// Launch a downloaded Full Bundle NSIS installer for silent in-place upgrade.
///
/// Must NOT spawn the Setup while this process still holds `blackwell-ops.exe` open.
/// Tauri's CheckIfAppIsRunning kills/aborts under `/S` when the app is live, which is
/// exactly the race `schedule_app_exit(3)` used to create: download finishes, installer
/// starts, app still running → silent Abort → user sees "downloaded, never installed".
///
/// Pattern matches App `.7z` apply: write a helper that waits for our PID, then runs
/// Setup with `/S /UPDATE /R` and **`/D=<app_root>` last** (NSIS requires `/D=` last and
/// unquoted so paths with spaces like `Blackwell OPS portable` still work). Without `/D=`,
/// a pure portable tree with no registry entry installs to the default folder and the
/// folder the user is actually running never changes.
pub fn launch_nsis_installer(installer_path: &Path, app_handle: &tauri::AppHandle) -> Result<(), String> {
    if !installer_path.is_file() {
        return Err(format!(
            "NSIS installer not found: {}",
            installer_path.display()
        ));
    }

    let app_root = crate::config::app_root_dir();
    let pid = std::process::id();
    let cache = app_update_cache_dir();
    std::fs::create_dir_all(&cache)
        .map_err(|e| format!("Failed to create app update cache: {e}"))?;
    let helper = cache.join("apply-full-update.cmd");
    let log_path = cache.join("apply-full-update.log");

    // NSIS: /D= must be the last argument and must NOT be quoted.
    // Quote SETUP/LOG/paths that are not /D=.
    let helper_body = format!(
        "@echo off\r\n\
setlocal EnableExtensions\r\n\
set \"PID={pid}\"\r\n\
set \"SETUP={setup}\"\r\n\
set \"LOG={log}\"\r\n\
set \"DEST={dest}\"\r\n\
>>\"%LOG%\" echo [%DATE% %TIME%] Full NSIS helper start\r\n\
>>\"%LOG%\" echo [%DATE% %TIME%] waiting for app PID %PID%\r\n\
:waitloop\r\n\
tasklist /FI \"PID eq %PID%\" 2>NUL | find \"%PID%\" >NUL\r\n\
if not errorlevel 1 (\r\n\
  timeout /t 1 /nobreak >NUL\r\n\
  goto waitloop\r\n\
)\r\n\
timeout /t 1 /nobreak >NUL\r\n\
if not exist \"%SETUP%\" (\r\n\
  >>\"%LOG%\" echo [%DATE% %TIME%] ERROR setup missing: %SETUP%\r\n\
  exit /b 2\r\n\
)\r\n\
>>\"%LOG%\" echo [%DATE% %TIME%] launching NSIS /S /UPDATE /R /D=%DEST%\r\n\
rem /D= MUST be last and unquoted (NSIS parser). Spaces in DEST are intentional.\r\n\
rem Do not use `start` — it re-parses args and breaks /D= paths with spaces.\r\n\
\"%SETUP%\" /S /UPDATE /R /D=%DEST%\r\n\
set \"EC=%ERRORLEVEL%\"\r\n\
>>\"%LOG%\" echo [%DATE% %TIME%] NSIS exit code %EC%\r\n\
if not \"%EC%\"==\"0\" exit /b %EC%\r\n\
>>\"%LOG%\" echo [%DATE% %TIME%] done\r\n\
endlocal\r\n\
exit /b 0\r\n",
        pid = pid,
        setup = installer_path.display(),
        log = log_path.display(),
        dest = app_root.display(),
    );
    std::fs::write(&helper, helper_body)
        .map_err(|e| format!("Failed to write Full install helper: {e}"))?;

    log::info!(
        "[app-update] Scheduling Full NSIS after exit via {} → {} (log: {})",
        helper.display(),
        installer_path.display(),
        log_path.display()
    );
    spawn_silent_cmd_script(&helper)?;
    schedule_app_exit(app_handle, 1);
    Ok(())
}

/// Exit after delay — always tears down engines first (`AppHandle::exit` skips CloseRequested).
fn schedule_app_exit(app_handle: &tauri::AppHandle, delay_secs: u64) {
    use crate::output_console::{
        emit_blackwell_output_console_debug_line, emit_blackwell_output_console_engines_line,
        BlackwellOutputConsoleLineStyle,
    };

    let app_handle_clone = app_handle.clone();
    tauri::async_runtime::spawn(async move {
        let msg = format!(
            "[app-update] Exit scheduled in {delay_secs}s — tearing down engines first (no bare exit)"
        );
        log::info!("{msg}");
        emit_blackwell_output_console_engines_line(
            &msg,
            BlackwellOutputConsoleLineStyle::Highlight,
        );
        emit_blackwell_output_console_debug_line(&msg);

        // Kill engines immediately so VRAM/ports free while UI shows "restarting…".
        // Job object is the safety net if exit races ahead of taskkill.
        crate::engine::teardown_all_for_app_exit(&app_handle_clone).await;
        if delay_secs > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(delay_secs)).await;
        }
        log::info!("[app-update] Closing app for update apply");
        crate::session_log::append_session_line("[app-update] finish_process_exit after teardown");
        crate::app_lifecycle::finish_process_exit(&app_handle_clone).await;
    });
}

/// Replace `app_root/foundry/patches` from a staged App update payload.
///
/// Full replace, never a merge: a vendor patch that was renamed or retired upstream must
/// not survive in the install, or Foundry keeps applying a stale diff against a moved tree
/// (and an empty patch set builds *unpatched* silently — SSE fusion then falls back to
/// polling). Returns the number of `*.patch` files installed; `0` means the archive carried
/// none, and the existing directory is left untouched.
fn install_foundry_patches_from_payload(payload: &Path, app_root: &Path) -> Result<usize, String> {
    let staged = payload.join("foundry").join("patches");
    if !staged.is_dir() {
        return Ok(0);
    }

    let mut patches = 0usize;
    for entry in std::fs::read_dir(&staged)
        .map_err(|e| format!("read staged foundry patches {}: {e}", staged.display()))?
    {
        let entry = entry.map_err(|e| format!("staged foundry patch entry: {e}"))?;
        if entry.path().extension().and_then(|x| x.to_str()) == Some("patch") {
            patches += 1;
        }
    }
    if patches == 0 {
        return Ok(0);
    }

    let dest = app_root.join("foundry").join("patches");
    if dest.exists() {
        std::fs::remove_dir_all(&dest).map_err(|e| {
            format!(
                "Failed to clear {} before foundry patch update: {e}",
                dest.display()
            )
        })?;
    }
    copy_dir_recursive(&staged, &dest)?;
    Ok(patches)
}

/// Apply lean App `.7z`: extract to staging, merge templates + bin, schedule exe swap + relaunch.
pub fn apply_app_update_archive(
    archive_path: &Path,
    app_handle: &tauri::AppHandle,
) -> Result<(), String> {
    let app_root = crate::config::app_root_dir();
    let stage = app_update_cache_dir().join("stage");
    if stage.exists() {
        std::fs::remove_dir_all(&stage)
            .map_err(|e| format!("Failed to clear app update stage: {e}"))?;
    }
    std::fs::create_dir_all(&stage)
        .map_err(|e| format!("Failed to create app update stage: {e}"))?;

    log::info!(
        "[app-update] Extracting {} -> {}",
        archive_path.display(),
        stage.display()
    );
    crate::archive_util::extract_7z_archive(archive_path, &stage)?;

    // Accept app/ prefix or flat layout
    let payload = if stage.join("app").is_dir() {
        stage.join("app")
    } else {
        stage.clone()
    };

    let new_exe = payload.join("blackwell-ops.exe");
    if !new_exe.is_file() {
        return Err(
            "App update archive missing blackwell-ops.exe (expected under app/ or archive root)"
                .into(),
        );
    }

    // Plugin metadata ships at app/runtime-catalog/ (same tree as engine overlays).
    let catalog_src = payload.join("runtime-catalog");
    if catalog_src.join("plugins.json").is_file() {
        let catalog_dst = app_root.join("runtime-catalog");
        crate::archive_util::copy_dir_merge(&catalog_src, &catalog_dst)?;
        log::info!(
            "[app-update] Merged plugin catalog -> {}",
            catalog_dst.display()
        );
    } else {
        log::warn!(
            "[app-update] App archive has no runtime-catalog/plugins.json — engine catalog may be stale"
        );
    }

    let staged_runtime = payload.join("runtime");
    if staged_runtime.is_dir() {
        // Merge core factory templates only — never touch engine profile dirs or optional plugin configs
        for provider_entry in std::fs::read_dir(&staged_runtime)
            .map_err(|e| format!("Failed to read staged runtime: {e}"))?
        {
            let provider_entry = provider_entry.map_err(|e| format!("runtime entry: {e}"))?;
            if !provider_entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let config_src = provider_entry.path().join("config");
            if !config_src.is_dir() {
                continue;
            }
            let config_dst = app_root
                .join("runtime")
                .join(provider_entry.file_name())
                .join("config");
            crate::archive_util::copy_dir_merge(&config_src, &config_dst)?;
            log::info!(
                "[app-update] Merged templates -> {}",
                config_dst.display()
            );
        }
    }

    // Ensure bin/ helpers (7z, gsudo, rg) are available next to the app.
    // Skip identical or in-use binaries (e.g. gsudo.exe locked by an elevated Codex session)
    // so an active helper never blocks an App update.
    let staged_bin = payload.join("bin");
    if staged_bin.is_dir() {
        let bin_dst = app_root.join("bin");
        merge_bin_helpers(&staged_bin, &bin_dst)?;
        log::info!("[app-update] Merged bin/ helpers");
    }

    // Foundry vendor patches. The App archive carries the product patch set (the same
    // files NSIS stages as a resource), but an app-only update never reached app-root
    // patches otherwise: they stayed frozen at installer vintage, so a rebased/renamed
    // patch never shipped and Foundry kept applying the stale one. Replace wholesale.
    match install_foundry_patches_from_payload(&payload, &app_root) {
        Ok(0) => log::warn!(
            "[app-update] App archive has no foundry/patches/*.patch — installed vendor patches left untouched"
        ),
        Ok(n) => log::info!("[app-update] Replaced foundry/patches ({n} vendor patch(es))"),
        Err(e) => return Err(e),
    }

    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Failed to resolve current exe: {e}"))?;
    let pid = std::process::id();
    let cache = app_update_cache_dir();
    let helper = cache.join("apply-app-update.cmd");
    let log_path = cache.join("apply-app-update.log");
    // Silent helper: no console UI. Progress goes only to the log file.
    let helper_body = format!(
        "@echo off\r\n\
chcp 65001 >nul\r\n\
setlocal\r\n\
set \"PID={pid}\"\r\n\
set \"NEW_EXE={new_exe}\"\r\n\
set \"DEST_EXE={dest_exe}\"\r\n\
set \"LOG={log_path}\"\r\n\
>>\"%LOG%\" echo [%DATE% %TIME%] waiting for PID %PID%\r\n\
:waitloop\r\n\
tasklist /FI \"PID eq %PID%\" 2>NUL | find \"%PID%\" >NUL\r\n\
if not errorlevel 1 (\r\n\
  timeout /t 1 /nobreak >NUL\r\n\
  goto waitloop\r\n\
)\r\n\
timeout /t 1 /nobreak >NUL\r\n\
>>\"%LOG%\" echo [%DATE% %TIME%] replacing executable\r\n\
set \"COPY_ATTEMPTS=0\"\r\n\
:copyloop\r\n\
copy /Y \"%NEW_EXE%\" \"%DEST_EXE%\" >NUL\r\n\
if not errorlevel 1 goto copyok\r\n\
set /a COPY_ATTEMPTS+=1\r\n\
if %COPY_ATTEMPTS% GEQ 10 (\r\n\
  >>\"%LOG%\" echo [%DATE% %TIME%] copy failed after 10 attempts\r\n\
  exit /b 1\r\n\
)\r\n\
timeout /t 1 /nobreak >NUL\r\n\
goto copyloop\r\n\
:copyok\r\n\
>>\"%LOG%\" echo [%DATE% %TIME%] relaunching\r\n\
start \"\" \"%DEST_EXE%\"\r\n\
>>\"%LOG%\" echo [%DATE% %TIME%] done\r\n\
endlocal\r\n",
        pid = pid,
        new_exe = new_exe.display(),
        dest_exe = current_exe.display(),
        log_path = log_path.display(),
    );
    std::fs::write(&helper, helper_body)
        .map_err(|e| format!("Failed to write update helper: {e}"))?;

    log::info!(
        "[app-update] Scheduling silent exe swap via {} (log: {})",
        helper.display(),
        log_path.display()
    );
    spawn_silent_cmd_script(&helper)?;

    schedule_app_exit(app_handle, 1);
    Ok(())
}

/// Run a `.cmd`/`.bat` with no console window (CREATE_NO_WINDOW).
/// Space-safe: app install dirs may contain spaces (`Blackwell OPS portable`, etc.).
fn spawn_silent_cmd_script(script: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut cmd = std::process::Command::new(crate::sidecar_elevate::system_cmd_exe());
    crate::sidecar_elevate::apply_cmd_script_raw_arg(&mut cmd, script);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to start update helper: {e}"))?;
    Ok(())
}

/// Extract provider pack.
///
/// - **Plugins** → `runtime/{id}/{profile}/` (only install path)
/// - **Core (ggml-master)** → `runtime-catalog/{id}/{profile}/` so NSIS `runtime/` is not clobbered
///
/// Factory config from the pack still merges into `runtime/{id}/config/` when present.
pub fn apply_provider_pack_archive(
    archive_path: &Path,
    provider_id: &str,
    profile: &str,
) -> Result<PathBuf, String> {
    let app_root = crate::config::app_root_dir();
    let core = is_core_engine_provider(provider_id);

    if core {
        // Extract to temp so we never overwrite NSIS runtime/ggml-master/.
        let stage = app_root
            .join("tmp")
            .join(format!("catalog-pack-{provider_id}-{profile}"));
        if stage.exists() {
            let _ = std::fs::remove_dir_all(&stage);
        }
        std::fs::create_dir_all(&stage)
            .map_err(|e| format!("create catalog stage {}: {e}", stage.display()))?;

        log::info!(
            "[provider-pack] Extracting CORE pack {} → stage {} (overlay runtime-catalog/)",
            archive_path.display(),
            stage.display()
        );
        crate::archive_util::extract_7z_archive(archive_path, &stage)?;

        let staged_profile = stage
            .join("runtime")
            .join(provider_id)
            .join(profile);
        if !staged_profile.is_dir() {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(format!(
                "CORE pack missing runtime/{provider_id}/{profile}/ inside archive"
            ));
        }

        let dest_profile = app_root
            .join("runtime-catalog")
            .join(provider_id)
            .join(profile);
        if dest_profile.exists() {
            std::fs::remove_dir_all(&dest_profile).map_err(|e| {
                format!("clear previous catalog {}: {e}", dest_profile.display())
            })?;
        }
        std::fs::create_dir_all(dest_profile.parent().unwrap_or(Path::new(".")))
            .map_err(|e| format!("create runtime-catalog parent: {e}"))?;
        copy_dir_recursive(&staged_profile, &dest_profile)?;

        // Optional factory config — merge into live runtime/{id}/config (do not remove NSIS templates).
        let staged_config = stage.join("runtime").join(provider_id).join("config");
        if staged_config.is_dir() {
            let dest_config = app_root.join("runtime").join(provider_id).join("config");
            let _ = crate::archive_util::copy_dir_merge(&staged_config, &dest_config);
        }

        let _ = std::fs::remove_dir_all(&stage);

        let server = dest_profile.join("llama-server.exe");
        if !server.is_file() {
            return Err(format!(
                "CORE catalog pack applied but llama-server.exe missing at {}",
                server.display()
            ));
        }
        log::info!(
            "[provider-pack] CORE catalog overlay ready: {}",
            server.display()
        );
        return Ok(server);
    }

    // Plugins: extract into app root (runtime/{id}/{profile}/).
    log::info!(
        "[provider-pack] Extracting PLUGIN pack {} for {}/{} into {}",
        archive_path.display(),
        provider_id,
        profile,
        app_root.display()
    );
    crate::archive_util::extract_7z_archive(archive_path, &app_root)?;

    let server = app_root
        .join("runtime")
        .join(provider_id)
        .join(profile)
        .join("llama-server.exe");
    if !server.is_file() {
        return Err(format!(
            "Provider pack applied but llama-server.exe missing at {}",
            server.display()
        ));
    }
    Ok(server)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("create {}: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("read {}: {e}", src.display()))? {
        let entry = entry.map_err(|e| format!("dir entry: {e}"))?;
        let ty = entry
            .file_type()
            .map_err(|e| format!("file_type: {e}"))?;
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &to)?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), &to).map_err(|e| {
                format!("copy {} → {}: {e}", entry.path().display(), to.display())
            })?;
        }
    }
    Ok(())
}

/// Copy `bin/` helper files from a staged app update into `{app_root}/bin/`.
/// Skips files that already exist with the same size, and logs+skips if an existing
/// binary is locked by a running process (e.g. `gsudo.exe` during an elevated Codex session).
fn merge_bin_helpers(src_dir: &std::path::Path, dst_dir: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dst_dir)
        .map_err(|e| format!("Failed to create {}: {e}", dst_dir.display()))?;
    let entries = std::fs::read_dir(src_dir)
        .map_err(|e| format!("Failed to read {}: {e}", src_dir.display()))?;
    for entry in entries.flatten() {
        let src = entry.path();
        let dst = dst_dir.join(entry.file_name());
        if src.is_dir() {
            merge_bin_helpers(&src, &dst)?;
            continue;
        }
        if let (Ok(sm), Ok(dm)) = (std::fs::metadata(&src), std::fs::metadata(&dst)) {
            if sm.len() == dm.len() {
                continue;
            }
        }
        if let Err(e) = std::fs::copy(&src, &dst) {
            if dst.is_file() && matches!(e.raw_os_error(), Some(32) | Some(5)) {
                log::warn!(
                    "[app-update] Skipped in-use helper {} ({e})",
                    dst.display()
                );
                continue;
            }
            return Err(format!(
                "Failed to copy {} -> {}: {e}",
                src.display(),
                dst.display()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_gt_is_numeric_per_part() {
        assert!(version_gt("1.1.13", "1.1.9"));
        assert!(version_gt("1.2.0", "1.1.99"));
        assert!(!version_gt("1.1.13", "1.1.13"));
        assert!(!version_gt("1.1.9", "1.1.13"));
    }

    #[test]
    fn core_engine_pack_eligible_custom_not_without_catalog() {
        assert!(is_core_engine_provider("ggml-master"));
        assert!(!is_core_engine_provider("ds4"));
        assert!(!is_core_engine_provider("my-custom-fork"));
        // Core always eligible for pack checks regardless of plugins.json.
        assert!(crate::binary_update::is_pack_update_eligible("ggml-master"));
        // Non-catalog custom must not be treated as core.
        // (Full catalog membership needs plugins.json on disk — covered by runtime path.)
    }

    #[test]
    fn offering_requires_a_strictly_newer_version() {
        let manifest: ProductChannelManifest = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1,
            "channel": "app",
            "latest": {
                "version": "1.1.13",
                "asset": "APP_UPDATE_Blackwell-Ops-v1.1.13.7z",
                "sizeBytes": 1024,
                "sha256": "c".repeat(64),
                "notes": "notes"
            },
            "releases": []
        }))
        .unwrap();

        let newer = offering_from_manifest(CHANNEL_APP_ONLY, TAG_APP, &manifest, "1.1.12");
        assert!(newer.available);
        assert_eq!(newer.version, "1.1.13");
        assert_eq!(newer.tag, TAG_APP);
        assert_eq!(newer.release_notes.as_deref(), Some("notes"));

        // Same version and a downgrade are both "no update" — the old need-engines path that
        // offered an older Full setup is gone. Up-to-date still carries latest notes for "What's new".
        let same = offering_from_manifest(CHANNEL_APP_ONLY, TAG_APP, &manifest, "1.1.13");
        assert!(!same.available);
        assert_eq!(same.version, "1.1.13");
        assert_eq!(same.release_notes.as_deref(), Some("notes"));
        assert!(!offering_from_manifest(CHANNEL_APP_ONLY, TAG_APP, &manifest, "1.2.0").available);
    }

    #[test]
    fn offering_aggregates_multi_version_changelog_across_skipped_releases() {
        let sha = "c".repeat(64);
        let manifest: ProductChannelManifest = serde_json::from_value(serde_json::json!({
            "schemaVersion": 1,
            "channel": "app",
            "latest": {
                "version": "1.1.48",
                "asset": "APP_UPDATE_Blackwell-Ops-v1.1.48.7z",
                "sizeBytes": 1024,
                "sha256": sha,
                "notes": "- Added CPU temp widget"
            },
            "releases": [
                { "version": "1.1.48", "asset": "a.7z", "sizeBytes": 1024, "sha256": sha, "notes": "- Added CPU temp widget" },
                { "version": "1.1.47", "asset": "b.7z", "sizeBytes": 1024, "sha256": sha, "notes": "- Fixed Xet retries" },
                { "version": "1.1.46", "asset": "c.7z", "sizeBytes": 1024, "sha256": sha, "notes": "- Older already-installed change" }
            ]
        }))
        .unwrap();

        let jump = offering_from_manifest(CHANNEL_APP_ONLY, TAG_APP, &manifest, "1.1.46");
        assert!(jump.available);
        let notes = jump.release_notes.expect("aggregated notes");
        assert!(notes.contains("### v1.1.48"));
        assert!(notes.contains("Added CPU temp widget"));
        assert!(notes.contains("### v1.1.47"));
        assert!(notes.contains("Fixed Xet retries"));
        assert!(!notes.contains("Older already-installed change"));
    }

    #[test]
    fn channel_asset_url_is_deterministic() {
        assert_eq!(
            channel_asset_url("full", "FULL_SETUP_Blackwell-Ops-v1.1.23.exe"),
            "https://github.com/Seen-Tomorrow/blackwell-ops/releases/download/full/FULL_SETUP_Blackwell-Ops-v1.1.23.exe"
        );
    }

    #[test]
    fn cache_file_sanitizes_url() {
        let url =
            "https://api.github.com/repos/Seen-Tomorrow/blackwell-ops/releases?per_page=40";
        let file = github_cache_file(url);
        let name = file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap()
            .to_string();
        // No path/query chars leak into the on-disk filename.
        assert!(!name.contains('/'));
        assert!(!name.contains('?'));
        assert!(!name.contains('='));
        assert!(name.starts_with("gh_"));
        // Distinct URLs (per_page) must not collide on the same cache file.
        let url2 =
            "https://api.github.com/repos/Seen-Tomorrow/blackwell-ops/releases?per_page=50";
        assert_ne!(github_cache_file(url), github_cache_file(url2));
    }

    #[test]
    fn budget_reaches_zero_at_cap() {
        // Saturating: once BUDGET_MAX_PER_HOUR calls are recorded in the window,
        // remaining reports 0 regardless of any pre-existing entries.
        for _ in 0..BUDGET_MAX_PER_HOUR {
            budget_record();
        }
        assert_eq!(budget_remaining(), 0);
    }

    #[test]
    fn cache_round_trip_persists_body_and_etag() {
        // Fixed test-only URL (never used by the app) so the on-disk file is stable
        // across runs and can be cleaned up.
        let url =
            "https://api.github.com/repos/test/blackwell-ops-test/__cache_round_trip__";
        let path = github_cache_file(url);
        let entry = GitHubCacheEntry {
            fetched_at: now_unix_secs(),
            etag: Some("\"abc123\"".into()),
            body: serde_json::json!({ "tag_name": "v9.9.9" }),
            raw_body: None,
            raw_sig: None,
        };
        write_github_cache(url, &entry);
        let read = read_github_cache(url).expect("cache entry should persist to disk");
        assert_eq!(read.etag.as_deref(), Some("\"abc123\""));
        assert_eq!(read.body["tag_name"], "v9.9.9");
        assert!(cache_age(&read) < Duration::from_secs(5));
        let _ = std::fs::remove_file(&path);
    }

    fn patch_fixture(tag: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "bw-foundry-pat-{tag}-{}-{}",
            std::process::id(),
            now_unix_secs()
        ));
        let payload = root.join("payload");
        let app = root.join("app");
        std::fs::create_dir_all(payload.join("foundry").join("patches")).unwrap();
        std::fs::create_dir_all(app.join("foundry").join("patches")).unwrap();
        (root, payload, app)
    }

    #[test]
    fn app_update_replaces_foundry_patches_wholesale() {
        let (root, payload, app) = patch_fixture("replace");
        let installed = app.join("foundry").join("patches");
        let staged = payload.join("foundry").join("patches");
        std::fs::write(installed.join("retired.patch"), "old").unwrap();
        std::fs::write(installed.join("extra.patch"), "old").unwrap();
        std::fs::write(staged.join("current.patch"), "new").unwrap();

        let n = install_foundry_patches_from_payload(&payload, &app).unwrap();

        assert_eq!(n, 1);
        // Full replace: every previously installed file must be gone, not merged over.
        assert!(!installed.join("retired.patch").exists());
        assert!(!installed.join("extra.patch").exists());
        assert_eq!(
            std::fs::read_to_string(installed.join("current.patch")).unwrap(),
            "new"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn app_update_without_patches_keeps_installed_set() {
        let (root, payload, app) = patch_fixture("none");
        let installed = app.join("foundry").join("patches");
        std::fs::write(installed.join("installed.patch"), "kept").unwrap();
        // A staged dir with no *.patch is "nothing to install", not "wipe the set".
        std::fs::write(
            payload.join("foundry").join("patches").join("readme.txt"),
            "x",
        )
        .unwrap();

        let n = install_foundry_patches_from_payload(&payload, &app).unwrap();

        assert_eq!(n, 0);
        assert_eq!(
            std::fs::read_to_string(installed.join("installed.patch")).unwrap(),
            "kept"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn commit_message_cuts_at_requirements_heading() {
        let raw = "app : set distinct PDB_NAME (#33156)\n\n## Overview\n\nFixes PDB collision.\n\n## Additional information\n\nRefs #23296\n\n## Requirements\n\n- I have read the guidelines\n";
        let (subject, body) = split_and_trim_commit_message(raw);
        assert_eq!(subject, "app : set distinct PDB_NAME (#33156)");
        assert!(body.contains("## Overview"));
        assert!(body.contains("Refs #23296"));
        assert!(!body.contains("Requirements"));
        assert!(!body.contains("guidelines"));
    }

    #[test]
    fn commit_message_without_requirements_keeps_full_body() {
        let raw = "CUDA: fix grid-stride loop (#33140)\n\nEach thread processes 2 elements.\n";
        let (subject, body) = split_and_trim_commit_message(raw);
        assert_eq!(subject, "CUDA: fix grid-stride loop (#33140)");
        assert_eq!(body, "Each thread processes 2 elements.");
    }

    #[test]
    fn commit_message_handles_setext_and_subject_only() {
        let setext = "fix: something\n\nSummary line.\n\nRequirements\n---\n- checklist\n";
        let (_, body) = split_and_trim_commit_message(setext);
        assert_eq!(body, "Summary line.");

        let (subject, empty_body) = split_and_trim_commit_message("chore: bump");
        assert_eq!(subject, "chore: bump");
        assert!(empty_body.is_empty());
    }
}