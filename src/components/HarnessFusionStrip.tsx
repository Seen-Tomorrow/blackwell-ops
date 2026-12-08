import { useMemo, useState } from "react";
import { loadCatalogEndpoints, type EndpointSet } from "../lib/catalogQuickAccess";
import { deriveHarnessSeats } from "../lib/harnessBinding";
import { KEYS, readStorage, writeStorage } from "../lib/storage";
import type { StackEntry } from "../lib/types";
import FusionDualStage, { type FusionPaneIdentity } from "./FusionDualStage";
import FusionPane from "./FusionPane";

type FusionLayout = "side" | "stack" | "single";

type Props = {
  stack: StackEntry[];
  endpoints?: EndpointSet;
  selectedSeatId?: string;
  visible?: boolean;
};

function readLayout(): FusionLayout {
  const raw = readStorage(KEYS.harnessFusionLayout);
  if (raw === "stack" || raw === "single" || raw === "side") return raw;
  return "side";
}

function toPane(entry: StackEntry): FusionPaneIdentity {
  return {
    slotIdx: entry.idx,
    alias: entry.alias,
    enginePort: entry.port,
    supportsFusion: entry.supportsFusion ?? true,
    engineStatus: entry.status,
    gpuMask: entry.gpu,
    modelName: entry.model_name,
    providerName: entry.provider_name,
    hideBenchTray: true,
  };
}

export default function HarnessFusionStrip({
  stack,
  endpoints,
  selectedSeatId,
  visible = true,
}: Props) {
  const [collapsed, setCollapsed] = useState<boolean>(
    () => readStorage(KEYS.harnessFusionCollapsed) === "1",
  );
  const [layout, setLayout] = useState<FusionLayout>(readLayout);

  const liveEntries = useMemo(() => {
    const seats = deriveHarnessSeats(stack, endpoints ?? loadCatalogEndpoints());
    const byIdx = new Map(stack.map((s) => [s.idx, s]));
    return seats
      .map((seat) => byIdx.get(seat.slotIdx))
      .filter((e): e is StackEntry => Boolean(e));
  }, [stack, endpoints]);

  const toggleCollapsed = () => {
    const next = !collapsed;
    setCollapsed(next);
    writeStorage(KEYS.harnessFusionCollapsed, next ? "1" : "0");
  };

  const chooseLayout = (next: FusionLayout) => {
    setLayout(next);
    writeStorage(KEYS.harnessFusionLayout, next);
  };

  const singleEntry = useMemo(() => {
    if (liveEntries.length === 0) return null;
    if (selectedSeatId?.startsWith("seat:")) {
      const idx = Number(selectedSeatId.slice(5));
      const matched = liveEntries.find((e) => e.idx === idx);
      if (matched) return matched;
    }
    return liveEntries[0];
  }, [liveEntries, selectedSeatId]);

  const isDual = liveEntries.length >= 2 && layout !== "single";
  const anyLoading = liveEntries.some((e) => e.status === "LOADING");

  return (
    <div className="harness-fusion">
      <div className={`harness-fusion-bar ${!collapsed ? "harness-fusion-bar--open" : ""}`}>
        <div className="harness-topbar__group">
          <button
            type="button"
            className="harness-btn type-label"
            onClick={toggleCollapsed}
          >
            {collapsed ? "▸ FUSION TELEMETRY" : "▾ FUSION TELEMETRY"}
          </button>
          {collapsed && liveEntries.length > 0 && (
            <span className="type-tiny harness-fusion-summary">
              {liveEntries.map((e) => `${e.alias || e.model_name} :${e.port}`).join(" · ")}
            </span>
          )}
        </div>

        {!collapsed && liveEntries.length >= 2 && (
          <div className="harness-topbar__group">
            {(["side", "stack", "single"] as const).map((mode) => (
              <button
                key={mode}
                type="button"
                className={`harness-fusion-mode-btn type-tiny ${
                  layout === mode ? "harness-fusion-mode-btn--active" : ""
                }`}
                onClick={() => chooseLayout(mode)}
              >
                {mode.toUpperCase()}
              </button>
            ))}
          </div>
        )}
      </div>

      {!collapsed && visible && (
        <div
          className={`harness-fusion-screen phosphor-screen-inner phosphor-display-surface ${
            isDual && layout === "stack" ? "harness-fusion-screen--stack" : ""
          }`}
        >
          {liveEntries.length === 0 ? (
            <div className="harness-fusion-empty type-label">
              No running engines — launch endpoints in OPS for live fusion telemetry.
            </div>
          ) : anyLoading ? (
            <div className="harness-boot-strip">
              {liveEntries.map((entry) => {
                const loading = entry.status === "LOADING";
                return (
                  <div key={entry.idx} className="harness-boot-card">
                    <div className="harness-boot-card__top">
                      <span className="type-label">
                        {entry.alias || entry.model_name} · :{entry.port}
                      </span>
                      <span
                        className={`harness-boot-pill type-tiny ${
                          loading ? "harness-boot-pill--loading" : "harness-boot-pill--ready"
                        }`}
                      >
                        {loading ? "BOOTING" : "READY"}
                      </span>
                    </div>
                    <div className="harness-boot-bar">
                      <div
                        className={`harness-boot-bar__fill ${
                          loading ? "harness-boot-bar__fill--loading" : "harness-boot-bar__fill--ready"
                        }`}
                      />
                    </div>
                  </div>
                );
              })}
            </div>
          ) : isDual ? (
            <FusionDualStage
              orient={layout === "stack" ? "stack" : "side"}
              primary={toPane(liveEntries[0])}
              secondary={toPane(liveEntries[1])}
            />
          ) : singleEntry ? (
            <FusionPane active {...toPane(singleEntry)} />
          ) : null}
        </div>
      )}
    </div>
  );
}
