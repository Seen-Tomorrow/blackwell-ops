//! Pluggable multi-backend abstraction for vendor-direct portable toolchains.
//!
//! Each accelerator backend (NVIDIA CUDA today; AMD ROCm/HIP, Vulkan, Intel SYCL, NPU
//! scaffolded for future expansion) implements `BackendProvisioner` to resolve official
//! vendor redistributables, check on-disk readiness, and emit CMake/runtime env metadata.

use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AcceleratorBackend {
    Cuda,
    Rocm,
    Vulkan,
    Sycl,
    Npu,
}

impl AcceleratorBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Cuda => "cuda",
            Self::Rocm => "rocm",
            Self::Vulkan => "vulkan",
            Self::Sycl => "sycl",
            Self::Npu => "npu",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Cuda => "NVIDIA CUDA",
            Self::Rocm => "AMD ROCm / HIP",
            Self::Vulkan => "Vulkan SDK",
            Self::Sycl => "Intel oneAPI SYCL",
            Self::Npu => "NPU Runtime",
        }
    }

    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cuda" | "nvidia" => Some(Self::Cuda),
            "rocm" | "hip" | "amd" => Some(Self::Rocm),
            "vulkan" | "vk" => Some(Self::Vulkan),
            "sycl" | "oneapi" | "intel" => Some(Self::Sycl),
            "npu" => Some(Self::Npu),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn is_implemented(&self) -> bool {
        matches!(self, Self::Cuda)
    }

    #[allow(dead_code)]
    pub fn all() -> &'static [AcceleratorBackend] {
        &[
            Self::Cuda,
            Self::Rocm,
            Self::Vulkan,
            Self::Sycl,
            Self::Npu,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProvisionScope {
    RuntimeOnly,
    BuildSdk,
}

impl ProvisionScope {
    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "runtime" | "runtimeonly" | "runtime_only" | "rt" => Some(Self::RuntimeOnly),
            "build" | "buildsdk" | "build_sdk" | "sdk" | "full" => Some(Self::BuildSdk),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::RuntimeOnly => "runtime",
            Self::BuildSdk => "build",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ArchiveKind {
    Zip,
    Vsix,
    MsiWithCabs { cab_archives: Vec<ResolvedArchive> },
    SevenZip,
    RawBinary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedArchive {
    pub id: String,
    pub vendor: String,
    pub license_notice: String,
    pub url: String,
    pub filename: String,
    /// Mandatory lowercase 64-char hex SHA-256 digest.
    pub sha256: String,
    pub size_bytes: u64,
    pub kind: ArchiveKind,
    /// Relative destination directory under the toolchain root.
    pub extract_rel_dir: String,
    pub strip_top_dir: bool,
}

impl ResolvedArchive {
    /// Total compressed download size including any companion CABs for MSIs.
    pub fn total_bytes(&self) -> u64 {
        let cab_bytes: u64 = match &self.kind {
            ArchiveKind::MsiWithCabs { cab_archives } => {
                cab_archives.iter().map(|c| c.size_bytes).sum()
            }
            _ => 0,
        };
        self.size_bytes.saturating_add(cab_bytes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendReadiness {
    pub backend: AcceleratorBackend,
    pub version: String,
    pub runtime_ready: bool,
    pub build_ready: bool,
    pub missing_runtime: Vec<String>,
    pub missing_build: Vec<String>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendRuntimeEnv {
    pub path_prepend: Vec<PathBuf>,
    pub env_vars: Vec<(String, String)>,
    pub cmake_flags: Vec<String>,
}

/// Pluggable backend provisioner contract.
#[allow(dead_code)]
pub trait BackendProvisioner: Send + Sync {
    fn backend(&self) -> AcceleratorBackend;
    fn is_implemented(&self) -> bool;
    fn rel_dir_for_version(&self, version: &str) -> String;

    fn resolve_archives<'a>(
        &'a self,
        client: &'a reqwest::Client,
        version: &'a str,
        scope: ProvisionScope,
    ) -> BoxFuture<'a, Result<Vec<ResolvedArchive>, String>>;

    fn list_available_versions<'a>(
        &'a self,
        client: &'a reqwest::Client,
    ) -> BoxFuture<'a, Result<Vec<String>, String>>;

    fn check_readiness(&self, root: &Path, version: &str) -> BackendReadiness;
    fn runtime_env(&self, root: &Path, version: &str) -> BackendRuntimeEnv;
}

/// Extensible scaffold for non-CUDA accelerator backends.
struct StubBackendProvisioner {
    kind: AcceleratorBackend,
    #[allow(dead_code)]
    cmake_flag: Option<&'static str>,
    vendor_sdk_hint: &'static str,
}

impl StubBackendProvisioner {
    fn rocm() -> Self {
        Self {
            kind: AcceleratorBackend::Rocm,
            cmake_flag: Some("-DGGML_HIP=ON"),
            vendor_sdk_hint: "AMD ROCm / HIP SDK for Windows",
        }
    }

    fn vulkan() -> Self {
        Self {
            kind: AcceleratorBackend::Vulkan,
            cmake_flag: Some("-DGGML_VULKAN=ON"),
            vendor_sdk_hint: "LunarG Vulkan SDK for Windows",
        }
    }

    fn sycl() -> Self {
        Self {
            kind: AcceleratorBackend::Sycl,
            cmake_flag: Some("-DGGML_SYCL=ON"),
            vendor_sdk_hint: "Intel oneAPI DPC++/SYCL Base Toolkit",
        }
    }

    fn npu() -> Self {
        Self {
            kind: AcceleratorBackend::Npu,
            cmake_flag: None,
            vendor_sdk_hint: "OpenVINO / QNN / ONNX Runtime NPU SDK",
        }
    }
}

pub(crate) fn major_minor_of(version: &str) -> String {
    let mut parts = version.trim().split('.');
    match (parts.next(), parts.next()) {
        (Some(maj), Some(min)) if !maj.is_empty() && !min.is_empty() => format!("{maj}.{min}"),
        _ => version.trim().to_string(),
    }
}

impl BackendProvisioner for StubBackendProvisioner {
    fn backend(&self) -> AcceleratorBackend {
        self.kind
    }

    fn is_implemented(&self) -> bool {
        false
    }

    fn rel_dir_for_version(&self, version: &str) -> String {
        format!(
            "backends/{}/v{}",
            self.kind.as_str(),
            major_minor_of(version)
        )
    }

    fn resolve_archives<'a>(
        &'a self,
        _client: &'a reqwest::Client,
        _version: &'a str,
        _scope: ProvisionScope,
    ) -> BoxFuture<'a, Result<Vec<ResolvedArchive>, String>> {
        let name = self.kind.display_name();
        let hint = self.vendor_sdk_hint;
        Box::pin(async move {
            Err(format!(
                "{name} backend is scaffolded for multi-backend expansion; vendor fetcher for {hint} is not yet implemented"
            ))
        })
    }

    fn list_available_versions<'a>(
        &'a self,
        _client: &'a reqwest::Client,
    ) -> BoxFuture<'a, Result<Vec<String>, String>> {
        let name = self.kind.display_name();
        Box::pin(async move {
            Err(format!(
                "{name} backend is scaffolded for multi-backend expansion; version listing is not yet implemented"
            ))
        })
    }

    fn check_readiness(&self, _root: &Path, version: &str) -> BackendReadiness {
        BackendReadiness {
            backend: self.kind,
            version: version.to_string(),
            runtime_ready: false,
            build_ready: false,
            missing_runtime: vec![format!("{} not yet implemented", self.kind.display_name())],
            missing_build: vec![format!("{} not yet implemented", self.kind.display_name())],
        }
    }

    fn runtime_env(&self, root: &Path, version: &str) -> BackendRuntimeEnv {
        let dir = root.join(self.rel_dir_for_version(version));
        let cmake_flags = self
            .cmake_flag
            .map(|f| vec![f.to_string()])
            .unwrap_or_default();
        BackendRuntimeEnv {
            path_prepend: vec![dir.join("bin")],
            env_vars: Vec::new(),
            cmake_flags,
        }
    }
}

/// Dispatch to the concrete provisioner for `backend`.
pub fn provider_for(backend: AcceleratorBackend) -> Box<dyn BackendProvisioner> {
    match backend {
        AcceleratorBackend::Cuda => Box::new(super::nvidia_cuda::CudaProvisioner),
        AcceleratorBackend::Rocm => Box::new(StubBackendProvisioner::rocm()),
        AcceleratorBackend::Vulkan => Box::new(StubBackendProvisioner::vulkan()),
        AcceleratorBackend::Sycl => Box::new(StubBackendProvisioner::sycl()),
        AcceleratorBackend::Npu => Box::new(StubBackendProvisioner::npu()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_round_trip_and_dispatch() {
        for &b in AcceleratorBackend::all() {
            let s = b.as_str();
            assert_eq!(AcceleratorBackend::from_str_loose(s), Some(b));
            let prov = provider_for(b);
            assert_eq!(prov.backend(), b);
            assert_eq!(prov.is_implemented(), b == AcceleratorBackend::Cuda);
            let rel = prov.rel_dir_for_version("1.2.3");
            assert!(rel.starts_with(&format!("backends/{s}/v1.2")));
        }
    }

    #[test]
    fn stub_backends_expose_expected_cmake_flags() {
        let root = Path::new("toolchain");
        assert_eq!(
            provider_for(AcceleratorBackend::Rocm)
                .runtime_env(root, "6.2.0")
                .cmake_flags,
            vec!["-DGGML_HIP=ON".to_string()]
        );
        assert_eq!(
            provider_for(AcceleratorBackend::Vulkan)
                .runtime_env(root, "1.3.290")
                .cmake_flags,
            vec!["-DGGML_VULKAN=ON".to_string()]
        );
        assert_eq!(
            provider_for(AcceleratorBackend::Sycl)
                .runtime_env(root, "2025.0")
                .cmake_flags,
            vec!["-DGGML_SYCL=ON".to_string()]
        );
        assert!(provider_for(AcceleratorBackend::Npu)
            .runtime_env(root, "1.0")
            .cmake_flags
            .is_empty());
    }
}
