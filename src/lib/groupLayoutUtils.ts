import { normalizeUiGroup, paramUiGroup } from "./storage";
import { SPEC_PROFILE_GROUP_SET, USER_ADDED_UI_GROUP } from "./paramSurface";

/** Groups that stay reserved even when empty (DEV authoring). */
const RESERVED_GROUPS = new Set<string>([
  USER_ADDED_UI_GROUP,
  ...SPEC_PROFILE_GROUP_SET,
]);

export function isGroupRenamable(groupName: string): boolean {
  return !RESERVED_GROUPS.has(normalizeUiGroup(groupName));
}

export function isEmptyGroupDeletable(
  groupName: string,
  paramsByGroup: Record<string, unknown[] | undefined>,
): boolean {
  const norm = normalizeUiGroup(groupName);
  if (RESERVED_GROUPS.has(norm)) return false;
  return (paramsByGroup[norm]?.length ?? 0) === 0;
}

/** CONFIG editor group order — keeps DEV-created empty groups visible for authoring. */
export function resolveGroupOrderForAdmin(
  params: Array<{ ui_group?: string }>,
  savedGroupOrder: string[] | null,
): string[] {
  const derivedOrder: string[] = [];
  const seen = new Set<string>();
  for (const def of params) {
    const g = paramUiGroup(def.ui_group);
    if (!seen.has(g)) {
      seen.add(g);
      derivedOrder.push(g);
    }
  }
  if (!savedGroupOrder || savedGroupOrder.length === 0) return derivedOrder;
  const merged: string[] = [];
  const added = new Set<string>();
  for (const raw of savedGroupOrder) {
    const g = normalizeUiGroup(raw);
    if (!g || added.has(g)) continue;
    added.add(g);
    merged.push(g);
  }
  for (const g of derivedOrder) {
    if (!added.has(g)) {
      added.add(g);
      merged.push(g);
    }
  }
  return merged;
}

export function renameGroupInOrder(
  oldName: string,
  newName: string,
  groupOrder: string[],
): string[] | null {
  const oldNorm = normalizeUiGroup(oldName);
  const newNorm = normalizeUiGroup(newName.trim());
  if (!newNorm || oldNorm === newNorm || !isGroupRenamable(oldNorm)) return null;
  if (groupOrder.some((g) => normalizeUiGroup(g) === newNorm && normalizeUiGroup(g) !== oldNorm)) {
    return null;
  }
  return groupOrder.map((g) =>
    normalizeUiGroup(g) === oldNorm ? newNorm : normalizeUiGroup(g),
  );
}

/**
 * Factory export group order — preserves the saved layout order (including empty
 * placeholder groups like USER-ADDED-FROM-CATALOG) and appends any missing param groups.
 */
export function resolveGroupOrderForExport(
  params: Array<{ ui_group?: string }>,
  savedGroupOrder: string[] | null,
): string[] {
  return resolveGroupOrderForAdmin(params, savedGroupOrder);
}
