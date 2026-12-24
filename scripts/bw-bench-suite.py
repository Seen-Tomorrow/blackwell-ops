#!/usr/bin/env python3
"""Reusable Blackwell OPS kernel, scheduler, and stability benchmark/validation harness.

Drives `llama-server.exe` directly with scrubbed portable CUDA paths and isolated ports so
kernel/scheduler A/B sweeps (`BW_FAST`, `AR_GRAPH`, `AR_P2P`, `kv_unified`, `SPEC`, concurrencies)
run rapidly with:
  - Hang watchdog timeout + automatic `nvidia-smi`, `/vitals`, and stderr tail diagnostics on stall
  - Deterministic `temp=0` correctness comparison against baseline (exact match + prefix divergence)
  - Multi-wave TG concurrency sweeps (`code` / `json` styles) and PP sweeps (e.g. 2048 / 8192)
  - Live `/vitals` delta & state capture (CUDA graphs, fallbacks, BW fast hits, sampling ms, KV mode)
  - Clean JSON + Markdown comparison report output

Examples:
    python scripts/bw-bench-suite.py --list-models
    python scripts/bw-bench-suite.py --models dsv4-1017 --sweep ab-graph --concurrencies 8,24,48 --waves 2 --out tmp/dsv4-1017
    python scripts/bw-bench-suite.py --models all --sweep ab-graph --concurrencies 1,24 --pp-tokens 2048 --out tmp/suite
    python scripts/bw-bench-suite.py --models qwen38-27b --sweep custom \\
        --variants "base:BW_FAST=0,AR_GRAPH=0;bw_arg:BW_FAST=1,AR_GRAPH=1;chunk128:BW_FAST=1,AR_GRAPH=1,AR_CHUNK=128"
"""

from __future__ import annotations

import argparse
import concurrent.futures
import dataclasses
import datetime
import hashlib
import json
import os
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
if hasattr(sys.stderr, "reconfigure"):
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_APP_ROOT = REPO_ROOT / "src-tauri" / "target" / "debug"

PROFILE_CUDA_VERSIONS: dict[str, list[str]] = {
    "exp": ["v13.5", "v13.4", "v12.9"],
    "edge": ["v13.4", "v13.5", "v12.9"],
    "stable": ["v12.9", "v13.4", "v13.5"],
}


@dataclasses.dataclass(frozen=True)
class ModelPreset:
    key: str
    label: str
    model_path: str
    ctx: int = 65536
    batch: int = 2048
    ubatch: int = 1024
    split_mode: str = "tensor"
    kv_unified: bool = True
    flash_attn: str = "on"
    cache_type_k: str | None = None
    cache_type_v: str | None = None
    ple_path: str | None = None
    draft_path: str | None = None
    spec_type: str | None = None
    spec_n_max: int = 8
    spec_p_min: float = 0.0
    default_concurrencies: tuple[int, ...] = (1, 16, 24)
    default_pp: tuple[int, ...] = (2048, 8192)
    extra_args: tuple[str, ...] = ()
    extra_env: tuple[tuple[str, str], ...] = ()


MODEL_PRESETS: dict[str, ModelPreset] = {
    "qwen38-27b": ModelPreset(
        key="qwen38-27b",
        label="Qwen3.8-27B Q4_K_M",
        model_path=r"C:\AI-MASTER\models\unsloth\Qwen3.8-27B-GGUF\Qwen3.8-27B-Q4_K_M.gguf",
        ctx=65536,
        batch=2048,
        ubatch=1024,
        split_mode="tensor",
        kv_unified=True,
        draft_path=r"C:\AI-MASTER\models\z-lab\Qwen3.8-27B-DFlash2-GGUF\Qwen3.8-27B-DFlash2-Q8_0.gguf",
        spec_type="draft-dflash2",
        spec_n_max=8,
        spec_p_min=0.0,
        default_concurrencies=(1, 24, 32),
        default_pp=(2048, 8192),
    ),
    "ornith-35b": ModelPreset(
        key="ornith-35b",
        label="Ornith-1.0-35B UD-Q4_K_XL",
        model_path=r"C:\AI-MASTER\models\unsloth\Ornith-1.0-35B-GGUF\Ornith-1.0-35B-UD-Q4_K_XL.gguf",
        ctx=65536,
        batch=2048,
        ubatch=1024,
        split_mode="tensor",
        kv_unified=True,
        default_concurrencies=(1, 24, 32),
        default_pp=(2048, 8192),
    ),
    "qwen38-flash": ModelPreset(
        key="qwen38-flash",
        label="Qwen3.8-Flash-Next UD-Q4_K_XL",
        model_path=r"C:\AI-MASTER\models\unsloth\Qwen3.8-Flash-Next-GGUF\UD-Q4_K_XL\Qwen3.8-Flash-Next-UD-Q4_K_XL-00001-of-00004.gguf",
        ctx=131072,
        batch=2048,
        ubatch=1024,
        split_mode="tensor",
        kv_unified=True,
        draft_path=r"C:\AI-MASTER\models\unsloth\Qwen3.8-Flash-Next-GGUF\UD-Q4_K_XL\mtp-Qwen3.8-Flash-Next-Q8_0.gguf",
        spec_type="draft-mtp",
        spec_n_max=4,
        spec_p_min=0.0,
        default_concurrencies=(1, 24, 48),
        default_pp=(2048, 8192),
    ),
    "qwen4-35b": ModelPreset(
        key="qwen4-35b",
        label="Qwen4-35B-A3B UD-Q8_K_XL",
        model_path=r"C:\AI-MASTER\models\unsloth\Qwen4-35B-A3B-GGUF\UD-Q8_K_XL\Qwen4-35B-A3B-UD-Q8_K_XL-00001-of-00002.gguf",
        ctx=131072,
        batch=2048,
        ubatch=1024,
        split_mode="tensor",
        kv_unified=True,
        draft_path=r"C:\AI-MASTER\models\foobarbif\Qwen4-35B-A3B-DFlash2-GGUF\dflash2-Qwen4-35B-A3B-Q8_0.gguf",
        spec_type="draft-dflash2",
        spec_n_max=8,
        spec_p_min=0.0,
        default_concurrencies=(1, 24, 32),
        default_pp=(2048, 8192),
    ),
    "dsv4-1017": ModelPreset(
        key="dsv4-1017",
        label="DSV4.1-Flash-1017 UD-IQ2_XXS",
        model_path=r"C:\AI-MASTER\models\unsloth\DeepSeek-V4.1-Flash-1017-GGUF\UD-IQ2_XXS\DeepSeek-V4.1-Flash-1017-UD-IQ2_XXS-00001-of-00006.gguf",
        ctx=262144,
        batch=4096,
        ubatch=1024,
        split_mode="tensor",
        kv_unified=True,  # true unified DSV4.1 KV (~575 MiB @ 256K np=48 via dsv4-unified-kv.patch)
        draft_path=r"C:\AI-MASTER\models\unsloth\DeepSeek-V4.1-Flash-1017-GGUF\dspark\dspark-DeepSeek-V4.1-Flash-1017-BF16.gguf",
        spec_type="draft-dspark",
        spec_n_max=8,
        spec_p_min=0.0,
        default_concurrencies=(8, 24, 48),
        default_pp=(2048, 8192),
        extra_args=("--moe-cache-mib", "0", "--moe-cache-cpu-share", "0"),
    ),
    "dsv4-1214": ModelPreset(
        key="dsv4-1214",
        label="DSV4.1-Flash-1214 UD-Q2_K_XL + Engram",
        model_path=r"C:\AI-MASTER\models\unsloth\DeepSeek-V4.1-Flash-1214-GGUF\UD-Q2_K_XL\DeepSeek-V4.1-Flash-1214-UD-Q2_K_XL-00001-of-00007.gguf",
        ple_path=r"C:\AI-MASTER\models\model_EXTRAS\engram\unsloth__DeepSeek-V4.1-Flash-1214-GGUF__DeepSeek-V4.1-Flash-1214-engram-IQ4_NL.gguf_file",
        ctx=262144,
        batch=2048,
        ubatch=1024,
        split_mode="tensor",
        kv_unified=True,
        cache_type_k="q8_0",
        cache_type_v="q8_0",
        draft_path=r"C:\AI-MASTER\models\model_EXTRAS\draft\unsloth__DeepSeek-V4.1-Flash-1214-GGUF__dspark-DeepSeek-V4.1-Flash-1214-BF16.gguf",
        spec_type="draft-dspark",
        spec_n_max=5,
        spec_p_min=0.0,
        default_concurrencies=(8, 24, 48),
        default_pp=(2048, 8192),
        extra_args=("--moe-cache-mib", "0", "--moe-cache-cpu-share", "0", "--spec-draft-n-ubatch", "128"),
        extra_env=(
            ("LLAMA_REAP_PROFILE", r"C:\AI-MASTER\models\model_EXTRAS\reap\DeepSeek-V4.1-Flash-1214__coder.reap"),
            ("LLAMA_REAP_PRUNE_PCT", "20"),
        ),
    ),
}


