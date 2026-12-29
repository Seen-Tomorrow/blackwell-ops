# Smoke-test: cmake configure (+ optional build) for one profile using portable vendor SDK (v5).
# Verifies portable sdk/ layout still satisfies Foundry cmake (NVCC, ml64, Ninja Multi-Config, CUDAToolkit_ROOT).
param(
    [string]$Profile = "blackwell",
    [string]$AppRoot = "",
    [string]$ToolchainRoot = "",
    [string]$ProviderId = "ggml-master",
    [string]$CudaArch = "120a",
    [switch]$Build
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
if (-not $AppRoot) { $AppRoot = Join-Path $RepoRoot "src-tauri\target\debug" }

function Ensure-Dir([string]$Path) {
    if (-not (Test-Path $Path)) { New-Item -ItemType Directory -Path $Path -Force | Out-Null }
}

$Sdk = if ($ToolchainRoot) { $ToolchainRoot } else { Join-Path $AppRoot "sdk" }
$Manifest = Get-Content (Join-Path $Sdk "manifest.json") -Raw | ConvertFrom-Json
$prof = $Manifest.profiles | Where-Object { $_.id -eq $Profile } | Select-Object -First 1
if (-not $prof) { throw "Profile '$Profile' not in $Sdk\manifest.json" }

$vsKey = [string]$prof.vs_year
$cudaFull = [string]$prof.backend_version
$cudaParts = $cudaFull.Split('.')
$cudaShort = if ($cudaParts.Length -ge 2) { "$($cudaParts[0]).$($cudaParts[1])" } else { $cudaFull }

$msvcRoot = Join-Path $Sdk "host\vs\$vsKey\VC\Tools\MSVC"
$msvcPrefix = [string]$prof.msvc_prefix
$msvcVer = (Get-ChildItem -LiteralPath $msvcRoot -Directory | Where-Object { $_.Name -like "$msvcPrefix.*" } | Sort-Object Name -Descending | Select-Object -First 1).Name
if (-not $msvcVer) { throw "MSVC series $msvcPrefix not found under $msvcRoot" }

$Devcmd = Join-Path $Sdk "host\vs\$vsKey\devcmd-$msvcPrefix.bat"
if (-not (Test-Path $Devcmd)) { $Devcmd = Join-Path $Sdk "host\vs\$vsKey\devcmd.bat" }
$CudaRoot = Join-Path $Sdk "backends\cuda\v$cudaShort"
$Nvcc = Join-Path $CudaRoot "bin\nvcc.exe"
$Ml64 = Join-Path $msvcRoot "$msvcVer\bin\Hostx64\x64\ml64.exe"
$Cmake = Join-Path $Sdk "host\cmake\bin\cmake.exe"
$Ninja = Join-Path $Sdk "host\cmake\bin\ninja.exe"

foreach ($p in @($Devcmd, $Nvcc, $Ml64, $Cmake, $Ninja)) {
    if (-not (Test-Path $p)) { throw "Missing: $p" }
}

$SrcDir = Join-Path $AppRoot "foundry\engines\$ProviderId\llama.cpp"
if (-not (Test-Path $SrcDir)) {
    Write-Host "Cloning llama.cpp source for smoke test..."
    $engineRoot = Split-Path $SrcDir -Parent
    Ensure-Dir $engineRoot
    git clone --depth 1 https://github.com/ggml-org/llama.cpp.git $SrcDir
}

$WorkRoot = Join-Path $AppRoot "foundry\engines\$ProviderId\work\test-configure-$Profile"
if (Test-Path $WorkRoot) { Remove-Item $WorkRoot -Recurse -Force }
Ensure-Dir $WorkRoot

$BuildDir = Join-Path $WorkRoot "build"
$CudaVar = "CUDA_PATH_V$($cudaShort.Replace('.','_'))"
$Gen = '-G "Ninja Multi-Config"'
$ForcedCuda = "-DCMAKE_CUDA_COMPILER=`"$($Nvcc.Replace('\','/'))`" -DCUDAToolkit_ROOT=`"$($CudaRoot.Replace('\','/'))`""
$AsmFlag = "-DCMAKE_ASM_COMPILER=`"$($Ml64.Replace('\','/'))`""
$Flags = "-DLLAMA_CURL=OFF -DGGML_CUDA=ON -DGGML_NATIVE=OFF -DLLAMA_BUILD_SERVER=ON -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_EXAMPLES=OFF -DCMAKE_CUDA_ARCHITECTURES=`"$CudaArch`" -DGGML_CUDA_PEER_TO_PEER=ON"
$Ml64Bin = Split-Path $Ml64 -Parent

$bat = @"
@echo off
set "CUDA_PATH="
set "$CudaVar="
call "$Devcmd"
set "PATH=$Ml64Bin;%PATH%"
set "CUDA_PATH=$CudaRoot"
set "$CudaVar=$CudaRoot"
set "PATH=$CudaRoot\bin;%PATH%"
"$Cmake" -B "$BuildDir" -S "$SrcDir" $Gen $ForcedCuda $AsmFlag $Flags
if errorlevel 1 exit /b 1
"@
if ($Build) {
    # Product core targets only (matches Foundry default; optional cli/quantize via UI toggle).
    $bat += "`n`"$Cmake`" --build `"$BuildDir`" --config Release --target llama-server --target llama-fit-params --target llama-bench -j %NUMBER_OF_PROCESSORS%"
}

$batPath = Join-Path $WorkRoot "_test_cfg.bat"
Set-Content $batPath $bat -Encoding ASCII
$phase = if ($Build) { "configure + build" } else { "configure" }
Write-Host "Running $phase for profile '$Profile' (CUDA $cudaFull, VS $vsKey / MSVC $msvcVer)..."
Write-Host "SDK: $Sdk"
cmd /c $batPath
$code = $LASTEXITCODE
if ($code -ne 0) {
    Write-Warning "$phase exited $code"
    exit $code
} else {
    Write-Host "$phase succeeded." -ForegroundColor Green
}

# Grep CMakeCache for CUDA compiler path
$cache = Join-Path $BuildDir "CMakeCache.txt"
if (Test-Path $cache) {
    Select-String -Path $cache -Pattern 'CMAKE_CUDA_COMPILER:|CUDAToolkit_ROOT:' | ForEach-Object { Write-Host $_.Line }
}