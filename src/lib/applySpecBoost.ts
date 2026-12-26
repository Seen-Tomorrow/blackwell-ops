/**
 * Boost → template profile visibility (absolute, not toggle).
 * One profile on at a time; Off hides both.
 */

import { invoke } from "@tauri-apps/api/core";
import type { ProviderConfig } from "./types";
import {
  type SpecBoostMethod,
  SPEC_PROFILE_DFLASH,
  SPEC_PROFILE_MTP,
  SPEC_PROFILE_NGRAM,
  groupForBoostMethod,
} from "./specProfiles";
import { dispatchAppEvent, EVENTS } from "./events";

let specBoostQueue: Promise<void> = Promise.resolve();
let specBoostGen = 0;

export function applySpecBoostProfiles(opts: {
  providerId: string;
  method: SpecBoostMethod;
  setProviders?: (p: ProviderConfig[]) => void;
}): Promise<void> {
  const { providerId, method, setProviders } = opts;
  const gen = ++specBoostGen;

  const run = async () => {
    // Coalesce rapid clicks: if a newer SPEC selection arrived while waiting, skip.
    if (gen !== specBoostGen) return;
    const active = groupForBoostMethod(method);

    // Absolute hide/show — serialized so concurrent clicks cannot interleave IPC writes.
    await invoke("set_group_hidden", {
      providerId,
      groupId: SPEC_PROFILE_NGRAM,
      hidden: active !== SPEC_PROFILE_NGRAM,
    });
    await invoke("set_group_hidden", {
      providerId,
      groupId: SPEC_PROFILE_MTP,
      hidden: active !== SPEC_PROFILE_MTP,
    });
    await invoke("set_group_hidden", {
      providerId,
      groupId: SPEC_PROFILE_DFLASH,
      hidden: active !== SPEC_PROFILE_DFLASH,
    });

    if (gen !== specBoostGen) return;

    try {
      const data = await invoke<ProviderConfig[]>("list_providers");
      if (gen === specBoostGen && data.length > 0) setProviders?.(data);
    } catch {
      /* event fallback */
    }
    if (gen === specBoostGen) {
      dispatchAppEvent(EVENTS.reloadProviders);
      dispatchAppEvent(EVENTS.paramConfigChanged);
    }
  };

  // Chain regardless of previous failure so one rejected IPC never jams future clicks.
  const next = specBoostQueue.then(run, run);
  specBoostQueue = next.catch(() => {});
  return next;
}
