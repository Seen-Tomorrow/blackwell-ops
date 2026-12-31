/// Default provider ID — bundled with the app, always present.
export const DEFAULT_PROVIDER_ID = "ggml-master";

export interface ModelEntry {
  path: string;
  author: string;
  name: string;
  quant: string;
  size_str: string;
  vision: boolean;
  mmproj?: string;
  backend_type?: string;
  mmproj_size_mib?: number;
  sourcePathLabel?: string;
  metadata?: ModelMetadata;
  hfMeta?: HfMetadata;
  hfModelId?: string;
  /** Path/name-derived draft role from catalog scan — works without GGUF metadata. */
  draftRoleHint?: string;
  /**
   * The model itself accepts image input (header/HF tags). Independent of whether a
   * projector is on disk — projectors can live in the shared extras store.
   */
  visionCapable?: boolean;
  /** Header-only GGUF facts from the tensor-info walk. Absent means "not scanned yet". */
  ggufShape?: GgufShape;
  /** File-level role from the header classifier: `model` / `draft` / `ple` / `mmproj` / `adapter` / `unknown`. */
  fileRole?: string;
  /** Which evidence decided `fileRole` (`header_type`, `tensor_signature`, `filename`, …). */
  roleEvidence?: string;
  /** Shard-set state: `complete`, `external` (a file outside the folder fills a gap) or `incomplete`. */
  completeness?: "complete" | "external" | "incomplete";
  /** `split.count` the set declares (1 for a single file). */
  declaredShards?: number;
  /** Shard indices with no file anywhere — the set cannot launch. */
  missingShards?: number[];
  /** Files outside the model folder that complete the set; passed to `--ple` at launch. */
  externalShards?: string[];
}

/** An attachment GGUF (draft head, vision projector, PLE/Engram table) from an extras root. */
export interface ExtraFileEntry {
  path: string;
  fileName: string;
  /** `draft` / `ple` / `mmproj` / `adapter` / `unknown`. */
  role: string;
  roleEvidence?: string;
  sizeBytes: number;
  sizeStr: string;
  /** Lookup-table geometry — identity of a PLE/Engram table across precisions. */
  lookupDims?: number[];
  splitNo?: number;
  splitCount?: number;
  tensorsDeclared?: number;
  /** Configured extras root this came from. */
  rootLabel?: string;
}

/** LOADOUT rail — one attachable companion role. */
export type CompanionRole = "mmproj" | "engram";

/** CONFIG → MODEL PATHS: the shared store for every non-quant SWAP file. */
export interface SwapStoreInfo {
  path: string;
  exists: boolean;
  files: number;
  bytes: number;
}
export interface CompanionCandidate {
  path: string;
  /** Name shown on the card (header name, else file stem). */
  label: string;
  size_bytes: number;
  size_str: string;
  /** `folder` (beside the model) or `extras`. */
  source: string;
  /** Quant / precision label from the file name. */
  precision: string;
  score: number;
  /** Why this candidate scored — shown verbatim in the picker. */
  reason: string;
  split_no?: number;
  split_count?: number;
  lookup_dims?: number[];
}

/** One rail slot: attached state, auto pick, and the alternatives. */
export interface CompanionSlot {
  role: CompanionRole;
  /** Engram only: the table already lives inside the model's own shard set. */
  integrated: boolean;
  auto?: CompanionCandidate;
  /** `strong` | `medium` | `none`. */
  confidence: string;
  reason: string;
  /** Explicit user override pin (path); absent = AUTO. */
  pinned?: string;
  candidates: CompanionCandidate[];
}

/** A companion file published in the model's Hub repo (not downloaded yet). */
export interface RepoCompanion {
  repo_id: string;
  path_in_repo: string;
  file_name: string;
  size_bytes: number;
  size_str: string;
  precision: string;
  url: string;
  lfs_oid: string;
}
export interface CompanionReport {
  model_path: string;
  mmproj: CompanionSlot;
  engram: CompanionSlot;
}

export interface ModelPathEntry {
  path: string;
  label: string;
  isDefault: boolean;
}

export interface PathDiskUsage {
  path: string;
  totalGgufBytes: number;
  fileCount: number;
}

export interface ModelLibraryValidation {
  exists: boolean;
  ggufCount: number;
  resolvedPath: string;
}

/**
 * Outcome of one configured model path during a catalog scan.
 *
 * Lets the catalog's empty state **name** a path that produced no models. A
 * missing folder, an empty folder, and a filter that excluded everything are
 * three different problems and must not look alike in the UI.
 */
export interface ModelPathScan {
  /** Catalog badge label for this path. */
  label: string;
  /** Absolute path actually probed — for a relative configured path this is the exe-relative location. */
  resolvedPath: string;
  exists: boolean;
  /** `.gguf` files found on disk under this path. */
  ggufCount: number;
  /** Why the walk could not complete (permissions, IO). Absent when it was read fine, including when empty. */
  error?: string;
}

/** Result of `list_models`: the merged catalog plus per-path diagnostics. */
export interface CatalogScanReport {
  models: ModelEntry[];
  /** One entry per configured model path, in configuration order. */
  paths: ModelPathScan[];
  /** Attachment GGUFs from extras roots — never model rows. */
  extras?: ExtraFileEntry[];
}

export interface SecretStatus {
  key: string;
  label: string;
  description: string;
  configured: boolean;
  preview?: string;
}

interface HfMetadata {
  hfModelId: string;
  author: string;
  repoName: string;
  tags?: string[];
  downloads?: number;
  likesCount?: number;
  quantType: string;
  fileSizeBytes: number;
  lastModified?: string;
  lfsOid?: string;     // LFS content hash for incremental scan
}

export interface ModelMetadata {
  architecture: string;
  modelTypeLabel: string;
  n_layer: number;
  n_ctx_train: number;
  n_embd: number;
  n_head: number;
  n_head_kv: number;
  n_expert: number;
  n_expert_used: number;
  rope_freq_base: number;
  rope_dim: number;
  feed_forward_length?: number;
  expert_feed_forward_length?: number;
  file_type_str: string;
  bpw: number;
  tensor_counts: Record<string, number>;
  total_params_str: string;
  vocab_size: number;
  /** GGUF `general.name` — serde emits snake_case here (see the `rename` attrs in Rust `ModelMetadata`). */
  general_name: string;
  general_basename?: string;
  /** GGUF `llama.rope.scaling.type` — wire key is snake_case. */
  rope_scaling_type: string;
  /** GGUF `tokenizer.ggml.model` — wire key is snake_case. */
  tokenizer_model: string;
  file_size_bytes: number;
  scan_timestamp: number;
  file_created?: number;
  nextn_predict_layers?: number;
  rawKvs?: Record<string, string>;
}

/**
 * Header-only GGUF facts — read from the tensor-info table (name/dims/type/offset records).
 * No tensor data touched, no engine spawned. Mirror of the Rust `gguf_shape::GgufShape`;
 * serde renames multi-word fields to camelCase, so the wire shape mixes both cases.
 * Every field is optional: the shape exists only for files the new reader has scanned —
 * absent means "not scanned yet", same reason `nextn_predict_layers` is optional.
 */
