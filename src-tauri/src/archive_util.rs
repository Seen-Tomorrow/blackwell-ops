//! Shared 7-Zip extract helpers — App updates, provider packs, toolchain.

use std::path::{Path, PathBuf};

/// Resolve bundled `7z.exe` (portable `bin/` first, then cargo-dev bin).
#[cfg(windows)]
pub fn resolve_7z_exe() -> Result<PathBuf, String> {
    let app_root = crate::config::app_root_dir();
    let staged = app_root.join("bin").join("7z.exe");
    if staged.is_file() {
        return Ok(staged);
    }
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("bin")
        .join("7z.exe");
    if dev.is_file() {
        return Ok(dev);
    }
    Err("Bundled 7z.exe not found in bin/ (next to gsudo.exe).".into())
}

#[cfg(not(windows))]
pub fn resolve_7z_exe() -> Result<PathBuf, String> {
    Err("Bundled 7z.exe extraction is supported on Windows only.".into())
}

/// Build a `Command` that never flashes a console window.
///
/// stdin is nulled so a child never blocks on an inherited console handle.
/// stdout/stderr keep their default pipes for callers that capture output
/// (e.g. `--version` probes); long-running extractions must null them
/// explicitly - a full pipe with CREATE_NO_WINDOW deadlocks on Windows.
#[cfg(windows)]
pub(crate) fn command_no_window(program: &Path) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new(program);
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.stdin(Stdio::null());
    cmd
}

#[cfg(not(windows))]
pub(crate) fn command_no_window(program: &Path) -> std::process::Command {
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(program);
    cmd.stdin(Stdio::null());
    cmd
}

/// Clear the read-only attribute on one file (no-op on other platforms).
#[cfg(windows)]
fn clear_readonly_file(path: &Path) {
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
}

#[cfg(not(windows))]
fn clear_readonly_file(_path: &Path) {}

/// Clear the read-only attribute on everything under `dir`.
///
/// 7z replaces files by deleting them first; a read-only file makes that fail with
/// "Cannot delete output file: Access is denied", which aborted toolchain re-extraction
/// on files previously copied from a read-only source tree.
#[cfg(windows)]
fn clear_readonly_under(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if ft.is_dir() {
            clear_readonly_under(&path);
        } else if ft.is_file() {
            clear_readonly_file(&path);
        }
    }
}

/// Extract a `.7z` archive into `dest_root` (creates dir; overwrite all).
///
/// stdout and stderr are discarded: 7z progress floods the pipe, and any large
/// pipe with CREATE_NO_WINDOW deadlocks once the buffer fills (hangs forever
/// on large provider packs).
#[cfg(windows)]
pub fn extract_7z_archive(archive: &Path, dest_root: &Path) -> Result<(), String> {
    use std::process::Stdio;

    let seven_z = resolve_7z_exe()?;
    std::fs::create_dir_all(dest_root)
        .map_err(|e| format!("Failed to create extract dir: {e}"))?;
    // Existing files may be read-only; 7z deletes before writing and fails otherwise.
    clear_readonly_under(dest_root);

    let dest = dest_root.to_string_lossy().to_string();
    log::info!(
        "[7z] Extracting {} -> {} ({})",
        archive.display(),
        dest_root.display(),
        seven_z.display()
    );
    let status = command_no_window(&seven_z)
        .args([
            "x",
            &archive.to_string_lossy(),
            &format!("-o{dest}"),
            "-y",
            "-aoa",
            "-bso0", // quiet normal stdout progress
            "-bsp0",
        ])
        // Both null: any large pipe with CREATE_NO_WINDOW can deadlock on Windows.
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("Failed to run 7-Zip: {e}"))?;

    if !status.success() {
        return Err(format!(
            "7-Zip extraction failed (exit {:?}) for {}",
            status.code(),
            archive.display()
        ));
    }
    log::info!("[7z] Extract OK: {}", archive.display());
    Ok(())
}

#[cfg(not(windows))]
pub fn extract_7z_archive(_archive: &Path, _dest_root: &Path) -> Result<(), String> {
    Err("7-Zip extract is supported on Windows only.".into())
}

/// Recursively copy files from `src` into `dst` (creates dirs, overwrites files).
///
/// Uses `entry.file_type()` so symlinks/junctions inside an archive are skipped
/// instead of followed, and clears the read-only attribute on the destination
/// file before copying (a previous extraction may have left it read-only).
pub fn copy_dir_merge(src: &Path, dst: &Path) -> Result<(), String> {
    if !src.is_dir() {
        return Err(format!("Not a directory: {}", src.display()));
    }
    std::fs::create_dir_all(dst)
        .map_err(|e| format!("Failed to create {}: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src)
        .map_err(|e| format!("Failed to read {}: {e}", src.display()))?
    {
        let entry = entry.map_err(|e| format!("read_dir entry: {e}"))?;
        let file_type = entry
            .file_type()
            .map_err(|e| format!("file_type {}: {e}", entry.path().display()))?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_merge(&from, &to)?;
        } else if file_type.is_file() {
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create {}: {e}", parent.display()))?;
            }
            clear_readonly_file(&to);
            std::fs::copy(&from, &to).map_err(|e| {
                format!(
                    "Failed to copy {} -> {}: {e}",
                    from.display(),
                    to.display()
                )
            })?;
        }
    }
    Ok(())
}
