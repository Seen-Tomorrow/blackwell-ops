//! Per-profile binary inventory: NSIS `runtime/`, Foundry artifacts, catalog packs.
//!
//! - **Bundled** — `runtime/{id}/{profile}/` (Full NSIS core; plugins after first install)
//! - **Foundry** — `foundry/artifacts/...`
//! - **Catalog** — core: `runtime-catalog/{id}/{profile}/` (does not clobber NSIS);
//!   plugins: same tree as bundled under `runtime/` with `downloadedVersion` stamp
//!
//! Model:
//! - `inventory_per_env` = disk scan (paths + optional probed build info)
//! - `binary_source_per_env` = **user/intent preference only** (`foundry` | `bundled` |
//!   `catalog`). Missing key = deterministic default: catalog (pack) > foundry > bundled seed.
//!   Resolve never overwrites preference. `bundled` is the seed/floor, not a managed version.
//! - `binary_path_per_env` / `build_info_per_env` = pure(active) from inventory + preference

use std::path::{Path, PathBuf};

use chrono::{DateTime, Local};

use crate::config::{
    foundry_artifact_release_dir, resolve_path, to_relative_path,
};
use crate::types::{BuildInfo, ProviderConfig};

pub const SOURCE_FOUNDRY: &str = "foundry";
pub const SOURCE_BUNDLED: &str = "bundled";
pub const SOURCE_CATALOG: &str = "catalog";

fn is_known_source(s: &str) -> bool {
    s == SOURCE_FOUNDRY || s == SOURCE_BUNDLED || s == SOURCE_CATALOG
}

fn build_info_from_mtime(exe: &Path, version_label: &str) -> Option<BuildInfo> {
    let m = std::fs::metadata(exe).ok()?;
    let build_date = m
        .modified()
        .ok()
        .map(|mt| DateTime::<Local>::from(mt).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "unknown".to_string());
    Some(BuildInfo {
        version: version_label.to_string(),
        build_date,
        cuda_version: None,
        cuda_architectures: None,
    })
}

/// True when bundled `runtime/` or Foundry artifact engines exist for any factory provider profile.
pub fn launch_engines_available() -> bool {
    const PROVIDERS: &[&str] = &[crate::config::DEFAULT_PROVIDER_ID];
    const PROFILES: &[&str] = &["blackwell", "vanilla"];
    for provider_id in PROVIDERS {
        for profile in PROFILES {
            if bundled_exe_abs(provider_id, profile).is_file() {
                return true;
            }
            if catalog_exe_abs(provider_id, profile).is_file() {
                return true;
            }
            let foundry =
                foundry_artifact_release_dir(provider_id, profile).join("llama-server.exe");
            if foundry.is_file() {
                return true;
            }
        }
    }
    false
}

fn bundled_exe_abs(provider_id: &str, profile: &str) -> PathBuf {
    resolve_path(&format!(
        "runtime/{}/{}/llama-server.exe",
        provider_id, profile
    ))
}

/// Core catalog overlay — never written into NSIS `runtime/` for ggml-master.
pub fn catalog_exe_abs(provider_id: &str, profile: &str) -> PathBuf {
    resolve_path(&format!(
        "runtime-catalog/{}/{}/llama-server.exe",
        provider_id, profile
    ))
}

fn is_core_provider(provider_id: &str) -> bool {
    crate::github_releases::is_core_engine_provider(provider_id)
}

fn scan_bundled(provider_id: &str, profile: &str) -> Option<(String, BuildInfo)> {
    let abs = bundled_exe_abs(provider_id, profile);
    if !abs.exists() {
        return None;
    }
    let rel = to_relative_path(&abs);
    let info = build_info_from_mtime(&abs, "bundled")?;
    Some((rel, info))
}

fn scan_foundry(provider_id: &str, profile: &str) -> Option<(String, BuildInfo)> {
    let abs = foundry_artifact_release_dir(provider_id, profile).join("llama-server.exe");
    if !abs.exists() {
        return None;
    }
    let rel = to_relative_path(&abs);
    let info = build_info_from_mtime(&abs, "foundry-artifact")?;
    Some((rel, info))
}