export interface GgufShape {
  architecture?: string;
  block_count?: number;
  /** MTP evidence — max N over `blk.N.nextn.*` tensor names. */
  nextnLayers?: number;
  /** Private format: `general.architecture` disagrees with the `<arch>.block_count`
   *  prefix (the private `qwen4exp-mtp` material). No engine load, no draft role. */
  archMismatch?: boolean;
  /** DFlash family head variant (`dflash | dflash2 | dspark | lilicorr`), mirroring llama.cpp PR #32016. */
  dflashVariant?: "dflash" | "dflash2" | "dspark" | "lilicorr";
  /** `<arch>.embedding_length` — hard geometry check for target/draft compatibility. */
  embeddingLength?: number;
  /** Max target layer index declared in `<arch>.target_layers` on a DFlash-family draft. */
  dflashMaxTargetLayer?: number;
  /** `<arch>.hyper_connection.count` when > 0 (DeepSeek-V4/V4.1 targets and their DSpark drafts). */
  hyperConnectionCount?: number;
  /** Full layer stack present. An external MTP draft is a truncated copy, so blockCount/trunk is the discriminator, not architecture. */
  hasTrunk?: boolean;
  /** Embedding/output tensor present. */
  hasVocab?: boolean;
  /** `prism.hadamard.version` present in GGUF header (refuses `-sm tensor` in llama.cpp 1.2.0+). */
  hasHadamard?: boolean;
  shard_count?: number;
  tensor_count?: number;
  alignment?: number;
  /** Bytes of the host-resident lookup table (Engram / PLE). Host by design, not VRAM. */
  lookupTableBytes?: number;
  /** Author sampler recommendation, read from the header in-process. */
  samplingTemp?: number | null;
  samplingTopP?: number | null;
  samplingTopK?: number | null;
  samplingMinP?: number | null;
  samplingRepeatPenalty?: number | null;
  samplingPresencePenalty?: number | null;
  samplingFrequencyPenalty?: number | null;
  header_end?: number;
}

export interface EngineConfig {
  alias: string;
  model_path: string;
  port: number;
  backend_type?: string;
  binary_profile?: string;
  extra_params?: Record<string, any>;
}

/** User's saved copy of a ProviderDefaultParam with runtime state (hidden, hiddenValues, userAddedValues, order, etc.).
 * Stored in user_providers_config.json. Created from ProviderDefaultParam at first run, then edited by the user in UI. */
export interface UserEditedTemplateParam {
  key: string;
  label: string;
  values: (string | number)[];
  order: number;
  hidden?: boolean;
  /** Per-param catalog hide — survives SPECULATIVE-DECODING group OFF/ON. */
  userHidden?: boolean;
  hiddenValues?: (string | number)[];
  /**
   * Values hidden only in Essentials engine view (Full still shows them).
   * Empty/unset = all non-catalog-hidden values appear when the param is essential.
   */
  essentialsHiddenValues?: (string | number)[];
  defaultValue?: string | number;

  // ── CLI Mapping Fields (schema-driven command generation) ──
  flag?: string | null;
  flag_pair?: string[];
  ptype?: 'switch' | 'switch_onoff' | 'switch_inverted' | 'arg_select' | 'arg_select_double' | 'slider' | 'path_scanner' | 'logic_only';
  step?: number;
  ui_group?: string;
  /** When set, param renders in a docked block above PARAMETERS instead of its ui_group. Params sharing the same value group together. */
  dock?: string;
  note?: string;
  pattern?: string;
  sub_params?: Record<string, string[]>;
  userAddedValues?: (string | number)[];
  /** Factory default from provider default config — set once at load. Never changes via admin edits. */
  factoryDefault?: string | number;
  /** Essentials view — true=force show, false=force hide, unset=factory list. */
  essential?: boolean;
}

/** One selectable BUILD FLAGS shape (native / portable), resolved by the backend. */
export interface FoundryFlagMode {
  id: string;
  label: string;
  profile: string;
  /** Why to pick it — the toggle's tooltip (REL/DEV role, build cost). */
  hint: string;
}

/** Canonical build-flag defaults: one default, the enforced set, and the mode presets. */
export interface FoundryFlagDefaults {
  defaultProfile: string;
  mandatory: string;
  modes: FoundryFlagMode[];
}

/** One engine denial rule: a knob value the engine cannot honour for these models. */
export interface DenialRuleView {
  id: string;
  knob: string;
  /** Empty = every value of the knob is denied. */
  values: string[];
  /** Empty = applies to every architecture. */
  architectures: string[];
  requireHadamard?: boolean;
  reason: string;
}

/** The whole denial table — same file the backend guards with. */
export interface DenialsView {
  version: number;
  denials: DenialRuleView[];
}

export interface ProviderConfig {
  id: string;
  display_name: string;
  binary_path: string;
  enabled: boolean;
  userEditedTemplateParams?: UserEditedTemplateParam[];
  /** Factory param keys removed by admin — merge will not re-append from template. */
  excludedParamKeys?: string[];
  groupOrder?: string[]; // Custom group order (empty = use template insertion order)
  /**
   * Groups flagged protected (factory structure lock for users).
   * Flag-driven — not inferred from group name. Empty → frontend seeds defaults.
   */
  protectedGroups?: string[];
  userCustomizedTemplate?: boolean;
  _original_id?: string;
  git_url?: string;
  branch?: string;
  build_profile?: string;
  /** Foundry generator override: "" (auto/manifest) | "ninja" | "visual-studio". */
  foundry_generator?: string;
  template_type?: string; // "ggml-llama" | "custom"
  /**
   * Custom providers only — optional spawn/product features (all off by default).
   * Persisted on user config; applied to bare launch shell.
   */
  customCapabilities?: {
    fusion?: boolean;
    metrics?: boolean;
    verbose?: boolean;
    /** Free-form, e.g. "-lv 4" or "--verbose" */
    verboseArgs?: string;
    /** Fusion adapter: `ggml_master` (full log belt) or `ggml_quiet` (silent /slots-only). */
    fusionAdapter?: string;
  };
  display_order?: number;
  buildInfoPerEnv?: Record<string, BuildInfo>;
  binaryPathPerEnv?: Record<string, string>; // env -> active launch path (bundled, foundry, or catalog)
  /** User preference per profile: foundry | bundled | catalog. Missing = auto (newest tree). Resolve never overwrites. */
  binarySourcePerEnv?: Record<string, string>;
  /** Per-profile binary inventory (bundled / foundry / catalog) — re-scanned from disk on load. */
  inventoryPerEnv?: Record<string, EnvBinaryInventory>;
  /** Product release tag that shipped the pack (e.g. "v1.0.18") — not engine build-info. */
  downloadedVersionPerEnv?: Record<string, string>;
  lastPrPerEnv?: Record<string, string>; // env -> PR number (e.g. "vanilla" -> "21293")
  prHistoryPerEnv?: Record<string, string[]>; // env -> last 3 PR refs, newest first
  /** Optional frozen git commit SHA per environment (e.g. "blackwell" -> "<40-char sha>"). */
  pinnedCommitPerEnv?: Record<string, string>;
  factory_provided?: boolean; // true = bundled in runtime/ or downloaded from GitHub releases
  /** Optional fork — template via App update; engine via provider pack (not NSIS core). */
  optionalDownload?: boolean;
  templateVersion?: number; // bumped in default config JSON when template changes, used for update notification
  needsTemplateAttention?: boolean; // set by merge when user config version differs from factory — shows banner in ConfigPage
  /** Factory launch profile — synced from spawn_profile on load (not user-persisted). */
  spawnProfile?: SpawnProfile;
}

