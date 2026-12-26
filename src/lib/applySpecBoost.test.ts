import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ProviderConfig } from "./types";

const invokeMock = vi.fn();
const dispatchAppEventMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("./events", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./events")>();
  return {
    ...actual,
    dispatchAppEvent: (...args: unknown[]) => dispatchAppEventMock(...args),
  };
});

import { applySpecBoostProfiles } from "./applySpecBoost";
import { EVENTS } from "./events";
import { SPEC_PROFILE_DFLASH, SPEC_PROFILE_MTP, SPEC_PROFILE_NGRAM } from "./specProfiles";

describe("applySpecBoostProfiles", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    dispatchAppEventMock.mockReset();
  });

  it("serializes rapid SPEC switches so an older call cannot overwrite a newer selection", async () => {
    const calls: Array<{ groupId: string; hidden: boolean }> = [];
    let releaseFirst!: () => void;
    const firstGate = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    const fakeProviders = [{ id: "ggml-master" }] as ProviderConfig[];

    let firstPending = true;
    invokeMock.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "set_group_hidden") {
        calls.push({
          groupId: String(args?.groupId),
          hidden: Boolean(args?.hidden),
        });
        if (firstPending) {
          firstPending = false;
          return firstGate;
        }
        return Promise.resolve();
      }
      if (cmd === "list_providers") {
        return Promise.resolve(fakeProviders);
      }
      return Promise.resolve();
    });

    const setProviders = vi.fn();

    const p1 = applySpecBoostProfiles({
      providerId: "ggml-master",
      method: "ngram",
      setProviders,
    });
    const p2 = applySpecBoostProfiles({
      providerId: "ggml-master",
      method: "mtp",
      setProviders,
    });
    const p3 = applySpecBoostProfiles({
      providerId: "ggml-master",
      method: "dflash",
      setProviders,
    });

    releaseFirst();
    await Promise.all([p1, p2, p3]);

    // p2 (mtp) must have been coalesced away; final writes must match dflash only.
    const tail = calls.slice(-3);
    expect(tail).toEqual([
      { groupId: SPEC_PROFILE_NGRAM, hidden: true },
      { groupId: SPEC_PROFILE_MTP, hidden: true },
      { groupId: SPEC_PROFILE_DFLASH, hidden: false },
    ]);
    // Only the winning latest generation refreshes providers and broadcasts reload.
    expect(setProviders).toHaveBeenCalledTimes(1);
    expect(setProviders).toHaveBeenCalledWith(fakeProviders);
    expect(dispatchAppEventMock).toHaveBeenCalledTimes(2);
    expect(dispatchAppEventMock).toHaveBeenNthCalledWith(1, EVENTS.reloadProviders);
    expect(dispatchAppEventMock).toHaveBeenNthCalledWith(2, EVENTS.paramConfigChanged);
  });
});