@dataclasses.dataclass
class Variant:
    name: str
    bw_fast: int = 1
    ar_graph: int = 1
    ar_p2p: int = 1
    pdl: int = 1
    fast_cpu_sampling: int = 1
    bw_min_n: int = 32
    ar_chunk: int | None = None
    kv_unified: bool | None = None  # None = inherit model preset
    spec: bool = False
    extra_env: dict[str, str] = dataclasses.field(default_factory=dict)

    def to_env(self) -> dict[str, str]:
        env = {
            "GGML_CUDA_P2P": str(self.ar_p2p),
            "GGML_CUDA_AR_P2P": str(self.ar_p2p),
            "GGML_CUDA_AR_GRAPH": str(self.ar_graph),
            "GGML_CUDA_BLACKWELL_FAST": str(self.bw_fast),
            "GGML_CUDA_BLACKWELL_FAST_MIN_N": str(self.bw_min_n),
            "GGML_CUDA_PDL": str(self.pdl),
            "LLAMA_FAST_CPU_SAMPLING": str(self.fast_cpu_sampling),
        }
        if self.ar_chunk is not None:
            env["GGML_CUDA_AR_GRAPH_CHUNK_NODES"] = str(self.ar_chunk)
        env.update(self.extra_env)
        return env


def build_sweep_variants(sweep: str, custom_spec: str | None) -> list[Variant]:
    if sweep == "quick":
        return [Variant(name="full", bw_fast=1, ar_graph=1, ar_p2p=1)]
    if sweep == "ab-graph":
        return [
            Variant(name="arg_off", bw_fast=1, ar_graph=0, ar_p2p=1),
            Variant(name="arg_on", bw_fast=1, ar_graph=1, ar_p2p=1),
        ]
    if sweep == "ab-all":
        return [
            Variant(name="base_off", bw_fast=0, ar_graph=0, ar_p2p=1),
            Variant(name="bw_only", bw_fast=1, ar_graph=0, ar_p2p=1),
            Variant(name="arg_only", bw_fast=0, ar_graph=1, ar_p2p=1),
            Variant(name="full", bw_fast=1, ar_graph=1, ar_p2p=1),
        ]
    if sweep == "ab-p2p":
        return [
            Variant(name="p2p_off", bw_fast=1, ar_graph=0, ar_p2p=0),
            Variant(name="p2p_on", bw_fast=1, ar_graph=0, ar_p2p=1),
            Variant(name="p2p_graph", bw_fast=1, ar_graph=1, ar_p2p=1),
        ]
    if sweep == "ab-kv":
        return [
            Variant(name="kv_split", bw_fast=1, ar_graph=1, ar_p2p=1, kv_unified=False),
            Variant(name="kv_unified", bw_fast=1, ar_graph=1, ar_p2p=1, kv_unified=True),
        ]
    if sweep == "ab-spec":
        return [
            Variant(name="spec_off", bw_fast=1, ar_graph=1, ar_p2p=1, spec=False),
            Variant(name="spec_on", bw_fast=1, ar_graph=1, ar_p2p=1, spec=True),
        ]
    if sweep == "dsv4-stress":
        return [
            Variant(name="spec_off_arg0", bw_fast=1, ar_graph=0, ar_p2p=1, spec=False),
            Variant(name="spec_off_arg1", bw_fast=1, ar_graph=1, ar_p2p=1, spec=False),
            Variant(name="dspark_arg0", bw_fast=1, ar_graph=0, ar_p2p=1, spec=True),
            Variant(name="dspark_arg1", bw_fast=1, ar_graph=1, ar_p2p=1, spec=True),
        ]
    if sweep == "custom":
        if not custom_spec:
            raise ValueError("--sweep custom requires --variants")
        out: list[Variant] = []
        for item in custom_spec.split(";"):
            item = item.strip()
            if not item:
                continue
            if ":" in item:
                name, kvs = item.split(":", 1)
            else:
                name, kvs = item, ""
            v = Variant(name=name.strip())
            for pair in kvs.split(","):
                pair = pair.strip()
                if not pair or "=" not in pair:
                    continue
                k, val = [x.strip() for x in pair.split("=", 1)]
                ku = k.upper()
                if ku == "BW_FAST":
                    v.bw_fast = int(val)
                elif ku == "AR_GRAPH":
                    v.ar_graph = int(val)
                elif ku == "AR_P2P":
                    v.ar_p2p = int(val)
                elif ku == "PDL":
                    v.pdl = int(val)
                elif ku == "FAST_SAMPLING":
                    v.fast_cpu_sampling = int(val)
                elif ku == "BW_MIN_N":
                    v.bw_min_n = int(val)
                elif ku == "AR_CHUNK":
                    v.ar_chunk = int(val)
                elif ku in ("KVU", "KV_UNIFIED"):
                    v.kv_unified = val.lower() not in ("0", "false", "off", "no")
                elif ku == "SPEC":
                    v.spec = val.lower() not in ("0", "false", "off", "no")
                else:
                    v.extra_env[k] = val
            out.append(v)
        if not out:
            raise ValueError("--variants parsed empty")
        return out
    raise ValueError(f"unknown sweep: {sweep}")