export interface ExportFactoryTemplateResult {
  templateVersion: number;
  paths: string[];
}

/** Factory launch profile — the provider template's spawn_profile (subset the frontend reads). */
export interface SpawnProfile {
  auto_vram?: boolean;
  fit_style?: string;
  /** When false, hide tensor (and row) from SPLIT chips — provider lacks stable tensor+FIT. */
  tensor_split?: boolean;
  /** Param keys shown in Essentials view (panel filter only). */
  essentialParamKeys?: string[];
}

export type ConfigViewMode = "essentials" | "full";

/** Provider origin classification — derived from existing fields, not stored */
type ProviderOrigin = 'foundry' | 'downloaded' | 'bundled' | 'catalog';

export type BinarySourceKind = 'foundry' | 'bundled' | 'catalog';

/** Case-insensitive lookup in per-env provider maps (vanguard/VANGUARD, etc.). */
export function profileEnvLookup<T>(map: Record<string, T> | undefined, env: string): T | undefined {
  if (!map) return undefined;
  if (map[env] != null) return map[env];
  const key = Object.keys(map).find((k) => k.toLowerCase() === env.toLowerCase());
  return key ? map[key] : undefined;
}

/** One inventory source's binary entry (path + optional build info) for a profile. */
export interface BinaryEntry {
  path: string;
  info?: BuildInfo;
}

/** All inventory sources for one env profile. */
interface EnvBinaryInventory {
  bundled?: BinaryEntry;
  foundry?: BinaryEntry;
  catalog?: BinaryEntry;
}

/** Look up one inventory source (bundled | foundry | catalog) for a profile (case-insensitive env). */
export function envBinaryLookup(
  provider: ProviderConfig | undefined,
  env: string,
  source: "bundled" | "foundry" | "catalog",
): BinaryEntry | undefined {
  if (!provider) return undefined;
  return profileEnvLookup(provider.inventoryPerEnv, env)?.[source];
}

/** True when the active launch binary exists for this profile. */
export function isProfileBuilt(provider: ProviderConfig | undefined, env: string): boolean {
  if (!provider) return false;
  const path = profileEnvLookup(provider.binaryPathPerEnv, env);
  const info = profileEnvLookup(provider.buildInfoPerEnv, env);
  return !!(path?.trim() || info);
}

function normalizeBinaryPath(path: string): string {
  return path.replace(/\\/g, '/').toLowerCase();
}

/** True when the given inventory source is the active launch binary for this profile. */
export function isProfileSourceActive(
  provider: ProviderConfig,
  env: string,
  source: BinarySourceKind,
): boolean {
  const active = profileEnvLookup(provider.binaryPathPerEnv, env);
  if (!active?.trim()) return false;

  // Explicit preference wins only when that source still exists on disk.
  // If preferred source is missing, backend auto-falls back — match by path.
  const pref = profileEnvLookup(provider.binarySourcePerEnv, env);
  if (pref === "foundry" || pref === "bundled" || pref === "catalog") {
    const prefPath = envBinaryLookup(provider, env, pref)?.path;
    if (prefPath?.trim()) {
      return pref === source;
    }
  }

  const inventory = envBinaryLookup(provider, env, source)?.path;
  if (!inventory?.trim()) return false;
  return normalizeBinaryPath(active) === normalizeBinaryPath(inventory);
}

/**
 * Derive provider origin for a given environment.
 * - foundry: path under foundry/artifacts/
 * - catalog / downloaded: active catalog source or product-tag stamp
/** Full provider template — loaded from templates.json */
export interface ProviderTemplate {
  binary_name: string;
  description: string;
  params: ProviderDefaultParam[];
}

/** Factory blueprint from provider default config — immutable, embedded in binary. */
export interface ProviderDefaultParam extends Omit<UserEditedTemplateParam, 'values'> {
  values: (string | number)[];
  default: string | number;
  flag: string | null;
  flag_pair?: string[];
  ptype: 'switch' | 'switch_onoff' | 'switch_inverted' | 'arg_select' | 'arg_select_double' | 'slider' | 'path_scanner' | 'logic_only';
  sub_params?: Record<string, string[]>;
  dock?: string;
  hidden_default?: boolean;
}

export interface MsvcSeriesOption {
  series: string;
  full_version: string;
}

export interface ExpVersionCatalog {
  cuda_versions: string[];
  msvc_series: MsvcSeriesOption[];
  installed_exp_cuda?: string | null;
  installed_exp_msvc?: string | null;
  curated_floor: string;
}

/** Pre-build source/binary revision check — shown on the FOUNDRY build page. */
export interface FoundrySourcePreview {
  status:
    | "up_to_date"
    | "update_available"
    | "first_clone"
    | "binary_present_unknown_rev"
    | "binary_stale"
    | "no_binary"
    | "offline"
    | "pinned"
    | "pinned_stale"
    | "unknown";
  branch: string;
  local_commit?: string | null;
  remote_commit?: string | null;
  installed_version?: string | null;
  installed_commit?: string | null;
  pinned_commit?: string | null;
  message: string;
  banner_tone: "green" | "amber" | "cyan" | "muted";
}

/** FOUNDRY cache card — CMake work tree under foundry/engines/.../work/build-{profile}/ */
export interface FoundryWorkCacheStatus {
  /** Always true — work cache retention is on for all builds. */
  cacheEnabled: boolean;
  profileId: string;
  buildDirExists: boolean;
  cmakeCachePresent: boolean;
  /** Bytes under this profile's build-{profile}/ dir. */
  sizeBytes: number;
  /** e.g. "1.24 GiB" */
  sizeLabel: string;
  /** Bytes under entire work/ for this provider. */
  workTotalBytes: number;
  workTotalLabel: string;
  /** Object-level compiler cache (sccache) — independent of the retained tree. */
  sccacheAvailable: boolean;
  sccachePath: string | null;
  /** e.g. "0.19.0"; null when absent or not runnable. */
  sccacheVersion: string | null;
  /** Bytes under the shared sccache object-cache directory. */
  sccacheSizeBytes: number;
  sccacheSizeLabel: string;
}

/** Latest published upstream release notes (FOUNDRY source card changelog). */
export interface FoundryChangelog {
  repo: string;
  tag: string;
  name: string;
  htmlUrl: string;
  /** Markdown body from the GitHub release. */
  body: string;
  publishedAt: string;
}

/** Single commit entry in the FOUNDRY per-commit changelog. */
export interface FoundryCommitEntry {
  sha: string;
  shortSha: string;
  subject: string;
  /** Commit description truncated before any Requirements section. */
  body: string;
  author: string;
  date: string;
  htmlUrl: string;
}

/** Commit-level changelog between LOCAL and REMOTE (or single HEAD commit). */
export interface FoundryCommitChangelog {
  repo: string;
  baseCommit: string | null;
  headCommit: string;
  totalCommits: number;
  compareUrl: string;
  commits: FoundryCommitEntry[];
}

/** Build metadata extracted from a compiled binary via --version + file mtime. */
export interface BuildInfo {
  version: string;
  buildDate: string;
  cudaVersion?: string;
  /** GPU arch codes from CMAKE_CUDA_ARCHITECTURES at build time (e.g. ["86","89","120"]). */
  cudaArchitectures?: string[];
}

