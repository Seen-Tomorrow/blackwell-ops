//! Multimodal media attachment metadata, path/MIME classification, and raw
//! RFC 4648 base64 encoding for `llama-server /v1/chat/completions`.
//!
//! Per the Blackwell silicon roadmap (Track #5A/5B), `bw-agent` never
//! downscales images on CPU and never splits videos into frames: raw original
//! bytes are encoded directly into `data:<mime>;base64,...` URLs so
//! `llama-server` executes parallel Wuffs decode, `bw-vision.cu` CUDA resize,
//! and 4x parallel NVDEC hardware decode with native temporal merging.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Maximum raw attachment size (256 MiB — comfortably fits 30s+ 4K60 clips).
pub const MAX_MEDIA_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Image,
    Video,
    Audio,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaAttachment {
    pub kind: MediaKind,
    pub mime: String,
    pub name: String,
    pub size_bytes: u64,
    /// Local file path on disk, or an inline `data:<mime>;base64,...` URL.
    pub source: String,
}

pub fn classify_media_path(path: &Path) -> Option<(MediaKind, &'static str)> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => Some((MediaKind::Image, "image/jpeg")),
        "png" => Some((MediaKind::Image, "image/png")),
        "webp" => Some((MediaKind::Image, "image/webp")),
        "gif" => Some((MediaKind::Image, "image/gif")),
        "bmp" => Some((MediaKind::Image, "image/bmp")),
        "mp4" | "m4v" => Some((MediaKind::Video, "video/mp4")),
        "mkv" => Some((MediaKind::Video, "video/x-matroska")),
        "webm" => Some((MediaKind::Video, "video/webm")),
        "mov" => Some((MediaKind::Video, "video/quicktime")),
        "avi" => Some((MediaKind::Video, "video/x-msvideo")),
        "ts" | "mts" => Some((MediaKind::Video, "video/mp2t")),
        "wav" => Some((MediaKind::Audio, "audio/wav")),
        "mp3" => Some((MediaKind::Audio, "audio/mpeg")),
        "flac" => Some((MediaKind::Audio, "audio/flac")),
        "ogg" => Some((MediaKind::Audio, "audio/ogg")),
        "m4a" => Some((MediaKind::Audio, "audio/mp4")),
        "aac" => Some((MediaKind::Audio, "audio/aac")),
        "opus" => Some((MediaKind::Audio, "audio/opus")),
        _ => None,
    }
}

pub fn classify_media_mime(mime: &str) -> Option<(MediaKind, String)> {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "image/jpeg" | "image/jpg" => Some((MediaKind::Image, "image/jpeg".to_string())),
        "image/png" => Some((MediaKind::Image, "image/png".to_string())),
        "image/webp" => Some((MediaKind::Image, "image/webp".to_string())),
        "image/gif" => Some((MediaKind::Image, "image/gif".to_string())),
        "image/bmp" | "image/x-ms-bmp" => Some((MediaKind::Image, "image/bmp".to_string())),
        "video/mp4" => Some((MediaKind::Video, "video/mp4".to_string())),
        "video/x-matroska" | "video/mkv" => Some((MediaKind::Video, "video/x-matroska".to_string())),
        "video/webm" => Some((MediaKind::Video, "video/webm".to_string())),
        "video/quicktime" => Some((MediaKind::Video, "video/quicktime".to_string())),
        "video/x-msvideo" | "video/avi" => Some((MediaKind::Video, "video/x-msvideo".to_string())),
        "video/mp2t" => Some((MediaKind::Video, "video/mp2t".to_string())),
        "audio/wav" | "audio/x-wav" | "audio/wave" => {
            Some((MediaKind::Audio, "audio/wav".to_string()))
        }
        "audio/mpeg" | "audio/mp3" => Some((MediaKind::Audio, "audio/mpeg".to_string())),
        "audio/flac" => Some((MediaKind::Audio, "audio/flac".to_string())),
        "audio/ogg" => Some((MediaKind::Audio, "audio/ogg".to_string())),
        "audio/mp4" | "audio/x-m4a" | "audio/m4a" => {
            Some((MediaKind::Audio, "audio/mp4".to_string()))
        }
        "audio/aac" => Some((MediaKind::Audio, "audio/aac".to_string())),
        "audio/opus" => Some((MediaKind::Audio, "audio/opus".to_string())),
        _ => None,
    }
}

