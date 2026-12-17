import { useCallback, useEffect, useRef, useState } from "react";
import {
  LAUNCH_DOCK_RAIL_WIDTH_DEFAULT,
  LAUNCH_DOCK_RAIL_WIDTH_MAX,
  LAUNCH_DOCK_RAIL_WIDTH_MIN,
} from "../lib/launchDockLayout";
import {
  CATALOG_SPLIT_WIDTH_DEFAULT,
  CATALOG_SPLIT_WIDTH_MAX,
  CATALOG_SPLIT_WIDTH_MIN,
  DISTRIBUTION_SPLIT_WIDTH_DEFAULT,
  DISTRIBUTION_SPLIT_WIDTH_MAX,
  DISTRIBUTION_SPLIT_WIDTH_MIN,
  type CatalogPresentation,
  loadCatalogPresentation,
  loadCatalogSplitWidth,
  loadDistributionSplitWidth,
  loadLaunchDockRailWidth,
  loadModelHubSplitRatio,
  MODEL_HUB_SPLIT_RATIO_DEFAULT,
  MODEL_HUB_SPLIT_RATIO_MAX,
  MODEL_HUB_SPLIT_RATIO_MIN,
  saveCatalogListCollapsed,
  saveCatalogPresentation,
  saveCatalogSplitWidth,
  saveDistributionSplitWidth,
  saveLaunchDockRailWidth,
  saveModelHubSplitRatio,
} from "../lib/storage";

const MAX_WIDTH_RATIO = 0.65;

export interface PanelSplitResizeConfig {
  loadWidth: () => number;
  saveWidth: (width: number) => void;
  defaultWidth: number;
  minWidth: number;
  maxWidth: number;
}

function clampWidth(
  width: number,
  containerWidth: number,
  minWidth: number,
  maxWidth: number,
): number {
  const max = Math.min(maxWidth, Math.floor(containerWidth * MAX_WIDTH_RATIO));
  const effectiveMax = Math.max(minWidth, max);
  return Math.round(Math.min(effectiveMax, Math.max(minWidth, width)));
}