/** Binary update info from check_binary_updates IPC command. */
export interface BinaryUpdateInfo {
  profile: string;
  profileLabel: string;
  installedVersion: string | null;
  latestVersion: string;
  available: boolean;
  /** Separate CORE_/PLUGIN_ pack exists on GitHub (core may be NSIS-only). */
  packAvailable?: boolean;
  /** Engine pack size in bytes (0 when no pack is published). */
  packSizeBytes?: number;
  /** CUDA version this profile runs on. */
  cuda?: string | null;
}

export interface UpdateChannelOffering {
  channel: string;
  available: boolean;
  version: string;
  tag: string;
  sizeBytes: number;
  label: string;
  summary: string;
  releaseNotes: string | null;
}

export interface UpdateOfferings {
  currentVersion: string;
  enginesAvailable: boolean;
  appOnly: UpdateChannelOffering;
}

/** Provider binary updates grouped by provider. */
interface ProviderBinaryUpdates {
  providerId: string;
  updates: BinaryUpdateInfo[];
}

/** Combined startup update status from get_startup_updates IPC command. */
export interface StartupUpdateStatus {
  updateOfferings: UpdateOfferings;
  binaryUpdates: ProviderBinaryUpdates[];
}

/**
 * TG + PP bench prompt corpus (shared backend builder).
 * Unique — diverse technical vocabulary (conservative real-text case).
 * Code — realistic source code: structs, impls, loops, conditionals. Idiom repetition,
 *        not one recycled phrase, so speculative decoding gets honest coding material.

 * TG: 512-token prefill (calibrated via /tokenize); measured decode = n_predict at temp 0.
 * PP: token target from chip; prefill-only (n_predict=0).
 */
export type bench_PromptMode = "prose" | "code" | "json";

/** TG (generation) burst benchmark result from cmd_burst_bench IPC command. */
export interface bench_TGBenchResult {
  prompt_tokens: number;
  gen_tokens: number;
  prompt_tps: number;
  gen_tps: number;
  itl_ms: number;
  success: boolean;
  error?: string;
  /** Concurrent feeds on measured run (1 = legacy single-request). */
  parallel_requests?: number;
  /** Total gen tok/s across all parallel feeds (wall clock). */
  aggregate_gen_tps?: number;
  /** Mean per-request engine gen tok/s when parallel > 1. */
  per_request_gen_tps?: number;
}

/** PP (prefill) burst benchmark result from cmd_bench_pp_burst IPC command. */
export interface bench_PPBurstResult {
  bench_prefill_tps: number;
  bench_prompt_tokens_actual: number;
  success: boolean;
  error?: string;
}

export interface GpuInfo {
  index: number;
  name: string;
  memory_total: number;
  memory_total_manufactured: number;
  memory_used: number;
  /** Driver pool folded into `memory_used`; 0 when the driver does not report it. */
  memory_reserved: number;
  memory_free: number;
  temperature_gpu: number;
  temperature_hot_spot: number | null;
  temperature_memory: number | null;
  power_draw: number;
  power_limit: number;
  utilization_gpu: number;
  utilization_memory: number;
  /** NVIDIA driver version from nvidia-smi (e.g. "610.47.23"). */
  driver_version?: string;
  /** Windows: TCC | WDDM. */
  driver_model?: string;
  /** Negotiated PCIe generation (drops at idle); NVML device counter. */
  pcie_gen?: number;
  /** PCIe capability generation of the slot/card. */
  pcie_gen_max?: number;
  /** Negotiated PCIe link width. */
  pcie_width?: number;
  /** PCIe capability width of the slot/card. */
  pcie_width_max?: number;
  /** PCIe traffic into the GPU, MiB/s — every process on the card, not just ours. */
  pcie_rx_mib_per_s?: number;
  /** PCIe traffic out of the GPU, MiB/s. */
  pcie_tx_mib_per_s?: number;
  /** Current graphics/core clock, MHz. */
  core_clock_mhz?: number;
  /** Current memory clock, MHz. */
  mem_clock_mhz?: number;
  /** NVML clock-throttle reasons bitmask (0x40 HW thermal, 0x20 SW thermal, 0x80 power brake, 0x8 HW slowdown, 0x4 power cap, 0x200 board limit). */
  throttle_reasons?: number;
  /** GPU L2 cache capacity in MiB (queried once from nvcuda.dll). */
  l2_cache_mib?: number;
}
export interface CpuInfo {
  name: string;
  cores: number;
  threads: number;
  /** Advertised / max clock (MHz). */
  max_clock_mhz: number;
  /** Live average clock when available (MHz). */
  current_clock_mhz?: number;
  avg_usage_percent: number;
  core_usages: number[]; // per-core usage percentage (0-100)
  /** Live CPU temperature (°C) from HWiNFO, Core Temp, or ACPI thermal zones. */
  temp_c?: number;
  /** Per-CCD L3 cache sizes in MiB in LP order (e.g. [96, 32] on 9950X3D). */
  l3_cache_mib?: number[];
  /** Index into l3_cache_mib of the larger 3D V-Cache CCD on asymmetric X3D CPUs. */
  vcache_ccd_idx?: number | null;
  /** Logical processor count per CCD in LP order (e.g. [16, 16] on 9950X3D). */
  ccd_thread_counts?: number[];
}

export interface SystemInfo {
  total_memory_mib: number;              // Real OS-reported RAM in MiB (used for calculations)
  available_memory_mib: number;          // Available (free + cache) in MiB
  total_memory_manufactured_mib: number; // Rounded manufactured capacity for display (e.g., 256 GB = 262144 MiB)
}

interface DiskIoInfo {
  read_mib_per_s: number;
  write_mib_per_s: number;
}

export interface NvmeDriveInfo {
  index: number;
  name: string;
  letters: string;
  bus: string;
  size_gb: number;
  read_mib_per_s: number;
  write_mib_per_s: number;
  active_percent: number;
  temp_c?: number | null;
  volume_used_gb: number;
  volume_total_gb: number;
  health_percent?: number | null;
}

export interface StackEntry {
  idx: number;
  alias: string;
  model_name: string;
  port: number;
  gpu: string;
  status: string;
  slot_id?: number;
  provider_type?: string;
  /** Runtime profile env (vanguard/edge/fresh/stable) the engine was launched with. */
  binaryProfile?: string;
  model_path?: string;
  vram_mib?: number;
  /** Per-GPU SELF MiB from live memory breakdown (CUDA0, CUDA1, …). */
  gpu_breakdown_mib?: number[];
  n_ctx?: number;
  provider_name?: string;
  build_info?: BuildInfo;
  /** Live Fusion monitoring enabled for this provider (from spawn_profile). */
  supportsFusion?: boolean;
  /** Multi-GPU split at launch (`none` / `layer` / `row` / `tensor`). */
  splitMode?: string;
  /** Engine `--parallel` at launch (for harness advice / same-port relaunch). */
  parallel?: number;
  /** True when this seat launched with mmproj (vision projector loaded). */
  vision?: boolean;
}

/** Per-slot context bar info — matches Rust SlotCtxInfo struct */
export interface SlotCtxInfo {
  id: number;
  n_decoded: number;
  sessionNDecoded: number;
  totalTokensLifetime: number;
  is_processing: boolean;
  // Enriched from /slots for accurate prefill + full ctx fill (prompt + decoded + cache history)
  promptTokens: number;
  promptTokensProcessed: number;
  promptTokensCache: number;
  // Extra from full /slots response (n_remain especially useful for knowing how much gen is left in current request)
  nRemain?: number;
  idTask?: number;
  speculative?: boolean;
  /** Per-slot KV budget from engine (`/slots` n_ctx or log `n_ctx_slot`). */
  nCtxSlot?: number;
  phase?: 'IDLE' | 'PP' | 'TG';
  genTps?: number;
  ppTps?: number;
}