pub fn extension_for_mime(mime: &str) -> &'static str {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/bmp" | "image/x-ms-bmp" => "bmp",
        "video/mp4" => "mp4",
        "video/x-matroska" | "video/mkv" => "mkv",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "video/x-msvideo" | "video/avi" => "avi",
        "video/mp2t" => "ts",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/flac" => "flac",
        "audio/ogg" => "ogg",
        "audio/mp4" | "audio/x-m4a" | "audio/m4a" => "m4a",
        "audio/aac" => "aac",
        "audio/opus" => "opus",
        _ => "bin",
    }
}

/// Maps an audio MIME type to the short `input_audio.format` token expected by
/// OpenAI-compatible `llama-server /v1/chat/completions`. Defaults to `"wav"`.
pub fn audio_format_for_mime(mime: &str) -> &'static str {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/flac" => "flac",
        "audio/ogg" => "ogg",
        "audio/mp4" | "audio/x-m4a" | "audio/m4a" => "m4a",
        "audio/aac" => "aac",
        "audio/opus" => "opus",
        _ => "wav",
    }
}

/// Validates that a media file size is non-empty and within `MAX_MEDIA_BYTES`.
pub fn validate_media_size(size: u64) -> Result<(), String> {
    if size == 0 {
        return Err("file is empty".to_string());
    }
    if size > MAX_MEDIA_BYTES {
        return Err(format!(
            "file exceeds {} MB limit ({size} bytes)",
            MAX_MEDIA_BYTES / (1024 * 1024)
        ));
    }
    Ok(())
}

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Appends RFC 4648 standard base64 of `bytes` directly into `out`.
pub fn encode_base64_into(bytes: &[u8], out: &mut String) {
    let encoded_len = bytes.len().div_ceil(3) * 4;
    out.reserve(encoded_len);

    // SAFETY: We only push ASCII bytes from `B64_TABLE` and `'='`.
    let dst = unsafe { out.as_mut_vec() };
    let mut chunks = bytes.chunks_exact(3);
    for chunk in &mut chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        dst.push(B64_TABLE[((n >> 18) & 0x3F) as usize]);
        dst.push(B64_TABLE[((n >> 12) & 0x3F) as usize]);
        dst.push(B64_TABLE[((n >> 6) & 0x3F) as usize]);
        dst.push(B64_TABLE[(n & 0x3F) as usize]);
    }
    match chunks.remainder() {
        [a] => {
            let n = (*a as u32) << 16;
            dst.push(B64_TABLE[((n >> 18) & 0x3F) as usize]);
            dst.push(B64_TABLE[((n >> 12) & 0x3F) as usize]);
            dst.push(b'=');
            dst.push(b'=');
        }
        [a, b] => {
            let n = ((*a as u32) << 16) | ((*b as u32) << 8);
            dst.push(B64_TABLE[((n >> 18) & 0x3F) as usize]);
            dst.push(B64_TABLE[((n >> 12) & 0x3F) as usize]);
            dst.push(B64_TABLE[((n >> 6) & 0x3F) as usize]);
            dst.push(b'=');
        }
        _ => {}
    }
}

pub fn encode_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    encode_base64_into(bytes, &mut out);
    out
}

pub fn format_human_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 100 * 1024 {
        format!("{:.1} KB", bytes as f64 / KB)
    } else if bytes < 1024 * 1024 {
        format!("{} KB", (bytes as f64 / KB).round() as u64)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{:.2} GB", bytes as f64 / GB)
    }
}

/// Compact metadata line injected into the LLM wire text part so tools know the exact
/// file path for ffprobe, ffmpeg trim/re-encode, frame extraction, or renaming.
pub fn format_attachment_metadata_line(att: &MediaAttachment) -> String {
    let kind_label = match att.kind {
        MediaKind::Image => "image",
        MediaKind::Video => "video",
        MediaKind::Audio => "audio",
    };
    let loc = if att.source.starts_with("data:") {
        att.name.as_str()
    } else {
        att.source.as_str()
    };
    format!(
        "[Attached {kind_label}: {loc} ({})]",
        format_human_bytes(att.size_bytes)
    )
}

fn read_validated_media_bytes(source: &str) -> Result<Vec<u8>, String> {
    let path = Path::new(source);
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot stat '{source}': {e}"))?;
    if !meta.is_file() {
        return Err(format!("not a file: '{source}'"));
    }
    validate_media_size(meta.len())?;
    std::fs::read(path).map_err(|e| format!("cannot read '{source}': {e}"))
}

/// Converts a `MediaAttachment` into raw RFC 4648 base64 (without a `data:` prefix).
/// Strips `data:<mime>;base64,` on inline data URLs; otherwise validates size and
/// reads raw bytes from disk without transcoding.
pub fn attachment_to_base64(att: &MediaAttachment) -> Result<String, String> {
    if att.source.starts_with("data:") {
        return att
            .source
            .split_once(";base64,")
            .map(|(_, b64)| b64.to_string())
            .ok_or_else(|| "inline data URL is missing ';base64,' payload".to_string());
    }
    let bytes = read_validated_media_bytes(&att.source)?;
    Ok(encode_base64(&bytes))
}