def resolve_server_and_cuda(app_root: Path, profile: str, server_override: str | None, cuda_override: str | None) -> tuple[Path, Path | None]:
    if server_override:
        server = Path(server_override)
    else:
        server = app_root / "foundry" / "artifacts" / "ggml-master" / profile / "Release" / "llama-server.exe"
    if not server.is_file():
        raise FileNotFoundError(f"llama-server.exe not found: {server}")

    if cuda_override:
        cuda_bin = Path(cuda_override)
        return server, cuda_bin if cuda_bin.is_dir() else None

    for ver in PROFILE_CUDA_VERSIONS.get(profile, ["v13.5", "v13.4", "v12.9"]):
        for base in (app_root / "sdk" / "backends" / "cuda", app_root / "toolchain" / "cuda"):
            cand = base / ver / "bin"
            if cand.is_dir():
                return server, cand
    return server, None


def scrubbed_env(server_exe: Path, cuda_bin: Path | None, extra: dict[str, str]) -> dict[str, str]:
    env = dict(os.environ)
    # Drop foreign NVIDIA CUDA Toolkit bin entries so the selected portable runtime always wins.
    raw_path = env.get("PATH", "")
    kept = [
        p for p in raw_path.split(os.pathsep)
        if p and "nvidia gpu computing toolkit" not in p.lower()
    ]
    prepend: list[str] = [str(server_exe.parent)]
    if cuda_bin is not None:
        x64_dir = cuda_bin / "x64"
        if x64_dir.is_dir():
            prepend.append(str(x64_dir))
        prepend.append(str(cuda_bin))
    env["PATH"] = os.pathsep.join(prepend + kept)
    env.update(extra)
    return env


def http_json(url: str, payload: dict[str, Any] | None = None, timeout_s: float = 30.0) -> tuple[int, dict[str, Any] | None, str]:
    data = json.dumps(payload).encode("utf-8") if payload is not None else None
    headers = {"Content-Type": "application/json"} if data is not None else {}
    req = urllib.request.Request(url, data=data, headers=headers, method="POST" if data is not None else "GET")
    try:
        with urllib.request.urlopen(req, timeout=timeout_s) as resp:
            body = resp.read().decode("utf-8", errors="replace")
            try:
                return resp.status, json.loads(body), ""
            except json.JSONDecodeError:
                return resp.status, None, body[:300]
    except urllib.error.HTTPError as exc:
        body = exc.read().decode("utf-8", errors="replace") if exc.fp else str(exc)
        return exc.code, None, body[:300]
    except Exception as exc:  # noqa: BLE001
        return 0, None, str(exc)


def query_nvidia_smi() -> str:
    try:
        out = subprocess.check_output(
            [
                "nvidia-smi",
                "--query-gpu=index,utilization.gpu,utilization.memory,memory.used,memory.total,power.draw,temperature.gpu",
                "--format=csv,noheader",
            ],
            stderr=subprocess.STDOUT,
            timeout=5,
        )
        return out.decode("utf-8", errors="replace").strip()
    except Exception as exc:  # noqa: BLE001
        return f"<nvidia-smi failed: {exc}>"


def make_tg_prompt(style: str, req_idx: int, wave_idx: int) -> str:
    if style == "json":
        return (
            f"You are generating structured telemetry fixture #{wave_idx}-{req_idx}.\n"
            "Return a valid JSON object containing keys `service_id`, `region`, `shards` (array of 12 objects "
            "each with `id`, `latency_ms`, `qps`, `error_rate`, `healthy`), and `summary`.\n"
            "Output ONLY raw JSON starting with `{`:\n{"
        )
    return (
        f"// Module bench_worker_{wave_idx}_{req_idx}.rs\n"
        "// Implement a lock-free ring buffer and work-stealing scheduler in Rust with unit tests.\n"
        "// Include detailed doc comments, atomic ordering rationale, and edge-case handling.\n\n"
        "use std::sync::atomic::{AtomicUsize, Ordering};\n\n"
        "pub struct RingBuffer<T> {\n"
    )


def make_pp_prompt(target_tokens: int) -> str:
    # Calibrated on Qwen/DSV4 tokenizers (~106 tokens per block).
    unit = (
        "fn compute_tile_{i:04d}(acc: &mut [f32; 16], lhs: &[f32; 16], rhs: &[f32; 16]) -> f32 {{\n"
        "    let mut sum = 0.0f32;\n"
        "    for k in 0..16 {{\n"
        "        acc[k] = acc[k].mul_add(0.999, lhs[k] * rhs[k] + {i}.0 * 1e-4);\n"
        "        sum += acc[k];\n"
        "    }}\n"
        "    sum\n"
        "}}\n"
    )
    n_blocks = max(4, int(target_tokens / 108))
    body = "".join(unit.format(i=i) for i in range(n_blocks))
    return (
        f"// Synthetic prefill benchmark target ~{target_tokens} tokens\n"
        + body
        + "\n// Summarize the time complexity in one sentence:\n"
    )


DETERMINISM_PROMPT = (
    "Write a concise, deterministic Rust implementation of binary search over a sorted slice `&[i64]` "
    "returning `Result<usize, usize>`, followed by two short assertions:\n\n```rust\n"
)