/** FUSION real-time engine monitoring data — emitted from Rust /slots + /metrics fusion brain. */
export interface FusionUpdate {
  alias: string;
  /** Unique engine slot index (0-based, never duplicated) */
  slotIdx: number;
  port: number;

  /** Live feed behind the prefill/gen meters: 'sse' = engine /events/sse stream. */
  telemetrySource?: 'sse';

  // Lifecycle (3 states)
  engine_state: 'LOADING' | 'READY' | 'ACTIVE';

  // Phase — fused from both sources
  phase: 'IDLE' | 'PP' | 'TG';

  // Prefill TPS: prefillTpsSession = request avg (bench-aligned)
  prefillTpsSession: number;   // tokens / elapsed — same as bench tokens_evaluated / prompt_ms
  prefillTpsInstant?: number;  // per-poll / log chunk — hero LIVE mode

  // Primary prefill progress/tokens from /slots (real-time, catches short+long prompts, no 3s throttle)
  prefillProgress: number;    // 0→1 from n_prompt_tokens_processed / n_prompt_tokens
  prefillTokens: number;      // processed so far this request
  prefillTokensTotal: number; // target prompt size for current request

  // Generation metrics (primary source = /slots)
  genTps: number;         // per-request TG avg (gated; legacy fallback)
  /** Cumulative decode TPS across bursts — hero AVG mode (mirrors prefillTpsSession). */
  genTpsSession?: number;
  genTpsInstant?: number; // per-poll / log chunk — hero LIVE mode

  /** Hero meter lane — parallel bench uses poll-only aggregate wall clock. */
  meterLane?: 'single' | 'parallel';
  busySlotCount?: number;
  /** Peak concurrent busy slots this wave (denom for per-slot TPS). */
  concurrentSlots?: number;
  /** System TG tok/s ÷ concurrent — “per agent” rate under multi-slot load. */
  genTpsPerSlot?: number;
  /** LIVE per-slot TG (instant ÷ concurrent). */
  genTpsPerSlotInstant?: number;
  /** Monotonic boundary id — NewPrompt / bench reset (FE micro-stats edge wipe). */
  meterSeq?: number;

  genTokensPerRequestSlots: number;    // from /slots n_decoded current value

  // Combined session total
  genTokensPerSession: number;

  // Context usage (log-primary fill; per-slot budget from engine n_ctx)
  ctxUsedSession: number;          // peak slot KV fill this session
  ctxFillPct: number;              // max per-slot fill % vs n_ctx_slot
  ctxTotal: number;                // configured -c context size
  ctxPerSlot?: number;             // per-slot KV budget (n_ctx_seq)

  // Request timing
  requestElapsedMs: number;
  /** True after request end — elapsed + hero AVG must not tick (bench HTTP return / stop processing). */
  requestClosed?: boolean;
  ttftMs?: number | null;          // wall ms from request start → first decode token (/slots)
  /** Prompt prefill duration only (sampler_init / prompt eval). */
  prefillMs?: number | null;
  /** First output token after prefill completes (ttftMs − prefillMs). */
  decodeTtftMs?: number | null;

  // Per-slot CTX bars (from /slots only)
  slotCtx: SlotCtxInfo[];

  // Engine config flags
  parallel: number;
  unified_kv: boolean;

  /** Session cumulative MTP draft acceptance rate (0–1). */
  specDraftAcceptRate?: number;
  specDraftAccepted?: number;
  specDraftGenerated?: number;
  /** Last completed request draft acceptance snapshot. */
  specDraftAcceptRateLast?: number;
  specDraftAcceptedLast?: number;
  specDraftGeneratedLast?: number;
}

interface VramFitResult {
  total_vram_gb: number;
  fits: boolean;
  gpu_total_gb: number;
  breakdown: {
    model_weights_gb: number;
    kv_cache_gb: number;
    overhead_gb: number;
  };
}

/** Scenario Factory types — single source of truth for VRAM evaluation */

type Scenario = 'AUTO_FIT' | 'HW_LOCKED' | 'CPU_EXPERTS';

/** Scenario-driven UI template — copy/colors for the one ASSISTED forecast glass.
 *  Layout lives in VramBadge; do not revive a second FULL AUTO forecast UI. */
interface UiTemplate {
  /** Fallback header if launchSummary is absent. */
  heroText?: string;
  /** Forecast header line (outcome + placement). */
  launchSummary?: string;
  heroSubtext?: string;
  /** GPU layer info line text (e.g. "→ 37 layers goes to GPU VRAM ~ 48.6 GB (32%)") */
  gpuLayerText: string;
  /** RAM layer info line text (e.g. "→ 23 layers in RAM — 111 GB offload (44%)") */
  ramLayerText: string;
  /** Whether to show the RAM bar + layer text at all */
  showRamBar?: boolean;
  /** Inset label on RAM bar (right end, need-hero size). Host offload / system fail. */
  offloadWarningText?: string | null;
  /** Inset label on VRAM bar (right end, need-hero size). Tight free / spill / no-fit. */
  kvSpillRiskText?: string | null;
}

/** Free-pool launch paint — hard gate (fit / offload / nofit). */
export type ForecastLaunchPaint = "fit" | "offload" | "nofit";
/** NEED + bar visual tone: ok → caution (low OOM) → warn (high OOM / spill) → hot. */
export type ForecastNeedTone = "ok" | "caution" | "warn" | "hot";

interface StyleObject {
  icon: string;
  label: string;
  /** Launch gate palette (fit / offload / nofit). */
  launchPaint?: ForecastLaunchPaint;
  /** VRAM NEED chip tone — free-pool aligned (+ soft OOM tiers). */
  vramNeedTone?: ForecastNeedTone;
  /** Host RAM NEED chip tone — weight-class spill only. */
  ramNeedTone?: ForecastNeedTone;
  /** Manual RE-PROBE LOW VRAM nudge (tight free, no fresh low_vram probe). */
  /** Scenario-driven UI config — REQUIRED. Controls all text and visibility in VramBadge. */
  uiTemplate: UiTemplate;
}

export interface RunningEngine {
  slotAlias: string;
  modelShort: string;
  vramUsedMib: number;
}

export interface GpuAllocation {
  gpuIndex: number;
  name: string;
  vramManufacturedGb: number;
  vramAvailableGb: number;
  nvmlUsedGb: number;
  /** Driver pool folded into `nvmlUsedGb` (measured; ~1.28G on WDDM here, ~0 on TCC). */
  hwReservedGb: number;
  /** `WDDM` | `TCC` — names the reservation, never inferred from its size. */
  driverModel?: string;
  projectedLoadGb: number;
  runningEngines: RunningEngine[];
}

type MemorySourceKind = "fit_probe" | "learned" | "learned_curve";

/**
 * Which measured thing the NEED number came from — exactly one per painted manifest.
 * A point is only valid at the context it was measured at; there is no scaling state.
 */
export type MemorySourceState =
  | "launch_exact"
  | "launch_curve"
  | "probe_exact"
  | "launch_other"
  | "probe_curve"
  | "probe_anchored";


