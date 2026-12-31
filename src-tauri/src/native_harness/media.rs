//! Native media staging, picker, thumbnail preview, and Win32 `CF_HDROP`
//! clipboard commands for BW Native Harness.
//!
//! Keeps original files untouched on disk (no CPU downscaling, no re-encoding,
//! no client-side frame extraction) so `bw-agent` sends raw original bytes to
//! `llama-server` (`bw-vision.cu` CUDA resize + 4x NVDEC).

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use bw_agent::llm::media::{
    classify_media_mime, classify_media_path, extension_for_mime, MediaKind, MAX_MEDIA_BYTES,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Images up to 8 MiB get an inline data-URL thumbnail for the UI only.
/// Videos and larger images use compact metadata chips without base64 IPC overhead.
pub const PREVIEW_MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CLIPBOARD_FILES: u32 = 32;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedMediaItem {
    pub id: String,
    pub kind: MediaKind,
    pub mime: String,
    pub name: String,
    pub size_bytes: u64,
    pub source: String,
    pub preview_data_url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageMediaResult {
    pub items: Vec<StagedMediaItem>,
    pub rejected: Vec<String>,
}

fn new_media_id() -> String {
    let ts = chrono::Utc::now().timestamp_millis();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("med-{ts:x}-{nanos:08x}")
}

fn media_staging_dir() -> PathBuf {
    crate::config::app_root_dir()
        .join("config")
        .join("native-harness")
        .join("media")
}

fn read_image_preview(path: &Path, kind: MediaKind, mime: &str, size_bytes: u64) -> Option<String> {
    if kind != MediaKind::Image || size_bytes == 0 || size_bytes > PREVIEW_MAX_IMAGE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let encoded = B64.encode(&bytes);
    Some(format!("data:{mime};base64,{encoded}"))
}

fn stage_paths(paths: Vec<String>) -> StageMediaResult {
    let mut items = Vec::new();
    let mut rejected = Vec::new();
    let mut seen = HashSet::new();

    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path = PathBuf::from(trimmed);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| trimmed.to_string());

        let dedup_key = std::fs::canonicalize(&path)
            .unwrap_or_else(|_| path.clone())
            .to_string_lossy()
            .to_ascii_lowercase();
        if !seen.insert(dedup_key) {
            continue;
        }

        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                rejected.push(format!("{name}: cannot access file ({e})"));
                continue;
            }
        };
        if !meta.is_file() {
            rejected.push(format!("{name}: not a regular file"));
            continue;
        }

        let Some((kind, mime)) = classify_media_path(&path) else {
            rejected.push(format!("{name}: unsupported media type"));
            continue;
        };

        let size_bytes = meta.len();
        if size_bytes == 0 {
            rejected.push(format!("{name}: file is empty"));
            continue;
        }
        if size_bytes > MAX_MEDIA_BYTES {
            rejected.push(format!(
                "{name}: exceeds {} MB limit",
                MAX_MEDIA_BYTES / (1024 * 1024)
            ));
            continue;
        }

        let preview_data_url = read_image_preview(&path, kind, mime, size_bytes);
        items.push(StagedMediaItem {
            id: new_media_id(),
            kind,
            mime: mime.to_string(),
            name,
            size_bytes,
            source: path.to_string_lossy().to_string(),
            preview_data_url,
        });
    }

    StageMediaResult { items, rejected }
}

