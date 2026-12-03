// Provider parameter configuration — the PARAMETERS sub-tab editor.
// Split out of ConfigPage (tab shell) for maintainability.

import React, { useState, useCallback, useEffect, useMemo, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import type {
  UserEditedTemplateParam,
  ProviderConfig,
  ProviderTemplate,
  ProviderDefaultParam,
  ExportFactoryTemplateResult,
} from "../lib/types";
import { DEFAULT_PROVIDER_ID } from "../lib/types";
import {
  buildParamsForFactoryExport,
  computeEssentialParamKeysForExport,
  isEssentialParam,
  resolveEssentialParamKeys,
} from "../lib/launchProfile";
import ValueBubbles from "./ValueBubbles";
import ParamCatalogSearch from "./ParamCatalogSearch";
import ConfigParamLegend from "./ConfigParamLegend";
import ConfigTabShell, { configShellStyles } from "./ConfigTabShell";
import SubParamsEditor, { type SubParamsEditorTarget } from "./SubParamsEditor";
import ParamMetaEditor, { type ParamMetaForm } from "./ParamMetaEditor";
import {
  loadPowerUserState,
  saveConfigDevPreviewAsUser,
  catalogOverrideKey,
  effectiveParamDefault,
  normalizeUiGroup,
  paramUiGroup,
  resolveGroupOrder,
  removeStorage,
  KEYS,
  subscribeStorage,
  type PowerUserState,
} from "../lib/storage";
import {
  readActiveProfileFlat,
  removeConfigEditorDefault,
  writeConfigEditorDefault,
} from "../lib/launchProfiles";
import {
  CATALOG_BLOCKED_PARAM_KEYS,
  FACTORY_PARAM_LOCKED_TOOLTIP,
  SPEC_PROFILE_GROUP_SET,
  USER_ADDED_UI_GROUP,
  groupEditCaps,
  isCatalogVisibleParam,
  isCockpitOwnedParam,
  paramEditCaps,
  type ConfigActor,
} from "../lib/paramSurface";
import { dispatchAppEvent, EVENTS } from "../lib/events";
import type { RawCatalogEntry } from "../lib/catalog";
import { catalogEntryToParam, isCatalogEntryAlreadyActive } from "../lib/catalog";
import { isDevBuild } from "../lib/build";
import { formatCliArgString, parseCliArgString, repairBrokenQuotedSubParams } from "../lib/cliArgString";
import { sortParamValues } from "../lib/paramValueSort";
import {
  isEmptyGroupDeletable,
  isGroupRenamable,
  renameGroupInOrder,
  resolveGroupOrderForAdmin,
  resolveGroupOrderForExport,
} from "../lib/groupLayoutUtils";
import {
  isCustomTemplateType,
  masterParamsToUserEssentials,
} from "../lib/customProvider";

interface ParamConfigPanelProps {
  providers?: ProviderConfig[];
  selectedProviderId: string;
  setSelectedProviderId: (id: string) => void;
  onProvidersChange: React.Dispatch<React.SetStateAction<ProviderConfig[]>>;
  editorUnlocked: boolean;
  configActor: ConfigActor;
  factoryExportEnabled: boolean;
  devPreviewAsUser: boolean;
  setDevPreviewAsUser: (v: boolean) => void;
  powerUserState: PowerUserState;
  setPowerUserState: React.Dispatch<React.SetStateAction<PowerUserState>>;
  onEditorToggle: () => void;
}

export default function ParamConfigPanel({
  providers = [],
  selectedProviderId,
  setSelectedProviderId,
  onProvidersChange,
  editorUnlocked,
  configActor,
  factoryExportEnabled,
  devPreviewAsUser,
  setDevPreviewAsUser,
  powerUserState,
  setPowerUserState,
  onEditorToggle,
}: ParamConfigPanelProps) {
  const isDevActor = configActor === "dev";
  const gCaps = groupEditCaps(configActor);

  useEffect(() => {
    return subscribeStorage(KEYS.powerUser, () => setPowerUserState(loadPowerUserState()));
  }, [setPowerUserState]);

  // ── Refresh providers from Rust after provider switch ──────────────
  useEffect(() => {
    invoke<ProviderConfig[]>("list_providers")
      .then((data) => { if (data && data.length > 0) onProvidersChange(data); })
      .catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedProviderId]);

  // ── UI state ───────────────────────────────────────────────────────
  const [savedFlash, setSavedFlash] = useState<string | null>(null);
  const showSaved = (msg: string) => { setSavedFlash(msg); setTimeout(() => setSavedFlash(null), 1200); };

  const [showResetConfirm, setShowResetConfirm] = useState(false);
  const [showExportConfirm, setShowExportConfirm] = useState(false);
  const [showCatalogSearch, setShowCatalogSearch] = useState(false);

  // ── Inline sub-params editor state ───────────────────────────────
  const [editingValue, setEditingValue] = useState<SubParamsEditorTarget | null>(null);
  const [subArgsText, setSubArgsText] = useState<Record<string, string>>({});

  // ── Full param metadata editor state ─────────────────────────────
  const [editingParamKey, setEditingParamKey] = useState<string | null>(null);
  const [paramMetaForm, setParamMetaForm] = useState<ParamMetaForm | null>(null);

  // ── User overrides (per-mode launch profiles; editor shows active bag) ─
  const [userOverrides, setUserOverrides] = useState<Record<string, string | number>>({});

  const reloadUserOverrides = useCallback(() => {
    try {
      const flat = readActiveProfileFlat(selectedProviderId);
      const asNums: Record<string, string | number> = {};
      for (const [k, v] of Object.entries(flat)) {
        if (typeof v === "string" || typeof v === "number") asNums[k] = v;
      }
      setUserOverrides(asNums);
    } catch {
      setUserOverrides({});
    }
  }, [selectedProviderId]);

  useEffect(() => {
    reloadUserOverrides();
  }, [reloadUserOverrides]);

  useEffect(() => {
    const onChanged = () => reloadUserOverrides();
    window.addEventListener(EVENTS.paramConfigChanged, onChanged);
    return () => window.removeEventListener(EVENTS.paramConfigChanged, onChanged);
  }, [reloadUserOverrides]);

  // ── Current provider & param definitions ───────────────────────────
  const currentProvider = useMemo(
    () => providers.find((p) => p.id === selectedProviderId),
    [providers, selectedProviderId],
  );
  const isFactoryProvider = Boolean(currentProvider?.factory_provided);

  const savedGroupOrder = useMemo<string[] | null>(() => {
    if (currentProvider?.groupOrder && currentProvider.groupOrder.length > 0) {
      return currentProvider.groupOrder.map(normalizeUiGroup);
    }
    return null;
  }, [currentProvider?.groupOrder]);

  /** Session-only collapse for browsing — not persisted; separate from engine config groups. */
  const [collapsedConfigGroups, setCollapsedConfigGroups] = useState<Set<string>>(() => new Set());
  const [renamingGroup, setRenamingGroup] = useState<string | null>(null);
  const [renameGroupDraft, setRenameGroupDraft] = useState("");

  const toggleConfigGroupCollapsed = useCallback((groupName: string) => {
    setCollapsedConfigGroups((prev) => {
      const next = new Set(prev);
      if (next.has(groupName)) next.delete(groupName);
      else next.add(groupName);
      return next;
    });
  }, []);

  const persistProviderToConfig = useCallback(async (provider: ProviderConfig) => {
    try {
      await invoke("save_provider", { provider });
      dispatchAppEvent(EVENTS.reloadProviders);
    } catch (err) {
      console.error("[CONFIG] save_provider FAILED:", err);
    }
  }, []);

  const saveGroupOrder = useCallback(async (newOrder: string[]) => {
    if (!currentProvider || !gCaps.reorder) return;
    const normalized = newOrder.map(normalizeUiGroup).filter(Boolean);
    const updated: ProviderConfig = { ...currentProvider, groupOrder: normalized };
    onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updated)));
    await persistProviderToConfig(updated);
  }, [currentProvider, gCaps.reorder, onProvidersChange, selectedProviderId, persistProviderToConfig]);

  const buildUserSavedParams = useCallback((provider: ProviderConfig | undefined): UserEditedTemplateParam[] => {
    if (!provider || !provider.userEditedTemplateParams) return [];
    return [...provider.userEditedTemplateParams]
      .sort((a, b) => a.order - b.order)
      .map((p) => ({
        ...p,
        ui_group: p.ui_group ? paramUiGroup(p.ui_group) : p.ui_group,
        defaultValue: effectiveParamDefault(p.defaultValue as string | number | null | undefined),
        factoryDefault: effectiveParamDefault(p.factoryDefault as string | number | null | undefined),
      }));
  }, []);

  const userSavedParams = useMemo(
    () => buildUserSavedParams(currentProvider),
    [currentProvider, buildUserSavedParams],
  );

  // Raw factory blueprint — used only to identify factory vs user-added params and for DEV EXPORT.
  const [providerDefaultParams, setProviderDefaultParams] = useState<ProviderDefaultParam[]>([]);
  useEffect(() => {
    if (!selectedProviderId) return;
    invoke<ProviderTemplate>("get_template", { providerId: selectedProviderId })
      .then((template) => setProviderDefaultParams(template.params || []))
      .catch(() => setProviderDefaultParams([]));
  }, [selectedProviderId]);

  const factoryParamKeySet = useMemo(
    () => new Set(providerDefaultParams.map((p) => p.key)),
    [providerDefaultParams],
  );

  const catalogVisibleParams = useMemo(
    () => userSavedParams.filter(isCatalogVisibleParam),
    [userSavedParams],
  );

  const capsForParam = useCallback(
    (key: string) =>
      paramEditCaps(configActor, {
        isFactoryProvider,
        isFactoryParam: factoryParamKeySet.has(key),
      }),
    [configActor, isFactoryProvider, factoryParamKeySet],
  );

  const visibleParamGroups = useMemo(() => {
    if (catalogVisibleParams.length === 0) return [] as string[];
    const groupOrder = isDevActor
      ? resolveGroupOrderForAdmin(catalogVisibleParams, savedGroupOrder)
      : resolveGroupOrder(catalogVisibleParams, savedGroupOrder);

    const groups: Record<string, UserEditedTemplateParam[]> = {};
    for (const def of catalogVisibleParams) {
      const g = paramUiGroup(def.ui_group);
      if (!groups[g]) groups[g] = [];
      groups[g].push(def);
    }

    const filtered = groupOrder.filter((groupName) => {
      const groupParams = groups[groupName] ?? [];
      const isEmpty = groupParams.length === 0;
      if (isEmpty && !isDevActor) return false;
      if (isEmpty && !isEmptyGroupDeletable(groupName, groups)) return false;
      return true;
    });
    // Always keep user-added catalog params first at the top when present.
    const uaIdx = filtered.indexOf(USER_ADDED_UI_GROUP);
    if (uaIdx > 0) {
      filtered.splice(uaIdx, 1);
      filtered.unshift(USER_ADDED_UI_GROUP);
    }
    return filtered;
  }, [catalogVisibleParams, savedGroupOrder, isDevActor]);

  const allParamGroupsCollapsed = useMemo(
    () => visibleParamGroups.length > 0 && visibleParamGroups.every((g) => collapsedConfigGroups.has(g)),
    [visibleParamGroups, collapsedConfigGroups],
  );

  const toggleAllParamGroupsCollapsed = useCallback(() => {
    setCollapsedConfigGroups((prev) => {
      const allCollapsed = visibleParamGroups.length > 0 && visibleParamGroups.every((g) => prev.has(g));
      return allCollapsed ? new Set() : new Set(visibleParamGroups);
    });
  }, [visibleParamGroups]);

  // Inactive SPECULATIVE-* groups toggle `hidden` at runtime via Boost selection, not user hide.
  const hiddenCount = useMemo(
    () =>
      catalogVisibleParams.filter(
        (d) => d.hidden && !SPEC_PROFILE_GROUP_SET.has(paramUiGroup(d.ui_group)),
      ).length,
    [catalogVisibleParams],
  );

  const existingGroups = useMemo(() => {
    const seen = new Set<string>([USER_ADDED_UI_GROUP]);
    for (const def of userSavedParams) seen.add(paramUiGroup(def.ui_group));
    for (const gp of providerDefaultParams) seen.add(paramUiGroup(gp.ui_group));
    return Array.from(seen);
  }, [userSavedParams, providerDefaultParams]);

  // ── DEV-only group rename / delete empty ───────────────────────────
  const renameGroup = useCallback(
    async (oldName: string, rawNewName: string) => {
      if (!editorUnlocked || !currentProvider || !gCaps.rename) return;
      const newName = normalizeUiGroup(rawNewName.trim());
      const oldNorm = normalizeUiGroup(oldName);
      if (!newName || !isGroupRenamable(oldName)) {
        showSaved("CANNOT RENAME");
        return;
      }
      const baseOrder = resolveGroupOrderForAdmin(catalogVisibleParams, savedGroupOrder);
      const nextOrder = renameGroupInOrder(oldName, newName, baseOrder);
      const existingGroupNames = new Set(catalogVisibleParams.map((d) => paramUiGroup(d.ui_group)));
      if ((existingGroupNames.has(newName) && oldNorm !== newName) || !nextOrder) {
        showSaved("NAME IN USE");
        return;
      }

      const currentUserParams = buildUserSavedParams(currentProvider);
      const updatedUserParams = currentUserParams.map((d) =>
        paramUiGroup(d.ui_group) === oldNorm ? { ...d, ui_group: newName } : d,
      );
      const updatedProvider: ProviderConfig = {
        ...currentProvider,
        userEditedTemplateParams: updatedUserParams,
        groupOrder: nextOrder,
      };
      onProvidersChange((prev) =>
        prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)),
      );
      await persistProviderToConfig(updatedProvider);
      dispatchAppEvent(EVENTS.paramConfigChanged);
      setRenamingGroup(null);
      setRenameGroupDraft("");
      showSaved("GROUP RENAMED");
    },
    [
      editorUnlocked,
      currentProvider,
      gCaps.rename,
      catalogVisibleParams,
      savedGroupOrder,
      selectedProviderId,
      buildUserSavedParams,
      onProvidersChange,
      persistProviderToConfig,
    ],
  );

  const deleteEmptyGroup = useCallback(
    async (groupName: string) => {
      if (!editorUnlocked || !currentProvider || !gCaps.deleteEmpty) return;
      const groups: Record<string, UserEditedTemplateParam[]> = {};
      for (const def of catalogVisibleParams) {
        const g = paramUiGroup(def.ui_group);
        if (!groups[g]) groups[g] = [];
        groups[g].push(def);
      }
      if (!isEmptyGroupDeletable(groupName, groups)) return;

      const norm = normalizeUiGroup(groupName);
      const nextOrder = (savedGroupOrder ?? []).filter((g) => normalizeUiGroup(g) !== norm);
      const updated: ProviderConfig = { ...currentProvider, groupOrder: nextOrder };
      onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updated)));
      await persistProviderToConfig(updated);
      dispatchAppEvent(EVENTS.paramConfigChanged);
      showSaved("GROUP REMOVED");
    },
    [
      editorUnlocked,
      currentProvider,
      gCaps.deleteEmpty,
      catalogVisibleParams,
      savedGroupOrder,
      selectedProviderId,
      onProvidersChange,
      persistProviderToConfig,
    ],
  );

  // Fingerprint guard: only dispatch when params count/hidden changes.
  const lastDispatchRef = useRef<string>("");
  useEffect(() => {
    if (catalogVisibleParams.length === 0) return;
    const fingerprint = `${catalogVisibleParams.length}-${hiddenCount}`;
    if (fingerprint === lastDispatchRef.current) return;
    lastDispatchRef.current = fingerprint;
    dispatchAppEvent(EVENTS.paramConfigChanged, { totalParams: catalogVisibleParams.length, hiddenCount });
  }, [catalogVisibleParams, hiddenCount]);

  // ── User override (selecting a value for this provider) ────────────
  const setOverride = useCallback((defKey: string, value: string | number) => {
    try {
      writeConfigEditorDefault(selectedProviderId, defKey, value, {
        isCockpitOwned: isCockpitOwnedParam(defKey),
      });
    } catch { /* ignore */ }
    setUserOverrides((prev) => ({ ...prev, [defKey]: value }));
    dispatchAppEvent(EVENTS.paramConfigChanged);
  }, [selectedProviderId]);

  const clearOverride = useCallback((defKey: string) => {
    try {
      removeConfigEditorDefault(selectedProviderId, defKey);
    } catch { /* ignore */ }
    setUserOverrides((prev) => {
      const n = { ...prev };
      delete n[defKey];
      return n;
    });
    dispatchAppEvent(EVENTS.paramConfigChanged);
  }, [selectedProviderId]);

  // ── Reset to factory defaults — clean rebuild preserving binaries/Foundry state ───
  const confirmReset = useCallback(async () => {
    if (!currentProvider || !editorUnlocked) return;
    setShowResetConfirm(false);

    // Clear per-mode localStorage overrides FIRST so reload listeners never read stale values.
    setUserOverrides({});
    try {
      removeStorage(catalogOverrideKey(selectedProviderId));
    } catch { /* ignore */ }

    try {
      await invoke("reset_provider_user_config", { providerId: selectedProviderId });
      const fresh = await invoke<ProviderConfig[]>("list_providers");
      if (fresh && fresh.length > 0) onProvidersChange(fresh);
    } catch (err) {
      console.error("[CONFIG] Reset failed:", err);
    }

    dispatchAppEvent(EVENTS.reloadProviders);
    dispatchAppEvent(EVENTS.paramConfigChanged);
    showSaved("RESET TO DEFAULTS");
  }, [currentProvider, editorUnlocked, selectedProviderId, onProvidersChange]);

  const handleExportFactoryTemplate = useCallback(async () => {
    if (!currentProvider || !factoryExportEnabled) return;
    if (!currentProvider.factory_provided) {
      showSaved("EXPORT — factory providers only");
      return;
    }
    const exportParams = buildParamsForFactoryExport(
      userSavedParams,
      providerDefaultParams,
      currentProvider.excludedParamKeys,
    );
    const groupOrder = resolveGroupOrderForExport(exportParams, savedGroupOrder);
    const essentialFactoryKeys = resolveEssentialParamKeys(currentProvider.spawnProfile);
    const essentialParamKeys = computeEssentialParamKeysForExport(exportParams, essentialFactoryKeys);
    try {
      const result = await invoke<ExportFactoryTemplateResult>("export_provider_factory_template", {
        input: {
          providerId: selectedProviderId,
          userEditedTemplateParams: exportParams,
          groupOrder,
          protectedGroups: [],
          essentialParamKeys,
        },
      });
      dispatchAppEvent(EVENTS.reloadProviders);
      showSaved(`FACTORY v${result.templateVersion} exported`);
    } catch (err) {
      console.error("[CONFIG] Factory export failed:", err);
      showSaved("EXPORT FAILED");
    }
  }, [
    currentProvider,
    factoryExportEnabled,
    selectedProviderId,
    userSavedParams,
    providerDefaultParams,
    savedGroupOrder,
  ]);

  useEffect(() => {
    const unhideAllHiddenParams = async () => {
      if (!currentProvider || !editorUnlocked) return;
      const currentUserParams = buildUserSavedParams(currentProvider);
      if (!currentUserParams.some((d) => d.hidden)) return;
      const updatedUserParams = currentUserParams.map((d) =>
        d.hidden ? { ...d, hidden: false, userHidden: false } : d,
      );
      const updatedProvider = { ...currentProvider, userEditedTemplateParams: updatedUserParams };
      onProvidersChange((prev) =>
        prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)),
      );
      await persistProviderToConfig(updatedProvider);
      dispatchAppEvent(EVENTS.paramConfigChanged);
      showSaved("UNHIDDEN");
    };
    window.addEventListener(EVENTS.showAllHiddenParams, unhideAllHiddenParams);
    return () => window.removeEventListener(EVENTS.showAllHiddenParams, unhideAllHiddenParams);
  }, [
    currentProvider,
    editorUnlocked,
    buildUserSavedParams,
    onProvidersChange,
    persistProviderToConfig,
    selectedProviderId,
  ]);

  // ── Add param from catalog search ───────────────────────────────
  const handleCatalogAdd = useCallback(async (entry: RawCatalogEntry) => {
    if (!currentProvider) return;

    const currentUserParams = buildUserSavedParams(currentProvider);
    if (
      isCatalogEntryAlreadyActive(entry, currentUserParams)
      || CATALOG_BLOCKED_PARAM_KEYS.has(entry.key)
    ) {
      setShowCatalogSearch(false);
      showSaved("ALREADY ACTIVE");
      return;
    }

    const maxOrder = Math.max(...currentUserParams.map((d) => d.order), -1);
    const newParam = catalogEntryToParam(entry, currentUserParams, maxOrder);
    const newUserParam: UserEditedTemplateParam = { ...newParam, order: maxOrder + 1 };
    const updatedUserParams = [...currentUserParams, newUserParam];

    const updatedProvider: ProviderConfig = {
      ...currentProvider,
      userEditedTemplateParams: updatedUserParams,
    };
    if (
      currentProvider.groupOrder
      && !currentProvider.groupOrder.some((g) => normalizeUiGroup(g) === USER_ADDED_UI_GROUP)
    ) {
      updatedProvider.groupOrder = [...currentProvider.groupOrder, USER_ADDED_UI_GROUP];
    }

    onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)));
    dispatchAppEvent(EVENTS.paramConfigChanged);
    await persistProviderToConfig(updatedProvider);
    setShowCatalogSearch(false);
    showSaved("ADDED");
  }, [currentProvider, buildUserSavedParams, onProvidersChange, persistProviderToConfig, selectedProviderId]);

  // ── Toggle hidden row ───────────────────────────────────────────
  const toggleRowHidden = useCallback(async (key: string) => {
    if (!currentProvider || !editorUnlocked) return;
    if (!capsForParam(key).hideParam) return;
    const currentUserParams = buildUserSavedParams(currentProvider);
    const updatedUserParams = currentUserParams.map((d) => {
      if (d.key !== key) return d;
      const hidden = !d.hidden;
      return { ...d, hidden, userHidden: hidden };
    });
    const updatedProvider = { ...currentProvider, userEditedTemplateParams: updatedUserParams };
    onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)));
    await persistProviderToConfig(updatedProvider);
    dispatchAppEvent(EVENTS.paramConfigChanged);
    showSaved("SAVED");
  }, [currentProvider, editorUnlocked, capsForParam, buildUserSavedParams, onProvidersChange, persistProviderToConfig, selectedProviderId]);

  const essentialFactoryKeys = useMemo(
    () => resolveEssentialParamKeys(currentProvider?.spawnProfile),
    [currentProvider?.spawnProfile],
  );

  const toggleParamEssential = useCallback(async (key: string) => {
    if (!currentProvider || !editorUnlocked) return;
    if (!capsForParam(key).essentialsCurate) return;
    const currentUserParams = buildUserSavedParams(currentProvider);
    const updatedUserParams = currentUserParams.map((d) => {
      if (d.key !== key) return d;
      const currently = isEssentialParam(d, essentialFactoryKeys);
      return { ...d, essential: !currently };
    });
    const updatedProvider = { ...currentProvider, userEditedTemplateParams: updatedUserParams };
    onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)));
    await persistProviderToConfig(updatedProvider);
    dispatchAppEvent(EVENTS.paramConfigChanged);
    showSaved("SAVED");
  }, [
    currentProvider,
    editorUnlocked,
    capsForParam,
    essentialFactoryKeys,
    buildUserSavedParams,
    onProvidersChange,
    persistProviderToConfig,
    selectedProviderId,
  ]);

  // ── Toggle hidden value ─────────────────────────────────────────
  const toggleHiddenValue = useCallback(async (key: string, value: string | number) => {
    if (!currentProvider || !editorUnlocked) return;
    const currentUserParams = buildUserSavedParams(currentProvider);
    const updatedUserParams = currentUserParams.map((d) => {
      if (d.key !== key) return d;
      const hv = d.hiddenValues || [];
      const idx = hv.findIndex((v) => String(v) === String(value));
      const newHv = idx >= 0 ? hv.filter((_, i) => i !== idx) : [...hv, value];
      return { ...d, hiddenValues: newHv.length > 0 ? newHv : undefined };
    });
    const updatedProvider = { ...currentProvider, userEditedTemplateParams: updatedUserParams };
    onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)));
    await persistProviderToConfig(updatedProvider);
    dispatchAppEvent(EVENTS.paramConfigChanged);
    showSaved("SAVED");
  }, [currentProvider, editorUnlocked, buildUserSavedParams, onProvidersChange, persistProviderToConfig, selectedProviderId]);

  /** DEV: hide/show a value in engine Essentials only (Full config still shows it). */
  const toggleEssentialsHiddenValue = useCallback(async (key: string, value: string | number) => {
    if (!currentProvider || !editorUnlocked || !capsForParam(key).essentialsCurate) return;
    const currentUserParams = buildUserSavedParams(currentProvider);
    const updatedUserParams = currentUserParams.map((d) => {
      if (d.key !== key) return d;
      const ev = d.essentialsHiddenValues || [];
      const idx = ev.findIndex((v) => String(v) === String(value));
      const next = idx >= 0 ? ev.filter((_, i) => i !== idx) : [...ev, value];
      return { ...d, essentialsHiddenValues: next.length > 0 ? next : undefined };
    });
    const updatedProvider = { ...currentProvider, userEditedTemplateParams: updatedUserParams };
    onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)));
    await persistProviderToConfig(updatedProvider);
    dispatchAppEvent(EVENTS.paramConfigChanged);
    showSaved("SAVED");
  }, [currentProvider, editorUnlocked, capsForParam, buildUserSavedParams, onProvidersChange, persistProviderToConfig, selectedProviderId]);

  // ── Change default value ────────────────────────────────────────
  const changeDefaultValue = useCallback(async (key: string, value: string | number) => {
    if (!currentProvider || !editorUnlocked) return;
    const currentUserParams = buildUserSavedParams(currentProvider);
    const updatedUserParams = currentUserParams.map((d) => (d.key === key ? { ...d, defaultValue: value } : d));
    const updatedProvider = { ...currentProvider, userEditedTemplateParams: updatedUserParams };
    onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)));
    await persistProviderToConfig(updatedProvider);
    dispatchAppEvent(EVENTS.paramConfigChanged);
    showSaved("DEFAULT CHANGED");
  }, [currentProvider, editorUnlocked, buildUserSavedParams, onProvidersChange, persistProviderToConfig, selectedProviderId]);

  // ── DEV drag reorder ────────────────────────────────────────────
  const swapItems = useCallback(async (fromIdx: number, toIdx: number) => {
    if (fromIdx === toIdx || fromIdx < 0 || !currentProvider || !isDevActor) return;
    const currentUserParams = buildUserSavedParams(currentProvider);
    const d = [...currentUserParams];
    const [m] = d.splice(fromIdx, 1);
    d.splice(toIdx, 0, m);
    const updatedProvider = { ...currentProvider, userEditedTemplateParams: d.map((x, i) => ({ ...x, order: i })) };
    onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)));
    dispatchAppEvent(EVENTS.paramConfigChanged);
    await persistProviderToConfig(updatedProvider);
    showSaved("SAVED");
  }, [currentProvider, isDevActor, buildUserSavedParams, onProvidersChange, persistProviderToConfig, selectedProviderId]);

  /** Seed Master-aligned starter keys on custom providers. */
  const handleAddEssentialsPack = useCallback(async () => {
    if (!currentProvider || !editorUnlocked) return;
    try {
      const master = await invoke<ProviderTemplate>("get_template", {
        providerId: DEFAULT_PROVIDER_ID,
      });
      const currentUserParams = buildUserSavedParams(currentProvider);
      const existing = new Set(currentUserParams.map((p) => p.key));
      const maxOrder = Math.max(...currentUserParams.map((p) => p.order), -1);
      const pack = masterParamsToUserEssentials(
        (master.params || []) as Parameters<typeof masterParamsToUserEssentials>[0],
        existing,
        maxOrder + 1,
      );
      if (pack.length === 0) {
        showSaved("PACK ALREADY PRESENT");
        return;
      }
      const excluded = (currentProvider.excludedParamKeys || []).filter(
        (k) => !pack.some((p) => p.key === k),
      );
      const updated: ProviderConfig = {
        ...currentProvider,
        userEditedTemplateParams: [...currentUserParams, ...pack],
        excludedParamKeys: excluded.length > 0 ? excluded : undefined,
      };
      onProvidersChange((prev) =>
        prev.map((p) => (p.id !== selectedProviderId ? p : updated)),
      );
      await persistProviderToConfig(updated);
      dispatchAppEvent(EVENTS.paramConfigChanged);
      showSaved(`ADDED ${pack.length} STARTER`);
    } catch (err) {
      console.error("[CONFIG] starter pack failed:", err);
      showSaved("PACK FAILED");
    }
  }, [currentProvider, editorUnlocked, buildUserSavedParams, onProvidersChange, persistProviderToConfig, selectedProviderId]);

  // ── Add value to param ──────────────────────────────────────────
  const addValueToParam = useCallback(async (key: string, value: string | number) => {
    if (!currentProvider || !editorUnlocked) return;
    const currentUserParams = buildUserSavedParams(currentProvider);
    const updatedUserParams = currentUserParams.map((d) => {
      if (d.key !== key) return d;
      const vals = [...(d.values || [])];
      const userAdded = [...(d.userAddedValues || [])];
      if (!vals.some((v) => String(v) === String(value))) vals.push(value);
      if (!userAdded.some((v) => String(v) === String(value))) userAdded.push(value);
      return {
        ...d,
        values: sortParamValues(vals),
        userAddedValues: userAdded.length > 0 ? userAdded : undefined,
      };
    });
    const updatedProvider = { ...currentProvider, userEditedTemplateParams: updatedUserParams };
    onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)));
    dispatchAppEvent(EVENTS.paramConfigChanged);
    await persistProviderToConfig(updatedProvider);
    showSaved("SAVED");
  }, [currentProvider, editorUnlocked, buildUserSavedParams, onProvidersChange, persistProviderToConfig, selectedProviderId]);

  // ── Remove value from param ─────────────────────────────────────
  const removeValueFromParam = useCallback(async (key: string, value: string | number) => {
    if (!currentProvider || !editorUnlocked) return;
    const currentUserParams = buildUserSavedParams(currentProvider);
    const def = currentUserParams.find((d) => d.key === key);
    if (!def) return;
    const isUserVal = (def.userAddedValues || []).some((v) => String(v) === String(value));
    const caps = capsForParam(key);
    if (isUserVal ? !caps.deleteUserValue : !caps.deleteFactoryValue) return;

    const updatedUserParams = currentUserParams.map((d) => {
      if (d.key !== key) return d;
      const vals = sortParamValues((d.values || []).filter((v) => String(v) !== String(value)));
      const userAdded = (d.userAddedValues || []).filter((v) => String(v) !== String(value));
      const hiddenVals = (d.hiddenValues || []).filter((v) => String(v) !== String(value));
      const essHidden = (d.essentialsHiddenValues || []).filter((v) => String(v) !== String(value));
      const newDefault = String(d.defaultValue) === String(value)
        ? (vals.length > 0 ? vals[0] : undefined)
        : d.defaultValue;
      return {
        ...d,
        values: vals,
        userAddedValues: userAdded.length > 0 ? userAdded : undefined,
        hiddenValues: hiddenVals.length > 0 ? hiddenVals : undefined,
        essentialsHiddenValues: essHidden.length > 0 ? essHidden : undefined,
        defaultValue: newDefault,
      };
    });
    const updatedProvider = { ...currentProvider, userEditedTemplateParams: updatedUserParams };
    onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)));
    dispatchAppEvent(EVENTS.paramConfigChanged);
    await persistProviderToConfig(updatedProvider);
    showSaved("SAVED");
  }, [currentProvider, editorUnlocked, capsForParam, buildUserSavedParams, onProvidersChange, persistProviderToConfig, selectedProviderId]);

  // ── Sub-params editor ───────────────────────────────────────────
  const openSubParamsEditor = useCallback((paramKey: string, valueName: string) => {
    if (!currentProvider || !editorUnlocked) return;
    setEditingValue({ paramKey, valueName });
    const def = userSavedParams.find((d) => d.key === paramKey);
    const existingArgs = def?.sub_params?.[valueName]
      ? formatCliArgString(repairBrokenQuotedSubParams(def.sub_params[valueName]))
      : "";
    setSubArgsText((prev) => ({ ...prev, [paramKey + "::" + valueName]: existingArgs }));
  }, [userSavedParams, currentProvider, editorUnlocked]);

  const saveSubParamsEdit = useCallback(async () => {
    if (!editingValue || !currentProvider) return;
    const { paramKey, valueName } = editingValue;
    const rawText = subArgsText[paramKey + "::" + valueName] ?? "";
    const args = repairBrokenQuotedSubParams(parseCliArgString(rawText.trim()));

    const currentUserParams = buildUserSavedParams(currentProvider);
    const updatedUserParams = currentUserParams.map((d) => {
      if (d.key !== paramKey) return d;
      const existingSubParams = d.sub_params || {};
      if (args.length > 0) {
        const vals = [...(d.values || [])];
        if (!vals.some((v) => String(v) === String(valueName))) vals.push(valueName);
        const ua = [...(d.userAddedValues || [])];
        if (!ua.some((v) => String(v) === String(valueName))) ua.push(valueName);
        return {
          ...d,
          values: vals,
          userAddedValues: ua.length > 0 ? ua : undefined,
          sub_params: { ...existingSubParams, [valueName]: args },
        };
      }
      const { [valueName]: _, ...rest } = existingSubParams;
      return {
        ...d,
        values: (d.values || []).filter((v) => String(v) !== String(valueName)),
        sub_params: Object.keys(rest).length > 0 ? rest : undefined,
      };
    });

    const updatedProvider = { ...currentProvider, userEditedTemplateParams: updatedUserParams };
    onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)));
    await persistProviderToConfig(updatedProvider);
    showSaved("SAVED");
  }, [editingValue, subArgsText, currentProvider, buildUserSavedParams, onProvidersChange, persistProviderToConfig, selectedProviderId]);

  const deleteSubParamsEntry = useCallback(async (paramKey: string, valueName: string) => {
    if (!currentProvider || !editorUnlocked) return;
    const currentUserParams = buildUserSavedParams(currentProvider);
    const updatedUserParams = currentUserParams.map((d) => {
      if (d.key !== paramKey) return d;
      const { [valueName]: _, ...rest } = d.sub_params || {};
      const nextUa = (d.userAddedValues || []).filter((v) => String(v) !== String(valueName));
      return {
        ...d,
        sub_params: Object.keys(rest).length > 0 ? rest : undefined,
        values: (d.values || []).filter((v) => String(v) !== String(valueName)),
        userAddedValues: nextUa.length > 0 ? nextUa : undefined,
      };
    });
    const updatedProvider = { ...currentProvider, userEditedTemplateParams: updatedUserParams };
    onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)));
    await persistProviderToConfig(updatedProvider);
    showSaved("SAVED");
  }, [currentProvider, editorUnlocked, buildUserSavedParams, onProvidersChange, persistProviderToConfig, selectedProviderId]);

  // ── Restore single factory param row ────────────────────────────
  const handleRestoreParam = useCallback(async (key: string) => {
    if (!currentProvider || !editorUnlocked) return;
    try {
      const freshParam: UserEditedTemplateParam = await invoke("reset_param_to_template", {
        providerId: selectedProviderId,
        paramKey: key,
      });
      const currentUserParams = buildUserSavedParams(currentProvider);
      const updatedUserParams = currentUserParams.map((d) => (d.key === key ? { ...d, ...freshParam } : d));
      const updatedProvider = { ...currentProvider, userEditedTemplateParams: updatedUserParams };
      onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)));
      await persistProviderToConfig(updatedProvider);
      dispatchAppEvent(EVENTS.paramConfigChanged);
      showSaved("RESTORED");
    } catch (err) {
      console.error("[CONFIG] reset_param_to_template failed:", err);
    }
  }, [currentProvider, editorUnlocked, buildUserSavedParams, onProvidersChange, persistProviderToConfig, selectedProviderId]);

  // ── Remove param row ────────────────────────────────────────────
  const handleRemoveParam = useCallback(async (key: string) => {
    if (!currentProvider || !editorUnlocked) return;
    if (!capsForParam(key).deleteParam) return;
    try {
      const currentUserParams = buildUserSavedParams(currentProvider);
      const isFactoryParam = factoryParamKeySet.has(key);
      const updatedUserParams = currentUserParams.filter((d) => d.key !== key);
      const excluded = [...(currentProvider.excludedParamKeys || [])];
      if (isFactoryParam) {
        if (!excluded.includes(key)) excluded.push(key);
      } else {
        const idx = excluded.indexOf(key);
        if (idx >= 0) excluded.splice(idx, 1);
      }
      const updatedProvider: ProviderConfig = {
        ...currentProvider,
        userEditedTemplateParams: updatedUserParams,
        excludedParamKeys: excluded.length > 0 ? excluded : undefined,
      };
      onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)));
      await persistProviderToConfig(updatedProvider);
      dispatchAppEvent(EVENTS.paramConfigChanged);
      showSaved("REMOVED");
    } catch (err) {
      console.error("[CONFIG] remove param failed:", err);
    }
  }, [
    currentProvider,
    editorUnlocked,
    capsForParam,
    factoryParamKeySet,
    buildUserSavedParams,
    onProvidersChange,
    persistProviderToConfig,
    selectedProviderId,
  ]);

  // ── Param metadata editor ───────────────────────────────────────
  const openParamMetaEditor = useCallback((def: UserEditedTemplateParam) => {
    setEditingParamKey(def.key);
    const merged = [...(def.values || [])];
    for (const v of def.userAddedValues || []) {
      if (!merged.some((x) => String(x) === String(v))) merged.push(v);
    }
    setParamMetaForm({
      label: def.label || def.key,
      ptype: def.ptype || "arg_select",
      flag: def.flag ?? "",
      pattern: def.pattern ?? "",
      uiGroup: paramUiGroup(def.ui_group),
      customGroup: "",
      values: merged,
      defaultValue: effectiveParamDefault(def.defaultValue) ?? "",
      subParams: Object.fromEntries(
        Object.entries(def.sub_params || {}).map(([k, v]) => [
          k,
          formatCliArgString(repairBrokenQuotedSubParams(v as string[])),
        ]),
      ),
    });
  }, []);

  const saveParamMetaEdit = useCallback(async () => {
    if (!paramMetaForm || !editingParamKey || !currentProvider) return;
    const currentUserParams = buildUserSavedParams(currentProvider);
    const rawGroup =
      paramMetaForm.uiGroup === "__custom__" ? paramMetaForm.customGroup : paramMetaForm.uiGroup;
    const resolvedGroup = isDevActor && rawGroup
      ? paramUiGroup(rawGroup)
      : undefined;

    const updatedUserParams = currentUserParams.map((d) => {
      if (d.key !== editingParamKey) return d;
      const subParams: Record<string, string[]> = {};
      for (const [k, v] of Object.entries(paramMetaForm.subParams)) {
        const args = repairBrokenQuotedSubParams(parseCliArgString(v.trim()));
        if (args.length > 0) subParams[k] = args;
      }
      const vals = [...paramMetaForm.values];
      for (const k of Object.keys(paramMetaForm.subParams)) {
        const n = Number.isFinite(Number(k)) ? Number(k) : k;
        if (!vals.some((x) => String(x) === String(n))) vals.push(n as string | number);
      }
      const origTemplateSet = new Set((d.values || []).map((v) => String(v)));
      const newUserAdded = paramMetaForm.values.filter((v) => !origTemplateSet.has(String(v)));
      const existingUserAdded = (d.userAddedValues || []).filter((v) => vals.some((x) => String(x) === String(v)));
      const mergedUserAdded = [...new Set([...existingUserAdded, ...newUserAdded].map((v) => String(v)))].map((s) =>
        Number.isFinite(Number(s)) ? Number(s) : s,
      );
      const nextDefault = paramMetaForm.defaultValue !== "" && paramMetaForm.defaultValue != null
        ? paramMetaForm.defaultValue
        : undefined;
      return {
        ...d,
        label: paramMetaForm.label.trim() || d.key,
        ptype: paramMetaForm.ptype as UserEditedTemplateParam["ptype"],
        flag: paramMetaForm.flag || null,
        pattern: paramMetaForm.ptype === "path_scanner" ? paramMetaForm.pattern : undefined,
        ui_group: resolvedGroup ?? paramUiGroup(d.ui_group),
        values: sortParamValues(vals),
        defaultValue: nextDefault,
        sub_params: Object.keys(subParams).length > 0 ? subParams : undefined,
        userAddedValues: mergedUserAdded.length > 0 ? mergedUserAdded : undefined,
      };
    });

    let updatedProvider: ProviderConfig = {
      ...currentProvider,
      userEditedTemplateParams: updatedUserParams,
    };
    if (resolvedGroup) {
      const baseOrder = resolveGroupOrder(updatedUserParams, savedGroupOrder);
      if (!baseOrder.includes(resolvedGroup)) {
        updatedProvider = { ...updatedProvider, groupOrder: [...baseOrder, resolvedGroup] };
      }
    }

    onProvidersChange((prev) => prev.map((p) => (p.id !== selectedProviderId ? p : updatedProvider)));
    await persistProviderToConfig(updatedProvider);
    setEditingParamKey(null);
    setParamMetaForm(null);
    showSaved("SAVED");
  }, [
    paramMetaForm,
    editingParamKey,
    currentProvider,
    buildUserSavedParams,
    isDevActor,
    savedGroupOrder,
    onProvidersChange,
    persistProviderToConfig,
    selectedProviderId,
  ]);

  // ── DEV drag state for row reorder ──────────────────────────────
  const dragKeyRef = useRef<string | null>(null);
  const hasMovedRef = useRef(false);
  const startPosRef = useRef({ x: 0, y: 0 });
  const [dragging, setDragging] = useState(false);

  const handleDragStart = (e: React.MouseEvent, idx: number) => {
    e.stopPropagation();
    const def = catalogVisibleParams[idx];
    if (!def || !capsForParam(def.key).reorderParam) return;
    startPosRef.current = { x: e.clientX, y: e.clientY };
    hasMovedRef.current = false;
    dragKeyRef.current = def.key ?? null;
    setDragging(true);
  };

  useEffect(() => {
    if (!dragging) return;
    const handleMove = (e: MouseEvent) => {
      const dx = Math.abs(e.clientX - startPosRef.current.x);
      const dy = Math.abs(e.clientY - startPosRef.current.y);
      if (!hasMovedRef.current && (dx > 3 || dy > 3)) hasMovedRef.current = true;
    };
    window.addEventListener("mousemove", handleMove);
    return () => window.removeEventListener("mousemove", handleMove);
  }, [dragging]);

  useEffect(() => {
    if (!dragging) return;
    const h = (e: MouseEvent) => {
      const finish = () => {
        setDragging(false);
        dragKeyRef.current = null;
        hasMovedRef.current = false;
      };
      if (!hasMovedRef.current) { finish(); return; }
      let rowEl: Element | null = document.elementFromPoint(e.clientX, e.clientY);
      while (rowEl && !rowEl.hasAttribute("data-row-idx")) rowEl = rowEl.parentElement;
      if (!rowEl || !dragKeyRef.current) { finish(); return; }
      const targetIdx = parseInt(rowEl.getAttribute("data-row-idx") || "-1", 10);
      if (targetIdx < 0) { finish(); return; }
      const sourceKey = dragKeyRef.current;
      const fromIdx = catalogVisibleParams.findIndex((d) => d.key === sourceKey);
      const targetDef = catalogVisibleParams[targetIdx];
      if (fromIdx < 0 || targetIdx === fromIdx || !targetDef) { finish(); return; }
      const globalFromIdx = userSavedParams.findIndex((d) => d.key === sourceKey);
      const globalToIdx = userSavedParams.findIndex((d) => d.key === targetDef.key);
      if (globalFromIdx >= 0 && globalToIdx >= 0) void swapItems(globalFromIdx, globalToIdx);
      finish();
    };
    window.addEventListener("mouseup", h, { once: true });
    return () => window.removeEventListener("mouseup", h);
  }, [dragging, catalogVisibleParams, userSavedParams, swapItems]);

  // ── DEV drag state for group reorder ────────────────────────────
  const groupDragRef = useRef<string | null>(null);
  const groupHasMovedRef = useRef(false);
  const groupStartPosRef = useRef({ x: 0, y: 0 });
  const [draggingGroup, setDraggingGroup] = useState<string | null>(null);

  const handleGroupDragStart = (e: React.MouseEvent, groupName: string) => {
    e.stopPropagation();
    if (!gCaps.reorder) return;
    groupStartPosRef.current = { x: e.clientX, y: e.clientY };
    groupHasMovedRef.current = false;
    groupDragRef.current = groupName;
    setDraggingGroup(groupName);
  };

  useEffect(() => {
    if (!draggingGroup) return;
    const handleMove = (e: MouseEvent) => {
      const dx = Math.abs(e.clientX - groupStartPosRef.current.x);
      const dy = Math.abs(e.clientY - groupStartPosRef.current.y);
      if (!groupHasMovedRef.current && (dx > 3 || dy > 3)) groupHasMovedRef.current = true;
    };
    window.addEventListener("mousemove", handleMove);
    return () => window.removeEventListener("mousemove", handleMove);
  }, [draggingGroup]);

  useEffect(() => {
    if (!draggingGroup) return;
    const h = (e: MouseEvent) => {
      const finish = () => {
        setDraggingGroup(null);
        groupDragRef.current = null;
        groupHasMovedRef.current = false;
      };
      if (!groupHasMovedRef.current) { finish(); return; }
      let rowEl: Element | null = document.elementFromPoint(e.clientX, e.clientY);
      while (rowEl && !rowEl.hasAttribute("data-group-idx")) rowEl = rowEl.parentElement;
      if (!rowEl || !groupDragRef.current) { finish(); return; }
      const targetIdx = parseInt(rowEl.getAttribute("data-group-idx") || "-1", 10);
      if (targetIdx < 0) { finish(); return; }

      const currentOrder = resolveGroupOrderForAdmin(catalogVisibleParams, savedGroupOrder);
      const sourceName = groupDragRef.current;
      const fromIdx = currentOrder.indexOf(sourceName);
      if (fromIdx < 0 || targetIdx === fromIdx) { finish(); return; }

      const newOrder = [...currentOrder];
      const [moved] = newOrder.splice(fromIdx, 1);
      newOrder.splice(targetIdx, 0, moved);
      void saveGroupOrder(newOrder);
      finish();
    };
    window.addEventListener("mouseup", h, { once: true });
    return () => window.removeEventListener("mouseup", h);
  }, [draggingGroup, catalogVisibleParams, savedGroupOrder, saveGroupOrder]);

  const enabledProviders = useMemo(() => providers.filter((p) => p.enabled), [providers]);

  // ── Render ───────────────────────────────────────────────────────
  const lockIcon = editorUnlocked ? (
    <svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="3" y="7" width="10" height="7" rx="1.4" />
      <path d="M5.5 7V5a2.5 2.5 0 0 1 4.7-1.2" />
    </svg>
  ) : (
    <svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="3" y="7" width="10" height="7" rx="1.4" />
      <path d="M5.5 7V5a2.5 2.5 0 0 1 5 0v2" />
    </svg>
  );

  const actorIcon = devPreviewAsUser ? (
    <svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M1.8 8s2.4-4 6.2-4 6.2 4 6.2 4-2.4 4-6.2 4-6.2-4-6.2-4z" />
      <circle cx="8" cy="8" r="1.8" />
    </svg>
  ) : (
    <svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M10.4 2.6a3.2 3.2 0 0 0-3.9 4.2L2.4 10.9a1.4 1.4 0 0 0 2 2l4.1-4.1a3.2 3.2 0 0 0 4.2-3.9l-1.9 1.9-1.7-1.7 1.3-2.5z" />
    </svg>
  );

  return (
    <ConfigTabShell
      kicker="PARAMETERS"
      layout="flex"
      left={
        <div className={configShellStyles.pills}>
          <button
            type="button"
            onClick={onEditorToggle}
            className={`${configShellStyles.btn} ${editorUnlocked ? configShellStyles.btnActive : ""}`}
            title="Click to toggle editor lock state"
          >
            {lockIcon}
            <span>
              {powerUserState === "permanently" ? "EDITOR — PERMANENTLY UNLOCKED"
                : powerUserState === "unlocked" ? "EDITOR — UNLOCKED"
                : "EDITOR — LOCKED"}
            </span>
          </button>
          {isDevBuild() && editorUnlocked && (
            <button
              type="button"
              onClick={() => {
                const next = !devPreviewAsUser;
                setDevPreviewAsUser(next);
                saveConfigDevPreviewAsUser(next);
              }}
              className={`${configShellStyles.btn} ${
                devPreviewAsUser ? configShellStyles.btnWarn : configShellStyles.btnActive
              }`}
              title={
                devPreviewAsUser
                  ? "Previewing user restrictions — click for unrestricted DEV edit"
                  : "Unrestricted DEV edit — click to preview what users can do"
              }
            >
              {actorIcon}
              <span>{devPreviewAsUser ? "USER VIEW" : "DEV EDIT"}</span>
            </button>
          )}
          <button
            type="button"
            onClick={toggleAllParamGroupsCollapsed}
            disabled={visibleParamGroups.length === 0}
            className={`${configShellStyles.btn} ${allParamGroupsCollapsed ? configShellStyles.btnActive : ""}`}
            title={allParamGroupsCollapsed ? "Expand all parameter groups" : "Collapse all parameter groups"}
          >
            <span>{allParamGroupsCollapsed ? "▶ EXPAND ALL" : "▼ COLLAPSE ALL"}</span>
          </button>
        </div>
      }
      actions={
        <>
          {editorUnlocked && (
            <button
              type="button"
              onClick={() => setShowResetConfirm(true)}
              className={configShellStyles.btn}
              title="Restore this provider from factory template — preserves compiled binaries and per-model settings"
            >
              RESET TO DEFAULTS
            </button>
          )}
          {factoryExportEnabled && (
            <button
              type="button"
              onClick={() => setShowExportConfirm(true)}
              className={`${configShellStyles.btn} ${configShellStyles.btnActive}`}
              title="Admin: write param defaults to factory JSON (dev build only)"
            >
              EXPORT FACTORY
            </button>
          )}
          <ConfigParamLegend editorUnlocked={editorUnlocked} isDevActor={isDevActor} />
        </>
      }
      subRow={
        enabledProviders.length > 1 ? (
          <div className="flex items-center gap-2">
            <span className="type-label font-mono config-muted uppercase tracking-wider">Provider:</span>
            {enabledProviders.map((p) => (
              <button
                key={p.id}
                type="button"
                onClick={() => setSelectedProviderId(p.id)}
                className={`px-2 py-0.5 type-label font-mono rounded-sm transition-all ${selectedProviderId === p.id ? "provider-pill-active border" : "provider-pill border"}`}
              >
                {p.display_name}
              </button>
            ))}
          </div>
        ) : undefined
      }
    >

        {/* Confirm dialogs + saved flash */}
        <div className="relative">
          {showExportConfirm && (
            <div className="absolute inset-0 bg-black/60 z-50" onClick={() => setShowExportConfirm(false)}>
              <div className="config-form-panel rounded-sm p-6 max-w-sm absolute top-[85px] right-4 shadow-2xl" onClick={(e) => e.stopPropagation()}>
                <h3 className="text-xs font-mono theme-accent-text mb-3">EXPORT FACTORY TEMPLATE</h3>
                <p className="type-body font-mono config-muted mb-4">
                  Writes param defaults, groups, and Essentials list to factory JSON and bumps templateVersion. Dev build also updates src-tauri/runtime.
                </p>
                <div className="flex gap-2 justify-end">
                  <button
                    type="button"
                    onClick={() => setShowExportConfirm(false)}
                    className="value-chip type-label font-mono px-3 py-1 rounded-sm"
                  >
                    CANCEL
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setShowExportConfirm(false);
                      void handleExportFactoryTemplate();
                    }}
                    className="value-chip-active type-label font-mono px-3 py-1 rounded-sm"
                  >
                    YES, EXPORT
                  </button>
                </div>
              </div>
            </div>
          )}

          {showResetConfirm && (
            <div className="absolute inset-0 bg-black/60 z-50" onClick={() => setShowResetConfirm(false)}>
              <div className="config-form-panel rounded-sm p-6 max-w-sm absolute top-[85px] right-4 shadow-2xl" onClick={(e) => e.stopPropagation()}>
                <h3 className="text-xs font-mono theme-accent-text mb-3">CONFIRM RESET TO FACTORY</h3>
                <p className="type-body font-mono config-muted mb-4">
                  Resets all parameters, custom values, hidden items, and mode overrides for this provider back to the factory template. Compiled binaries, endpoints, and per-model settings are kept.
                </p>
                <div className="flex gap-2 justify-end">
                  <button
                    onClick={() => setShowResetConfirm(false)}
                    className="value-chip type-label font-mono px-3 py-1 rounded-sm"
                  >
                    CANCEL
                  </button>
                  <button
                    onClick={confirmReset}
                    className="value-chip-active type-label font-mono px-3 py-1 rounded-sm"
                  >
                    YES, RESET
                  </button>
                </div>
              </div>
            </div>
          )}

          {savedFlash && (
            <div className="absolute top-0 right-0 px-3 py-1 value-chip-active type-label font-mono rounded-sm animate-pulse">{savedFlash}</div>
          )}
        </div>

        {/* Template update banner */}
        {currentProvider?.needsTemplateAttention && (
          <div className="mb-2 px-3 py-2 foundry-profile-row rounded-sm flex items-center justify-between gap-3 shrink-0">
            <span className="type-label font-mono config-muted leading-tight">
              Factory template updated to v{currentProvider.templateVersion} — reset to new defaults (previous custom config backed up to config/backups/).
            </span>
            <button
              type="button"
              onClick={() => {
                if (!currentProvider) return;
                void persistProviderToConfig({
                  ...currentProvider,
                  needsTemplateAttention: false,
                });
              }}
              className="value-chip type-micro font-mono px-2 py-0.5 rounded-sm shrink-0"
            >
              DISMISS
            </button>
          </div>
        )}

        {/* Param rows */}
        <div className="config-params-list flex-1 overflow-y-auto eink-scrollbar py-1 pr-0.5 min-h-0">
          {catalogVisibleParams.length === 0 ? (
            <div className="flex flex-col items-center justify-center h-full gap-3 px-4 text-center">
              <p className="cfg-mut text-xs font-mono">
                {editorUnlocked
                  ? "No parameters yet — add from catalog or seed a starter pack."
                  : "No parameters on this provider. Unlock EDITOR to add from catalog."}
              </p>
              {editorUnlocked && (
                <div className="flex flex-col sm:flex-row gap-2 w-full max-w-md">
                  <button
                    type="button"
                    onClick={() => setShowCatalogSearch(true)}
                    className="flex-1 py-3 text-sm font-mono cfg-fill--a15 border cfg-bord--acc--a40 cfg-acc hover:cfg-fill--a25 transition-colors rounded tracking-wider"
                  >
                    + ADD FROM CATALOG
                  </button>
                  {isCustomTemplateType(currentProvider?.template_type) && (
                    <button
                      type="button"
                      onClick={() => { void handleAddEssentialsPack(); }}
                      className="flex-1 py-3 text-sm font-mono border cfg-bord--a50 cfg-mut hover:cfg-acc hover:cfg-bord--acc--a40 transition-colors rounded tracking-wider"
                      title="Insert Master-aligned ctx/parallel/kv/port/split/… as normal user-editable rows"
                    >
                      + STARTER PACK
                    </button>
                  )}
                </div>
              )}
            </div>
          ) : (
            (() => {
              const groups: Record<string, UserEditedTemplateParam[]> = {};
              for (const def of catalogVisibleParams) {
                const g = paramUiGroup(def.ui_group);
                if (!groups[g]) groups[g] = [];
                groups[g].push(def);
              }

              return (
                <div className="config-param-group-block space-y-3">
                  {editorUnlocked && (
                    <div className="mb-3 flex flex-col gap-2">
                      <button
                        onClick={() => setShowCatalogSearch(true)}
                        className="w-full py-3 text-xl font-mono cfg-fill--a15 border cfg-bord--acc--a40 cfg-acc hover:cfg-fill--a25 transition-colors rounded tracking-wider"
                      >
                        + ADD NEW FROM CATALOG
                      </button>
                      {isCustomTemplateType(currentProvider?.template_type) && (
                        <button
                          type="button"
                          onClick={() => { void handleAddEssentialsPack(); }}
                          className="w-full py-2 type-body font-mono border cfg-bord--a40 cfg-mut hover:cfg-acc hover:cfg-bord--acc--a40 transition-colors rounded tracking-wider"
                          title="Insert Master-aligned essentials as editable user rows"
                        >
                          + STARTER PACK (MASTER KEYS)
                        </button>
                      )}
                    </div>
                  )}

                  {visibleParamGroups.map((groupName, groupIdx) => {
                    const groupParams = groups[groupName] ?? [];
                    const isEmpty = groupParams.length === 0;
                    const isGroupCollapsed = collapsedConfigGroups.has(groupName);
                    const isRenaming = renamingGroup === groupName;
                    const isUserAddedGroup = groupName === USER_ADDED_UI_GROUP;
                    const isSpecGroup = SPEC_PROFILE_GROUP_SET.has(groupName);
                    return (
                      <div
                        key={groupName}
                        data-group-idx={groupIdx}
                        className={isUserAddedGroup ? "config-param-group--user-added" : undefined}
                      >
                        <div
                          className={`config-param-group-header flex items-center gap-1 type-tiny font-mono tracking-widest uppercase mb-1.5 pb-1 border-b ${
                            isEmpty ? "border-dashed cfg-bord" : "cfg-bord"
                          } ${
                            isUserAddedGroup
                              ? "config-param-group-header--user-added"
                              : draggingGroup === groupName
                                ? "cfg-warn"
                                : "cfg-mut--a60"
                          }`}
                        >
                          {editorUnlocked && gCaps.reorder && (
                            <button
                              onMouseDown={(e) => handleGroupDragStart(e, groupName)}
                              className="select-none px-1 cursor-grab active:cursor-grabbing cfg-acc transition-colors"
                              title="Click and drag to reorder group (DEV)"
                            >
                              &#x2630;
                            </button>
                          )}
                          {isRenaming ? (
                            <div className="flex items-center gap-1 flex-1 min-w-0">
                              <input
                                type="text"
                                value={renameGroupDraft}
                                onChange={(e) => setRenameGroupDraft(e.target.value)}
                                onKeyDown={(e) => {
                                  if (e.key === "Enter") void renameGroup(groupName, renameGroupDraft);
                                  if (e.key === "Escape") {
                                    setRenamingGroup(null);
                                    setRenameGroupDraft("");
                                  }
                                }}
                                className="flex-1 min-w-0 bg-transparent border-b cfg-bord--warn--a40 type-label font-mono text-white focus:outline-none px-1 py-0.5"
                                autoFocus
                              />
                              <button
                                type="button"
                                onClick={() => void renameGroup(groupName, renameGroupDraft)}
                                className="px-1.5 py-0 type-micro font-mono rounded-sm border cfg-bord--acc--a40 cfg-acc--a90"
                              >
                                OK
                              </button>
                              <button
                                type="button"
                                onClick={() => {
                                  setRenamingGroup(null);
                                  setRenameGroupDraft("");
                                }}
                                className="px-1 py-0 type-tiny font-mono cfg-mut"
                              >
                                ✕
                              </button>
                            </div>
                          ) : (
                            <button
                              type="button"
                              onClick={() => toggleConfigGroupCollapsed(groupName)}
                              className="flex items-center gap-1.5 flex-1 min-w-0 text-left hover:text-white transition-colors"
                              title={isGroupCollapsed ? "Expand group" : "Collapse group"}
                            >
                              <span className="type-micro flex-shrink-0">{isGroupCollapsed ? "▶" : "▼"}</span>
                              <span className="truncate">{groupName}</span>
                              <span className="opacity-50 flex-shrink-0">
                                {isEmpty ? "(empty)" : `(${groupParams.length})`}
                              </span>
                              {isUserAddedGroup && (
                                <span className="config-param-group-desc type-micro font-mono truncate ml-1">
                                  — custom CLI flags added from catalog (full edit &amp; delete control)
                                </span>
                              )}
                            </button>
                          )}
                          {editorUnlocked && gCaps.rename && isGroupRenamable(groupName) && !isRenaming && (
                            <button
                              type="button"
                              onClick={() => {
                                setRenamingGroup(groupName);
                                setRenameGroupDraft(groupName);
                              }}
                              className="flex-shrink-0 px-1.5 py-0 type-micro font-mono rounded-sm border cfg-bord--a40 cfg-mut--a55 hover:cfg-mut transition-colors"
                              title="Rename group (DEV)"
                            >
                              REN
                            </button>
                          )}
                          {editorUnlocked && isEmpty && gCaps.deleteEmpty && (
                            <button
                              type="button"
                              onClick={() => { void deleteEmptyGroup(groupName); }}
                              className="flex-shrink-0 px-1.5 py-0 type-micro font-mono rounded-sm border cfg-bord--dng--a35 cfg-dng--a75 hover:cfg-dng hover:cfg-bord--dng--a55 transition-colors"
                              title="Remove empty group (DEV)"
                            >
                              DEL
                            </button>
                          )}
                        </div>

                        {!isGroupCollapsed && !isEmpty && (
                          <div className="space-y-1.5">
                            {groupParams.map((def, localIdx) => {
                              const catalogIdx = catalogVisibleParams.findIndex(
                                (d) => d.key === def.key && d.order === def.order,
                              );
                              const rowKey = `${def.key || "param"}-${def.order}-${localIdx}`;
                              const defKey = def.key;
                              const isFactoryParam = factoryParamKeySet.has(def.key);
                              const isUserAdded = isFactoryProvider && !isFactoryParam;
                              const caps = capsForParam(def.key);

                              const factoryDefault = effectiveParamDefault(def.factoryDefault);
                              const effectiveDefault = effectiveParamDefault(def.defaultValue);
                              const currentOverride = userOverrides[defKey];
                              const currentValue = currentOverride !== undefined
                                ? String(currentOverride)
                                : (effectiveDefault !== undefined ? String(effectiveDefault) : "");

                              const essentialActive = isEssentialParam(def, essentialFactoryKeys);
                              const essentialForced = def.essential === true;
                              const essentialExcluded = def.essential === false;
                              const structureLocked = isFactoryProvider && isFactoryParam && !isDevActor;
                              const isRowDimmed = def.hidden && !isSpecGroup;

                              return (
                                <React.Fragment key={rowKey}>
                                  <div
                                    data-row-idx={catalogIdx}
                                    title={structureLocked ? FACTORY_PARAM_LOCKED_TOOLTIP : def.key}
                                    className={`config-param-row flex items-center gap-2 p-2 rounded transition-all duration-150 ${
                                      (dragging && def.key === dragKeyRef.current)
                                        ? "cfg-bord--warn--a60 cfg-fill--warn--a10 opacity-70"
                                        : isRowDimmed
                                          ? "opacity-30 grayscale"
                                          : `border ${isUserAdded ? "cfg-bord--warn--a30" : "cfg-bord"} hover:cfg-bord ${isUserAdded ? "cfg-fill--warn--a3" : ""}`
                                    }`}
                                  >
                                    {/* Drag handle (DEV only) */}
                                    {editorUnlocked && caps.reorderParam && (
                                      <button
                                        onMouseDown={(e) => handleDragStart(e, catalogIdx)}
                                        className="type-tiny cfg-mut select-none px-1 cursor-grab active:cursor-grabbing cfg-acc transition-colors"
                                        title="Click and drag to reorder (DEV)"
                                      >
                                        &#x2630;
                                      </button>
                                    )}

                                    {/* Essentials toggle (DEV only) */}
                                    {editorUnlocked && caps.essentialsCurate && (
                                      <button
                                        onClick={() => toggleParamEssential(def.key)}
                                        className={`config-param-ess type-tiny font-mono px-0.5 select-none transition-colors ${
                                          essentialExcluded
                                            ? "cfg-mut--a30 line-through"
                                            : essentialActive
                                              ? essentialForced
                                                ? "config-param-ess--forced cfg-acc"
                                                : "cfg-acc"
                                              : "cfg-mut hover:cfg-mut"
                                        }`}
                                        title={
                                          essentialActive
                                            ? essentialForced
                                              ? "In Essentials (forced) — click to exclude"
                                              : essentialExcluded
                                                ? "Excluded from Essentials — click to include"
                                                : "In Essentials (factory default) — click to exclude"
                                            : "Not in Essentials — click to include"
                                        }
                                      >
                                        ESS
                                      </button>
                                    )}

                                    {/* Hidden toggle — whole param row (user-added / custom / DEV) */}
                                    {editorUnlocked && caps.hideParam && (
                                      <button
                                        onClick={() => toggleRowHidden(def.key)}
                                        className={`type-body select-none transition-colors ${def.hidden ? "cfg-warn--a35" : "cfg-acc--a25 hover:cfg-acc"}`}
                                        title={def.hidden ? "Show parameter" : "Hide parameter"}
                                      >
                                        {def.hidden ? "\u2713" : "\u25EF"}
                                      </button>
                                    )}

                                    {/* Edit meta / Restore / Delete */}
                                    {editorUnlocked && (caps.editMetadata || caps.restoreParam || caps.deleteParam) && (
                                      <div className="flex items-center gap-1 mr-2">
                                        {caps.editMetadata && (
                                          <button
                                            onClick={() => openParamMetaEditor(def)}
                                            className="leading-none type-lg font-mono cfg-acc--a40 hover:cfg-warn transition-colors"
                                            title="Edit param metadata"
                                          >
                                            E
                                          </button>
                                        )}
                                        {caps.restoreParam && isFactoryParam && (
                                          <button
                                            onClick={() => handleRestoreParam(def.key)}
                                            className="leading-none type-lg font-mono cfg-inf--a50 hover:cfg-inf transition-colors"
                                            title="Restore this parameter row to factory default"
                                          >
                                            R
                                          </button>
                                        )}
                                        {caps.deleteParam && (
                                          <button
                                            onClick={() => handleRemoveParam(def.key)}
                                            className="leading-none type-lg font-mono cfg-dng--a50 hover:cfg-dng transition-colors"
                                            title={isUserAdded ? "Remove this parameter" : "Remove factory param from config (excluded until reset)"}
                                          >
                                            D
                                          </button>
                                        )}
                                      </div>
                                    )}

                                    <span className="w-32 flex flex-col gap-0.5 px-1 py-0.5 truncate" title={def.key}>
                                      <span className={`type-md font-mono leading-tight ${isUserAdded ? "cfg-warn" : ""}`}>
                                        {def.label}
                                      </span>
                                      <span className="type-tiny font-mono leading-tight cfg-mut">{def.key}</span>
                                    </span>

                                    {/* Value bubbles */}
                                    <ValueBubbles
                                      paramKey={def.key}
                                      editorUnlocked={editorUnlocked}
                                      currentValue={currentValue}
                                      onOverrideChange={(val) => setOverride(defKey, val)}
                                      onClearOverride={() => clearOverride(def.key)}
                                      addValue={editorUnlocked && caps.addValue ? (v: string | number) => addValueToParam(def.key, v) : undefined}
                                      removeValue={editorUnlocked ? (v: string | number) => removeValueFromParam(def.key, v) : undefined}
                                      canRemoveValue={(_v, isUa) =>
                                        isUa ? caps.deleteUserValue : caps.deleteFactoryValue
                                      }
                                      toggleHiddenValue={editorUnlocked && caps.hideValue ? (_k: string, v: string | number) => toggleHiddenValue(def.key, v) : undefined}
                                      hiddenValues={def.hiddenValues || []}
                                      toggleEssentialsHiddenValue={
                                        editorUnlocked && caps.essentialsCurate
                                          ? (_k: string, v: string | number) => toggleEssentialsHiddenValue(def.key, v)
                                          : undefined
                                      }
                                      essentialsHiddenValues={def.essentialsHiddenValues || []}
                                      availableValues={def.values || []}
                                      userAddedValues={def.userAddedValues || []}
                                      defaultValue={effectiveDefault !== undefined ? String(effectiveDefault) : undefined}
                                      factoryDefault={factoryDefault !== undefined ? String(factoryDefault) : undefined}
                                      onChangeDefault={editorUnlocked && caps.changeDefault
                                        ? (v: string | number) => changeDefaultValue(def.key, v)
                                        : undefined}
                                      onEditValue={editorUnlocked && caps.editMetadata ? (val: string | number) => openSubParamsEditor(def.key, String(val)) : undefined}
                                      ptype={def.ptype}
                                      subParams={def.sub_params || undefined}
                                    />
                                  </div>

                                  {editingParamKey === def.key && caps.editMetadata && (
                                    <ParamMetaEditor
                                      editingKey={editingParamKey}
                                      form={paramMetaForm!}
                                      onFieldChange={(field, val) => setParamMetaForm((prev) => (prev ? { ...prev, [field]: val } : null))}
                                      onSave={saveParamMetaEdit}
                                      onCancel={() => { setEditingParamKey(null); setParamMetaForm(null); }}
                                      existingGroups={existingGroups}
                                      lockGroup={!isDevActor}
                                    />
                                  )}

                                  {editingValue && editingValue.paramKey === def.key && (
                                    <SubParamsEditor
                                      editingValue={editingValue}
                                      subArgsText={subArgsText}
                                      onTextChange={(k, v) => setSubArgsText((prev) => ({ ...prev, [k]: v }))}
                                      onSave={saveSubParamsEdit}
                                      onDelete={deleteSubParamsEntry}
                                      onCancel={() => setEditingValue(null)}
                                    />
                                  )}
                                </React.Fragment>
                              );
                            })}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              );
            })()
          )}
        </div>

        {/* Status bar footer */}
        <div className="flex-shrink-0 pt-2 border-t cfg-bord flex items-center justify-between">
          <span className="type-label font-mono config-muted">
            {catalogVisibleParams.length} parameter{catalogVisibleParams.length !== 1 ? "s" : ""}
            {hiddenCount > 0 ? ` (${hiddenCount} hidden)` : ""}
          </span>
          {currentProvider && (
            <span className="type-label font-mono theme-accent-text">{currentProvider.display_name}</span>
          )}
        </div>

      {/* Param Catalog Search Modal */}
      {showCatalogSearch && (
        <ParamCatalogSearch
          providerId={selectedProviderId}
          existingKeys={catalogVisibleParams.map((d) => d.key)}
          existingParams={catalogVisibleParams.map((d) => ({
            key: d.key,
            flag: d.flag,
            ui_group: d.ui_group,
          }))}
          editorUnlocked={editorUnlocked}
          onAdd={handleCatalogAdd}
          onClose={() => setShowCatalogSearch(false)}
        />
      )}
    </ConfigTabShell>
  );
}
