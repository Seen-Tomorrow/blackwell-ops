import { useEffect, useState } from "react";
import type { ModelEntry, StackEntry } from "../lib/types";
import { ConnectClientPresets } from "./ConnectClientPresets";
import {
  CATALOG_ENDPOINTS_MAX,
  CATALOG_PINS_MAX,
  CATALOG_SET_COUNT,
  ENDPOINT_ROLE_LABEL,
  catalogPathChipLabel,
  type CatalogSetIndex,
  type Endpoint,
  type EndpointRole,
  type EndpointSet,
} from "../lib/catalogQuickAccess";
import {
  dispatchAppEvent,
  EVENTS,
  type CatalogEndpointEditDetail,
  type CatalogEndpointEditEndedDetail,
  type CatalogLaunchEndpointsDetail,
} from "../lib/events";
import {
  loadCatalogEndpointsAbCompare,
  loadCatalogEndpointsAutoHarness,
  loadCatalogEndpointsOpen,
  saveCatalogEndpointsAbCompare,
  saveCatalogEndpointsAutoHarness,
  saveCatalogEndpointsOpen,
} from "../lib/storage";
import { loadEndpointBag } from "../lib/endpointBags";
import styles from "./CatalogQuickStrip.module.css";

export type CatalogQuickStripProps = {
  className?: string;
  models: ModelEntry[];
  stack?: StackEntry[];
  endpoints: EndpointSet;
  activeSet: CatalogSetIndex;
  pins: string[];
  selectedPath: string | null;
  /**
   * Endpoints are launch chrome, not catalog chrome. First-run setup hides
   * them: a brand-new user has no models to pair, and the block pushed the
   * actual catalog down on first contact.
   */
  showEndpoints?: boolean;
  onSelectPath: (path: string) => void;
  onAssignEndpoint: (role: EndpointRole) => void;
  onAddEndpoint: () => void;
  onReplaceEndpoint: (id: string, path: string) => void;
  onRemoveEndpoint: (id: string) => void;
  onSelectSet: (index: CatalogSetIndex) => void;
  onTogglePinPath: (path: string) => void;
};