export interface MemorySource {
  /** Which resolver state produced this number (drives the recap wording). */
  state?: MemorySourceState;
  kind: MemorySourceKind;
  /**
   * True when GB is an exact measurement at this CTX
   * (learned launch mark, or FIT PROBE at its anchor).
   * False = interpolated / ctx-adjusted estimate.
   */
  exact?: boolean;
  /** Primary provenance line (9px muted in UI). */
  detail: string;
  /** Breakdown line 1 — profile, per-GPU split, or hint text. */
  breakdown?: string;
  /** Breakdown line 2 — W/KV/OH components + host RAM when learned. */
  breakdownSecondary?: string;
  /** Precision: INCOMPLETE=1 MEASURED=2 CURVE=3 EXACT=4 */
  confidence: 1 | 2 | 3 | 4;
}

/** One row of an NVRAM snapshot diff (Rust `nvram_snapshot::DiffRow`, snake_case on the wire). */
export interface NvramDiffRow {
  scope: string;
  field: string;
  /** `null` is unknown, never zero. */
  before: number | null;
  after: number | null;
  /** `null` when either side is unknown — there is nothing to subtract from. */
  delta: number | null;
  unit: string;
  before_text: string | null;
  after_text: string | null;
  note: string | null;
}

export interface NvramMatrixCell {
  /** `null` is unknown, never zero. */
  number: number | null;
  /** Set for text cells (status, split, ts, source, …). */
  text: string | null;
}

export interface NvramMatrixRow {
  scope: string;
  field: string;
  unit: string;
  /** One cell per column, oldest → newest. */
  cells: NvramMatrixCell[];
}

export interface NvramMatrixColumn {
  file: string;
  captured_at: string;
  phase: string;
}

/** Newest snapshots side by side — what the glass overlay renders. */
export interface NvramSnapshotMatrix {
  columns: NvramMatrixColumn[];
  rows: NvramMatrixRow[];
}
export interface NvramDiffPayload {
  before_at: string;
  after_at: string;
  count: number;
  rows: NvramDiffRow[];
}

export interface EngineVitalsP2pPair {
  a: number;
  b: number;
  can_access: boolean;
}

export interface EngineVitalsCudaDevice {
  id: number;
  cc: number;
  nsm: number;
  vmm: boolean;
  total_vram_mib: number;
  l2_cache_mib: number;
}

export interface EngineVitalsCuda {
  device_count: number;
  physical_device_count: number;
  driver_version: number;
  runtime_version: number;
  p2p_env_enabled: boolean;
  ar_p2p_slots: number;
  pdl_compiled: boolean;
  pdl_enabled: boolean;
  graph_compiled: boolean;
  graph_debug: boolean;
  graph_ttl_s: number;
  graph_captures: number;
  graph_launches: number;
  graph_fallbacks: number;
  graph_last_fallback_op: string;
  p2p_pairs: EngineVitalsP2pPair[];
  devices: EngineVitalsCudaDevice[];
  bw_fast_compiled: boolean;
  bw_fast_supported: boolean;
  bw_fast_enabled: boolean;
  bw_fast_mm: boolean;
  bw_fast_fattn: boolean;
  bw_fast_hc?: boolean | null;
  bw_fast_topk?: boolean | null;
  bw_fast_mpad?: boolean | null;
  bw_fast_tma?: boolean | null;
  bw_l2_persist_mb?: number | null;
  bw_fast_quant_mode: string;
  bw_fast_repack_cache_mib: number;
  bw_fast_mm_hits: number;
  bw_fast_moe_hits: number;
  bw_fast_fattn_hits: number;
  bw_fast_fattn_fallbacks: number;
  bw_fast_fattn_last_skip: string;
  bw_dma_enabled?: boolean | null;
  bw_dma_pinned_calls: number;
  bw_dma_pinned_mib: number;
  bw_dma_multi_gpu_calls: number;
  bw_dma_pool_hits: number;
  bw_dma_pool_misses: number;
  bw_dma_pool_live_mib: number;
  bw_dma_pool_free_mib: number;
  bw_vision_enabled?: boolean | null;
  bw_vision_calls: number;
  bw_vision_mpix: number;
  bw_nvdec_calls: number;
  bw_nvdec_frames: number;
}

export interface EngineVitalsPerf {
  graphs_reused: number;
  graph_reallocs_same: number;
  graph_reallocs_diff: number;
  t_load_ms: number;
  t_p_eval_ms: number;
  n_p_eval: number;
  t_eval_ms: number;
  n_eval: number;
}

export interface EngineVitalsServer {
  n_decode: number;
  n_kv_preempted_tokens: number;
  n_prompt_tokens_processed: number;
  n_prompt_tokens_cached: number;
  n_tokens_predicted: number;
  n_sampl: number;
  avg_t_sampl_ms: number;
  n_checkpoints: number;
  total_checkpoint_ms: number;
  last_checkpoint_ms: number;
  last_checkpoint_mib: number;
  n_prompt_saves: number;
  total_prompt_save_ms: number;
  last_prompt_save_ms: number;
  last_prompt_save_mib: number;
  last_prompt_tokens: number;
  last_server_prompt_ms: number;
  last_lib_prompt_ms: number;
  n_slots_active: number;
  n_kv_tokens_active: number;
  n_kv_tokens_cached: number;
}

export interface EngineVitalsConfig {
  n_batch: number;
  n_ubatch: number;
  n_parallel: number;
  n_ctx_checkpoints: number;
  cache_ram_mib: number;
  kv_unified: boolean;
  flash_attn: string;
  split_mode: string;
  n_vocab: number;
  n_ctx_total: number;
  kv_vram_total_mib: number;
}

export interface EngineVitalsEnv {
  GGML_CUDA_PDL: string | null;
  GGML_CUDA_BLACKWELL_FAST: string | null;
  GGML_CUDA_BW_HC?: string | null;
  GGML_CUDA_BW_TOPK_COMPACT?: string | null;
  GGML_CUDA_BW_MM_MPAD?: string | null;
  GGML_CUDA_L2_PERSIST_MB?: string | null;
  GGML_CUDA_GRAPH_DEBUG: string | null;
  GGML_CUDA_GRAPH_TTL_S: string | null;
  GGML_NO_LARGE_PAGES: string | null;
  LLAMA_MOE_CACHE_PREWARM: string | null;
  LLAMA_MOE_CACHE_PREFETCH: string | null;
  LLAMA_FAST_CPU_SAMPLING: string | null;
  LLAMA_SERVER_MAIN_CPU_MASK: string | null;
  LLAMA_SERVER_HTTP_CPU_MASK: string | null;
}

export interface EngineVitalsGpuDriver {
  index: number;
  name: string;
  driver_model: string | null;
}