class ManagedServer:
    def __init__(self, cmd: list[str], env: dict[str, str], port: int, log_path: Path):
        self.cmd = cmd
        self.env = env
        self.port = port
        self.log_path = log_path
        self.proc: subprocess.Popen[bytes] | None = None
        self._log_fh = None

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def start(self, boot_timeout_s: float) -> tuple[bool, float, str]:
        self.log_path.parent.mkdir(parents=True, exist_ok=True)
        self._log_fh = open(self.log_path, "wb")
        t0 = time.perf_counter()
        creationflags = getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
        self.proc = subprocess.Popen(
            self.cmd,
            env=self.env,
            stdout=self._log_fh,
            stderr=subprocess.STDOUT,
            creationflags=creationflags,
        )
        deadline = time.perf_counter() + boot_timeout_s
        while time.perf_counter() < deadline:
            rc = self.proc.poll()
            if rc is not None:
                return False, time.perf_counter() - t0, f"exited during boot (rc={hex(rc & 0xFFFFFFFF)} / {rc})"
            code, body, _ = http_json(f"{self.base_url}/health", timeout_s=2.0)
            if code == 200 and isinstance(body, dict) and body.get("status") == "ok":
                return True, time.perf_counter() - t0, "ok"
            time.sleep(0.5)
        return False, time.perf_counter() - t0, f"boot timed out after {boot_timeout_s:.0f}s"

    def is_alive(self) -> bool:
        return self.proc is not None and self.proc.poll() is None

    def exit_code(self) -> int | None:
        return None if self.proc is None else self.proc.poll()

    def get_vitals(self, timeout_s: float = 3.0) -> dict[str, Any] | None:
        code, body, _ = http_json(f"{self.base_url}/vitals", timeout_s=timeout_s)
        return body if code == 200 and isinstance(body, dict) else None

    def stderr_tail(self, max_lines: int = 35) -> str:
        try:
            if self._log_fh is not None:
                self._log_fh.flush()
            text = self.log_path.read_text(encoding="utf-8", errors="replace")
            lines = text.splitlines()
            return "\n".join(lines[-max_lines:])
        except OSError:
            return ""

    def stop(self) -> None:
        if self.proc is not None:
            if self.proc.poll() is None:
                try:
                    self.proc.terminate()
                    self.proc.wait(timeout=8)
                except Exception:  # noqa: BLE001
                    try:
                        self.proc.kill()
                        self.proc.wait(timeout=5)
                    except Exception:  # noqa: BLE001
                        pass
            self.proc = None
        if self._log_fh is not None:
            try:
                self._log_fh.close()
            except OSError:
                pass
            self._log_fh = None


def summarize_vitals(v: dict[str, Any] | None) -> dict[str, Any]:
    if not v:
        return {}
    cuda = v.get("cuda") or {}
    perf = v.get("perf") or {}
    srv = v.get("server") or {}
    cfg = v.get("config") or {}
    return {
        "graph_launches": cuda.get("graph_launches", 0),
        "graph_captures": cuda.get("graph_captures", 0),
        "graph_fallbacks": cuda.get("graph_fallbacks", 0),
        "graph_last_fallback_op": cuda.get("graph_last_fallback_op", ""),
        "bw_fast_enabled": cuda.get("bw_fast_enabled", False),
        "bw_fast_mm_hits": cuda.get("bw_fast_mm_hits", 0),
        "bw_fast_moe_hits": cuda.get("bw_fast_moe_hits", 0),
        "bw_fast_fattn_hits": cuda.get("bw_fast_fattn_hits", 0),
        "bw_fast_repack_cache_mib": cuda.get("bw_fast_repack_cache_mib", 0.0),
        "pdl_enabled": cuda.get("pdl_enabled", False),
        "p2p_env_enabled": cuda.get("p2p_env_enabled", False),
        "graphs_reused": perf.get("graphs_reused", 0),
        "graph_reallocs_same": perf.get("graph_reallocs_same", 0),
        "graph_reallocs_diff": perf.get("graph_reallocs_diff", 0),
        "avg_t_sampl_ms": srv.get("avg_t_sampl_ms", 0.0),
        "kv_unified": cfg.get("kv_unified", None),
        "n_parallel": cfg.get("n_parallel", 0),
        "split_mode": cfg.get("split_mode", ""),
    }


def run_determinism_check(srv: ManagedServer, det_tokens: int, timeout_s: float) -> dict[str, Any]:
    payload = {
        "prompt": DETERMINISM_PROMPT,
        "n_predict": det_tokens,
        "temperature": 0.0,
        "top_k": 1,
        "top_p": 1.0,
        "min_p": 0.0,
        "repeat_penalty": 1.0,
        "seed": 42,
        "cache_prompt": False,
        "stream": False,
    }
    t0 = time.perf_counter()
    code, body, err = http_json(f"{srv.base_url}/completion", payload=payload, timeout_s=timeout_s)
    wall_s = time.perf_counter() - t0
    if code != 200 or not isinstance(body, dict):
        return {"ok": False, "status": "ERROR" if srv.is_alive() else "CRASH", "error": err or f"HTTP {code}", "wall_s": wall_s}
    content = str(body.get("content", ""))
    timings = body.get("timings") or {}
    sha = hashlib.sha256(content.encode("utf-8")).hexdigest()[:16]
    return {
        "ok": True,
        "status": "OK",
        "sha256": sha,
        "n_chars": len(content),
        "n_predicted": timings.get("predicted_n", 0),
        "tps": timings.get("predicted_per_second", 0.0),
        "wall_s": round(wall_s, 3),
        "text": content,
    }


def compare_determinism(base_text: str, cand_text: str) -> dict[str, Any]:
    if base_text == cand_text:
        return {"exact": True, "label": "EXACT", "prefix_pct": 100.0, "first_diff_char": -1}
    n = min(len(base_text), len(cand_text))
    diff_at = n
    for i in range(n):
        if base_text[i] != cand_text[i]:
            diff_at = i
            break
    denom = max(len(base_text), len(cand_text), 1)
    pct = 100.0 * diff_at / denom
    return {"exact": False, "label": f"DIFF@{diff_at} ({pct:.0f}%)", "prefix_pct": round(pct, 1), "first_diff_char": diff_at}


def run_pp_bench(srv: ManagedServer, target_tokens: int, timeout_s: float) -> dict[str, Any]:
    payload = {
        "prompt": make_pp_prompt(target_tokens),
        "n_predict": 1,
        "temperature": 0.0,
        "seed": 42,
        "cache_prompt": False,
        "stream": False,
    }
    t0 = time.perf_counter()
    code, body, err = http_json(f"{srv.base_url}/completion", payload=payload, timeout_s=timeout_s)
    wall_s = time.perf_counter() - t0
    if code != 200 or not isinstance(body, dict):
        return {
            "target_tokens": target_tokens,
            "ok": False,
            "status": "HANG" if "timed out" in err.lower() else ("CRASH" if not srv.is_alive() else "ERROR"),
            "error": err or f"HTTP {code}",
            "wall_s": round(wall_s, 3),
        }
    timings = body.get("timings") or {}
    return {
        "target_tokens": target_tokens,
        "ok": True,
        "status": "OK",
        "prompt_n": timings.get("prompt_n", 0),
        "prompt_ms": round(float(timings.get("prompt_ms", 0.0)), 1),
        "prompt_tps": round(float(timings.get("prompt_per_second", 0.0)), 1),
        "wall_s": round(wall_s, 3),
    }


