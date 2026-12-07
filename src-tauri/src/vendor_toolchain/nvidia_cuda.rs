//! NVIDIA CUDA official redistrib CDN resolver and readiness checker.
//!
//! Fetches `redistrib_<version>.json` directly from `developer.download.nvidia.com/compute/cuda/redist/`
//! and selects only the taxative windows-x86_64 packages needed for inference or llama.cpp compilation.

use super::backend::{
    major_minor_of, AcceleratorBackend, ArchiveKind, BackendProvisioner, BackendReadiness,
    BackendRuntimeEnv, BoxFuture, ProvisionScope, ResolvedArchive,
};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

pub const NVIDIA_REDISTRIB_BASE: &str = "https://developer.download.nvidia.com/compute/cuda/redist/";

pub struct CudaProvisioner;

pub fn redistrib_url(version: &str) -> String {
    format!("{NVIDIA_REDISTRIB_BASE}redistrib_{}.json", version.trim())
}

pub fn major_minor(version: &str) -> String {
    major_minor_of(version)
}

pub fn parse_major(version: &str) -> Result<u32, String> {
    let first = version
        .trim()
        .split('.')
        .next()
        .ok_or_else(|| format!("Empty CUDA version: '{version}'"))?;
    first
        .parse::<u32>()
        .map_err(|_| format!("Invalid CUDA major version in '{version}'"))
}

/// Taxative component list per CUDA major & scope.
/// Each entry is candidate JSON keys in priority order.
fn components_for_cuda(major: u32, scope: ProvisionScope) -> Vec<&'static [&'static str]> {
    let mut list: Vec<&'static [&'static str]> = vec![&["cuda_cudart"], &["libcublas"]];
    if matches!(scope, ProvisionScope::BuildSdk) {
        if major >= 13 {
            list.push(&["cuda_nvcc"]);
            list.push(&["libnvvm"]);
            list.push(&["cccl", "cuda_cccl"]);
            list.push(&["cuda_crt"]);
            list.push(&["libnvfatbin"]);
            list.push(&["cuda_nvml_dev"]);
        } else {
            list.push(&["cuda_nvcc"]);
            list.push(&["cuda_cccl", "cccl"]);
            list.push(&["cuda_nvml_dev"]);
        }
    }
    list
}

fn parse_size_value(v: Option<&Value>) -> Result<u64, String> {
    match v {
        Some(Value::Number(n)) => n
            .as_u64()
            .ok_or_else(|| format!("Invalid integer size in NVIDIA manifest: {n}")),
        Some(Value::String(s)) => s
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("Invalid string size in NVIDIA manifest: '{s}'")),
        _ => Err("Missing size field in NVIDIA windows-x86_64 entry".to_string()),
    }
}

pub fn parse_redistrib_archives(
    json_str: &str,
    version: &str,
    scope: ProvisionScope,
) -> Result<Vec<ResolvedArchive>, String> {
    let major = parse_major(version)?;
    let root: Value = serde_json::from_str(json_str)
        .map_err(|e| format!("Failed to parse NVIDIA redistrib_{version}.json: {e}"))?;
    let obj = root
        .as_object()
        .ok_or_else(|| format!("NVIDIA redistrib_{version}.json root is not a JSON object"))?;

    let rel_dir = format!("backends/cuda/v{}", major_minor(version));
    let mut archives = Vec::new();

    for candidates in components_for_cuda(major, scope) {
        let mut matched_key = None;
        for &key in candidates {
            if obj.contains_key(key) {
                matched_key = Some(key);
                break;
            }
        }
        let key = matched_key.ok_or_else(|| {
            format!(
                "NVIDIA redistrib_{version}.json missing expected component ({})",
                candidates.join(" | ")
            )
        })?;

        let comp = obj.get(key).and_then(|v| v.as_object()).ok_or_else(|| {
            format!("NVIDIA component '{key}' in redistrib_{version}.json is not an object")
        })?;
        let license_field = comp
            .get("license")
            .and_then(|v| v.as_str())
            .unwrap_or("NVIDIA CUDA EULA");
        let win = comp
            .get("windows-x86_64")
            .and_then(|v| v.as_object())
            .ok_or_else(|| {
                format!("NVIDIA component '{key}' lacks windows-x86_64 entry in {version}")
            })?;

        let rel_path = win
            .get("relative_path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("NVIDIA component '{key}' missing relative_path"))?;
        let sha256_raw = win
            .get("sha256")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("NVIDIA component '{key}' missing sha256"))?;
        let sha256 = sha256_raw.trim().to_ascii_lowercase();
        if sha256.len() != 64 || !sha256.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!(
                "NVIDIA component '{key}' has invalid sha256 '{sha256_raw}'"
            ));
        }
        let size_bytes = parse_size_value(win.get("size"))?;
        let filename = rel_path
            .rsplit('/')
            .next()
            .unwrap_or(rel_path)
            .to_string();

        archives.push(ResolvedArchive {
            id: format!("cuda-{version}-{key}"),
            vendor: "NVIDIA".to_string(),
            license_notice: format!("NVIDIA CUDA EULA ({license_field})"),
            url: format!("{NVIDIA_REDISTRIB_BASE}{rel_path}"),
            filename,
            sha256,
            size_bytes,
            kind: ArchiveKind::Zip,
            extract_rel_dir: rel_dir.clone(),
            strip_top_dir: true,
        });
    }

    Ok(archives)
}