fn stage_clipboard_bytes_to_dir(
    dir: &Path,
    mime: &str,
    name: Option<&str>,
    data_base64: &str,
) -> Result<StagedMediaItem, String> {
    let Some((kind, canonical_mime)) = classify_media_mime(mime) else {
        return Err(format!("Unsupported media MIME type: {mime}"));
    };

    let raw_b64 = if let Some(stripped) = data_base64.strip_prefix("data:") {
        stripped
            .split_once(";base64,")
            .map(|(_, payload)| payload)
            .ok_or_else(|| "Invalid data URL payload".to_string())?
    } else {
        data_base64
    };

    let bytes = B64
        .decode(raw_b64.trim())
        .map_err(|e| format!("Invalid base64 clipboard payload: {e}"))?;
    let size_bytes = bytes.len() as u64;
    if size_bytes == 0 {
        return Err("Clipboard media payload is empty".to_string());
    }
    if size_bytes > MAX_MEDIA_BYTES {
        return Err(format!(
            "Clipboard media exceeds {} MB limit",
            MAX_MEDIA_BYTES / (1024 * 1024)
        ));
    }

    std::fs::create_dir_all(dir)
        .map_err(|e| format!("Failed to create media staging dir {}: {e}", dir.display()))?;

    let ts = chrono::Utc::now().timestamp_millis();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let ext = extension_for_mime(&canonical_mime);
    let file_name = format!("clip-{ts}-{nanos:08x}.{ext}");
    let dest = dir.join(&file_name);
    std::fs::write(&dest, &bytes)
        .map_err(|e| format!("Failed to save clipboard media {}: {e}", dest.display()))?;

    let display_name = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or(file_name);

    let preview_data_url = if kind == MediaKind::Image && size_bytes <= PREVIEW_MAX_IMAGE_BYTES {
        Some(format!("data:{canonical_mime};base64,{}", raw_b64.trim()))
    } else {
        None
    };

    Ok(StagedMediaItem {
        id: new_media_id(),
        kind,
        mime: canonical_mime,
        name: display_name,
        size_bytes,
        source: dest.to_string_lossy().to_string(),
        preview_data_url,
    })
}

#[cfg(windows)]
fn read_clipboard_drop_paths() -> Vec<String> {
    use core::ffi::c_void;
    use std::ptr;

    const CF_HDROP: u32 = 15;
    const QUERY_COUNT: u32 = 0xFFFF_FFFF;

    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn GetClipboardData(u_format: u32) -> *mut c_void;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn DragQueryFileW(hdrop: *mut c_void, i_file: u32, lpsz_file: *mut u16, cch: u32) -> u32;
    }

    struct ClipboardGuard;
    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    unsafe {
        if OpenClipboard(ptr::null_mut()) == 0 {
            return Vec::new();
        }
        let _guard = ClipboardGuard;

        let hdrop = GetClipboardData(CF_HDROP);
        if hdrop.is_null() {
            return Vec::new();
        }

        let count = DragQueryFileW(hdrop, QUERY_COUNT, ptr::null_mut(), 0).min(MAX_CLIPBOARD_FILES);
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i, ptr::null_mut(), 0);
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let written = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1);
            if written > 0 {
                out.push(String::from_utf16_lossy(&buf[..written as usize]));
            }
        }
        out
    }
}

#[cfg(not(windows))]
fn read_clipboard_drop_paths() -> Vec<String> {
    Vec::new()
}

#[tauri::command]
pub async fn native_harness_stage_media_paths(
    paths: Vec<String>,
) -> Result<StageMediaResult, String> {
    tokio::task::spawn_blocking(move || stage_paths(paths))
        .await
        .map_err(|e| format!("Failed to stage media paths: {e}"))
}

#[tauri::command]
pub async fn native_harness_pick_media_files() -> Result<StageMediaResult, String> {
    tokio::task::spawn_blocking(|| {
        let picked = rfd::FileDialog::new()
            .set_title("Attach Images, Videos, or Audio")
            .add_filter(
                "Images, Videos & Audio",
                &[
                    "png", "jpg", "jpeg", "webp", "gif", "bmp", "mp4", "m4v", "mkv", "webm",
                    "mov", "avi", "ts", "mts", "wav", "mp3", "flac", "ogg", "m4a", "aac", "opus",
                ],
            )
            .add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif", "bmp"])
            .add_filter("Videos", &["mp4", "m4v", "mkv", "webm", "mov", "avi", "ts", "mts"])
            .add_filter("Audio", &["wav", "mp3", "flac", "ogg", "m4a", "aac", "opus"])
            .pick_files();
        let Some(files) = picked else {
            return StageMediaResult::default();
        };
        let paths = files
            .into_iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        stage_paths(paths)
    })
    .await
    .map_err(|e| format!("Media picker failed: {e}"))
}

#[tauri::command]
pub async fn native_harness_stage_clipboard_bytes(
    mime: String,
    name: Option<String>,
    data_base64: String,
) -> Result<StagedMediaItem, String> {
    tokio::task::spawn_blocking(move || {
        let dir = media_staging_dir();
        stage_clipboard_bytes_to_dir(&dir, &mime, name.as_deref(), &data_base64)
    })
    .await
    .map_err(|e| format!("Failed to stage clipboard media: {e}"))?
}