function usePanelSplitResize(config: PanelSplitResizeConfig) {
  const { loadWidth, saveWidth, defaultWidth, minWidth, maxWidth } = config;
  const containerRef = useRef<HTMLDivElement>(null);
  const [panelWidth, setPanelWidth] = useState(loadWidth);
  const widthRef = useRef(panelWidth);
  const [isDragging, setIsDragging] = useState(false);

  const applyWidth = useCallback((raw: number, containerWidthOverride?: number) => {
    const containerW = containerWidthOverride ?? containerRef.current?.offsetWidth ?? 0;
    const next =
      containerW > 0
        ? clampWidth(raw, containerW, minWidth, maxWidth)
        : raw;
    widthRef.current = next;
    setPanelWidth((prev) => (prev === next ? prev : next));
    return next;
  }, [minWidth, maxWidth]);

  const startDrag = useCallback(() => {
    setIsDragging(true);
    document.body.style.cursor = "col-resize";
    document.body.style.userSelect = "none";
  }, []);

  const resetWidth = useCallback(() => {
    const next = applyWidth(defaultWidth);
    saveWidth(next);
  }, [applyWidth, defaultWidth, saveWidth]);

  useEffect(() => {
    if (!isDragging) return;

    let cachedRect = containerRef.current?.getBoundingClientRect() ?? null;
    let rafId = 0;
    let pendingClientX: number | null = null;

    const flush = (clientX: number) => {
      if (!cachedRect || cachedRect.width <= 0) {
        cachedRect = containerRef.current?.getBoundingClientRect() ?? null;
      }
      if (!cachedRect) return;
      applyWidth(clientX - cachedRect.left, cachedRect.width);
    };

    const onMove = (e: MouseEvent) => {
      pendingClientX = e.clientX;
      if (rafId) return;
      rafId = requestAnimationFrame(() => {
        rafId = 0;
        if (pendingClientX !== null) {
          const x = pendingClientX;
          pendingClientX = null;
          flush(x);
        }
      });
    };

    const onUp = () => {
      if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
      if (pendingClientX !== null) {
        const x = pendingClientX;
        pendingClientX = null;
        flush(x);
      }
      setIsDragging(false);
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      saveWidth(widthRef.current);
    };

    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      if (rafId) cancelAnimationFrame(rafId);
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [isDragging, applyWidth, saveWidth]);

  useEffect(() => {
    const container = containerRef.current;
    if (!container || typeof ResizeObserver === "undefined") return;

    const observer = new ResizeObserver(() => {
      applyWidth(widthRef.current);
    });
    observer.observe(container);
    return () => observer.disconnect();
  }, [applyWidth]);

  return {
    containerRef,
    panelWidth,
    isDragging,
    startDrag,
    resetWidth,
  };
}

export function useCatalogSplitResize() {
  const [presentation, setPresentationState] = useState<CatalogPresentation>(loadCatalogPresentation);
  const catalogCollapsed = presentation === "closed";
  const split = usePanelSplitResize({
    loadWidth: loadCatalogSplitWidth,
    saveWidth: saveCatalogSplitWidth,
    defaultWidth: CATALOG_SPLIT_WIDTH_DEFAULT,
    minWidth: CATALOG_SPLIT_WIDTH_MIN,
    maxWidth: CATALOG_SPLIT_WIDTH_MAX,
  });

  /** Permanent open/closed — persisted to localStorage. Chevron always uses this. */
  const setCatalogPresentation = useCallback((mode: CatalogPresentation) => {
    setPresentationState(mode);
    saveCatalogPresentation(mode);
  }, []);

  const toggleCatalogCollapsed = useCallback(() => {
    setCatalogPresentation(catalogCollapsed ? "open" : "closed");
  }, [catalogCollapsed, setCatalogPresentation]);

  const expandCatalog = useCallback(() => {
    setCatalogPresentation("open");
  }, [setCatalogPresentation]);

  /** No soft-collapse after / search — list state is permanent Open/Close only. */
  const softCollapseIfAuto = useCallback(() => {}, []);

  const startCatalogDrag = useCallback(() => {
    if (catalogCollapsed) setCatalogPresentation("open");
    split.startDrag();
  }, [catalogCollapsed, setCatalogPresentation, split]);

  return {
    ...split,
    catalogWidth: catalogCollapsed ? 0 : split.panelWidth,
    catalogCollapsed,
    catalogPresentation: presentation,
    setCatalogPresentation,
    toggleCatalogCollapsed,
    expandCatalog,
    softCollapseIfAuto,
    startDrag: startCatalogDrag,
  };
}

/** DISTRIBUTION: controls left / job output right. Same drag + double-click reset behaviour. */
export function useDistributionSplitResize() {
  return usePanelSplitResize({
    loadWidth: loadDistributionSplitWidth,
    saveWidth: saveDistributionSplitWidth,
    defaultWidth: DISTRIBUTION_SPLIT_WIDTH_DEFAULT,
    minWidth: DISTRIBUTION_SPLIT_WIDTH_MIN,
    maxWidth: DISTRIBUTION_SPLIT_WIDTH_MAX,
  });
}

/** Right launch rail — drag handle sits on the rail's left edge. */
export function useLaunchDockRailResize(enabled: boolean) {
  const containerRef = useRef<HTMLDivElement>(null);
  const [railWidth, setRailWidth] = useState(loadLaunchDockRailWidth);
  const widthRef = useRef(railWidth);
  const [isDragging, setIsDragging] = useState(false);

  const applyWidth = useCallback((raw: number) => {
    const next = Math.min(
      LAUNCH_DOCK_RAIL_WIDTH_MAX,
      Math.max(LAUNCH_DOCK_RAIL_WIDTH_MIN, Math.round(raw)),
    );
    widthRef.current = next;
    setRailWidth((prev) => (prev === next ? prev : next));
    return next;
  }, []);

  const startDrag = useCallback(() => {
    if (!enabled) return;
    setIsDragging(true);
    document.body.style.cursor = "col-resize";
    document.body.style.userSelect = "none";
  }, [enabled]);

  const resetWidth = useCallback(() => {
    const next = applyWidth(LAUNCH_DOCK_RAIL_WIDTH_DEFAULT);
    saveLaunchDockRailWidth(next);
  }, [applyWidth]);

  useEffect(() => {
    if (!enabled || !isDragging) return;

    let cachedRect = containerRef.current?.getBoundingClientRect() ?? null;
    let rafId = 0;
    let pendingClientX: number | null = null;

    const flush = (clientX: number) => {
      if (!cachedRect || cachedRect.width <= 0) {
        cachedRect = containerRef.current?.getBoundingClientRect() ?? null;
      }
      if (!cachedRect) return;
      applyWidth(cachedRect.right - clientX);
    };

    const onMove = (e: MouseEvent) => {
      pendingClientX = e.clientX;
      if (rafId) return;
      rafId = requestAnimationFrame(() => {
        rafId = 0;
        if (pendingClientX !== null) {
          const x = pendingClientX;
          pendingClientX = null;
          flush(x);
        }
      });
    };

    const onUp = () => {
      if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
      if (pendingClientX !== null) {
        const x = pendingClientX;
        pendingClientX = null;
        flush(x);
      }
      setIsDragging(false);
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      saveLaunchDockRailWidth(widthRef.current);
    };

    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      if (rafId) cancelAnimationFrame(rafId);
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [enabled, isDragging, applyWidth]);

  useEffect(() => {
    if (!enabled) return;
    applyWidth(widthRef.current);
  }, [enabled, applyWidth]);

  return {
    containerRef,
    railWidth,
    isDragging,
    startDrag,
    resetWidth,
  };
}

function clampModelHubRatio(ratio: number): number {
  return Math.min(
    MODEL_HUB_SPLIT_RATIO_MAX,
    Math.max(MODEL_HUB_SPLIT_RATIO_MIN, ratio),
  );
}

/** Model Hub split — ratio-based (default 60% results / 40% quants). */
export function useModelHubSplitResize() {
  const containerRef = useRef<HTMLDivElement>(null);
  const ratioRef = useRef<number | null>(null);
  if (ratioRef.current === null) {
    ratioRef.current = loadModelHubSplitRatio();
  }
  const [panelWidth, setPanelWidth] = useState(0);
  const [isDragging, setIsDragging] = useState(false);

  const applyRatio = useCallback((rawRatio: number, containerW?: number) => {
    const width = containerW ?? containerRef.current?.offsetWidth ?? 0;
    const ratio = clampModelHubRatio(rawRatio);
    ratioRef.current = ratio;
    if (width > 0) {
      const px = Math.round(width * ratio);
      setPanelWidth((prev) => (prev === px ? prev : px));
      return px;
    }
    return 0;
  }, []);

  const startDrag = useCallback(() => {
    setIsDragging(true);
    document.body.style.cursor = "col-resize";
    document.body.style.userSelect = "none";
  }, []);

  const resetWidth = useCallback(() => {
    applyRatio(MODEL_HUB_SPLIT_RATIO_DEFAULT);
    saveModelHubSplitRatio(MODEL_HUB_SPLIT_RATIO_DEFAULT);
  }, [applyRatio]);

  useEffect(() => {
    if (!isDragging) return;

    let cachedRect = containerRef.current?.getBoundingClientRect() ?? null;
    let rafId = 0;
    let pendingClientX: number | null = null;

    const flush = (clientX: number) => {
      if (!cachedRect || cachedRect.width <= 0) {
        cachedRect = containerRef.current?.getBoundingClientRect() ?? null;
      }
      if (!cachedRect || cachedRect.width <= 0) return;
      applyRatio((clientX - cachedRect.left) / cachedRect.width, cachedRect.width);
    };

    const onMove = (e: MouseEvent) => {
      pendingClientX = e.clientX;
      if (rafId) return;
      rafId = requestAnimationFrame(() => {
        rafId = 0;
        if (pendingClientX !== null) {
          const x = pendingClientX;
          pendingClientX = null;
          flush(x);
        }
      });
    };

    const onUp = () => {
      if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
      if (pendingClientX !== null) {
        const x = pendingClientX;
        pendingClientX = null;
        flush(x);
      }
      setIsDragging(false);
      document.body.style.cursor = "";
      document.body.style.userSelect = "";
      saveModelHubSplitRatio(ratioRef.current ?? MODEL_HUB_SPLIT_RATIO_DEFAULT);
    };

    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      if (rafId) cancelAnimationFrame(rafId);
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [isDragging, applyRatio]);

  useEffect(() => {
    const container = containerRef.current;
    if (!container || typeof ResizeObserver === "undefined") return;

    const sync = () =>
      applyRatio(ratioRef.current ?? MODEL_HUB_SPLIT_RATIO_DEFAULT, container.offsetWidth);
    sync();
    const observer = new ResizeObserver(sync);
    observer.observe(container);
    return () => observer.disconnect();
  }, [applyRatio]);

  return {
    containerRef,
    panelWidth,
    isDragging,
    startDrag,
    resetWidth,
  };
}