export interface EngineVitalsEntry {
  slot: number;
  alias: string;
  port: number;
  status: string;
  supported: boolean;
  error: string | null;
  cuda: EngineVitalsCuda | null;
  perf: EngineVitalsPerf | null;
  server: EngineVitalsServer | null;
  config: EngineVitalsConfig | null;
  system_info: string | null;
  env: EngineVitalsEnv | null;
  gpu_drivers: EngineVitalsGpuDriver[];
  host_cpu_l3_mib: number[];
  host_cpu_vcache_idx: number | null;
}
export interface VramManifest {
  scenario: Scenario;
  style: StyleObject;
  vramWeightsGb: number;
  vramTotalGb: number;
  ramSpillGb: number;
  ramTotalGb: number;
  /** Host buffer (ctx+compute or residual when not spilling). */
  ramBufferGb?: number;
  /** Host weight-layer offload (FIT Host model column, or host − buffer). */
  ramWeightGb?: number;
  /** Of those host weights: the lookup table (Engram / PLE), host by design. */
  ramEngramGb?: number;
  ramManufacturedGb: number;
  ramAvailableGb: number;
  gpuAllocations: GpuAllocation[];
  fits: boolean;
  recommendation: string;
  validatedVramMib?: number;
  /** Forecast uses VRAM measured on a prior launch at this exact ctx. */
  learnedFromPreviousRun?: boolean;
  /** Forecast interpolated between launch (and session probe) ctx points. */
  learnedInterpolated?: boolean;
  /** Ctx token counts that have a stored launch measurement — slider marks. */
  learnedCurveCtxs?: number[];
  /** Sparse measured curve for CTX rail ghost (ctx → GPU GB). */
  forecastCurve?: Array<{ ctx: number; gb: number }>;
  /** Free GPU pool GB used for fits gate (single target or multi-sum). */
  forecastFreeGb?: number;
  /** Per-GPU breakdown from FIT scan (MiB per GPU) */
  validatedGpuBreakdownMib?: number[];
  /** Host RAM usage from FIT scan */
  validatedHostMib?: number;
    /** Per-GPU component breakdown from FIT scan (snake_case to match Rust serialization) */
  validatedComponentsMib?: {
    model_mib: number;
    ctx_mib: number;
    compute_mib: number;
  }[];
  /** AUTO_FIT: engine will launch with --split-mode layer across GPUs. */
  autoLayerSplit?: boolean;
  /** Active memory estimation path — drives SOURCE panel and GB accent color. */
  memorySource?: MemorySource;
  /** Resolver state that produced vramTotalGb — the SOURCE panel is built from it. */
  memorySourceState?: MemorySourceState;
  /** Measured CTX of the point the number came from (single-point estimate only). */
  memorySourceAnchorCtx?: number;
  /** Host weights the LAST launch of this config put in RAM — history, never gated. */
  lastLaunchSpillGb?: number;
  lastLaunchSpillAt?: string;
  /** Display timestamp for on-demand FIT PROBE (set when user runs validate). */
  fitProbeMeasuredAt?: string;
  /** Unified MOE OVERDRIVE state when `cpu_moe` is active. */
  moeOverdrive?: {
    active: boolean;
    autoCache: boolean;
    cacheMib: number;
    /** Measured compute-buffer MiB lent to the MoE cache during decode (`moe_borrow`). */
    borrowedCacheMib?: number;
    baseVramGb: number;
    hostExpertsGb: number;
    coveragePct: number;
    /** True when host experts + Engram exceed WDDM pinned RAM cap, triggering `--no-host` OS-paged NVMe mmap fallback. */
    ssdPaged?: boolean;
    /** Recommended `--load-mode` (`none` | `dio`) to pin host experts and unlock CUDA in-graph lookup when user left `auto`. */
    recommendedLoadMode?: "none" | "dio";
  };
  /** DIRECT-mode partial expert trim (`-ncmoe N`) when active without full `-cmoe` Overdrive. */
  ncmoeTrim?: {
    layers: number;
    offloadedGb: number;
    /** Active DIRECT-mode VRAM expert cache (`--moe-cache-mib`), GiB (0 when off). */
    cacheGb: number;
    /** True when DIRECT cache is auto-sized from GPU-0 free headroom. */
    autoCache: boolean;
    /** Percent of trimmed host experts covered by VRAM cache (+ compute borrow). */
    coveragePct: number;
    /** True only if offloaded layers exceed WDDM pinned RAM budget, requiring `--no-host`. */
    ssdPaged?: boolean;
    /** Recommended `--load-mode` (`none` | `dio`) for pinned `CUDA_Host` transfer when user left `auto`. */
    recommendedLoadMode?: "none" | "dio";
  };
}

/** Per-GPU component breakdown parsed from llama's memory table. */
interface GpuComponentMib {
  /** Model weights VRAM in MiB (snake_case to match Rust serialization) */
  model_mib: number;
  /** KV cache VRAM in MiB (llama "ctx", snake_case to match Rust) */
  ctx_mib: number;
  /** Compute/buffer overhead VRAM in MiB */
  compute_mib: number;
}

/** Single fit scan result for one model at one context/KV setting */
export interface FitScanResult {
  model_path: string;
  vram_mib: number;
  ctx: number;
  kv_quant: string;
  fits: boolean;
  /** Per-GPU self MiB from FIT table */
  gpu_breakdown_mib?: number[];
  /** Host RAM usage from memory table */
  host_mib?: number;
  /** Per-GPU component breakdown (model/ctx/compute per GPU) */
  gpu_components_mib?: GpuComponentMib[];
  /** Host row model/ctx/compute from FIT `Host a b c`. */
  host_components_mib?: GpuComponentMib;
  /** Exact lazy-read host table (Engram / PLE), from `Host ... lazy=N` via `llama_model_lazy_size`. */
  engram_mib?: number;
  /** Sum of compute-buffer MiB lent to the MoE cache during decode (`borrow=N`). */
  moe_borrow_mib?: number;
  /** Min max-tokens threshold for compute-buffer borrowing across active GPUs (`borrow_tok=N`). */
  moe_borrow_n_tokens?: number;
  /** True when `llama-fit-params --fit-print json` probed the draft/MTP context natively. */
  draft_included?: boolean;
  /** True when `llama-fit-params --fit-print json` ran with `LLAMA_REAP_PROFILE` active. */
  reap_included?: boolean;
  /** True when Blackwell `BW_FAST` dense repack cache was active during the probe. */
  bw_fast_active?: boolean;
  /** Per-GPU unconstrained `BW_FAST` repack cache potential in MiB (capped against NVML free in TS). */
  bw_repack_mib?: number[];
  /** Free-VRAM floor in GiB preserved by `bw_repack_insert` (`GGML_CUDA_BLACKWELL_FAST_REPACK_FLOOR_GB`). */
  bw_repack_floor_gib?: number;
}

export interface LogEntry {
  slot: number;
  alias: string;
  text: string;
}

export interface LogBatch {
  slot: number;
  alias: string;
  entries: LogEntry[];
}

export interface SystemEvent {
  slot: number;
  alias: string;
  text: string;
  timestamp: string;
}

// ── Hugging Face Hub Types ───────────────────────────────────────

export interface GgufShard {
  fileName: string;
  pathInRepo: string;
  size_bytes: number;
  url: string;
  lfsOid?: string;
  lastModified?: string;
}

/**
 * What a repo entry is for — derived from its path on the Hub, never from a repo whitelist.
 * Only `quant` is a launchable set of model weights.
 */
export type GgufRole = 'quant' | 'draft' | 'swap' | 'aux' | 'extra';

export interface GgufFile {
  /** Quant tag (`Q4_K_M`), or the file's own name for sidecars / unrecognized extras. */
  type: string;
  size_bytes: number;
  url: string;         // direct download URL (first shard when sharded)
  lfsOid?: string;     // LFS content hash for incremental scan
  shards?: GgufShard[];
  shardCount?: number;
  lastModified?: string;
  /** Repo folder the entry lives in (`engram`, `UD-Q4_K_XL`); empty at the repo root. */
  folder?: string;
  role?: GgufRole;
}