function pathKey(path: string): string {
  return path.replace(/\//g, "\\").toLowerCase();
}

function findModel(models: ModelEntry[], path: string): ModelEntry | undefined {
  const n = pathKey(path);
  return models.find((m) => pathKey(m.path) === n);
}

function isShardNoiseQuant(label: string): boolean {
  return /^\d{3,}$/.test(label.trim());
}

function modelQuantLabel(m: ModelEntry): string {
  const header = m.metadata?.file_type_str?.trim() ?? "";
  const catalog = m.quant?.trim() ?? "";
  const q =
    header && !isShardNoiseQuant(header)
      ? header
      : catalog && catalog.toUpperCase() !== "GGUF" && !isShardNoiseQuant(catalog)
        ? catalog
        : "";
  if (!q) return "—";
  return q.length > 16 ? `${q.slice(0, 14)}…` : q;
}

type QuickChipProps = {
  model: ModelEntry;
  selected: boolean;
  variant: "pin";
  title: string;
  onSelect: () => void;
  onUnpin?: () => void;
  onContextMenu?: (e: React.MouseEvent) => void;
};

function QuickModelChip({
  model,
  selected,
  variant,
  title,
  onSelect,
  onUnpin,
  onContextMenu,
}: QuickChipProps) {
  return (
    <div
      className={[
        styles.chip,
        variant === "pin" ? styles.chipPin : "",
        selected ? styles.chipSelected : "",
      ]
        .filter(Boolean)
        .join(" ")}
      title={title}
      onClick={onSelect}
      onContextMenu={onContextMenu}
    >
      <span className={styles.chipText}>
        <span className={styles.chipName}>
          {catalogPathChipLabel(model.path, model.name)}
        </span>
        <span className={styles.chipMeta}>
          <span className={styles.chipQuant}>{modelQuantLabel(model)}</span>
          {model.size_str ? (
            <span className={styles.chipSize}>{model.size_str}</span>
          ) : null}
        </span>
      </span>
      {onUnpin && (
        <button
          type="button"
          className={styles.chipUnpin}
          title="Unpin from FAVORITE"
          aria-label={`Unpin ${model.name}`}
          onClick={(e) => {
            e.stopPropagation();
            onUnpin();
          }}
        >
          ★
        </button>
      )}
    </div>
  );
}

/** Three rows fit the block; the rest scrolls under a fade. */
const VISIBLE_ROWS = 3;

export default function CatalogQuickStrip({
  className,
  models,
  stack = [],
  endpoints,
  activeSet,
  pins,
  selectedPath,
  showEndpoints = true,
  onSelectPath,
  onAssignEndpoint,
  onAddEndpoint,
  onReplaceEndpoint,
  onRemoveEndpoint,
  onSelectSet,
  onTogglePinPath,
}: CatalogQuickStripProps) {
  const [endpointsOpen, setEndpointsOpen] = useState<boolean>(() => loadCatalogEndpointsOpen());
  const [autoHarness, setAutoHarness] = useState<boolean>(() => loadCatalogEndpointsAutoHarness());
  const [abCompare, setAbCompare] = useState<boolean>(() => loadCatalogEndpointsAbCompare());
  const [helpOpen, setHelpOpen] = useState(false);
  const [apiOpen, setApiOpen] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [, setBagTick] = useState(0);

  useEffect(() => {
    const onEnded = (e: Event) => {
      const detail = (e as CustomEvent<CatalogEndpointEditEndedDetail>).detail;
      if (detail) setEditingId(null);
      setBagTick((n) => n + 1);
    };
    const onChanged = () => setBagTick((n) => n + 1);
    window.addEventListener(EVENTS.catalogEndpointEditEnded, onEnded);
    window.addEventListener(EVENTS.catalogEndpointsChanged, onChanged);
    return () => {
      window.removeEventListener(EVENTS.catalogEndpointEditEnded, onEnded);
      window.removeEventListener(EVENTS.catalogEndpointsChanged, onChanged);
    };
  }, []);

  useEffect(() => {
    if (!helpOpen && !apiOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setHelpOpen(false);
        setApiOpen(false);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [helpOpen, apiOpen]);

  const copyText = (key: string, text: string) => {
    void navigator.clipboard?.writeText(text).then(() => {
      setCopiedKey(key);
      window.setTimeout(() => {
        setCopiedKey((prev) => (prev === key ? null : prev));
      }, 1200);
    });
  };

  // Remember the block open/closed. Opening help/API force-expands it
  // without overwriting the stored preference.
  useEffect(() => {
    saveCatalogEndpointsOpen(endpointsOpen);
  }, [endpointsOpen]);

  const pinModels = pins
    .map((p) => findModel(models, p))
    .filter((m): m is ModelEntry => !!m);

  const selectedKey = selectedPath ? pathKey(selectedPath) : null;
  const brain = endpoints.find((e) => e.role === "brain") ?? null;
  const workers = endpoints.filter((e) => e.role === "worker");
  const atLimit = endpoints.length >= CATALOG_ENDPOINTS_MAX;
  const overlayOpen = helpOpen || apiOpen;
  const expanded = endpointsOpen || overlayOpen;
  const liveEngines = stack.filter(
    (s) => (s.status === "RUNNING" || s.status === "LOADING") && s.port > 0,
  );
  const hasSelection = Boolean(selectedPath);
  const rowCount = 1 + workers.length + 1;
  const scrolls = rowCount > VISIBLE_ROWS;

  const launch = () => {
    if (!brain) return;
    const detail: CatalogLaunchEndpointsDetail = {
      setIndex: activeSet,
      endpointIds: endpoints.map((e) => e.id),
    };
    dispatchAppEvent(EVENTS.catalogLaunchEndpoints, detail);
  };

  const renderRow = (endpoint: Endpoint, index: number) => {
    const model = findModel(models, endpoint.path);
    const bag = loadEndpointBag(endpoint.id);
    const profileTag = bag?.binaryProfile?.trim().toUpperCase() || null;
    const isSelected = selectedKey != null && pathKey(endpoint.path) === selectedKey;
    const isEditing = editingId === endpoint.id;
    const selectionDiffers = selectedKey != null && !isSelected;
    const canSet = selectionDiffers;

    return (
      <div
        key={endpoint.id}
        className={[
          styles.seat,
          endpoint.role === "brain" ? styles.seatBrain : styles.seatWorker,
          styles.seatFilled,
          isSelected ? styles.seatSelected : "",
          isEditing ? styles.seatEditing : "",
        ]
          .filter(Boolean)
          .join(" ")}
      >
        <div className={styles.seatBody}>
          <button
            type="button"
            className={styles.seatMain}
            title={`${ENDPOINT_ROLE_LABEL[endpoint.role]} · ${model?.name || endpoint.path}\nClick = select this model`}
            onClick={() => onSelectPath(endpoint.path)}
          >
            <span className={styles.seatTop}>
              <span className={styles.seatRole}>
                {abCompare
                  ? String.fromCharCode(65 + Math.min(index, 25))
                  : ENDPOINT_ROLE_LABEL[endpoint.role]}
              </span>
              <span className={styles.seatState}>
                {String(index + 1).padStart(2, "0")}
              </span>
            </span>
            <span className={styles.seatName}>
              {model?.name || catalogPathChipLabel(endpoint.path)}
            </span>
            <span className={styles.seatSub}>
              {model ? (
                <>
                  <span className={styles.seatQuant}>{modelQuantLabel(model)}</span>
                  {model.size_str ? (
                    <span className={styles.seatSize}>{model.size_str}</span>
                  ) : null}
                  {profileTag ? (
                    <span className={styles.seatSize}>{profileTag}</span>
                  ) : null}
                </>
              ) : (
                <span className={styles.seatHint}>Not in the library</span>
              )}
            </span>
          </button>

          <div className={styles.seatActions}>
            {isEditing ? (
              <>
                <button
                  type="button"
                  className={`${styles.seatBtn} ${styles.seatBtnSave}`}
                  title="Save the cockpit's current knobs to this endpoint"
                  onClick={(e) => {
                    e.stopPropagation();
                    dispatchAppEvent(EVENTS.catalogEndpointSave, { endpointId: endpoint.id });
                  }}
                >
                  SAVE
                </button>
                <button
                  type="button"
                  className={`${styles.seatBtn} ${styles.seatBtnClear}`}
                  title="Leave without saving"
                  onClick={(e) => {
                    e.stopPropagation();
                    dispatchAppEvent(EVENTS.catalogEndpointCancel, { endpointId: endpoint.id });
                  }}
                >
                  CANCEL
                </button>
              </>
            ) : (
              <>
                {model ? (
                  <button
                    type="button"
                    className={`${styles.seatBtn} ${styles.seatBtnEdit}`}
                    title="Edit this endpoint's config in the cockpit"
                    onClick={(e) => {
                      e.stopPropagation();
                      onSelectPath(endpoint.path);
                      const detail: CatalogEndpointEditDetail = {
                        endpointId: endpoint.id,
                        role: endpoint.role,
                        setIndex: activeSet,
                        modelPath: endpoint.path,
                      };
                      window.requestAnimationFrame(() => {
                        dispatchAppEvent(EVENTS.catalogEndpointEdit, detail);
                      });
                      setEditingId(endpoint.id);
                    }}
                  >
                    EDIT
                  </button>
                ) : null}
                {canSet ? (
                  <button
                    type="button"
                    className={styles.seatBtn}
                    title={
                      endpoint.role === "brain"
                        ? "Move the selected model to BRAIN"
                        : "Use the selected catalog model in this row"
                    }
                    onClick={(e) => {
                      e.stopPropagation();
                      if (endpoint.role === "brain") onAssignEndpoint("brain");
                      else onReplaceEndpoint(endpoint.id, selectedPath!);
                    }}
                  >
                    SET
                  </button>
                ) : null}
                <button
                  type="button"
                  className={`${styles.seatBtn} ${styles.seatBtnClear}`}
                  title={`Remove ${ENDPOINT_ROLE_LABEL[endpoint.role]} from this set`}
                  onClick={(e) => {
                    e.stopPropagation();
                    onRemoveEndpoint(endpoint.id);
                  }}
                >
                  ×
                </button>
              </>
            )}
          </div>
        </div>
      </div>
    );
  };

  return (
    <div className={`${styles.strip}${className ? ` ${className}` : ""}`}>
      {showEndpoints && (
        <section
          className={[
            styles.section,
            styles.sectionSeats,
            expanded ? "" : styles.seatsCollapsed,
          ]
            .filter(Boolean)
            .join(" ")}
        >
          <header
            className={`${styles.sectionHead} ${styles.sectionHeadSeats}`}
            title="Endpoints — one BRAIN plus any number of WORKER models. Launching a set starts every filled row with the cockpit's current config."
          >
            <div className={styles.headRowLabel}>
              <div className={styles.titleCluster}>
                <span className={styles.sectionTitle}>ENDPOINTS</span>
                <button
                  type="button"
                  className={`${styles.apiBtn}${apiOpen ? ` ${styles.apiBtnActive}` : ""}`}
                  title="Local OpenAI-compatible API endpoints for external harnesses and tools"
                  aria-label="Local API endpoints"
                  aria-expanded={apiOpen}
                  aria-controls="catalog-endpoints-api"
                  onClick={() => {
                    setApiOpen((v) => !v);
                    setHelpOpen(false);
                  }}
                >
                  API
                </button>
                <button
                  type="button"
                  className={`${styles.helpBtn}${helpOpen ? ` ${styles.helpBtnActive}` : ""}`}
                  title="What are endpoints?"
                  aria-label="What are endpoints?"
                  aria-expanded={helpOpen}
                  aria-controls="catalog-endpoints-help"
                  onClick={() => {
                    setHelpOpen((v) => !v);
                    setApiOpen(false);
                  }}
                >
                  ?
                </button>
              </div>
              <button
                type="button"
                className={styles.collapseBtn}
                title={expanded ? "Collapse endpoints" : "Expand endpoints"}
                aria-label={expanded ? "Collapse endpoints" : "Expand endpoints"}
                aria-expanded={expanded}
                aria-controls="catalog-endpoints-list"
                onClick={() => {
                  if (overlayOpen) {
                    setHelpOpen(false);
                    setApiOpen(false);
                  } else {
                    setEndpointsOpen((v) => !v);
                  }
                }}
              >
                {expanded ? "\u25BC" : "\u25B6"}
              </button>
            </div>
            <div className={styles.sets} role="tablist" aria-label="Endpoint sets">
              {Array.from({ length: CATALOG_SET_COUNT }, (_, i) => {
                const idx = i as CatalogSetIndex;
                const active = activeSet === idx;
                return (
                  <button
                    key={idx}
                    type="button"
                    role="tab"
                    aria-selected={active}
                    className={`${styles.setBtn}${active ? ` ${styles.setBtnActive}` : ""}`}
                    title={`Endpoint set ${idx + 1}${active ? " (active)" : ""}`}
                    onClick={() => {
                      if (editingId) {
                        dispatchAppEvent(EVENTS.catalogEndpointCancel, {
                          endpointId: editingId,
                        });
                        setEditingId(null);
                      }
                      onSelectSet(idx);
                    }}
                  >
                    {idx + 1}
                  </button>
                );
              })}
            </div>
          </header>
          <div
            id="catalog-endpoints-list"
            className={[
              styles.seatBank,
              overlayOpen ? styles.seatBankHelp : "",
            ]
              .filter(Boolean)
              .join(" ")}
          >
            {apiOpen ? (
              <div
                id="catalog-endpoints-api"
                className={styles.help}
                role="dialog"
                aria-label="Local API endpoints"
              >
                <div className={styles.helpPanel}>
                  <div className={styles.helpTop}>
                    <span className={styles.helpKicker}>LOCAL API · OPENAI /V1</span>
                    <button
                      type="button"
                      className={styles.helpClose}
                      onClick={() => setApiOpen(false)}
                    >
                      CLOSE
                    </button>
                  </div>
                  {liveEngines.length > 0 ? (
                    <>
                      <div className={styles.apiList}>
                        {liveEngines.map((eng) => {
                          const baseUrl = `http://127.0.0.1:${eng.port}/v1`;
                          const modelId = eng.alias || eng.model_name || `engine-${eng.idx + 1}`;
                          const urlKey = `url-${eng.idx}`;
                          const idKey = `id-${eng.idx}`;
                          return (
                            <div key={eng.idx} className={styles.apiRow}>
                              <div className={styles.apiRowHead}>
                                <span className={styles.apiAlias}>{modelId}</span>
                                <span
                                  className={`${styles.apiStatus}${
                                    eng.status === "RUNNING" ? ` ${styles.apiStatusLive}` : ""
                                  }`}
                                >
                                  {eng.status} · :{eng.port}
                                </span>
                              </div>
                              <div className={styles.apiUrlRow}>
                                <span className={styles.apiCode} title={baseUrl}>
                                  {baseUrl}
                                </span>
                                <button
                                  type="button"
                                  className={styles.apiCopy}
                                  onClick={() => copyText(urlKey, baseUrl)}
                                >
                                  {copiedKey === urlKey ? "COPIED" : "COPY URL"}
                                </button>
                                <button
                                  type="button"
                                  className={styles.apiCopy}
                                  title={`Copy model id: ${modelId}`}
                                  onClick={() => copyText(idKey, modelId)}
                                >
                                  {copiedKey === idKey ? "COPIED" : "ID"}
                                </button>
                              </div>
                            </div>
                          );
                        })}
                      </div>
                      <ConnectClientPresets engines={liveEngines} compact />
                    </>
                  ) : (
                    <p className={styles.helpBlurb}>
                      No running engines yet. Launch a set to expose local OpenAI-compatible
                      endpoints (<code>http://127.0.0.1:8888/v1</code>).
                    </p>
                  )}
                  <div className={styles.apiFoot}>
                    <span>API KEY: local (any non-empty string)</span>
                    {liveEngines.length > 0 ? (
                      <button
                        type="button"
                        className={styles.apiCopy}
                        onClick={() => {
                          const payload = JSON.stringify(
                            {
                              endpoints: liveEngines.map((e) => ({
                                model: e.alias || e.model_name || `engine-${e.idx + 1}`,
                                base_url: `http://127.0.0.1:${e.port}/v1`,
                                api_key: "local",
                              })),
                            },
                            null,
                            2,
                          );
                          copyText("all-json", payload);
                        }}
                      >
                        {copiedKey === "all-json" ? "COPIED" : "COPY JSON"}
                      </button>
                    ) : null}
                  </div>
                </div>
              </div>
            ) : null}
            {helpOpen ? (
              <div
                id="catalog-endpoints-help"
                className={styles.help}
                role="dialog"
                aria-label="Endpoints help"
              >
                <div className={styles.helpPanel}>
                  <div className={styles.helpTop}>
                    <span className={styles.helpKicker}>ENDPOINTS</span>
                    <button
                      type="button"
                      className={styles.helpClose}
                      onClick={() => setHelpOpen(false)}
                    >
                      CLOSE
                    </button>
                  </div>
                  <p className={styles.helpBlurb}>
                    A model pairing for harness. One BRAIN + single/multiple WORKERs.
                  </p>
                  <div className={styles.helpFlow} aria-hidden>
                    <div className={styles.helpStep}>
                      <span className={styles.helpN}>1</span>
                      <span className={styles.helpStepTitle}>PAIR</span>
                      <span className={styles.helpRoles}>
                        <span className={`${styles.helpRole} ${styles.helpRoleBrain}`}>
                          BRAIN
                        </span>
                        <span className={`${styles.helpRole} ${styles.helpRoleWorker}`}>
                          WORKER
                        </span>
                      </span>
                      <span className={styles.helpStepCopy}>pick models · + adds workers</span>
                    </div>
                    <span className={styles.helpArrow}>→</span>
                    <div className={styles.helpStep}>
                      <span className={styles.helpN}>2</span>
                      <span className={styles.helpStepTitle}>LAUNCH</span>
                      <span className={styles.helpLaunch}>▶</span>
                      <span className={styles.helpStepCopy}>start the set</span>
                    </div>
                    <span className={styles.helpArrow}>→</span>
                    <div className={styles.helpStep}>
                      <span className={styles.helpN}>3</span>
                      <span className={styles.helpStepTitle}>CONNECT</span>
                      <span className={styles.helpConnect}>HARNESS</span>
                      <span className={styles.helpStepCopy}>open CODEX on BRAIN + first worker</span>
                    </div>
                  </div>
                  <p className={styles.helpFoot}>
                    Sets <b>1 – 5</b> store alternate pairings. EDIT loads an endpoint's saved
                    knobs into the cockpit; SAVE stores the cockpit's current knobs on it.
                  </p>
                </div>
              </div>
            ) : null}
            {!overlayOpen ? (
              <>
                <div
                  className={[
                    styles.seats,
                    scrolls ? styles.seatsScroll : "",
                    scrolls ? "eink-scrollbar" : "",
                  ]
                    .filter(Boolean)
                    .join(" ")}
                >
                  {brain ? (
                    renderRow(brain, 0)
                  ) : (
                    <div className={`${styles.seat} ${styles.seatBrain} ${styles.seatEmpty}`}>
                      <div className={styles.seatBody}>
                        <button
                          type="button"
                          className={styles.seatMain}
                          title={
                            hasSelection
                              ? "Set the selected model as BRAIN"
                              : "Select a catalog model first"
                          }
                          onClick={() => {
                            if (hasSelection) onAssignEndpoint("brain");
                          }}
                        >
                          <span className={styles.seatTop}>
                            <span className={styles.seatRole}>
                              {abCompare ? "A" : "BRAIN"}
                            </span>
                            <span className={styles.seatState}>EMPTY</span>
                          </span>
                          <span className={styles.seatName}>
                            {hasSelection ? "Set selected model" : "No model"}
                          </span>
                          <span className={styles.seatSub}>
                            <span className={styles.seatHint}>
                              {hasSelection
                                ? "Click to fill BRAIN"
                                : "Select a model in the list first"}
                            </span>
                          </span>
                        </button>
                      </div>
                    </div>
                  )}

                  {workers.map((worker, i) => renderRow(worker, i + 1))}

                  <div
                    className={[
                      styles.seat,
                      styles.seatWorker,
                      styles.seatEmpty,
                      atLimit || !hasSelection || !brain
                        ? styles.seatAddIdle
                        : "",
                    ]
                      .filter(Boolean)
                      .join(" ")}
                  >
                    <div className={styles.seatBody}>
                      <button
                        type="button"
                        className={styles.seatMain}
                        disabled={atLimit || !hasSelection || !brain}
                        title={
                          !brain
                            ? "Fill BRAIN before adding a worker"
                            : atLimit
                              ? `A set holds at most ${CATALOG_ENDPOINTS_MAX} endpoints`
                              : !hasSelection
                                ? "Select a catalog model first"
                                : "Add the selected model as a WORKER (same model allowed for A/B profiles)"
                        }
                        onClick={() => {
                          if (brain && !atLimit && hasSelection) {
                            onAddEndpoint();
                          }
                        }}
                      >
                        <span className={styles.seatTop}>
                          <span className={styles.seatRole}>+ ADD ENDPOINT</span>
                          <span className={styles.seatState}>
                            {endpoints.length} / {CATALOG_ENDPOINTS_MAX}
                          </span>
                        </span>
                        <span className={styles.seatName}>
                          {!brain
                            ? "Fill BRAIN first"
                            : atLimit
                              ? "Endpoint limit reached"
                              : hasSelection
                                ? "Add selected model as WORKER"
                                : "No model selected"}
                        </span>
                        <span className={styles.seatSub}>
                          <span className={styles.seatHint}>
                            {!brain
                              ? "One BRAIN per set"
                              : atLimit
                                ? "Remove one to add another"
                                : "Workers run alongside BRAIN"}
                          </span>
                        </span>
                      </button>
                    </div>
                  </div>
                </div>
              </>
            ) : null}
          </div>
          {expanded && !overlayOpen ? (
            <div className={styles.actionsRow}>
              <div className={styles.launchActions}>
                <button
                  type="button"
                  className={`${styles.action} ${styles.actionLaunch}`}
                  disabled={!brain}
                  title={
                    brain
                      ? endpoints.length > 1
                        ? "Launch BRAIN + every WORKER in this set"
                        : "Launch BRAIN"
                      : "Fill BRAIN first"
                  }
                  onClick={launch}
                >
                  ▶
                </button>
                <button
                  type="button"
                  className={`${styles.action} ${styles.actionToggle}${
                    abCompare ? ` ${styles.actionToggleOn}` : ""
                  }`}
                  aria-pressed={abCompare}
                  title={
                    abCompare
                      ? "A/B compare ON — shows large A/B hero badges and live comparison bar on dual Fusion"
                      : "A/B compare OFF — enable to show A/B hero badges and comparison bar on dual Fusion"
                  }
                  onClick={() => {
                    const next = !abCompare;
                    setAbCompare(next);
                    saveCatalogEndpointsAbCompare(next);
                    dispatchAppEvent(EVENTS.catalogEndpointsAbCompareChanged, { on: next });
                  }}
                >
                  A/B
                </button>
                <button
                  type="button"
                  className={`${styles.action} ${styles.actionToggle}${
                    autoHarness ? ` ${styles.actionToggleOn}` : ""
                  }`}
                  aria-pressed={autoHarness}
                  title={
                    autoHarness
                      ? "Auto-open Harness ON — switches to the Harness tab once all launched endpoints are ready"
                      : "Auto-open Harness OFF — stay on Fusion metrics when launched endpoints are ready"
                  }
                  onClick={() => {
                    const next = !autoHarness;
                    setAutoHarness(next);
                    saveCatalogEndpointsAutoHarness(next);
                  }}
                >
                  {autoHarness ? "AUTO HARNESS ON" : "AUTO HARNESS OPEN"}
                </button>
              </div>
              <span className={styles.endpointCount}>
                {endpoints.length} / {CATALOG_ENDPOINTS_MAX}
              </span>
            </div>
          ) : null}
        </section>
      )}
      {pinModels.length > 0 && !expanded && (
        <section className={`${styles.section} ${styles.sectionPins}`}>
          <header className={`${styles.sectionHead} ${styles.sectionHeadPins}`}>
            <span className={styles.count}>
              {pinModels.length} / {CATALOG_PINS_MAX}
            </span>
            <span className={styles.sectionTitle}>
              <span className={styles.star} aria-hidden>
                ★
              </span>
              FAVORITE
            </span>
          </header>
          <div className={styles.pinGrid}>
            {pinModels.map((m) => (
              <QuickModelChip
                key={`pin-${m.path}`}
                model={m}
                variant="pin"
                selected={selectedKey != null && pathKey(m.path) === selectedKey}
                title={`${m.name}\n${modelQuantLabel(m)}\nClick select · ★ unpin`}
                onSelect={() => onSelectPath(m.path)}
                onUnpin={() => onTogglePinPath(m.path)}
                onContextMenu={(e) => {
                  e.preventDefault();
                  onTogglePinPath(m.path);
                }}
              />
            ))}
          </div>
        </section>
      )}
    </div>
  );
}