pub fn parse_available_versions_html(html: &str) -> Vec<String> {
    let re = regex::Regex::new(r"redistrib_(\d+\.\d+\.\d+)\.json").expect("valid regex");
    let mut seen = HashSet::new();
    let mut versions: Vec<(u32, u32, u32, String)> = Vec::new();
    for cap in re.captures_iter(html) {
        let ver = cap[1].to_string();
        if !seen.insert(ver.clone()) {
            continue;
        }
        let mut parts = ver.split('.');
        if let (Some(a), Some(b), Some(c)) = (parts.next(), parts.next(), parts.next()) {
            if let (Ok(maj), Ok(min), Ok(pat)) =
                (a.parse::<u32>(), b.parse::<u32>(), c.parse::<u32>())
            {
                versions.push((maj, min, pat, ver));
            }
        }
    }
    versions.sort_by(|a, b| (b.0, b.1, b.2).cmp(&(a.0, a.1, a.2)));
    versions.into_iter().map(|v| v.3).collect()
}

fn has_file_in_any(base: &Path, rel_candidates: &[&str]) -> bool {
    rel_candidates.iter().any(|rel| base.join(rel).is_file())
}

impl BackendProvisioner for CudaProvisioner {
    fn backend(&self) -> AcceleratorBackend {
        AcceleratorBackend::Cuda
    }

    fn is_implemented(&self) -> bool {
        true
    }

    fn rel_dir_for_version(&self, version: &str) -> String {
        format!("backends/cuda/v{}", major_minor(version))
    }