export interface HfModel {
  id: string;          // e.g. "bartowski/Llama-3.1-8B-IQ1_MS"
  author: string;
  tags: string[];
  downloads: number;
  likes_count: number;
  /** Rust renames this one field to camelCase (`#[serde(rename = "lastModified")]`). */
  lastModified: string;
  gguf_files: GgufFile[];
}

interface HfSearchFilters {
  query: string;
  vram_limit_gb: number;  // 0 = no filter
  limit: number;
  sort: string;           // "downloads" | "likes" | "lastModified"
}

export interface HfSearchResponse {
  models: HfModel[];
  hasMore: boolean;
}

export interface HfModelInfo {
  id: string;
  author: string;
  description: string;
  tags: string[];
  downloads: number;
  likes_count: number;
  /** camelCase on the wire — see `HfModel.lastModified`. */
  lastModified?: string;
  gguf_files: GgufFile[];
}

// ── Download Manager Types ───────────────────────────────────────

export type DownloadStatus = 'queued' | 'downloading' | 'paused' | 'completed' | 'failed' | 'scanning';

export interface DownloadTask {
  id: string;
  hfModelId: string;
  fileName: string;
  downloadUrl: string;
  totalBytes: number;
  downloadedBytes: number;
  status: DownloadStatus;
  destPath: string;
  speedBps: number;
  pauseOffset: number;
  error?: string;
  /** Non-error status messages (e.g. "Extracting…", "Verifying…"). */
  statusMessage?: string;
  /** Retry count for transient network errors. */
  retryCount?: number;
  etaSeconds: number;
  hfAuthor?: string;
  quantType?: string;
  lfsOid?: string;     // LFS content hash for incremental scan
  /** `hf` (default), `toolchain`, or `app` (NSIS installer) */
  taskKind?: 'hf' | 'xet' | 'toolchain' | 'app' | 'provider';
  /** Queue priority — lower number = higher priority. Default 100. */
  priority?: number;
}

export interface DownloadTargetCheck {
  exists: boolean;
  sameModel: boolean;
  lfsMatch: boolean;
  cachedLfsOid: string | null;
}

export interface DiskCheckResult {
  quantType: string;
  /** Repo-relative path of the first part — the row identity (labels repeat across folders). */
  pathInRepo: string;
  matchType: 'lfs' | 'size' | 'mismatch' | 'none';
  diskFileSize: number | null;
  diskAuthor: string | null;
}

interface HfFileUpdateCheck {
  quantType: string;
  hasUpdate: boolean;
  cachedSizeBytes: number;
  hfSizeBytes: number;
  hfLfsOid: string;
  status: 'lfs_match' | 'size_match' | 'changed' | 'not_cached';
}

export interface HfRepoUpdateStatus {
  hfModelId: string;
  files: HfFileUpdateCheck[];
  /** Local quants on disk for this repo that were checked */
  localCopyCount: number;
  /** How many of those local quants are out of date on HF */
  updateCount: number;
  error?: string | null;
}

type QuantUpdateKind = 'current' | 'header' | 'full';

export interface CatalogUpdateEntry {
  path: string;
  hfModelId: string;
  quant: string;
  hasUpdate: boolean;
  kind: QuantUpdateKind;
  remoteUrl?: string;
  remoteTotalSize?: number;
  reason?: string;
  /** Current verdict from *no remote match* — bubble shows NOT PAIRED vs UP TO DATE. */
  noRemote?: boolean;
}

export interface DownloadHistoryEntry {
  id: string;
  hfModelId: string;
  file_name: string;
  quantType: string;
  kind: 'header' | 'full' | 'xet-delta';
  status: string;
  bytes: number;
  finishedAt: number;
}

export interface GpuControlDeviceInfo {
  index: number;
  name: string;
  powerLimitW: number;
  powerMinW: number;
  powerMaxW: number;
  powerDefaultW: number;
  coreClockMhz: number;
  memClockMhz: number;
  maxCoreClockMhz: number;
  maxMemClockMhz: number;
  /** Windows: TCC | WDDM (empty if N/A). */
  driverModel?: string;
  /** Pending after hot switch (may need process recycle / reboot). */
  driverModelPending?: string;
}

export type GpuControlOcMode = "sync" | "individual";

export interface GpuControlSharedPreset {
  powerLimitW: number;
  coreOffsetMhz: number;
  memOffsetMhz: number;
}

export interface GpuControlPreset {
  gpuIndex: number;
  powerLimitW: number;
  coreOffsetMhz: number;
  memOffsetMhz: number;
}

interface GpuControlStepResult {
  gpuIndex: number;
  step: string;
  ok: boolean;
  detail?: string;
}

export interface GpuControlApplyResult {
  ok: boolean;
  steps: GpuControlStepResult[];
  elevated: boolean;
}

export interface GpuControlSavedState {
  reapplyOnLaunch: boolean;
  ocMode: GpuControlOcMode;
  selectedGpuIndex: number;
  sharedPreset: GpuControlSharedPreset;
  presets: GpuControlPreset[];
}

export type HarnessSwarmMode = "worker_pool" | "tiered" | "brain_first";

export interface HarnessStatus {
  installed: boolean;
  installedVersion: string | null;
  pinnedVersion: string;
  running: boolean;
  routerPort: number | null;
  pid: number | null;
  elevated: boolean;
  mcpFs?: boolean;
  mcpWin?: boolean;
  mcpNet?: boolean;
  mcpWeb?: boolean;
  devMcpRunning?: boolean;
  devMcpElevated?: boolean;
  deleteGuard?: "readonly" | "ask" | "block" | "allow";
  deleteGuardRulesPath?: string;
  swarmMode?: HarnessSwarmMode;
  braveKeyConfigured?: boolean;
  configStale?: boolean;
}

export interface HarnessSeatTarget {
  seatId: string;
  alias: string;
  port: number;
  upstreamModel: string;
  role: string;
  slotIdx: number;
  vision?: boolean;
  parallel?: number;
  /** Window of one physical slot (backend `/slots` probe; same as Codex `models.json`). 0 = unknown. */
  slotCtx?: number;
}

export type ScreenRecordEncoder =
  | "auto"
  | "nvenc_h264"
  | "nvenc_hevc"
  | "nvenc_av1"
  | "amf_hevc";

export type ScreenRecordTarget = "fusion" | "window";

export type ScreenRecordQuality = "master" | "native" | "compact";

export type ScreenRecordFps = 30 | 60;

export interface ScreenCropRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface ScreenRecordProbe {
  available: boolean;
  ffmpeg_path: string | null;
  has_nvenc_h264: boolean;
  has_nvenc_hevc: boolean;
  has_nvenc_av1: boolean;
  has_amf_hevc: boolean;
  gpu_count: number;
  ccd_pinned_supported: boolean;
  default_output_dir: string;
}

export interface ScreenRecordStatus {
  recording: boolean;
  started_at_ms: number | null;
  elapsed_ms: number;
  output_path: string | null;
  last_output_path: string | null;
  last_file_bytes: number | null;
  last_duration_ms: number | null;
  encoder_used: string | null;
  gpu_index: number | null;
  ccd_pinned: boolean;
  width: number | null;
  height: number | null;
  fps: number | null;
  target: string | null;
  error: string | null;
}

/** Sanitize alias for CLI/API use — replaces spaces and commas with hyphens. */
export function sanitizeAlias(alias: string): string {
    return alias.replace(/[\s,]/g, "-");
}


