import type { Tab } from "../App";
import { isDevBuild } from "./build";

/** Top-level header destinations (segment primary rail). */
export type PrimaryNavId = "operations" | "downloads" | "config" | "foundry";

/** FOUNDRY page sections. */
export type FoundrySubTab = "build" | "cache" | "log";

export const FOUNDRY_SUB_NAV: { id: FoundrySubTab; label: string }[] = [
  { id: "build", label: "BUILD" },
  { id: "cache", label: "CACHE" },
  { id: "log", label: "LOG" },
];

/** CONFIG page sections (header sub-rail when primary = CONFIG). */
export type DownloadsSubTab = "models" | "software";

/** DOWNLOADS sections (header sub-rail when primary = DOWNLOADS). */
export const DOWNLOADS_SUB_NAV: { id: DownloadsSubTab; label: string }[] = [
  { id: "models", label: "MODELS" },
  { id: "software", label: "SOFTWARE" },
];

export type ConfigSubTab =
  | "providers"
  | "params"
  | "paths"
  | "runtime"
  | "secrets"
  | "recovery"
  | "distribution";

export const PRIMARY_NAV: { id: PrimaryNavId; label: string }[] = [
  { id: "operations", label: "OPERATIONS" },
  { id: "downloads", label: "DOWNLOAD" },
  { id: "config", label: "CONFIG" },
  { id: "foundry", label: "FOUNDRY" },
];

/** OPERATIONS children — catalog cockpit + engines + logs. */
const OPS_SUB_NAV_ALL: { id: Tab; label: string; devOnly?: boolean }[] = [
  { id: "catalog", label: "OPS" },
  { id: "stack", label: "RUNNING" },
  { id: "harness", label: "HARNESS" },
  { id: "native-harness", label: "BW NATIVE", devOnly: true },
  { id: "logs", label: "LOGS" },
];

export const OPS_SUB_NAV: { id: Tab; label: string }[] = OPS_SUB_NAV_ALL.filter(
  (o) => !o.devOnly,
);

export function opsSubNavOptions(includeDev = isDevBuild()) {
  return OPS_SUB_NAV_ALL.filter((o) => includeDev || !o.devOnly);
}

const CONFIG_SUB_NAV_ALL: {
  id: ConfigSubTab;
  label: string;
  devOnly?: boolean;
  dataOnboarding?: string;
}[] = [
  { id: "providers", label: "ENGINE" },
  { id: "params", label: "PARAMETERS" },
  { id: "paths", label: "PATHS", dataOnboarding: "paths-tab" },
  { id: "runtime", label: "RUNTIME" },
  { id: "distribution", label: "DISTRIBUTION", devOnly: true },
  { id: "secrets", label: "SECRETS" },
  { id: "recovery", label: "RECOVERY" },
];

export function configSubNavOptions(includeDev = isDevBuild()) {
  return CONFIG_SUB_NAV_ALL.filter((o) => includeDev || !o.devOnly);
}

export function isOpsTab(tab: Tab): boolean {
  return (
    tab === "catalog" ||
    tab === "stack" ||
    tab === "harness" ||
    tab === "native-harness" ||
    tab === "logs"
  );
}

export function primaryNavFromTab(tab: Tab): PrimaryNavId {
  if (isOpsTab(tab)) return "operations";
  if (tab === "modelhub") return "downloads";
  if (tab === "foundry") return "foundry";
  return "config";
}

/** Default leaf tab when entering a primary group. */
export function defaultTabForPrimary(
  primary: PrimaryNavId,
  lastOpsTab: Tab = "catalog",
): Tab {
  switch (primary) {
    case "operations":
      return isOpsTab(lastOpsTab) ? lastOpsTab : "catalog";
    case "downloads":
      return "modelhub";
    case "config":
      return "config";
    case "foundry":
      return "foundry";
  }
}
