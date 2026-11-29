import { describe, expect, it } from "vitest";
import { aliasRole, deriveHarnessSeats } from "./harnessBinding";
import type { StackEntry } from "./types";

function eng(partial: Partial<StackEntry> & { port: number; idx?: number }): StackEntry {
  return {
    idx: partial.idx ?? 0,
    alias: partial.alias ?? "E0",
    model_name: partial.model_name ?? "m",
    port: partial.port,
    gpu: partial.gpu ?? "0",
    status: partial.status ?? "RUNNING",
    model_path: partial.model_path,
    parallel: partial.parallel ?? 1,
    vision: partial.vision,
    n_ctx: partial.n_ctx,
  };
}

describe("aliasRole", () => {
  it("matches BRAIN and WORKER prefixes", () => {
    expect(aliasRole("BRAIN")).toBe("brain");
    expect(aliasRole("BRAIN-2")).toBe("brain");
    expect(aliasRole("brain_x")).toBe("brain");
    expect(aliasRole("WORKER")).toBe("worker");
    expect(aliasRole("WORKER-1")).toBe("worker");
    expect(aliasRole("ENGINE-0")).toBe(null);
  });
});

describe("deriveHarnessSeats", () => {
  it("maps live RUNNING/LOADING engines into seats", () => {
    const seats = deriveHarnessSeats([
      eng({ idx: 0, alias: "BRAIN", port: 8888, status: "RUNNING" }),
      eng({ idx: 1, alias: "WORKER", port: 8889, status: "LOADING", parallel: 8 }),
      eng({ idx: 2, alias: "IDLE", port: 8890, status: "IDLE" as string }),
    ]);
    expect(seats).toHaveLength(2);
    expect(seats[0].role).toBe("brain");
    expect(seats[0].seatId).toBe("seat:0");
    expect(seats[1].role).toBe("worker");
    expect(seats[1].parallel).toBe(8);
  });
});