def run_tg_wave(
    srv: ManagedServer,
    concurrency: int,
    style: str,
    n_predict: int,
    wave_idx: int,
    timeout_s: float,
) -> dict[str, Any]:
    def one_req(i: int) -> tuple[int, dict[str, Any] | None, str]:
        payload = {
            "prompt": make_tg_prompt(style, i, wave_idx),
            "n_predict": n_predict,
            "temperature": 0.0,
            "top_k": 1,
            "seed": 1000 + wave_idx * 100 + i,
            "cache_prompt": False,
            "stream": False,
        }
        return http_json(f"{srv.base_url}/completion", payload=payload, timeout_s=timeout_s)

    t0 = time.perf_counter()
    done_event = threading.Event()
    results: list[tuple[int, dict[str, Any] | None, str]] = []

    with concurrent.futures.ThreadPoolExecutor(max_workers=concurrency) as pool:
        futs = [pool.submit(one_req, i) for i in range(concurrency)]
        done, not_done = concurrent.futures.wait(futs, timeout=timeout_s + 5.0)
        wall_s = time.perf_counter() - t0
        if not_done:
            for f in not_done:
                f.cancel()
            smi = query_nvidia_smi()
            vitals = srv.get_vitals(timeout_s=2.0)
            return {
                "concurrency": concurrency,
                "style": style,
                "wave": wave_idx,
                "ok": False,
                "status": "HANG",
                "completed": len(done),
                "wall_s": round(wall_s, 2),
                "nvidia_smi": smi,
                "vitals": summarize_vitals(vitals),
            }
        for f in futs:
            results.append(f.result())
    done_event.set()

    ok_bodies = [b for code, b, _ in results if code == 200 and isinstance(b, dict)]
    if len(ok_bodies) != concurrency:
        first_err = next((e or f"HTTP {c}" for c, b, e in results if c != 200 or not isinstance(b, dict)), "unknown")
        status = "CRASH" if not srv.is_alive() else ("HANG" if "timed out" in first_err.lower() else "ERROR")
        return {
            "concurrency": concurrency,
            "style": style,
            "wave": wave_idx,
            "ok": False,
            "status": status,
            "completed": len(ok_bodies),
            "error": first_err,
            "wall_s": round(wall_s, 2),
            "nvidia_smi": query_nvidia_smi() if status == "HANG" else "",
        }

    total_pred = 0
    total_drafted = 0
    total_accepted = 0
    per_req_tps: list[float] = []
    prompt_ms_list: list[float] = []
    for b in ok_bodies:
        tm = b.get("timings") or {}
        total_pred += int(tm.get("predicted_n", 0))
        per_req_tps.append(float(tm.get("predicted_per_second", 0.0)))
        prompt_ms_list.append(float(tm.get("prompt_ms", 0.0)))
        total_drafted += int(tm.get("draft_n", 0))
        total_accepted += int(tm.get("draft_n_accepted", 0))

    agg_wall_tps = total_pred / wall_s if wall_s > 0 else 0.0
    sum_req_tps = sum(per_req_tps)
    avg_req_tps = sum_req_tps / len(per_req_tps) if per_req_tps else 0.0
    acc_pct = (100.0 * total_accepted / total_drafted) if total_drafted > 0 else None

    return {
        "concurrency": concurrency,
        "style": style,
        "wave": wave_idx,
        "ok": True,
        "status": "OK",
        "completed": concurrency,
        "total_pred_tokens": total_pred,
        "wall_s": round(wall_s, 2),
        "wall_agg_tps": round(agg_wall_tps, 1),
        "sum_decode_tps": round(sum_req_tps, 1),
        "avg_slot_tps": round(avg_req_tps, 1),
        "avg_prompt_ms": round(sum(prompt_ms_list) / max(len(prompt_ms_list), 1), 1),
        "spec_acc_pct": round(acc_pct, 1) if acc_pct is not None else None,
    }


def build_server_cmd(
    server_exe: Path,
    preset: ModelPreset,
    variant: Variant,
    port: int,
    max_np: int,
    ctx_override: int | None,
    split_override: str | None,
    load_mode: str,
) -> list[str]:
    ctx = ctx_override if ctx_override is not None else preset.ctx
    split = split_override if split_override is not None else preset.split_mode
    kvu = preset.kv_unified if variant.kv_unified is None else variant.kv_unified

    cmd = [
        str(server_exe),
        "-m", preset.model_path,
        "--host", "127.0.0.1",
        "--port", str(port),
        "-c", str(ctx),
        "-np", str(max_np),
        "-b", str(preset.batch),
        "-ub", str(preset.ubatch),
        "-fa", preset.flash_attn,
        "-sm", split,
        "-ngl", "999",
        "--load-mode", load_mode,
        "--ctx-checkpoints", "0",
        "--cache-ram", "0",
        "--no-warmup",
        "--fit", "off",
        "--kv-unified" if kvu else "--no-kv-unified",
    ]
    if preset.cache_type_k:
        cmd += ["-ctk", preset.cache_type_k]
    if preset.cache_type_v:
        cmd += ["-ctv", preset.cache_type_v]
    if preset.ple_path and Path(preset.ple_path).is_file():
        cmd += ["--ple", preset.ple_path]
    if variant.spec and preset.draft_path and preset.spec_type and Path(preset.draft_path).is_file():
        cmd += [
            "-md", preset.draft_path,
            "--spec-type", preset.spec_type,
            "--spec-draft-n-max", str(preset.spec_n_max),
            "--spec-draft-p-min", str(preset.spec_p_min),
        ]
    cmd.extend(preset.extra_args)
    return cmd


