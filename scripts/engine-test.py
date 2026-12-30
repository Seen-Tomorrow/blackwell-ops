#!/usr/bin/env python3
"""Drive the app's engine launch path from the command line.

Writes a job into `{app_root}/config/automation/queue/` and waits for the app to answer in
`results/`. The app executes the SAME `launch_engine` path the UI uses, so ports, locks,
logging and the learned store all behave exactly as they do for a real launch - no UI
scraping, no PowerShell, and no second copy of the launch logic.

Examples (DEV app root is src-tauri/target/debug):

    python scripts/engine-test.py launch --model C:/AI-MASTER/models/.../x.gguf --ctx 65536 --kv q8_0 --hold 12
    python scripts/engine-test.py launch --model ... --ctx 131072 --kv q8_0 --hold 12 --split layer
    python scripts/engine-test.py launch --model ... --ctx 131072 --hold 12 --ts 0.6,0.4

`--ts` is the placement the CLI gets: omit it to use the provider's saved `-ts` row, pass a value
to pin one, or pass `--ts ""` to force "engine chooses" (extra_params overrides the saved row).
    python scripts/engine-test.py status
    python scripts/engine-test.py stop --slot 0

After a launch with --hold the journal has a `measured` row, so:

    python scripts/forecast-compare.py <model substring>

Options default to a conservative launch (batch 2048/512 so a small card cannot OOM during a
probe sweep); pass --batch/--ubatch to match the app's usual 8192/4096.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import time
import uuid

sys.stdout.reconfigure(encoding="utf-8", errors="replace")

DEFAULT_APP_ROOT = os.path.join("src-tauri", "target", "debug")


def automation_dir(app_root: str) -> str:
    return os.path.join(app_root, "config", "automation")


def write_job(app_root: str, job: dict) -> str:
    queue = os.path.join(automation_dir(app_root), "queue")
    os.makedirs(queue, exist_ok=True)
    path = os.path.join(queue, f"{job['id']}.json")
    # Write then rename, so the watcher never reads a half-written job.
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as fh:
        json.dump(job, fh, indent=2)
    os.replace(tmp, path)
    return job["id"]


def wait_result(app_root: str, job_id: str, timeout_s: float) -> dict:
    path = os.path.join(automation_dir(app_root), "results", f"{job_id}.json")
    deadline = time.time() + timeout_s
    while time.time() < deadline:
        if os.path.exists(path):
            try:
                with open(path, encoding="utf-8") as fh:
                    return json.load(fh)
            except (OSError, json.JSONDecodeError):
                pass
        time.sleep(0.25)
    raise TimeoutError(f"no result for {job_id} within {timeout_s:.0f}s ({path})")


def launch_config(args) -> dict:
    extra = {
        "ctx": args.ctx,
        "kv_quant": args.kv,
        "split": args.split,
        "batch": args.batch,
        "ubatch": args.ubatch,
        "flash_attn": args.flash_attn,
        "offload_mode": "regular",
        "cache_ram": args.cache_ram,
        # Match the cockpit's key shape: without these the same launch lands under
        # mode=full_auto / no topo and is invisible to every UI lookup.
        "__memory_mode": args.mode,
        "__vram_topo": args.topo,
    }
    if args.device:
        extra["device"] = args.device
    # Match the cockpit: the AUTO_FIT path is what emits a --fit flag at all, and the handover
    # (TAKEOVER) runs with fit off so -ngl/-ts own placement.
    extra["__auto_vram"] = True
    # llama-server defaults --parallel to auto (4 slots, unified KV = 4x the cache); the
    # cockpit always sends 1, so a measurement without it is not the product footprint.
    extra["parallel"] = args.parallel
    extra["__fit_off"] = not args.fit_on
    if args.ts is not None:
        # An empty string is a real value: it overrides the provider's saved -ts row and means
        # "engine chooses", which is what a no-placement measurement needs.
        extra["tensor_split"] = args.ts
    # Spec / vision are launch params, not script-side filters: the same extra_params shape the
    # cockpit sends, so the learned key and the forecast see the same identity.
    if args.spec_type and args.spec_type != "none":
        extra["spec_type"] = args.spec_type
    if args.draft_model:
        key = (
            "dflash_draft_model"
            if "dflash" in args.spec_type
            else "mtp_draft_model"
            if "mtp" in args.spec_type
            else "spec_draft_model"
        )
        extra[key] = args.draft_model
    if args.vision:
        extra["vision"] = args.vision
    # The cockpit's launches use --load-mode mlock; the engine default is mmap, which boots the
    # same model roughly 3x slower (and timed the readiness check out at 63 s on DeepSeek-V4.1).
    extra["load_mode"] = args.load_mode
    config = {
        "alias": args.alias or f"TEST_{uuid.uuid4().hex[:4].upper()}",
        "model_path": args.model,
        "port": args.port,
        "backend_type": args.provider,
        "binary_profile": args.profile,
        "extra_params": extra,
    }
    return config


def print_result(payload: dict) -> int:
    if payload.get("ok"):
        result = payload.get("result") or {}
        print("OK")
        for key in (
            "slot",
            "port",
            "alias",
            "ready",
            "startup_ms",
            "stopped",
            "stop_error",
            "path",
            "recording",
            "output_path",
            "last_output_path",
            "last_file_bytes",
            "last_duration_ms",
            "encoder_used",
            "gpu_index",
            "ccd_pinned",
            "width",
            "height",
            "fps",
            "target",
            "available",
            "ffmpeg_path",
            "default_output_dir",
            "error",
        ):
            if key in result and result[key] is not None:
                print(f"  {key:18} {result[key]}")
        for key in ("weights_mib", "kv_mib", "compute_mib", "total_mib"):
            if key in result:
                print(f"  {key:12} {result[key]:.0f}")
        basis = result.get("basis") or {}
        if basis:
            points = basis.get("points") or []
            ratio = basis.get("kv_layer_ratio") or 0
            print(
                f"  basis        {basis.get('arch')} L{basis.get('layers')} "
                f"split={basis.get('split')} b{basis.get('batch')}/{basis.get('ubatch')} "
                f"points={len(points)} kv_ratio={ratio:.3f}"
            )
        return 0
    print("FAILED")
    print(f"  {payload.get('error')}")
    return 1


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument(
        "action",
        choices=[
            "launch",
            "cold",
            "status",
            "stop",
            "snapshot",
            "ui",
            "rec-start",
            "rec-stop",
            "rec-status",
            "rec-probe",
        ],
    )
    ap.add_argument("--app-root", default=DEFAULT_APP_ROOT)
    ap.add_argument("--hold", type=int, default=0, help="ms to hold after RUNNING, then stop (0 = leave running)")
    ap.add_argument("--timeout", type=float, default=240.0, help="seconds to wait for the result")
    ap.add_argument("--model")
    ap.add_argument("--ctx", type=int, default=32768)
    ap.add_argument("--kv", default="q8_0")
    ap.add_argument("--split", default="layer")
    ap.add_argument("--batch", type=int, default=2048)
    ap.add_argument("--ubatch", type=int, default=512)
    ap.add_argument("--flash-attn", default="on", dest="flash_attn")
    ap.add_argument("--cache-ram", type=int, default=16384)
    ap.add_argument("--device", default="")
    ap.add_argument("--parallel", type=int, default=1, help="--parallel slots; the cockpit uses 1")
    ap.add_argument(
        "--load-mode",
        default="mlock",
        dest="load_mode",
        help="--load-mode value; the cockpit uses mlock (mmap boots ~3x slower)",
    )
    ap.add_argument(
        "--fit-on",
        action="store_true",
        dest="fit_on",
        help="let --fit on choose placement instead of the -ts value",
    )
    ap.add_argument(
        "--ts",
        default=None,
        help="-ts the CLI receives; '' forces 'engine chooses'. Omit to use the provider's saved row.",
    )
    ap.add_argument("--mode", default="assisted", help="__memory_mode (assisted|full_auto)")
    ap.add_argument("--topo", default="96", help="__vram_topo token (manufactured GB per card)")
    ap.add_argument("--spec-type", default="none", help="spec_type (none|draft-mtp|draft-dflash|draft-dspark)")
    ap.add_argument("--draft-model", default="", help="external draft GGUF path")
    ap.add_argument("--vision", default="", help="vision param (auto=on, off=off)")
    ap.add_argument("--port", type=int, default=8899)
    ap.add_argument("--alias")
    ap.add_argument("--provider", default="ggml-master")
    ap.add_argument("--profile", default="blackwell")
    ap.add_argument("--ui", dest="ui_command", help="ui action: select-slot|memory-log|memory-log-toggle|bench-tray|bench-run-tg|bench-run-pp|bench-stop")
    ap.add_argument("--open", dest="ui_open", action="store_true", help="ui: open the target (default)");
    ap.add_argument("--close", dest="ui_close", action="store_true", help="ui: close the target")
    ap.add_argument("--slot", type=int)
    ap.add_argument("--exclude-model", dest="exclude_model")
    ap.add_argument("--id")
    ap.add_argument("--fps", type=int, default=60, help="rec-start: capture FPS (30 or 60)")
    ap.add_argument(
        "--encoder",
        default="auto",
        help="rec-start: auto | nvenc_h264 | nvenc_hevc | nvenc_av1 | amf_hevc",
    )
    ap.add_argument("--target", default="fusion", help="rec-start: fusion | window")
    ap.add_argument(
        "--quality",
        default="master",
        help="rec-start: master (X 2x BT.709 CQ 10) | native (1x CQ 12) | compact (1x CQ 18)",
    )
    ap.add_argument("--label", default="", help="rec-start: optional filename tag slug")
    ap.add_argument("--out-dir", dest="out_dir", default="", help="rec-start: custom output folder")
    ap.add_argument("--crop", default="", help="rec-start: explicit webview crop x,y,w,h (physical px)")
    ap.add_argument("--json", dest="as_json", action="store_true", help="print raw JSON payload")
    args = ap.parse_args()

    job_id = args.id or f"job-{int(time.time())}-{uuid.uuid4().hex[:5]}"
    job = {"id": job_id, "action": args.action}

    if args.action == "launch":
        if not args.model:
            print("launch needs --model", file=sys.stderr)
            return 2
        job["config"] = launch_config(args)
        job["timeout_ms"] = int(args.timeout * 1000)
        if args.hold:
            job["hold_ms"] = args.hold
    elif args.action == "cold":
        if not args.model:
            print("cold needs --model", file=sys.stderr)
            return 2
        job["params"] = {
            "model_path": args.model,
            "ctx": args.ctx,
            "kv_quant": args.kv,
            "split": args.split,
            "batch": args.batch,
            "ubatch": args.ubatch,
            "exclude_model": args.exclude_model,
        }
    elif args.action == "snapshot":
        # Writes one NVRAM snapshot (NVML + engines + learned + glass) via the app; compare two
        # with: blackwell-ops.exe --nvram-diff a.json b.json
        pass
    elif args.action == "ui":
        if not args.ui_command:
            print("ui needs --ui <command>", file=sys.stderr)
            return 2
        job["params"] = {"command": args.ui_command}
        if args.ui_close:
            job["params"]["open"] = False
        elif args.ui_open:
            job["params"]["open"] = True
        if args.slot is not None:
            job["slot"] = args.slot
    elif args.action == "stop":
        if args.slot is None:
            print("stop needs --slot", file=sys.stderr)
            return 2
        job["slot"] = args.slot
    elif args.action == "rec-start":
        rec_params: dict = {
            "fps": args.fps,
            "encoder": args.encoder,
            "target": args.target,
            "quality": args.quality,
        }
        if args.label:
            rec_params["label"] = args.label
        if args.out_dir:
            rec_params["output_dir"] = args.out_dir
        if args.crop:
            parts = [float(p.strip()) for p in args.crop.split(",")]
            if len(parts) != 4:
                print("--crop must be x,y,w,h", file=sys.stderr)
                return 2
            rec_params["crop_rect"] = {
                "x": parts[0],
                "y": parts[1],
                "width": parts[2],
                "height": parts[3],
            }
        job["params"] = rec_params
    elif args.action in ("rec-stop", "rec-status", "rec-probe"):
        pass

    write_job(args.app_root, job)
    payload = wait_result(args.app_root, job_id, args.timeout)
    if args.as_json:
        print(json.dumps(payload, indent=2))
        return 0 if payload.get("ok") else 1
    code = print_result(payload)
    print(f"\njournal: {os.path.join(args.app_root, 'config', 'cache', 'forecast-log.jsonl')}")
    return code


if __name__ == "__main__":
    sys.exit(main())