#[tauri::command]
pub async fn native_harness_read_clipboard_files() -> Result<StageMediaResult, String> {
    tokio::task::spawn_blocking(|| {
        let paths = read_clipboard_drop_paths();
        if paths.is_empty() {
            return StageMediaResult::default();
        }
        stage_paths(paths)
    })
    .await
    .map_err(|e| format!("Failed to read clipboard files: {e}"))
}

#[tauri::command]
pub async fn native_harness_media_preview(source: String) -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(move || {
        let path = Path::new(&source);
        let Some((kind, mime)) = classify_media_path(path) else {
            return None;
        };
        if kind != MediaKind::Image {
            return None;
        }
        let meta = std::fs::metadata(path).ok()?;
        if !meta.is_file() {
            return None;
        }
        read_image_preview(path, kind, mime, meta.len())
    })
    .await
    .map_err(|e| format!("Media preview failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bw-nh-media-{tag}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn stage_paths_accepts_media_rejects_invalid_and_skips_video_preview() {
        let dir = temp_dir("stage");
        let img = dir.join("shot.png");
        let vid = dir.join("clip.mp4");
        let txt = dir.join("notes.txt");
        let empty = dir.join("empty.jpg");
        std::fs::write(&img, b"\x89PNG\r\n\x1a\n1234").unwrap();
        std::fs::write(&vid, b"mp4-raw-bytes").unwrap();
        std::fs::write(&txt, b"hello").unwrap();
        std::fs::write(&empty, b"").unwrap();

        let res = stage_paths(vec![
            img.display().to_string(),
            img.display().to_string(), // duplicate should be ignored
            vid.display().to_string(),
            txt.display().to_string(),
            empty.display().to_string(),
        ]);

        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(res.items.len(), 2);
        assert_eq!(res.items[0].kind, MediaKind::Image);
        assert_eq!(res.items[0].mime, "image/png");
        assert!(res.items[0]
            .preview_data_url
            .as_deref()
            .unwrap_or("")
            .starts_with("data:image/png;base64,"));

        assert_eq!(res.items[1].kind, MediaKind::Video);
        assert_eq!(res.items[1].mime, "video/mp4");
        assert!(res.items[1].preview_data_url.is_none());

        assert_eq!(res.rejected.len(), 2);
        assert!(res.rejected.iter().any(|r| r.contains("notes.txt")));
        assert!(res.rejected.iter().any(|r| r.contains("empty.jpg")));
    }

    #[test]
    fn stage_clipboard_bytes_round_trips_raw_bytes_untouched() {
        let dir = temp_dir("clip");
        let raw = b"raw-uncompressed-screenshot-bytes";
        let b64 = B64.encode(raw);

        let item = stage_clipboard_bytes_to_dir(&dir, "image/png", Some("paste.png"), &b64)
            .expect("should stage clipboard image");

        let saved = std::fs::read(&item.source).expect("saved file should exist");
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(saved, raw);
        assert_eq!(item.kind, MediaKind::Image);
        assert_eq!(item.mime, "image/png");
        assert_eq!(item.name, "paste.png");
        assert_eq!(item.size_bytes, raw.len() as u64);
        assert_eq!(
            item.preview_data_url.as_deref(),
            Some(format!("data:image/png;base64,{b64}").as_str())
        );
    }

    #[test]
    fn stage_paths_accepts_all_audio_extensions_without_preview() {
        let dir = temp_dir("audio");
        let exts = ["wav", "mp3", "flac", "ogg", "m4a", "aac", "opus"];
        let mut paths = Vec::new();
        for ext in exts {
            let p = dir.join(format!("sample.{ext}"));
            std::fs::write(&p, b"audio-raw-bytes").unwrap();
            paths.push(p.display().to_string());
        }

        let res = stage_paths(paths);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(res.rejected.is_empty(), "rejected: {:?}", res.rejected);
        assert_eq!(res.items.len(), exts.len());
        for item in &res.items {
            assert_eq!(item.kind, MediaKind::Audio);
            assert!(item.mime.starts_with("audio/"), "unexpected mime: {}", item.mime);
            assert!(item.preview_data_url.is_none());
        }
    }
}