/// Converts a `MediaAttachment` into a raw `data:<mime>;base64,...` URL.
/// Returns inline `data:` URLs as-is; otherwise validates size, reads raw
/// bytes from disk without transcoding/resizing, and encodes in one pass.
pub fn attachment_to_data_url(att: &MediaAttachment) -> Result<String, String> {
    if att.source.starts_with("data:") {
        return Ok(att.source.clone());
    }
    let bytes = read_validated_media_bytes(&att.source)?;
    let mime = att.mime.trim();
    let prefix_len = 5 + mime.len() + 8; // "data:" + mime + ";base64,"
    let encoded_len = bytes.len().div_ceil(3) * 4;
    let mut out = String::with_capacity(prefix_len + encoded_len);
    out.push_str("data:");
    out.push_str(mime);
    out.push_str(";base64,");
    encode_base64_into(&bytes, &mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        let cases = [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ];
        for (input, expected) in cases {
            assert_eq!(encode_base64(input.as_bytes()), expected, "input={input:?}");
        }
    }

    #[test]
    fn classifies_supported_image_and_video_paths_and_mimes() {
        assert_eq!(
            classify_media_path(Path::new("shot.PNG")),
            Some((MediaKind::Image, "image/png"))
        );
        assert_eq!(
            classify_media_path(Path::new("photo.jpeg")),
            Some((MediaKind::Image, "image/jpeg"))
        );
        assert_eq!(
            classify_media_path(Path::new("clip.mp4")),
            Some((MediaKind::Video, "video/mp4"))
        );
        assert_eq!(
            classify_media_path(Path::new("rec.MKV")),
            Some((MediaKind::Video, "video/x-matroska"))
        );
        assert_eq!(classify_media_path(Path::new("notes.txt")), None);

        assert_eq!(
            classify_media_mime("image/webp; charset=binary"),
            Some((MediaKind::Image, "image/webp".to_string()))
        );
        assert_eq!(
            classify_media_mime("video/quicktime"),
            Some((MediaKind::Video, "video/quicktime".to_string()))
        );
        assert_eq!(classify_media_mime("application/pdf"), None);
        assert_eq!(extension_for_mime("video/mp4"), "mp4");
        assert_eq!(extension_for_mime("image/jpeg"), "jpg");
    }

    #[test]
    fn attachment_to_data_url_supports_inline_and_disk_files() {
        let inline = MediaAttachment {
            kind: MediaKind::Image,
            mime: "image/png".into(),
            name: "inline.png".into(),
            size_bytes: 3,
            source: "data:image/png;base64,Zm9v".into(),
        };
        assert_eq!(
            attachment_to_data_url(&inline).unwrap(),
            "data:image/png;base64,Zm9v"
        );

        let tmp = std::env::temp_dir().join(format!(
            "bw-media-test-{}.mp4",
            std::process::id()
        ));
        std::fs::write(&tmp, b"foobar").unwrap();
        let att = MediaAttachment {
            kind: MediaKind::Video,
            mime: "video/mp4".into(),
            name: "clip.mp4".into(),
            size_bytes: 6,
            source: tmp.display().to_string(),
        };
        let url = attachment_to_data_url(&att).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(url, "data:video/mp4;base64,Zm9vYmFy");
    }

    #[test]
    fn formats_human_bytes_and_attachment_metadata_lines() {
        assert_eq!(format_human_bytes(0), "0 B");
        assert_eq!(format_human_bytes(512), "512 B");
        assert_eq!(format_human_bytes(1536), "1.5 KB");
        assert_eq!(format_human_bytes(200 * 1024), "200 KB");
        assert_eq!(format_human_bytes(6_606_029), "6.3 MB");
        assert_eq!(format_human_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");

        let video = MediaAttachment {
            kind: MediaKind::Video,
            mime: "video/mp4".into(),
            name: "clip.mp4".into(),
            size_bytes: 6_606_029,
            source: r"C:\Users\demo\recordings\clip.mp4".into(),
        };
        assert_eq!(
            format_attachment_metadata_line(&video),
            r"[Attached video: C:\Users\demo\recordings\clip.mp4 (6.3 MB)]"
        );

        let clip_img = MediaAttachment {
            kind: MediaKind::Image,
            mime: "image/png".into(),
            name: "pasted.png".into(),
            size_bytes: 1_258_291,
            source: r"C:\app\config\native-harness\media\clip-123.png".into(),
        };
        assert_eq!(
            format_attachment_metadata_line(&clip_img),
            r"[Attached image: C:\app\config\native-harness\media\clip-123.png (1.2 MB)]"
        );

        let inline = MediaAttachment {
            kind: MediaKind::Image,
            mime: "image/png".into(),
            name: "inline.png".into(),
            size_bytes: 3,
            source: "data:image/png;base64,Zm9v".into(),
        };
        assert_eq!(
            format_attachment_metadata_line(&inline),
            "[Attached image: inline.png (3 B)]"
        );

        let audio = MediaAttachment {
            kind: MediaKind::Audio,
            mime: "audio/wav".into(),
            name: "clip.wav".into(),
            size_bytes: 4096,
            source: r"C:\Users\demo\audio\clip.wav".into(),
        };
        assert_eq!(
            format_attachment_metadata_line(&audio),
            r"[Attached audio: C:\Users\demo\audio\clip.wav (4.0 KB)]"
        );
    }

    #[test]
    fn classifies_supported_audio_paths_mimes_extensions_and_formats() {
        let path_cases = [
            ("voice.wav", "audio/wav", "wav"),
            ("song.MP3", "audio/mpeg", "mp3"),
            ("master.flac", "audio/flac", "flac"),
            ("memo.ogg", "audio/ogg", "ogg"),
            ("podcast.m4a", "audio/mp4", "m4a"),
            ("tone.aac", "audio/aac", "aac"),
            ("call.opus", "audio/opus", "opus"),
        ];
        for (file, mime, fmt) in path_cases {
            assert_eq!(
                classify_media_path(Path::new(file)),
                Some((MediaKind::Audio, mime)),
                "file={file}"
            );
            assert_eq!(extension_for_mime(mime), fmt, "mime={mime}");
            assert_eq!(audio_format_for_mime(mime), fmt, "mime={mime}");
        }

        let mime_cases = [
            ("audio/wav", "audio/wav", "wav"),
            ("audio/x-wav; charset=binary", "audio/wav", "wav"),
            ("audio/wave", "audio/wav", "wav"),
            ("audio/mpeg", "audio/mpeg", "mp3"),
            ("audio/mp3", "audio/mpeg", "mp3"),
            ("audio/flac", "audio/flac", "flac"),
            ("audio/ogg", "audio/ogg", "ogg"),
            ("audio/mp4", "audio/mp4", "m4a"),
            ("audio/x-m4a", "audio/mp4", "m4a"),
            ("audio/m4a", "audio/mp4", "m4a"),
            ("audio/aac", "audio/aac", "aac"),
            ("audio/opus", "audio/opus", "opus"),
        ];
        for (input, canonical, fmt) in mime_cases {
            assert_eq!(
                classify_media_mime(input),
                Some((MediaKind::Audio, canonical.to_string())),
                "input={input}"
            );
            assert_eq!(extension_for_mime(input), fmt, "input={input}");
            assert_eq!(audio_format_for_mime(input), fmt, "input={input}");
        }

        assert_eq!(audio_format_for_mime("application/octet-stream"), "wav");
    }

    #[test]
    fn attachment_to_base64_and_size_validation() {
        let inline = MediaAttachment {
            kind: MediaKind::Audio,
            mime: "audio/wav".into(),
            name: "inline.wav".into(),
            size_bytes: 3,
            source: "data:audio/wav;base64,Zm9v".into(),
        };
        assert_eq!(attachment_to_base64(&inline).unwrap(), "Zm9v");

        let bad_inline = MediaAttachment {
            kind: MediaKind::Audio,
            mime: "audio/wav".into(),
            name: "bad.wav".into(),
            size_bytes: 3,
            source: "data:audio/wav,raw".into(),
        };
        assert!(attachment_to_base64(&bad_inline).is_err());

        let tmp = std::env::temp_dir().join(format!("bw-media-audio-{}.wav", std::process::id()));
        std::fs::write(&tmp, b"foobar").unwrap();
        let disk = MediaAttachment {
            kind: MediaKind::Audio,
            mime: "audio/wav".into(),
            name: "clip.wav".into(),
            size_bytes: 6,
            source: tmp.display().to_string(),
        };
        let b64 = attachment_to_base64(&disk).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(b64, "Zm9vYmFy");

        assert!(validate_media_size(0).is_err());
        assert!(validate_media_size(1).is_ok());
        assert!(validate_media_size(MAX_MEDIA_BYTES).is_ok());
        assert!(validate_media_size(MAX_MEDIA_BYTES + 1).is_err());
    }
}
