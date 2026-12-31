//! Official OSS build tool resolvers (Kitware CMake + Ninja).

use super::backend::{ArchiveKind, ResolvedArchive};
use std::path::Path;

pub const DEFAULT_CMAKE_VERSION: &str = "4.3.3";
pub const DEFAULT_CMAKE_WIN64_SHA256: &str =
    "935ade9e5e8723583c07f44c5592cea2a1c8f65c56ca7e07b34c025c880e0bd6";

pub const DEFAULT_NINJA_VERSION: &str = "v1.12.1";
pub const DEFAULT_NINJA_WIN_SHA256: &str =
    "f550fec705b6d6ff58f2db3c374c2277a37691678d6aba463adcbb129108467a";

pub const DEFAULT_SCCACHE_VERSION: &str = "v0.21.0";
pub const DEFAULT_SCCACHE_WIN_SHA256: &str =
    "1a2b19e68170ce500784a9d252c2a63eeca37fe5649bccb6a6bc681072241a34";

pub const DEFAULT_FFMPEG_VERSION: &str = "9.1";
pub const DEFAULT_FFMPEG_SIZE_BYTES: u64 = 36_671_021;
pub const DEFAULT_FFMPEG_WIN64_SHA256: &str =
    "835b9a733445ba7a56a37a26cf7bde84e2f3ce7da2a8ec984276bb2abb1b922c";

pub fn parse_cmake_sha256_txt(text: &str, filename: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(file) = parts.next() else {
            continue;
        };
        if file == filename && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

async fn head_content_length(client: &reqwest::Client, url: &str) -> u64 {
    match client.head(url).send().await {
        Ok(resp) if resp.status().is_success() => resp
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0),
        _ => 0,
    }
}

pub async fn resolve_cmake_archive(
    client: &reqwest::Client,
    version: &str,
) -> Result<ResolvedArchive, String> {
    let ver = version.trim().trim_start_matches('v');
    let filename = format!("cmake-{ver}-windows-x86_64.zip");
    let url = format!("https://github.com/Kitware/CMake/releases/download/v{ver}/{filename}");

    let sha256 = if ver == DEFAULT_CMAKE_VERSION {
        DEFAULT_CMAKE_WIN64_SHA256.to_string()
    } else {
        let sha_url = format!(
            "https://github.com/Kitware/CMake/releases/download/v{ver}/cmake-{ver}-SHA-256.txt"
        );
        let resp = client
            .get(&sha_url)
            .send()
            .await
            .map_err(|e| format!("Failed to fetch {sha_url}: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {} fetching {sha_url}", resp.status()));
        }
        let text = resp
            .text()
            .await
            .map_err(|e| format!("Failed to read {sha_url}: {e}"))?;
        parse_cmake_sha256_txt(&text, &filename)
            .ok_or_else(|| format!("Digest for {filename} not found in {sha_url}"))?
    };

    let size_bytes = head_content_length(client, &url).await;
    Ok(ResolvedArchive {
        id: format!("cmake-{ver}"),
        vendor: "Kitware".to_string(),
        license_notice: "BSD-3-Clause (Kitware CMake)".to_string(),
        url,
        filename,
        sha256,
        size_bytes,
        kind: ArchiveKind::Zip,
        extract_rel_dir: "host/cmake".to_string(),
        strip_top_dir: true,
    })
}

pub fn resolve_ninja_archive() -> ResolvedArchive {
    ResolvedArchive {
        id: format!("ninja-{DEFAULT_NINJA_VERSION}"),
        vendor: "Ninja".to_string(),
        license_notice: "Apache-2.0 (Ninja Build)".to_string(),
        url: format!(
            "https://github.com/ninja-build/ninja/releases/download/{DEFAULT_NINJA_VERSION}/ninja-win.zip"
        ),
        filename: "ninja-win.zip".to_string(),
        sha256: DEFAULT_NINJA_WIN_SHA256.to_string(),
        size_bytes: 280_000,
        kind: ArchiveKind::Zip,
        extract_rel_dir: "host/cmake/bin".to_string(),
        strip_top_dir: false,
    }
}

pub fn resolve_sccache_archive() -> ResolvedArchive {
    ResolvedArchive {
        id: format!("sccache-{DEFAULT_SCCACHE_VERSION}"),
        vendor: "Mozilla".to_string(),
        license_notice: "Apache-2.0 (Mozilla sccache)".to_string(),
        url: format!(
            "https://github.com/mozilla/sccache/releases/download/{DEFAULT_SCCACHE_VERSION}/sccache-{DEFAULT_SCCACHE_VERSION}-x86_64-pc-windows-msvc.zip"
        ),
        filename: format!("sccache-{DEFAULT_SCCACHE_VERSION}-x86_64-pc-windows-msvc.zip"),
        sha256: DEFAULT_SCCACHE_WIN_SHA256.to_string(),
        size_bytes: 10_670_148,
        kind: ArchiveKind::Zip,
        extract_rel_dir: "sccache".to_string(),
        strip_top_dir: true,
    }
}