    fn resolve_archives<'a>(
        &'a self,
        client: &'a reqwest::Client,
        version: &'a str,
        scope: ProvisionScope,
    ) -> BoxFuture<'a, Result<Vec<ResolvedArchive>, String>> {
        let ver = version.to_string();
        Box::pin(async move {
            let url = redistrib_url(&ver);
            let resp = client
                .get(&url)
                .send()
                .await
                .map_err(|e| format!("Failed to fetch {url}: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("HTTP {} fetching {url}", resp.status()));
            }
            let body = resp
                .text()
                .await
                .map_err(|e| format!("Failed to read {url}: {e}"))?;
            parse_redistrib_archives(&body, &ver, scope)
        })
    }

    fn list_available_versions<'a>(
        &'a self,
        client: &'a reqwest::Client,
    ) -> BoxFuture<'a, Result<Vec<String>, String>> {
        Box::pin(async move {
            let resp = client
                .get(NVIDIA_REDISTRIB_BASE)
                .send()
                .await
                .map_err(|e| format!("Failed to fetch {NVIDIA_REDISTRIB_BASE}: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!(
                    "HTTP {} fetching {NVIDIA_REDISTRIB_BASE}",
                    resp.status()
                ));
            }
            let html = resp
                .text()
                .await
                .map_err(|e| format!("Failed to read {NVIDIA_REDISTRIB_BASE}: {e}"))?;
            let list = parse_available_versions_html(&html);
            if list.is_empty() {
                return Err("No redistrib_<version>.json entries found in NVIDIA index".to_string());
            }
            Ok(list)
        })
    }

    fn check_readiness(&self, root: &Path, version: &str) -> BackendReadiness {
        let cuda_dir = root.join(self.rel_dir_for_version(version));
        let major = parse_major(version).unwrap_or(13);

        let rt_dlls = [
            format!("cudart64_{major}.dll"),
            format!("cublas64_{major}.dll"),
            format!("cublasLt64_{major}.dll"),
        ];
        let mut missing_runtime = Vec::new();
        for dll in &rt_dlls {
            let bin_x64 = format!("bin/x64/{dll}");
            let bin_flat = format!("bin/{dll}");
            if !has_file_in_any(&cuda_dir, &[&bin_x64, &bin_flat]) {
                missing_runtime.push(format!("bin/[x64/]{dll}"));
            }
        }

        let mut missing_build = Vec::new();
        let build_checks: &[(&str, &[&str])] = &[
            ("bin/nvcc.exe", &["bin/nvcc.exe"]),
            ("include/cuda_runtime.h", &["include/cuda_runtime.h"]),
            ("include/cublas_v2.h", &["include/cublas_v2.h"]),
            ("lib/x64/cudart.lib", &["lib/x64/cudart.lib"]),
            ("lib/x64/cublas.lib", &["lib/x64/cublas.lib"]),
            ("lib/x64/cublasLt.lib", &["lib/x64/cublasLt.lib"]),
        ];
        for (label, candidates) in build_checks {
            if !has_file_in_any(&cuda_dir, candidates) {
                missing_build.push((*label).to_string());
            }
        }
        if major >= 13 && !has_file_in_any(&cuda_dir, &["nvvm/bin/cicc.exe", "nvvm/bin/x64/cicc.exe"]) {
            missing_build.push("nvvm/bin/[x64/]cicc.exe".to_string());
        }

        let runtime_ready = missing_runtime.is_empty();
        let build_ready = runtime_ready && missing_build.is_empty();

        BackendReadiness {
            backend: AcceleratorBackend::Cuda,
            version: version.to_string(),
            runtime_ready,
            build_ready,
            missing_runtime,
            missing_build,
        }
    }

    fn runtime_env(&self, root: &Path, version: &str) -> BackendRuntimeEnv {
        let cuda_dir = root.join(self.rel_dir_for_version(version));
        let major = parse_major(version).unwrap_or(13);
        let mut path_prepend = Vec::new();
        let bin_x64 = cuda_dir.join("bin").join("x64");
        if bin_x64.is_dir() || major >= 13 {
            path_prepend.push(bin_x64);
        }
        path_prepend.push(cuda_dir.join("bin"));

        let cuda_str = cuda_dir.to_string_lossy().to_string();
        BackendRuntimeEnv {
            path_prepend,
            env_vars: vec![
                ("CUDA_PATH".to_string(), cuda_str.clone()),
                ("CUDAToolkit_ROOT".to_string(), cuda_str.clone()),
            ],
            cmake_flags: vec![
                "-DGGML_CUDA=ON".to_string(),
                format!("-DCUDAToolkit_ROOT={cuda_str}"),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cuda12_fixture() -> &'static str {
        r#"{
          "cuda_cudart": {
            "license": "cuda_cudart",
            "windows-x86_64": { "relative_path": "cuda_cudart/windows-x86_64/cuda_cudart-12.9.79-archive.zip", "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "size": 3400000 }
          },
          "libcublas": {
            "license": "libcublas",
            "windows-x86_64": { "relative_path": "libcublas/windows-x86_64/libcublas-12.9.1.4-archive.zip", "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "size": "524300000" }
          },
          "cuda_nvcc": {
            "license": "cuda_nvcc",
            "windows-x86_64": { "relative_path": "cuda_nvcc/windows-x86_64/cuda_nvcc-12.9.86-archive.zip", "sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc", "size": 121000000 }
          },
          "cuda_cccl": {
            "license": "cuda_cccl",
            "windows-x86_64": { "relative_path": "cuda_cccl/windows-x86_64/cuda_cccl-12.9.27-archive.zip", "sha256": "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd", "size": 3000000 }
          },
          "cuda_nvml_dev": {
            "license": "cuda_nvml_dev",
            "windows-x86_64": { "relative_path": "cuda_nvml_dev/windows-x86_64/cuda_nvml_dev-12.9.79-archive.zip", "sha256": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee", "size": 200000 }
          }
        }"#
    }

    fn cuda13_fixture() -> &'static str {
        r#"{
          "cuda_cudart": { "windows-x86_64": { "relative_path": "cuda_cudart/windows-x86_64/cudart.zip", "sha256": "1111111111111111111111111111111111111111111111111111111111111111", "size": "2700000" } },
          "libcublas":   { "windows-x86_64": { "relative_path": "libcublas/windows-x86_64/cublas.zip", "sha256": "2222222222222222222222222222222222222222222222222222222222222222", "size": 365000000 } },
          "cuda_nvcc":   { "windows-x86_64": { "relative_path": "cuda_nvcc/windows-x86_64/nvcc.zip", "sha256": "3333333333333333333333333333333333333333333333333333333333333333", "size": 32000000 } },
          "libnvvm":     { "windows-x86_64": { "relative_path": "libnvvm/windows-x86_64/nvvm.zip", "sha256": "4444444444444444444444444444444444444444444444444444444444444444", "size": 57000000 } },
          "cccl":        { "windows-x86_64": { "relative_path": "cccl/windows-x86_64/cccl.zip", "sha256": "5555555555555555555555555555555555555555555555555555555555555555", "size": 3800000 } },
          "cuda_crt":    { "windows-x86_64": { "relative_path": "cuda_crt/windows-x86_64/crt.zip", "sha256": "6666666666666666666666666666666666666666666666666666666666666666", "size": 200000 } },
          "libnvfatbin": { "windows-x86_64": { "relative_path": "libnvfatbin/windows-x86_64/fatbin.zip", "sha256": "7777777777777777777777777777777777777777777777777777777777777777", "size": 2200000 } },
          "cuda_nvml_dev": { "windows-x86_64": { "relative_path": "cuda_nvml_dev/windows-x86_64/nvml.zip", "sha256": "8888888888888888888888888888888888888888888888888888888888888888", "size": 200000 } }
        }"#
    }

    #[test]
    fn parses_cuda12_runtime_and_build() {
        let rt = parse_redistrib_archives(cuda12_fixture(), "12.9.2", ProvisionScope::RuntimeOnly)
            .unwrap();
        assert_eq!(rt.len(), 2);
        assert_eq!(rt[0].extract_rel_dir, "backends/cuda/v12.9");
        assert_eq!(rt[1].size_bytes, 524_300_000);

        let sdk = parse_redistrib_archives(cuda12_fixture(), "12.9.2", ProvisionScope::BuildSdk)
            .unwrap();
        assert_eq!(sdk.len(), 5);
    }

    #[test]
    fn parses_cuda13_runtime_and_build() {
        let rt = parse_redistrib_archives(cuda13_fixture(), "13.4.3", ProvisionScope::RuntimeOnly)
            .unwrap();
        assert_eq!(rt.len(), 2);
        assert_eq!(rt[0].extract_rel_dir, "backends/cuda/v13.4");

        let sdk = parse_redistrib_archives(cuda13_fixture(), "13.4.3", ProvisionScope::BuildSdk)
            .unwrap();
        assert_eq!(sdk.len(), 8);
        assert!(sdk.iter().any(|a| a.id.ends_with("-libnvvm")));
        assert!(sdk.iter().any(|a| a.id.ends_with("-cccl")));
        assert!(sdk.iter().any(|a| a.id.ends_with("-cuda_crt")));
    }

    #[test]
    fn rejects_invalid_sha256() {
        let bad = cuda12_fixture().replace(
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "not-a-sha",
        );
        let err = parse_redistrib_archives(&bad, "12.9.2", ProvisionScope::RuntimeOnly)
            .unwrap_err();
        assert!(err.contains("invalid sha256"));
    }

    #[test]
    fn parses_and_sorts_available_versions() {
        let html = r#"
          <a href='redistrib_12.9.2.json'>12.9.2</a>
          <a href='redistrib_13.4.1.json'>13.4.1</a>
          <a href='redistrib_13.5.1.json'>13.5.1</a>
          <a href='redistrib_13.4.1.json'>dup</a>
          <a href='redistrib_13.4.3.json'>13.4.3</a>
        "#;
        assert_eq!(
            parse_available_versions_html(html),
            vec!["13.5.1", "13.4.3", "13.4.1", "12.9.2"]
        );
    }

    #[test]
    fn check_readiness_handles_cuda12_and_cuda13_layouts() {
        let tmp = std::env::temp_dir().join(format!("vt-cuda-ready-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        let c12 = tmp.join("backends/cuda/v12.9");
        std::fs::create_dir_all(c12.join("bin")).unwrap();
        for f in ["cudart64_12.dll", "cublas64_12.dll", "cublasLt64_12.dll", "nvcc.exe"] {
            std::fs::write(c12.join("bin").join(f), b"x").unwrap();
        }
        std::fs::create_dir_all(c12.join("include")).unwrap();
        std::fs::write(c12.join("include/cuda_runtime.h"), b"x").unwrap();
        std::fs::write(c12.join("include/cublas_v2.h"), b"x").unwrap();
        std::fs::create_dir_all(c12.join("lib/x64")).unwrap();
        for f in ["cudart.lib", "cublas.lib", "cublasLt.lib"] {
            std::fs::write(c12.join("lib/x64").join(f), b"x").unwrap();
        }
        let r12 = CudaProvisioner.check_readiness(&tmp, "12.9.2");
        assert!(r12.runtime_ready);
        assert!(r12.build_ready);

        let c13 = tmp.join("backends/cuda/v13.4");
        std::fs::create_dir_all(c13.join("bin/x64")).unwrap();
        for f in ["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"] {
            std::fs::write(c13.join("bin/x64").join(f), b"x").unwrap();
        }
        let r13_rt = CudaProvisioner.check_readiness(&tmp, "13.4.3");
        assert!(r13_rt.runtime_ready);
        assert!(!r13_rt.build_ready);
        assert!(r13_rt
            .missing_build
            .iter()
            .any(|m| m.contains("cicc.exe")));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