def run_model_variant(
    server_exe: Path,
    cuda_bin: Path | None,
    preset: ModelPreset,
    variant: Variant,
    port: int,
    concurrencies: list[int],
    styles: list[str],
    waves: int,
    tg_tokens: int,
    pp_tokens: list[int],
    det_tokens: int,
    run_det: bool,
    timeout_s: float,
    boot_timeout_s: float,
    ctx_override: int | None,
    split_override: str | None,
    load_mode: str,
    log_dir: Path,
    extra_cli_env: dict[str, str],
) -> dict[str, Any]:
    if variant.spec and not (preset.draft_path and preset.spec_type and Path(preset.draft_path).is_file()):
        return {
            "variant": variant.name,
            "skipped": True,
            "reason": "no draft/spec config on preset",
            "ok": True,
        }

    max_np = max(concurrencies) if concurrencies else 1
    cmd = build_server_cmd(server_exe, preset, variant, port, max_np, ctx_override, split_override, load_mode)
    v_env = dict(preset.extra_env)
    v_env.update(variant.to_env())
    v_env.update(extra_cli_env)
    full_env = scrubbed_env(server_exe, cuda_bin, v_env)

    log_path = log_dir / f"{preset.key}_{variant.name}.log"
    srv = ManagedServer(cmd, full_env, port, log_path)

    print(f"\n[{preset.key} :: {variant.name}] booting (np={max_np}, kvu={preset.kv_unified if variant.kv_unified is None else variant.kv_unified}, spec={variant.spec}, BW={variant.bw_fast}, ARG={variant.ar_graph}, P2P={variant.ar_p2p})...", flush=True)
    record: dict[str, Any] = {
        "model": preset.key,
        "model_label": preset.label,
        "variant": variant.name,
        "env": v_env,
        "cmd": cmd,
        "ok": True,
        "hangs": 0,
        "crashes": 0,
        "errors": 0,
        "det": None,
        "pp": [],
        "tg": [],
        "vitals_boot": {},
        "vitals_end": {},
    }

    try:
        boot_ok, boot_s, boot_msg = srv.start(boot_timeout_s)
        record["boot_s"] = round(boot_s, 1)
        record["boot_status"] = boot_msg
        if not boot_ok:
            record["ok"] = False
            record["crashes"] += 1
            record["stderr_tail"] = srv.stderr_tail()
            print(f"  BOOT FAILED ({boot_s:.1f}s): {boot_msg}", flush=True)
            return record

        print(f"  ready in {boot_s:.1f}s", flush=True)
        record["vitals_boot"] = summarize_vitals(srv.get_vitals())

        # 1. Deterministic temp=0 check
        if run_det:
            det = run_determinism_check(srv, det_tokens, timeout_s)
            record["det"] = det
            if not det["ok"]:
                record["ok"] = False
                if det["status"] == "CRASH":
                    record["crashes"] += 1
                else:
                    record["errors"] += 1
                print(f"  DET FAILED: {det['status']} ({det.get('error', '')})", flush=True)
                record["stderr_tail"] = srv.stderr_tail()
                return record
            print(f"  DET ok: sha={det['sha256']} ({det['n_predicted']} tok, {det['tps']:.1f} t/s)", flush=True)

        # 2. PP benchmarks (skip targets that exceed per-slot context under split KV)
        eff_ctx = ctx_override if ctx_override is not None else preset.ctx
        eff_kvu = preset.kv_unified if variant.kv_unified is None else variant.kv_unified
        max_slot_ctx = eff_ctx if eff_kvu else max(512, eff_ctx // max(max_np, 1))
        for pp_n in pp_tokens:
            if pp_n > int(max_slot_ctx * 0.90):
                print(f"  PP {pp_n}: skipped (exceeds split-KV per-slot ctx {max_slot_ctx})", flush=True)
                continue
            pp_res = run_pp_bench(srv, pp_n, timeout_s)
            record["pp"].append(pp_res)
            if not pp_res["ok"]:
                record["ok"] = False
                if pp_res["status"] == "HANG":
                    record["hangs"] += 1
                elif pp_res["status"] == "CRASH":
                    record["crashes"] += 1
                else:
                    record["errors"] += 1
                print(f"  PP {pp_n} FAILED: {pp_res['status']} ({pp_res.get('error', '')})", flush=True)
                record["stderr_tail"] = srv.stderr_tail()
                if pp_res["status"] in ("HANG", "CRASH"):
                    return record
            else:
                print(f"  PP {pp_res['prompt_n']}: {pp_res['prompt_tps']:.1f} t/s ({pp_res['prompt_ms']:.1f} ms)", flush=True)

        # 3. TG concurrency waves
        for conc in concurrencies:
            for style in styles:
                for w in range(1, waves + 1):
                    tg_res = run_tg_wave(srv, conc, style, tg_tokens, w, timeout_s)
                    record["tg"].append(tg_res)
                    if not tg_res["ok"]:
                        record["ok"] = False
                        if tg_res["status"] == "HANG":
                            record["hangs"] += 1
                        elif tg_res["status"] == "CRASH":
                            record["crashes"] += 1
                        else:
                            record["errors"] += 1
                        print(f"  TG x{conc} {style} w{w}: {tg_res['status']} (done={tg_res.get('completed', 0)}/{conc}, wall={tg_res['wall_s']}s)", flush=True)
                        if tg_res.get("nvidia_smi"):
                            print(f"    nvidia-smi:\n    " + tg_res["nvidia_smi"].replace("\n", "\n    "), flush=True)
                        record["stderr_tail"] = srv.stderr_tail()
                        if tg_res["status"] in ("HANG", "CRASH"):
                            return record
                    else:
                        acc_s = f" acc={tg_res['spec_acc_pct']:.1f}%" if tg_res.get("spec_acc_pct") is not None else ""
                        print(
                            f"  TG x{conc} {style} w{w}: wall={tg_res['wall_agg_tps']:.1f} t/s "
                            f"(decode={tg_res['sum_decode_tps']:.1f}, slot={tg_res['avg_slot_tps']:.1f}, {tg_res['wall_s']}s{acc_s})",
                            flush=True,
                        )

        record["vitals_end"] = summarize_vitals(srv.get_vitals())
        ve = record["vitals_end"]
        print(
            f"  vitals: graphs={ve.get('graph_launches',0)}L/{ve.get('graph_captures',0)}C/"
            f"{ve.get('graph_fallbacks',0)}fb bw=(MM:{ve.get('bw_fast_mm_hits',0)} "
            f"MOE:{ve.get('bw_fast_moe_hits',0)} FA:{ve.get('bw_fast_fattn_hits',0)} "
            f"cache:{ve.get('bw_fast_repack_cache_mib',0):.0f}MiB) kvu={ve.get('kv_unified')}",
            flush=True,
        )
    finally:
        srv.stop()

    return record


def render_markdown(report: dict[str, Any]) -> str:
    lines: list[str] = []
    meta = report["meta"]
    lines.append(f"# Blackwell Bench & Validation Report")
    lines.append("")
    lines.append(f"- **Timestamp:** {meta['timestamp']}")
    lines.append(f"- **Profile:** `{meta['profile']}` (`{meta['server']}`)")
    lines.append(f"- **Sweep:** `{meta['sweep']}` · waves={meta['waves']} · styles={','.join(meta['styles'])} · tg_tokens={meta['tg_tokens']}")
    lines.append("")

    # Group runs by model
    by_model: dict[str, list[dict[str, Any]]] = {}
    for r in report["runs"]:
        if r.get("skipped"):
            continue
        by_model.setdefault(r["model"], []).append(r)

    for mkey, runs in by_model.items():
        label = runs[0]["model_label"]
        lines.append(f"## {label} (`{mkey}`)")
        lines.append("")

        # Determinism & Vitals summary table
        lines.append("| Variant | Status | Boot | Det (`temp=0`) | KVU | Graphs (L/C/fb) | BW Hits (MM / MOE / FA) | Cache MiB | Sampl ms |")
        lines.append("|---|---|---:|---|---|---|---|---:|---:|")
        for r in runs:
            st = "PASS" if r["ok"] else f"FAIL (H:{r['hangs']} C:{r['crashes']} E:{r['errors']})"
            det_s = "-"
            if r.get("det"):
                d = r["det"]
                cmp_s = r.get("det_compare", {}).get("label", "BASE")
                det_s = f"`{d.get('sha256', 'err')}` ({cmp_s})" if d.get("ok") else d.get("status", "ERR")
            ve = r.get("vitals_end") or r.get("vitals_boot") or {}
            fb_op = f" {ve['graph_last_fallback_op']}" if ve.get("graph_fallbacks", 0) and ve.get("graph_last_fallback_op") else ""
            graphs = f"{ve.get('graph_launches', 0)} / {ve.get('graph_captures', 0)} / {ve.get('graph_fallbacks', 0)}{fb_op}"
            bw = f"{ve.get('bw_fast_mm_hits', 0)} / {ve.get('bw_fast_moe_hits', 0)} / {ve.get('bw_fast_fattn_hits', 0)}"
            lines.append(
                f"| `{r['variant']}` | {st} | {r.get('boot_s', 0):.1f}s | {det_s} | "
                f"{ve.get('kv_unified', '?')} | {graphs} | {bw} | {ve.get('bw_fast_repack_cache_mib', 0):.1f} | "
                f"{ve.get('avg_t_sampl_ms', 0):.3f} |"
            )
        lines.append("")

        # PP comparison table
        pp_targets = sorted({p["target_tokens"] for r in runs for p in r.get("pp", [])})
        if pp_targets:
            hdr = "| Variant | " + " | ".join(f"PP {t}" for t in pp_targets) + " |"
            sep = "|---|" + "|".join("---:" for _ in pp_targets) + "|"
            lines.append(hdr)
            lines.append(sep)
            base_pp: dict[int, float] = {}
            for idx, r in enumerate(runs):
                cells = []
                for t in pp_targets:
                    hit = next((p for p in r.get("pp", []) if p["target_tokens"] == t), None)
                    if not hit:
                        cells.append("-")
                    elif not hit["ok"]:
                        cells.append(hit["status"])
                    else:
                        tps = float(hit["prompt_tps"])
                        if idx == 0:
                            base_pp[t] = tps
                            cells.append(f"**{tps:,.1f}** t/s")
                        else:
                            b = base_pp.get(t, 0.0)
                            delta = f" ({(tps - b) / b * 100:+.1f}%)" if b > 0 else ""
                            cells.append(f"{tps:,.1f} t/s{delta}")
                lines.append(f"| `{r['variant']}` | " + " | ".join(cells) + " |")
            lines.append("")

        # TG comparison table (median/mean across waves per (conc, style))
        tg_keys = sorted({(t["concurrency"], t["style"]) for r in runs for t in r.get("tg", [])})
        if tg_keys:
            hdr = "| Variant | " + " | ".join(f"TG x{c} ({s})" for c, s in tg_keys) + " |"
            sep = "|---|" + "|".join("---:" for _ in tg_keys) + "|"
            lines.append(hdr)
            lines.append(sep)
            base_tg: dict[tuple[int, str], float] = {}
            for idx, r in enumerate(runs):
                cells = []
                for k in tg_keys:
                    c, s = k
                    hits = [t for t in r.get("tg", []) if t["concurrency"] == c and t["style"] == s]
                    if not hits:
                        cells.append("-")
                    elif any(not h["ok"] for h in hits):
                        bad = next(h["status"] for h in hits if not h["ok"])
                        cells.append(f"**{bad}**")
                    else:
                        avg_wall = sum(h["wall_agg_tps"] for h in hits) / len(hits)
                        avg_dec = sum(h["sum_decode_tps"] for h in hits) / len(hits)
                        acc_vals = [h["spec_acc_pct"] for h in hits if h.get("spec_acc_pct") is not None]
                        acc_s = f", {sum(acc_vals)/len(acc_vals):.0f}%" if acc_vals else ""
                        if idx == 0:
                            base_tg[k] = avg_dec
                            cells.append(f"**{avg_dec:,.0f}** ({avg_wall:,.0f}w{acc_s})")
                        else:
                            b = base_tg.get(k, 0.0)
                            delta = f" ({(avg_dec - b) / b * 100:+.1f}%)" if b > 0 else ""
                            cells.append(f"{avg_dec:,.0f}{delta} ({avg_wall:,.0f}w{acc_s})")
                lines.append(f"| `{r['variant']}` | " + " | ".join(cells) + " |")
            lines.append("")

    # Overall verdict
    total_hangs = sum(r.get("hangs", 0) for r in report["runs"] if not r.get("skipped"))
    total_crashes = sum(r.get("crashes", 0) for r in report["runs"] if not r.get("skipped"))
    total_errors = sum(r.get("errors", 0) for r in report["runs"] if not r.get("skipped"))
    lines.append("## Verdict")
    lines.append("")
    lines.append(
        f"- **Runs:** {len([r for r in report['runs'] if not r.get('skipped')])} · "
        f"**Hangs:** {total_hangs} · **Crashes:** {total_crashes} · **Errors:** {total_errors}"
    )
    lines.append("")
    return "\n".join(lines)


def parse_args() -> argparse.Namespace:
    p = argparse.ArgumentParser(
        description="Reusable Blackwell OPS kernel/scheduler bench & validation harness.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    p.add_argument("--list-models", action="store_true", help="List built-in model presets and exit.")
    p.add_argument("--models", default="qwen38-27b", help="Comma-separated preset keys or 'all'.")
    p.add_argument("--model", help="Custom GGUF model path (bypasses --models presets).")
    p.add_argument("--draft", help="Optional custom draft model path (used with --model).")
    p.add_argument("--ple", help="Optional custom --ple Engram shard path (used with --model).")
    p.add_argument("--spec-type", default="draft-dspark", help="Spec type when using --draft with --model.")
    p.add_argument("--spec-n-max", type=int, default=8, help="Spec draft max tokens with --model.")
    p.add_argument("--profile", default="exp", choices=["exp", "edge", "stable"], help="Foundry artifact profile (default: exp).")
    p.add_argument("--app-root", default=str(DEFAULT_APP_ROOT), help="App root dir holding foundry/ and sdk/.")
    p.add_argument("--server", help="Explicit path to llama-server.exe (overrides --profile).")
    p.add_argument("--cuda-bin", help="Explicit CUDA runtime bin directory.")
    p.add_argument("--port", type=int, default=18899, help="Isolated HTTP port (default: 18899).")
    p.add_argument(
        "--sweep",
        default="ab-graph",
        choices=["quick", "ab-all", "ab-graph", "ab-p2p", "ab-kv", "ab-spec", "dsv4-stress", "custom"],
        help="Toggle sweep matrix preset (default: ab-graph).",
    )
    p.add_argument("--variants", help="Custom variant list for --sweep custom: 'name:BW_FAST=1,AR_GRAPH=1;...'")
    p.add_argument("--concurrencies", help="Comma-separated TG concurrencies (e.g. 8,16,24,32,48; 'none' skips TG).")
    p.add_argument("--styles", default="code", help="Comma-separated TG prompt styles: code,json (default: code).")
    p.add_argument("--waves", type=int, default=1, help="Consecutive TG waves per (concurrency, style) (default: 1).")
    p.add_argument("--tg-tokens", type=int, default=128, help="Tokens to generate per TG request (default: 128).")
    p.add_argument("--pp-tokens", help="Comma-separated PP target token sizes (e.g. 2048,8192; 'none' skips PP).")
    p.add_argument("--det-tokens", type=int, default=64, help="Tokens for temp=0 determinism check (default: 64).")
    p.add_argument("--no-det", action="store_true", help="Skip temp=0 determinism check.")
    p.add_argument("--ctx", type=int, help="Override context size (-c).")
    p.add_argument("--split", choices=["none", "layer", "tensor"], help="Override split mode (-sm).")
    p.add_argument("--load-mode", default="dio", help="Model load mode (default: dio).")
    p.add_argument("--timeout", type=float, default=120.0, help="Per-wave hang watchdog timeout in seconds (default: 120).")
    p.add_argument("--boot-timeout", type=float, default=300.0, help="Server boot timeout in seconds (default: 300).")
    p.add_argument("--env", action="append", default=[], help="Extra KEY=VAL env var applied to every run (repeatable).")
    p.add_argument("--out", default="tmp/bw-bench-report", help="Output path prefix for .json and .md reports.")
    return p.parse_args()


def main() -> int:
    args = parse_args()

    if args.list_models:
        for k, pr in MODEL_PRESETS.items():
            exists = Path(pr.model_path).is_file()
            draft_ok = bool(pr.draft_path and Path(pr.draft_path).is_file())
            print(
                f"  {k:14s}  [{'OK' if exists else 'MISSING':7s}]  {pr.label} "
                f"(ctx={pr.ctx}, kvu={pr.kv_unified}, spec={pr.spec_type if draft_ok else 'none'})"
            )
        return 0

    app_root = Path(args.app_root)
    server_exe, cuda_bin = resolve_server_and_cuda(app_root, args.profile, args.server, args.cuda_bin)
    variants = build_sweep_variants(args.sweep, args.variants)

    extra_cli_env: dict[str, str] = {}
    for kv in args.env:
        if "=" in kv:
            k, v = kv.split("=", 1)
            extra_cli_env[k.strip()] = v.strip()

    presets: list[ModelPreset] = []
    if args.model:
        presets.append(
            ModelPreset(
                key=Path(args.model).stem.lower()[:24],
                label=Path(args.model).name,
                model_path=args.model,
                ple_path=args.ple,
                draft_path=args.draft,
                spec_type=args.spec_type if args.draft else None,
                spec_n_max=args.spec_n_max,
            )
        )
    else:
        keys = list(MODEL_PRESETS.keys()) if args.models.strip().lower() == "all" else [k.strip() for k in args.models.split(",") if k.strip()]
        for k in keys:
            if k not in MODEL_PRESETS:
                print(f"ERROR: unknown preset '{k}'. Run --list-models.", file=sys.stderr)
                return 2
            pr = MODEL_PRESETS[k]
            if not Path(pr.model_path).is_file():
                print(f"WARNING: skipping '{k}' — GGUF missing at {pr.model_path}", file=sys.stderr)
                continue
            presets.append(pr)

    if not presets:
        print("ERROR: no runnable models found.", file=sys.stderr)
        return 2

    styles = [s.strip() for s in args.styles.split(",") if s.strip()]
    out_prefix = Path(args.out)
    out_prefix.parent.mkdir(parents=True, exist_ok=True)
    log_dir = out_prefix.parent / f"{out_prefix.name}_logs"

    print(f"Server:   {server_exe}")
    print(f"CUDA bin: {cuda_bin}")
    print(f"Models:   {', '.join(p.key for p in presets)}")
    print(f"Variants: {', '.join(v.name for v in variants)}")

    runs: list[dict[str, Any]] = []
    for pr in presets:
        if args.concurrencies is None:
            concs = list(pr.default_concurrencies)
        elif args.concurrencies.strip().lower() == "none":
            concs = []
        else:
            concs = [int(x.strip()) for x in args.concurrencies.split(",") if x.strip()]

        if args.pp_tokens is None:
            pps = list(pr.default_pp)
        elif args.pp_tokens.strip().lower() == "none":
            pps = []
        else:
            pps = [int(x.strip()) for x in args.pp_tokens.split(",") if x.strip()]

        model_runs: list[dict[str, Any]] = []
        base_det_text: str | None = None
        for v in variants:
            res = run_model_variant(
                server_exe=server_exe,
                cuda_bin=cuda_bin,
                preset=pr,
                variant=v,
                port=args.port,
                concurrencies=concs,
                styles=styles,
                waves=args.waves,
                tg_tokens=args.tg_tokens,
                pp_tokens=pps,
                det_tokens=args.det_tokens,
                run_det=not args.no_det,
                timeout_s=args.timeout,
                boot_timeout_s=args.boot_timeout,
                ctx_override=args.ctx,
                split_override=args.split,
                load_mode=args.load_mode,
                log_dir=log_dir,
                extra_cli_env=extra_cli_env,
            )
            if not res.get("skipped") and res.get("det") and res["det"].get("ok"):
                txt = res["det"]["text"]
                if base_det_text is None:
                    base_det_text = txt
                    res["det_compare"] = {"exact": True, "label": "BASE", "prefix_pct": 100.0, "first_diff_char": -1}
                else:
                    res["det_compare"] = compare_determinism(base_det_text, txt)
                    print(f"  DET vs baseline: {res['det_compare']['label']}", flush=True)
            model_runs.append(res)
            runs.append(res)

    report = {
        "meta": {
            "timestamp": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "profile": args.profile,
            "server": str(server_exe),
            "cuda_bin": str(cuda_bin) if cuda_bin else "",
            "sweep": args.sweep,
            "waves": args.waves,
            "styles": styles,
            "tg_tokens": args.tg_tokens,
        },
        "runs": runs,
    }

    json_path = out_prefix.with_suffix(".json")
    md_path = out_prefix.with_suffix(".md")
    json_path.write_text(json.dumps(report, indent=2), encoding="utf-8", newline="\n")
    md_text = render_markdown(report)
    md_path.write_text(md_text, encoding="utf-8", newline="\n")

    print("\n" + "=" * 72)
    print(md_text)
    print(f"Saved: {json_path}  |  {md_path}")

    any_fail = any(not r.get("ok", False) for r in runs if not r.get("skipped"))
    return 1 if any_fail else 0


if __name__ == "__main__":
    raise SystemExit(main())
