import { describe, expect, it } from "vitest";
import {
  overlayLogHighlights,
  parseLlamaLogLine,
  stripAllAnsi,
  stripNonSgr,
  type LogToken,
} from "./llamaLogFormat";

function reconstruct(tokens: readonly LogToken[]): string {
  return tokens.map((t) => t.text).join("");
}

function findToken(tokens: readonly LogToken[], text: string): LogToken | undefined {
  return tokens.find((t) => t.text === text);
}

describe("llamaLogFormat", () => {
  const sampleLines = [
    "",
    "1.52.259.539 I srv server_strea: conv_id= (empty=1)",
    "1.52.264.712 I slot select: id  0 | task -1 | selected slot by id (0)",
    "1.52.266.187 W common_sampler_init: backend sampling is not compatible with grammar, disabling",
    "1.52.266.200 I slot launch_slot_: id  0 | task -1 | sampler chain: logits -> ?penalties -> ?dry -> temp-ext -> dist",
    "repeat_last_n = 64, repeat_penalty = 1.000, frequency_penalty = 0.000, presence_penalty = 0.000",
    "1.52.266.243 I slot operator (): id  0 | task 12 | new prompt, n_ctx_slot = 262144, n_keep = 0, task.n_tokens = 6659",
    "1.52.290.339 I sched_reserve: CUDA0 compute buffer size = 1197.26 MiB",
    "1.52.290.346 I sched_reserve: CUDA_Host compute buffer size = 192.90 MiB",
    "1.52.290.353 I sched_reserve: reserve took 22.71 ms, sched copies = 1",
    "18.25.662.880 I sched_graph_realloc: graph reallocation: nodes = 11701 (changed = 0), splits = 2, n_same = 67, n_diff = 63",
    "1.53.755.300 W spec        begin: ctx_dft pos_max=-1 < N-1=6658 - process() hook may not have run on every prefill ubatch (need_embd / output flag on every prompt position?). Drafts may degrade.",
    "1.54.011.692 I slot print_timing: id  0 | task 12 | prompt eval time = 1489.14 ms / 6659 tokens ( 0.22 ms per token, 4471.69 tokens per second)",
    "1.54.011.738 I spec common_specu: statistics draft-mtp: #calls(b,g,a) = 1 10 10, #gen drafts = 10, dur(b,g,a) = 0.009, 51.899, 0.003 ms",
    "6.55.567.670 I image decoded (batch 1/1) in 91 ms",
    "6.56.411.898 I slot print_timing: id  0 | task 90 | prompt processing, n_tokens =   9279, progress = 0.30, t =   3.05 s / 3046.98 tokens per second",
    "18.25.463.957 I cmn  common_reaso: budget=0, forcing immediately",
    "0.00.230.004 I   Device 0: NVIDIA RTX PRO 6000 Blackwell Workstation Edition, compute capability 12.0, VMM: no, VRAM: 97444 MiB",
    "0.00.330.828 I srv    load_model: loading model 'C:\\AI-MASTER\\models\\foo-Q4_K_XL.gguf'",
    "0.00.397.157 I init_direct_io: file 'C:\\AI-MASTER\\models\\foo.gguf' opened with unbuffered I/O (alignment: 4096 bytes)",
    "0.00.808.326 I print_info: file size   = 10.85 GiB (3.58 BPW)",
    "0.00.882.680 I srv   operator (): pinned http-pool worker threads via LLAMA_SERVER_HTTP_CPU_MASK=0xffff0000",
    "0.05.701.489 E srv    load_model: failed to initialize speculative decoding context: DSpark draft has no confidence head",
    "[17:33:05.733] [session_log] started",
    "[session_log] slot cleared",
    "fatal: out of memory allocating tensor",
  ];

  it("reconstructs every sample line losslessly", () => {
    for (const line of sampleLines) {
      const parsed = parseLlamaLogLine(line);
      expect(reconstruct(parsed.tokens)).toBe(line);
    }
  });

  it("classifies severity, timestamps, and categories", () => {
    const srv = parseLlamaLogLine("1.52.259.539 I srv server_strea: conv_id= (empty=1)");
    expect(srv.severity).toBe("normal");
    expect(srv.isTiming).toBe(false);
    expect(findToken(srv.tokens, "1.52.259.539")?.kind).toBe("ts");
    expect(findToken(srv.tokens, "I")?.kind).toBe("lvl-info");
    expect(findToken(srv.tokens, "srv server_strea")?.kind).toBe("cat-srv");

    const slot = parseLlamaLogLine("1.52.264.712 I slot select: id  0 | task -1 | ok");
    expect(slot.isTiming).toBe(false);
    expect(findToken(slot.tokens, "slot select")?.kind).toBe("cat-slot");
    expect(findToken(slot.tokens, "id")?.kind).toBe("key");
    expect(findToken(slot.tokens, "task")?.kind).toBe("key");

    const timing = parseLlamaLogLine(
      "1.54.011.692 I slot print_timing: id  0 | task 12 | prompt eval time = 1489.14 ms / 6659 tokens ( 0.22 ms per token, 4471.69 tokens per second)",
    );
    expect(timing.isTiming).toBe(true);
    expect(findToken(timing.tokens, "slot print_timing")?.kind).toBe("cat-timing");

    const sched = parseLlamaLogLine("1.52.290.339 I sched_reserve: CUDA0 compute buffer size = 1197.26 MiB");
    expect(findToken(sched.tokens, "sched_reserve")?.kind).toBe("cat-sched");

    const spec = parseLlamaLogLine("1.53.755.300 W spec        begin: ctx_dft pos_max=-1");
    expect(spec.severity).toBe("warn");
    expect(findToken(spec.tokens, "W")?.kind).toBe("lvl-warn");
    expect(findToken(spec.tokens, "spec        begin")?.kind).toBe("cat-spec");

    const loader = parseLlamaLogLine("0.00.808.326 I print_info: file size   = 10.85 GiB (3.58 BPW)");
    expect(findToken(loader.tokens, "print_info")?.kind).toBe("cat-loader");

    const err = parseLlamaLogLine("0.05.701.489 E srv    load_model: failed to initialize");
    expect(err.severity).toBe("error");
    expect(findToken(err.tokens, "E")?.kind).toBe("lvl-error");

    const unprefixedErr = parseLlamaLogLine("CUDA error: out of memory");
    expect(unprefixedErr.severity).toBe("error");

    const dev = parseLlamaLogLine("0.00.230.004 I   Device 0: NVIDIA RTX PRO 6000");
    expect(findToken(dev.tokens, "Device 0")?.kind).toBe("cat-sched");

    const bracket = parseLlamaLogLine("[17:33:05.733] [session_log] started");
    expect(findToken(bracket.tokens, "[17:33:05.733]")?.kind).toBe("ts");
    expect(findToken(bracket.tokens, "[session_log]")?.kind).toBe("cat-loader");
  });

  it("classifies values, paths, keys, and ignores English contractions", () => {
    const sched = parseLlamaLogLine("1.52.290.339 I sched_reserve: CUDA0 compute buffer size = 1197.26 MiB");
    expect(findToken(sched.tokens, "CUDA0")?.kind).toBe("val-mem");
    expect(findToken(sched.tokens, "1197.26 MiB")?.kind).toBe("val-mem");
    expect(findToken(sched.tokens, "compute buffer size")?.kind).toBe("key");

    const host = parseLlamaLogLine("1.52.290.346 I sched_reserve: CUDA_Host compute buffer size = 192.90 MiB");
    expect(findToken(host.tokens, "CUDA_Host")?.kind).toBe("val-mem");

    const timing = parseLlamaLogLine(
      "1.54.011.692 I slot print_timing: id  0 | task 12 | prompt eval time = 1489.14 ms / 6659 tokens ( 0.22 ms per token, 4471.69 tokens per second)",
    );
    expect(findToken(timing.tokens, "1489.14 ms")?.kind).toBe("val-time");
    expect(findToken(timing.tokens, "0.22 ms per token")?.kind).toBe("val-time");
    expect(findToken(timing.tokens, "4471.69 tokens per second")?.kind).toBe("val-speed");
    expect(findToken(timing.tokens, "6659 tokens")?.kind).toBe("val");

    const progress = parseLlamaLogLine(
      "6.56.411.898 I slot print_timing: id  0 | task 90 | t = 3.05 s / 3046.98 tokens per second",
    );
    expect(findToken(progress.tokens, "3.05 s")?.kind).toBe("val-time");
    expect(findToken(progress.tokens, "3046.98 tokens per second")?.kind).toBe("val-speed");

    const bytes = parseLlamaLogLine("0.00.397.157 I init_direct_io: file 'C:\\models\\a.gguf' (alignment: 4096 bytes)");
    expect(findToken(bytes.tokens, "'C:\\models\\a.gguf'")?.kind).toBe("val-path");
    expect(findToken(bytes.tokens, "4096 bytes")?.kind).toBe("val-mem");

    const tight = parseLlamaLogLine("1.53.755.300 W spec begin: pos_max=-1 < N-1=6658");
    expect(findToken(tight.tokens, "pos_max")?.kind).toBe("key");
    expect(findToken(tight.tokens, "N-1")?.kind).toBe("key");
    expect(findToken(tight.tokens, "-1")?.kind).toBe("val");
    expect(findToken(tight.tokens, "6658")?.kind).toBe("val");

    const contraction = parseLlamaLogLine("1.00.000.000 I srv init: can't proceed and won't retry");
    expect(contraction.tokens.some((t) => t.kind === "val-path")).toBe(false);
    expect(reconstruct(contraction.tokens)).toBe("1.00.000.000 I srv init: can't proceed and won't retry");

    const hex = parseLlamaLogLine("0.00.882.680 I srv operator (): MASK=0xffff0000");
    expect(findToken(hex.tokens, "0xffff0000")?.kind).toBe("val");
  });

  it("guards long body lines while still parsing the header", () => {
    const body = "a ".repeat(600) + "size = 123 MiB";
    const line = `0.00.808.286 I llama_model_loader: ${body}`;
    const parsed = parseLlamaLogLine(line);
    expect(reconstruct(parsed.tokens)).toBe(line);
    expect(findToken(parsed.tokens, "0.00.808.286")?.kind).toBe("ts");
    expect(findToken(parsed.tokens, "llama_model_loader")?.kind).toBe("cat-loader");
    expect(parsed.tokens.some((t) => t.kind === "val-mem")).toBe(false);
    expect(parsed.tokens[parsed.tokens.length - 1].kind).toBe("plain");
  });

  it("overlays search highlights losslessly and emits one hit per merged cross-token match", () => {
    const line = "1.52.290.339 I sched_reserve: CUDA0 compute buffer size = 1197.26 MiB";
    const parsed = parseLlamaLogLine(line);

    const crossToken = overlayLogHighlights(parsed.tokens, line, ["size = 1197"]);
    expect(crossToken.map((s) => s.text).join("")).toBe(line);
    const hits = crossToken.filter((s) => s.isHit);
    expect(hits).toHaveLength(1);
    expect(hits[0].text).toBe("size = 1197");

    const timingLine = "1.54.011.692 I slot print_timing: id  0 | task 12 | total time = 1745.44 ms";
    const timingParsed = parseLlamaLogLine(timingLine);
    const merged = overlayLogHighlights(timingParsed.tokens, timingLine, ["slot print_timing", "print_timing", "TOTAL"]);
    expect(merged.map((s) => s.text).join("")).toBe(timingLine);
    const mergedHits = merged.filter((s) => s.isHit);
    expect(mergedHits).toHaveLength(2);
    expect(mergedHits[0].text).toBe("slot print_timing");
    expect(mergedHits[1].text).toBe("total");
  });

  it("strips ANSI sequences cleanly without altering plain text", () => {
    const plain = "1.00.000.000 I srv init: ready";
    expect(stripNonSgr(plain)).toBe(plain);
    expect(stripAllAnsi(plain)).toBe(plain);

    const raw = "\x1b]0;llama\x07\x1b[?25l\x1b[1;32mready\x1b[0m\x1b[2K";
    expect(stripNonSgr(raw)).toBe("\x1b[1;32mready\x1b[0m");
    expect(stripAllAnsi(raw)).toBe("ready");
  });
});