/// Core: `runtime-catalog/`. Plugins: catalog install lives under `runtime/` with product-tag stamp.
fn scan_catalog(
    p: &ProviderConfig,
    profile: &str,
) -> Option<(String, BuildInfo)> {
    let provider_id = &p.id;
    let product_tag = p
        .downloaded_version_per_env
        .get(profile)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());

    // Preferred core overlay path
    let catalog_abs = catalog_exe_abs(provider_id, profile);
    if catalog_abs.is_file() {
        let rel = to_relative_path(&catalog_abs);
        // Engine identity = disk/mtime label (not product tag). Product tag stays in downloadedVersion.
        let info = build_info_from_mtime(&catalog_abs, "catalog")?;
        return Some((rel, info));
    }

    // Plugins: stamp + runtime/ tree
    if !is_core_provider(provider_id) {
        if let Some(_tag) = product_tag {
            let runtime_abs = bundled_exe_abs(provider_id, profile);
            if runtime_abs.is_file() {
                let rel = to_relative_path(&runtime_abs);
                let info = build_info_from_mtime(&runtime_abs, "catalog")?;
                return Some((rel, info));
            }
        }
    }

    None
}

/// Parse a leading `MAJOR.MINOR.PATCH` semver tuple from an engine version string
/// (e.g. `"1.1.1-dev (build 755)"`, `"version: 1.1.0-dev (build 12949)"`, `"0.9.0-dev"`).
pub fn version_semver(version: &str) -> Option<(u64, u64, u64)> {
    let t = version.trim();
    let t = t.strip_prefix("version:").map(str::trim).unwrap_or(t);
    let t = t.strip_prefix('v').unwrap_or(t);
    let token = t
        .split(|c: char| c.is_whitespace() || c == '(' || c == '-' || c == '+')
        .next()?;
    let mut parts = token.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Build number from an engine identity: `b11887-6050b467`, `1.1.1-dev (build 755)`,
/// or a bare 3+ digit build number.
pub fn version_build_number(version: &str) -> Option<u64> {
    let t = version.trim();
    if let Some(rest) = t.strip_prefix('b') {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let after = rest.as_bytes().get(digits.len()).copied();
        if !digits.is_empty() && matches!(after, None | Some(b'-')) {
            return digits.parse().ok();
        }
    }
    if let Some(pos) = t.find("build ") {
        let digits: String = t[pos + 6..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !digits.is_empty() {
            return digits.parse().ok();
        }
    }
    let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 3 && digits.len() == t.len() {
        return digits.parse().ok();
    }
    None
}

/// Compare two engine identities using `(semver, build_number)` ordering:
/// - When both sides carry a `MAJOR.MINOR.PATCH` semver and they differ, semver wins
///   (so `1.1.1-dev (build 755)` is newer than `1.1.0-dev (build 12949)` even if a
///   shallow clone produced a smaller commit count).
/// - Otherwise compare by build number when both sides have one.
pub fn compare_engine_identity(
    a_version: &str,
    a_build: &str,
    b_version: &str,
    b_build: &str,
) -> Option<std::cmp::Ordering> {
    let sa = version_semver(a_version).or_else(|| version_semver(a_build));
    let sb = version_semver(b_version).or_else(|| version_semver(b_build));
    if let (Some(va), Some(vb)) = (sa, sb) {
        if va != vb {
            return Some(va.cmp(&vb));
        }
    }
    let ba = version_build_number(a_build).or_else(|| version_build_number(a_version));
    let bb = version_build_number(b_build).or_else(|| version_build_number(b_version));
    match (ba, bb) {
        (Some(na), Some(nb)) => Some(na.cmp(&nb)),
        _ => None,
    }
}

/// No explicit preference: the newest *engine build* wins, whatever its source. Ordering by
/// `(semver, build id)` (not file mtime) is stable across copies; sources with unreadable
/// identities fall back to pack > local build > bundled seed.
fn auto_pick_source(
    bundled: &Option<(String, BuildInfo)>,
    foundry: &Option<(String, BuildInfo)>,
    catalog: &Option<(String, BuildInfo)>,
) -> &'static str {
    let mut best: Option<(&'static str, &str)> = None;
    for (id, entry) in [
        (SOURCE_CATALOG, catalog),
        (SOURCE_FOUNDRY, foundry),
        (SOURCE_BUNDLED, bundled),
    ] {
        let Some((_, info)) = entry else { continue };
        if version_semver(&info.version).is_none() && version_build_number(&info.version).is_none()
        {
            continue;
        }
        let wins = match best {
            None => true,
            Some((_, cur_ver)) => {
                compare_engine_identity(&info.version, &info.version, cur_ver, cur_ver)
                    == Some(std::cmp::Ordering::Greater)
            }
        };
        if wins {
            best = Some((id, info.version.as_str()));
        }
    }
    if let Some((id, _)) = best {
        return id;
    }
    if catalog.is_some() {
        return SOURCE_CATALOG;
    }
    if foundry.is_some() {
        return SOURCE_FOUNDRY;
    }
    SOURCE_BUNDLED
}

fn enrich(info: BuildInfo, build_profile: &str) -> BuildInfo {
    crate::engine_utils::enrich_build_info_cuda_arch(info, build_profile)
}

fn merge_probed_version(
    mut info: BuildInfo,
    prev: Option<&BuildInfo>,
    path: &str,
    prev_path: Option<&str>,
) -> BuildInfo {
    // Keep a real llama --version string across inventory rescans (mtime labels are placeholders).
    if let Some(prev) = prev {
        let same_path = prev_path
            .map(|pp| {
                pp.replace('\\', "/").eq_ignore_ascii_case(&path.replace('\\', "/"))
            })
            .unwrap_or(true);
        if same_path && !crate::engine_build_info::is_placeholder_build_version(&prev.version) {
            info.version = prev.version.clone();
            if info.cuda_version.is_none() {
                info.cuda_version = prev.cuda_version.clone();
            }
            if info.cuda_architectures.is_none() {
                info.cuda_architectures = prev.cuda_architectures.clone();
            }
        }
    }
    info
}

/// Scan sources, resolve active path + metadata, populate inventory fields on `p`.
///
/// Does **not** mutate `binary_source_per_env` — preference is intent-only.
pub fn resolve_provider_binaries(p: &mut ProviderConfig) {
    // Preserve probed engine versions before inventory clear (rescans use mtime placeholders).
    let prev_inventory = p.inventory_per_env.clone();
    let prev_active_info = p.build_info_per_env.clone();
    // Preference map is read-only here; clone so we can still clear inventory freely.
    let source_pref = p.binary_source_per_env.clone();

    p.inventory_per_env.clear();

    let profiles = crate::foundry_toolchain::profile_ids_or_default();
    let build_profile = p.build_profile.clone();
    let core = is_core_provider(&p.id);

    for profile in profiles {
        let bundled = scan_bundled(&p.id, &profile);
        let foundry = scan_foundry(&p.id, &profile);
        let catalog = scan_catalog(p, &profile);

        // Core: bundled inventory is pure NSIS runtime/. Catalog is separate.
        // Plugins: if catalog stamp exists, runtime/ is catalog (not NSIS "bundled").
        let show_bundled_as_nsis = if core {
            bundled.clone()
        } else if catalog.is_some()
            && p.downloaded_version_per_env
                .get(&profile)
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
        {
            None
        } else {
            bundled.clone()
        };

        let prev = prev_inventory.get(&profile);
        let prev_bundled_info = prev.and_then(|i| i.bundled.as_ref()).and_then(|e| e.info.as_ref());
        let prev_bundled_path = prev.and_then(|i| i.bundled.as_ref()).map(|e| e.path.as_str());
        let prev_foundry_info = prev.and_then(|i| i.foundry.as_ref()).and_then(|e| e.info.as_ref());
        let prev_foundry_path = prev.and_then(|i| i.foundry.as_ref()).map(|e| e.path.as_str());
        let prev_catalog_info = prev.and_then(|i| i.catalog.as_ref()).and_then(|e| e.info.as_ref());
        let prev_catalog_path = prev.and_then(|i| i.catalog.as_ref()).map(|e| e.path.as_str());

        let mut inv = crate::types::EnvBinaryInventory::default();
        if let Some((path, info)) = &show_bundled_as_nsis {
            let info = merge_probed_version(
                enrich(info.clone(), &build_profile),
                prev_bundled_info.or_else(|| prev_active_info.get(&profile)),
                path,
                prev_bundled_path,
            );
            inv.bundled = Some(crate::types::BinaryEntry {
                path: path.clone(),
                info: Some(info),
            });
        }
        if let Some((path, info)) = &foundry {
            let info = merge_probed_version(
                enrich(info.clone(), &build_profile),
                prev_foundry_info.or_else(|| prev_active_info.get(&profile)),
                path,
                prev_foundry_path,
            );
            inv.foundry = Some(crate::types::BinaryEntry {
                path: path.clone(),
                info: Some(info),
            });
        }
        if let Some((path, info)) = &catalog {
            let info = merge_probed_version(
                enrich(info.clone(), &build_profile),
                prev_catalog_info.or_else(|| prev_active_info.get(&profile)),
                path,
                prev_catalog_path,
            );
            inv.catalog = Some(crate::types::BinaryEntry {
                path: path.clone(),
                info: Some(info),
            });
        }

        let pref = source_pref
            .get(&profile)
            .map(|s| s.as_str())
            .filter(|s| is_known_source(s));

        // Explicit pref if that source exists; otherwise the deterministic default (no mtime).
        // Compare using the merged probed BuildInfo in `inv` (not the raw mtime placeholders).
        let inv_pair = |e: &Option<crate::types::BinaryEntry>| -> Option<(String, BuildInfo)> {
            e.as_ref()
                .and_then(|b| b.info.clone().map(|i| (b.path.clone(), i)))
        };
        let resolved_bundled = inv_pair(&inv.bundled);
        let resolved_foundry = inv_pair(&inv.foundry);
        let resolved_catalog = inv_pair(&inv.catalog);
        let source = match pref {
            Some(SOURCE_CATALOG) if catalog.is_some() => SOURCE_CATALOG,
            Some(SOURCE_BUNDLED) if show_bundled_as_nsis.is_some() => SOURCE_BUNDLED,
            Some(SOURCE_FOUNDRY) if foundry.is_some() => SOURCE_FOUNDRY,
            _ => auto_pick_source(&resolved_bundled, &resolved_foundry, &resolved_catalog),
        };

        let active = match source {
            SOURCE_CATALOG => catalog
                .clone()
                .or(show_bundled_as_nsis.clone())
                .or(foundry.clone()),
            SOURCE_BUNDLED => show_bundled_as_nsis
                .clone()
                .or(catalog.clone())
                .or(foundry.clone()),
            SOURCE_FOUNDRY => foundry
                .clone()
                .or(show_bundled_as_nsis.clone())
                .or(catalog.clone()),
            _ => show_bundled_as_nsis.or(catalog).or(foundry),
        };

        if let Some((path, info)) = active {
            let from_inv = match source {
                SOURCE_CATALOG => inv.catalog.as_ref().and_then(|e| e.info.clone()),
                SOURCE_BUNDLED => inv.bundled.as_ref().and_then(|e| e.info.clone()),
                SOURCE_FOUNDRY => inv.foundry.as_ref().and_then(|e| e.info.clone()),
                _ => None,
            };
            let info = from_inv.unwrap_or_else(|| {
                merge_probed_version(
                    enrich(info, &build_profile),
                    prev_active_info.get(&profile),
                    &path,
                    None,
                )
            });
            p.binary_path_per_env.insert(profile.to_string(), path);
            p.build_info_per_env.insert(profile.to_string(), info);
        } else {
            p.binary_path_per_env.remove(&profile);
            p.build_info_per_env.remove(&profile);
            // Preference stays — user intent survives missing disk rows.
        }

        if inv.bundled.is_some() || inv.foundry.is_some() || inv.catalog.is_some() {
            p.inventory_per_env.insert(profile.to_string(), inv);
        }
    }

    sync_main_binary_path(p);
}

/// Set intent preference only (`foundry` | `bundled` | `catalog`). Does not resolve paths.
pub fn set_profile_source(p: &mut ProviderConfig, profile: &str, source: &str) -> Result<(), String> {
    if !is_known_source(source) {
        return Err(format!(
            "Invalid binary source '{}' (use foundry | bundled | catalog)",
            source
        ));
    }
    p.binary_source_per_env
        .insert(profile.to_string(), source.to_string());
    // Keep downloaded_version so catalog inventory remains selectable after REVERT to bundled.
    Ok(())
}

/// Set preference and re-scan/resolve active path. Single entry for Foundry/catalog/UI.
pub fn activate_profile_source(
    p: &mut ProviderConfig,
    profile: &str,
    source: &str,
) -> Result<(), String> {
    set_profile_source(p, profile, source)?;
    resolve_provider_binaries(p);
    Ok(())
}

/// Re-scan inventory + recompute active paths from existing preference.
pub fn resolve_after_source_change(p: &mut ProviderConfig) {
    resolve_provider_binaries(p);
}

fn sync_main_binary_path(p: &mut ProviderConfig) {
    let default_profile = crate::config::DEFAULT_BINARY_PROFILE;
    if let Some(path) = p.binary_path_per_env.get(default_profile) {
        p.binary_path = path.clone();
        return;
    }
    if let Some((_, path)) = p.binary_path_per_env.iter().next() {
        p.binary_path = path.clone();
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;

    fn entry(name: &str) -> Option<(String, BuildInfo)> {
        Some((
            name.to_string(),
            BuildInfo {
                version: name.to_string(),
                build_date: "2026-10-25 02:00".into(),
                cuda_version: None,
                cuda_architectures: None,
            },
        ))
    }

    fn build_entry(build: u64) -> Option<(String, BuildInfo)> {
        Some((
            format!("C:/engines/b{build}"),
            BuildInfo {
                version: format!("b{build}-6050b467"),
                build_date: "2026-10-25 02:00".into(),
                cuda_version: None,
                cuda_architectures: None,
            },
        ))
    }

    /// Newest engine build wins, regardless of source. Identity, not file mtime, decides.
    #[test]
    fn newest_build_wins_without_a_preference() {
        assert_eq!(
            auto_pick_source(&build_entry(11869), &build_entry(11887), &build_entry(11870)),
            SOURCE_FOUNDRY
        );
        assert_eq!(
            auto_pick_source(&build_entry(11869), &build_entry(11870), &build_entry(11871)),
            SOURCE_CATALOG
        );
        assert_eq!(
            auto_pick_source(&build_entry(11900), &build_entry(11887), &build_entry(11870)),
            SOURCE_BUNDLED
        );
    }

    /// Higher upstream semver wins even when a shallow local clone has a lower commit count.
    #[test]
    fn newer_semver_beats_higher_shallow_build_number() {
        let older_pack = entry("1.1.0-dev (build 12949)");
        let newer_local = entry("1.1.1-dev (build 755)");
        let bundled = entry("0.9.0-dev (build 12192)");
        assert_eq!(
            auto_pick_source(&bundled, &newer_local, &older_pack),
            SOURCE_FOUNDRY
        );
        assert_eq!(
            compare_engine_identity("1.1.1-dev (build 755)", "", "1.1.0-dev", "b12949-ee467158"),
            Some(std::cmp::Ordering::Greater)
        );
        assert_eq!(
            compare_engine_identity("1.1.0-dev (build 12949)", "", "1.1.0-dev", "b12950-aaaaaaaa"),
            Some(std::cmp::Ordering::Less)
        );
    }

    /// Unreadable identities keep the deterministic fallback: pack > local build > seed.
    #[test]
    fn unknown_identities_fall_back_to_source_priority() {
        assert_eq!(auto_pick_source(&entry("f"), &None, &entry("c")), SOURCE_CATALOG);
        assert_eq!(auto_pick_source(&entry("f"), &entry("c"), &None), SOURCE_FOUNDRY);
        assert_eq!(auto_pick_source(&entry("c"), &None, &None), SOURCE_BUNDLED);
        assert_eq!(auto_pick_source(&None, &None, &None), SOURCE_BUNDLED);
    }
}