/// Remove `doc/` and `man/` from extracted CMake root while keeping `bin/`, `share/`, and licenses.
pub fn prune_cmake_dir(cmake_root: &Path) {
    for sub in ["doc", "man"] {
        let p = cmake_root.join(sub);
        if p.is_dir() {
            let _ = std::fs::remove_dir_all(p);
        }
    }
}

pub fn resolve_ffmpeg_archive() -> ResolvedArchive {
    ResolvedArchive {
        id: format!("ffmpeg-{DEFAULT_FFMPEG_VERSION}"),
        vendor: "GyanD / FFmpeg".to_string(),
        license_notice: "GPL-3.0 (FFmpeg Windows Essentials)".to_string(),
        url: format!(
            "https://github.com/GyanD/codexffmpeg/releases/download/{DEFAULT_FFMPEG_VERSION}/ffmpeg-{DEFAULT_FFMPEG_VERSION}-essentials_build.7z"
        ),
        filename: format!("ffmpeg-{DEFAULT_FFMPEG_VERSION}-essentials_build.7z"),
        sha256: DEFAULT_FFMPEG_WIN64_SHA256.to_string(),
        size_bytes: DEFAULT_FFMPEG_SIZE_BYTES,
        kind: ArchiveKind::SevenZip,
        extract_rel_dir: "ffmpeg".to_string(),
        strip_top_dir: true,
    }
}

/// Remove `doc/`, `presets/`, and `bin/ffplay.exe` from extracted FFmpeg root while
/// keeping `bin/ffmpeg.exe`, `bin/ffprobe.exe`, and licenses.
pub fn prune_ffmpeg_dir(ffmpeg_root: &Path) {
    for sub in ["doc", "presets"] {
        let p = ffmpeg_root.join(sub);
        if p.is_dir() {
            let _ = std::fs::remove_dir_all(p);
        }
    }
    let ffplay = ffmpeg_root.join("bin").join("ffplay.exe");
    if ffplay.is_file() {
        let _ = std::fs::remove_file(ffplay);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_digests_are_valid_hex() {
        for pin in [
            DEFAULT_CMAKE_WIN64_SHA256,
            DEFAULT_NINJA_WIN_SHA256,
            DEFAULT_SCCACHE_WIN_SHA256,
            DEFAULT_FFMPEG_WIN64_SHA256,
        ] {
            assert_eq!(pin.len(), 64);
            assert!(pin.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        }
    }

    #[test]
    fn prune_ffmpeg_dir_drops_docs_presets_and_ffplay_but_keeps_ffmpeg_and_ffprobe() {
        let dir = std::env::temp_dir().join(format!("bw-prune-ffmpeg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("doc")).unwrap();
        std::fs::create_dir_all(dir.join("presets")).unwrap();
        std::fs::write(dir.join("bin/ffmpeg.exe"), b"ff").unwrap();
        std::fs::write(dir.join("bin/ffprobe.exe"), b"fp").unwrap();
        std::fs::write(dir.join("bin/ffplay.exe"), b"pl").unwrap();
        std::fs::write(dir.join("LICENSE"), b"gpl").unwrap();

        prune_ffmpeg_dir(&dir);

        assert!(dir.join("bin/ffmpeg.exe").is_file());
        assert!(dir.join("bin/ffprobe.exe").is_file());
        assert!(dir.join("LICENSE").is_file());
        assert!(!dir.join("bin/ffplay.exe").exists());
        assert!(!dir.join("doc").exists());
        assert!(!dir.join("presets").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_kitware_sha256_txt() {
        let sample = "\
935ade9e5e8723583c07f44c5592cea2a1c8f65c56ca7e07b34c025c880e0bd6  cmake-4.3.3-windows-x86_64.zip
0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  cmake-4.3.3-linux-x86_64.tar.gz
";
        assert_eq!(
            parse_cmake_sha256_txt(sample, "cmake-4.3.3-windows-x86_64.zip").as_deref(),
            Some(DEFAULT_CMAKE_WIN64_SHA256)
        );
        assert_eq!(
            parse_cmake_sha256_txt(sample, "missing.zip"),
            None
        );
    }
}
