import { useState, useEffect, useLayoutEffect, useCallback, useMemo, useRef, type CSSProperties } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Tab } from "../App";
import type { ProviderConfig, UpdateOfferings } from "../lib/types";
import type { ConfigSubTab, DownloadsSubTab, FoundrySubTab, RemoteSubTab } from "../lib/appNav";
import type { SetupPhase } from "../lib/setupGuide";
import HeaderNav from "./HeaderNav";
import { useStatus } from "../context/StatusBarContext";
import BlackwellOutputConsole from "./BlackwellOutputConsole";
import {
  parseOutputConsoleCategory,
  type OutputConsoleCategory,
} from "../lib/outputConsole";
import OutputConsoleInlineDock from "./OutputConsoleInlineDock";
import AppearanceControls from "./AppearanceControls";
import SegmentSwitch from "./SegmentSwitch";
import BlackwellBrandMark from "./BlackwellBrandMark";
import {
  loadMonitorWindow,
  loadUiDensity,
  loadUiZoom,
  saveMonitorFocusMode,
  saveMonitorWindow,
  saveUiDensity,
  saveUiZoom,
  loadUiTextScale,
  saveUiTextScale,
  type MonitorWindowSnap,
  type UiDensity,
} from "../lib/storage";
import {
  dispatchAppEvent,
  dispatchClearLocalStorage,
  dispatchNavigateRecovery,
  dispatchReplaySetupGuide,
  dispatchReplaySetupGuideOnboardingOnly,
  dispatchSetupAsUser,
  EVENTS,
} from "../lib/events";
import {
  loadDevUpdateVersionFake,
  saveDevUpdateVersionFake,
} from "../lib/storage";
import { APP_SHELL_MIN_PX, resolveAppShellWidthPx, resolveChromeScale } from "../lib/uiShell";
import { isMobileDevice } from "../lib/utils";
import AppUpdateMenu from "./AppUpdateMenu";
import DevViewportTool from "./DevViewportTool";
import DevFakeGpuTopoTool from "./DevFakeGpuTopoTool";

const MIN_ZOOM = 0.7;
const MAX_ZOOM = 1.5;
const ZOOM_STEP = 0.05;
const MIN_TEXT = 1.0;
const MAX_TEXT = 1.6;
const TEXT_STEP = 0.05;

function loadZoom(): number {
  return loadUiZoom(1.0, MIN_ZOOM, MAX_ZOOM);
}

function saveZoom(zoom: number): void {
  saveUiZoom(zoom);
}

function loadTextScale(): number {
  return loadUiTextScale(1.0, MIN_TEXT, MAX_TEXT);
}

interface LayoutProps {
  activeTab: Tab;
  onTabChange: (tab: Tab) => void;
  children: React.ReactNode;
  providers?: ProviderConfig[];
  updateOfferings?: UpdateOfferings | null;
  onRefreshUpdateOfferings?: () => void;
  hasBinaryUpdates?: boolean;
  /** At least one engine slot is loading/running. */
  hasLiveEngines?: boolean;
  /** First-run wizard active — lock ENGINES / LOGS. */
  setupGuideActive?: boolean;
  /** Wizard phase — decides which nav destination is the next step. */
  setupGuidePhase?: SetupPhase;
  /** CONFIG section — header sub-rail. */
  configSubTab: ConfigSubTab;
  onConfigSubTabChange: (tab: ConfigSubTab) => void;
  /** DOWNLOADS section — header sub-rail. */
  downloadsSubTab: DownloadsSubTab;
  onDownloadsSubTabChange: (tab: DownloadsSubTab) => void;
  /** FOUNDRY section — BUILD / CACHE sub-rail. */
  foundrySubTab: FoundrySubTab;
  onFoundrySubTabChange: (tab: FoundrySubTab) => void;
  /** REMOTE section — STATUS / DEVICES sub-rail. */
  remoteSubTab: RemoteSubTab;
  onRemoteSubTabChange: (tab: RemoteSubTab) => void;
}

export default function Layout({
  activeTab,
  onTabChange,
  children,
  providers = [],
  updateOfferings,
  onRefreshUpdateOfferings,
  hasBinaryUpdates,
  hasLiveEngines = false,
  setupGuideActive = false,
  setupGuidePhase,
  configSubTab,
  onConfigSubTabChange,
  downloadsSubTab,
  onDownloadsSubTabChange,
  foundrySubTab,
  onFoundrySubTabChange,
  remoteSubTab,
  onRemoteSubTabChange,
}: LayoutProps) {
  const [zoom, setZoom] = useState(loadZoom);
  const [textScale, setTextScale] = useState(loadTextScale);
  const zoomRef = useRef(zoom);
  zoomRef.current = zoom;
  // Inside Tauri, drive WebView2's native vector/DirectWrite zoom instead of CSS
  // `transform: scale(...)` so text & 1px borders stay razor-sharp at every zoom %.
  const [nativeZoomActive, setNativeZoomActive] = useState(
    () => typeof window !== "undefined" && "__TAURI_INTERNALS__" in window,
  );

  useEffect(() => {
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
      setNativeZoomActive(false);
      return;
    }
    let cancelled = false;
    void (async () => {
      try {
        const { getCurrentWebview } = await import("@tauri-apps/api/webview");
        await getCurrentWebview().setZoom(zoom);
        if (!cancelled) {
          setNativeZoomActive(true);
          setShellWidthPx(resolveAppShellWidthPx(window.innerWidth, window.innerHeight));
          setChromeScale(resolveChromeScale(window.innerWidth, window.innerHeight));
        }
      } catch {
        // Permission missing or non-Tauri host — fall back to CSS transform zoom.
        if (!cancelled) setNativeZoomActive(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [zoom]);

  // Root-level so the :root type tokens re-evaluate when the scale changes.
  useEffect(() => {
    document.documentElement.style.setProperty("--text-scale", String(textScale));
  }, [textScale]);
  const [uiDensity] = useState<UiDensity>(loadUiDensity);
  const [monitorFocus, setMonitorFocus] = useState(false);
  const [shellWidthPx, setShellWidthPx] = useState(() =>
    typeof window !== "undefined"
      ? resolveAppShellWidthPx(window.innerWidth, window.innerHeight)
      : APP_SHELL_MIN_PX,
  );
  const [chromeScale, setChromeScale] = useState(() =>
    typeof window !== "undefined"
      ? resolveChromeScale(window.innerWidth, window.innerHeight)
      : 1.12,
  );
  const { totalParams, hiddenCount, onShowAll, flashMessage, attention, clearAttention } = useStatus();

  // App.tsx is the sole foundry-progress → refresh_build_info owner.
  // Do not list_providers here — it races and can clobber probed build info.
  const handleFoundrySelect = useCallback(() => {
    onTabChange("foundry");
    // The primary tab is the build surface; CACHE stays an explicit sub-rail choice.
    onFoundrySubTabChange("build");
  }, [onTabChange, onFoundrySubTabChange]);

  const [showTooltip, setShowTooltip] = useState(false);
  const [isMobile, setIsMobile] = useState(isMobileDevice);
  const [isOutputConsoleExpanded, setIsOutputConsoleExpanded] = useState(false);
  const [isConsoleDetached, setIsConsoleDetached] = useState(false);
  const consoleDockedOpen = isOutputConsoleExpanded && !isConsoleDetached;
  const [lastConsoleLine, setLastConsoleLine] = useState<string>("Ready for telemetry");
  const [lastConsoleCategory, setLastConsoleCategory] = useState<OutputConsoleCategory | null>(null);
  const [activeConsoleCategory, setActiveConsoleCategory] = useState<OutputConsoleCategory>("engines");

  /** Acknowledge an engine fault by opening the Error console tab. */
  const openEngineAttention = useCallback(() => {
    setActiveConsoleCategory("error");
    setIsConsoleDetached(false);
    setIsOutputConsoleExpanded(true);
    clearAttention();
  }, [clearAttention]);
  const [updFakeOn, setUpdFakeOn] = useState(false);
  const [updFakeVersion, setUpdFakeVersion] = useState<string | null>(null);
  const [devMenuOpen, setDevMenuOpen] = useState(false);
  const devMenuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!devMenuOpen) return;
    const onPointerDown = (e: MouseEvent) => {
      if (devMenuRef.current && !devMenuRef.current.contains(e.target as Node)) {
        setDevMenuOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setDevMenuOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [devMenuOpen]);

  useEffect(() => {
    const onFocus = (e: Event) => {
      const open = (e as CustomEvent<{ open?: boolean }>).detail?.open;
      if (typeof open === "boolean") setMonitorFocus(open);
    };
    window.addEventListener(EVENTS.monitorFocusChanged, onFocus);
    return () => window.removeEventListener(EVENTS.monitorFocusChanged, onFocus);
  }, []);

  useEffect(() => {
    if (!monitorFocus) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        saveMonitorFocusMode(false);
        setMonitorFocus(false);
        dispatchAppEvent(EVENTS.monitorFocusChanged, { open: false });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [monitorFocus]);

  // MONITOR window memory (physical px: innerSize for setSize, outerPosition for setPosition).
  // cockpitSnap: session-only ref — HWND geometry when entering monitor.
  // monitorSnap: last geometry while in monitor — persisted across sessions.
  const cockpitSnapRef = useRef<MonitorWindowSnap | null>(null);
  const monitorFocusRef = useRef(monitorFocus);
  monitorFocusRef.current = monitorFocus;

  const focusFitWindowHeight = useCallback(async () => {
    try {
      if (!monitorFocusRef.current) return;
      const displayEl = document.querySelector<HTMLElement>(
        ".app-shell[data-monitor-focus='1'] .config-display-stack",
      );
      const hwEl = document.querySelector<HTMLElement>(
        ".app-shell[data-monitor-focus='1'] .config-hw-below-display",
      );
      const fallbackEl = document.querySelector<HTMLElement>(
        ".app-shell[data-monitor-focus='1'] .config-panel-center-stack",
      );
      let maxBottom = 0;
      for (const el of [displayEl, hwEl]) {
        if (!el) continue;
        const r = el.getBoundingClientRect();
        if (r.height > 0 && r.bottom > maxBottom) maxBottom = r.bottom;
      }
      if (maxBottom <= 0 && fallbackEl) {
        const r = fallbackEl.getBoundingClientRect();
        if (r.height > 0) maxBottom = r.bottom;
      }
      if (maxBottom <= 0) return;
      const targetCssH = Math.ceil(maxBottom + 5);
      const { getCurrentWindow, currentMonitor } = await import("@tauri-apps/api/window");
      const { PhysicalSize } = await import("@tauri-apps/api/dpi");
      const win = getCurrentWindow();
      const [inner, outer, dpr, mon] = await Promise.all([
        win.innerSize(),
        win.outerSize(),
        win.scaleFactor(),
        currentMonitor(),
      ]);
      if (!monitorFocusRef.current) return;
      const chromeH = Math.max(0, outer.height - inner.height);
      const maxInnerH = mon
        ? Math.max(300, mon.workArea.size.height - chromeH)
        : Math.max(300, Math.floor(window.screen.availHeight * dpr) - chromeH);
      const minInnerH = Math.round(240 * dpr);
      const cssToPhysical = dpr * (nativeZoomActive ? zoomRef.current : 1);
      const targetPhysicalH = Math.max(
        minInnerH,
        Math.min(maxInnerH, Math.ceil(targetCssH * cssToPhysical)),
      );
      if (Math.abs(targetPhysicalH - inner.height) <= 3) return;
      await win.setSize(new PhysicalSize(inner.width, targetPhysicalH));
    } catch {
      // non-Tauri / API failure — no-op
    }
  }, [nativeZoomActive]);

  useEffect(() => {
    if (monitorFocus) {
      // Enter: snapshot cockpit once, relax minHeight so FOCUS can crop below 768px,
      // restore persisted monitor width/position, then fit height to rendered content.
      if (cockpitSnapRef.current) return;
      // Dynamic import (not static): this file also runs in non-Tauri Vite.
      void (async () => {
        try {
          const { getCurrentWindow } = await import("@tauri-apps/api/window");
          const { LogicalSize, PhysicalSize, PhysicalPosition } = await import("@tauri-apps/api/dpi");
          const win = getCurrentWindow();
          const [size, pos] = await Promise.all([win.innerSize(), win.outerPosition()]);
          cockpitSnapRef.current = {
            w: size.width,
            h: size.height,
            x: pos.x,
            y: pos.y,
          };
          await win.setMinSize(new LogicalSize(640, 240)).catch(() => {});
          const saved = loadMonitorWindow();
          if (saved) {
            await win.setSize(new PhysicalSize(saved.w, size.height)).catch(() => {});
            if (typeof saved.x === "number" && typeof saved.y === "number") {
              await win.setPosition(new PhysicalPosition(saved.x, saved.y)).catch(() => {});
            }
          }
          // Snap height tightly to rendered FOCUS content after layout settles.
          requestAnimationFrame(() => {
            requestAnimationFrame(() => {
              void focusFitWindowHeight();
            });
          });
        } catch {
          // non-Tauri / API failure — no-op, window stays as-is
        }
      })();
      return;
    }

    // Exit: persist current monitor geometry, restore cockpit minSize + geometry, keep monitorSnap.
    // First mount (never entered) has no cockpit snap — do nothing.
    const cockpit = cockpitSnapRef.current;
    if (!cockpit) return;
    cockpitSnapRef.current = null;
    void (async () => {
      try {
        const { getCurrentWindow } = await import("@tauri-apps/api/window");
        const { LogicalSize, PhysicalSize, PhysicalPosition } = await import("@tauri-apps/api/dpi");
        const win = getCurrentWindow();
        const [size, pos] = await Promise.all([win.innerSize(), win.outerPosition()]);
        const monitorSnap: MonitorWindowSnap = {
          w: size.width,
          h: size.height,
          x: pos.x,
          y: pos.y,
        };
        saveMonitorWindow(monitorSnap);
        await win.setMinSize(new LogicalSize(960, 768)).catch(() => {});
        if (cockpit) {
          await win.setSize(new PhysicalSize(cockpit.w, cockpit.h)).catch(() => {});
          if (typeof cockpit.x === "number" && typeof cockpit.y === "number") {
            await win.setPosition(new PhysicalPosition(cockpit.x, cockpit.y)).catch(() => {});
          }
        }
      } catch {
        // non-Tauri / API failure — no-op
      }
    })();
  }, [monitorFocus, focusFitWindowHeight]);

  // Auto-fit FOCUS window height whenever visible content height changes (SIDE/STACK,
  // benchmark tray, running engines, HW monitor, zoom, or text scale).
  useEffect(() => {
    if (!monitorFocus) return;
    let timer: number | null = null;
    const scheduleFit = () => {
      if (timer !== null) window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        timer = null;
        requestAnimationFrame(() => {
          void focusFitWindowHeight();
        });
      }, 48);
    };

    const ro = new ResizeObserver(() => {
      scheduleFit();
    });
    const observeTarget = () => {
      const target =
        document.querySelector<HTMLElement>(".app-shell[data-monitor-focus='1'] .config-panel-center-stack") ??
        document.querySelector<HTMLElement>(".app-shell[data-monitor-focus='1'] .config-panel-body") ??
        document.querySelector<HTMLElement>(".app-shell[data-monitor-focus='1'] .config-display-stack");
      if (target) ro.observe(target);
      return Boolean(target);
    };
    let rafRetry = 0;
    if (!observeTarget()) {
      rafRetry = requestAnimationFrame(() => {
        observeTarget();
        scheduleFit();
      });
    } else {
      scheduleFit();
    }

    return () => {
      if (timer !== null) window.clearTimeout(timer);
      if (rafRetry) cancelAnimationFrame(rafRetry);
      ro.disconnect();
    };
  }, [monitorFocus, zoom, textScale, focusFitWindowHeight]);

  useEffect(() => {
    if (__BUILD_MODE__ !== "dev") return;
    const saved = loadDevUpdateVersionFake();
    void (async () => {
      try {
        await invoke("set_dev_update_version_override", { version: saved });
        const status = await invoke<{
          enabled: boolean;
          overrideVersion: string | null;
        }>("get_dev_update_version_override");
        setUpdFakeOn(status.enabled);
        setUpdFakeVersion(status.overrideVersion);
        if (status.enabled) {
          dispatchAppEvent(EVENTS.updateOfferingsRefresh);
        }
      } catch {
        // non-Tauri
      }
    })();
  }, []);

  const toggleUpdFake = useCallback(async () => {
    try {
      const status = await invoke<{
        enabled: boolean;
        overrideVersion: string | null;
        realVersion: string;
        effectiveVersion: string;
      }>("toggle_dev_update_version_fake");
      setUpdFakeOn(status.enabled);
      setUpdFakeVersion(status.overrideVersion);
      saveDevUpdateVersionFake(status.overrideVersion);
      dispatchAppEvent(EVENTS.updateOfferingsRefresh);
      onRefreshUpdateOfferings?.();
    } catch (err) {
      console.error("toggle_dev_update_version_fake failed:", err);
    }
  }, [onRefreshUpdateOfferings]);

  useEffect(() => {
    const check = () => setIsMobile(isMobileDevice());
    check();
    window.addEventListener("resize", check);
    return () => window.removeEventListener("resize", check);
  }, []);

  useEffect(() => {
    const onResize = () => {
      setShellWidthPx(resolveAppShellWidthPx(window.innerWidth, window.innerHeight));
      setChromeScale(resolveChromeScale(window.innerWidth, window.innerHeight));
    };
    onResize();
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  // Docked one-line preview — newest line from any category (expanded console keeps tab filter).
  useEffect(() => {
    const fetchLastLine = async () => {
      try {
        const latest = await invoke<{
          content: string;
          category: string;
        } | null>("get_blackwell_output_console_latest_line");
        if (latest?.content) {
          setLastConsoleLine((prev) => (prev === latest.content ? prev : latest.content));
          const cat = latest.category ? parseOutputConsoleCategory(latest.category) : null;
          if (cat) {
            setLastConsoleCategory((prev) => (prev === cat ? prev : cat));
          }
        }
      } catch {
        // silent
      }
    };

    void fetchLastLine();
    const interval = setInterval(() => { void fetchLastLine(); }, 1000);
    return () => clearInterval(interval);
  }, []);

  const qsRef = useRef<HTMLDivElement | null>(null);
  const [qsHeightPx, setQsHeightPx] = useState(0);

  useLayoutEffect(() => {
    const qs = qsRef.current;
    if (!qs) return;
    const measureQs = () => {
      const h = Math.round(qs.getBoundingClientRect().height);
      if (h > 0) setQsHeightPx(h);
    };
    measureQs();
    const ro =
      typeof ResizeObserver !== "undefined" ? new ResizeObserver(measureQs) : null;
    ro?.observe(qs);
    window.addEventListener("resize", measureQs);
    return () => {
      ro?.disconnect();
      window.removeEventListener("resize", measureQs);
    };
  }, [chromeScale, uiDensity]);

  const adjustZoom = useCallback((delta: number) => {
    setZoom(prev => {
      const next = Math.round(Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, prev + delta)) * 100) / 100;
      saveZoom(next);
      return next;
    });
  }, []); // setZoom is stable (React guarantee), functional update ensures latest value

  const adjustTextScale = useCallback((delta: number) => {
    setTextScale((prev) => {
      const next = Math.round(Math.min(MAX_TEXT, Math.max(MIN_TEXT, prev + delta)) * 100) / 100;
      saveUiTextScale(next);
      return next;
    });
  }, []);

  useEffect(() => {
    let altUsedForWheel = false;
    const onWheel = (e: WheelEvent) => {
      // Alt+wheel = text scale only; Ctrl+wheel = app zoom (layout included).
      if (e.altKey) {
        altUsedForWheel = true;
        e.preventDefault();
        adjustTextScale(e.deltaY < 0 ? TEXT_STEP : -TEXT_STEP);
        return;
      }
      if (!e.ctrlKey) return;
      e.preventDefault();
      adjustZoom(e.deltaY < 0 ? ZOOM_STEP : -ZOOM_STEP);
    };
    const onKeyUp = (e: KeyboardEvent) => {
      // Prevent Windows/WebView2 from entering phantom Alt-menu focus after Alt+wheel,
      // which otherwise swallows subsequent Ctrl+wheel until the user clicks the page.
      if (e.key === "Alt" && altUsedForWheel) {
        altUsedForWheel = false;
        e.preventDefault();
      }
    };
    const onBlur = () => {
      altUsedForWheel = false;
    };
    window.addEventListener("wheel", onWheel, { passive: false });
    window.addEventListener("keyup", onKeyUp, true);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("wheel", onWheel);
      window.removeEventListener("keyup", onKeyUp, true);
      window.removeEventListener("blur", onBlur);
    };
  }, [adjustZoom, adjustTextScale]);

  const systemStatusLabel = setupGuideActive
    ? "SETUP INCOMPLETE"
    : hasBinaryUpdates
      ? "UPDATE AVAILABLE"
      : hasLiveEngines
        ? "ENGINES LIVE"
        : "READY";
  const systemStatusTone = setupGuideActive || hasBinaryUpdates
    ? "warn"
    : hasLiveEngines
      ? "live"
      : "ok";

  const cssTransformScale = nativeZoomActive ? 1 : zoom;
  const shellStyle = {
    "--ui-text-scale": String(cssTransformScale),
    "--app-shell-width-px": `${shellWidthPx}px`,
    /** Header/footer density — independent of app zoom (see resolveChromeScale). */
    "--chrome-scale": String(chromeScale),
    "--device-pixel-ratio": String(
      typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1,
    ),
    /** Primary rail height locked to Quick Settings well (measured). */
    ...(qsHeightPx > 0
      ? { "--header-qs-h": `${qsHeightPx}px`, "--header-primary-h": `${qsHeightPx}px` }
      : {}),
  } as CSSProperties;

  const zoomIsNative = nativeZoomActive || Math.abs(zoom - 1) < 0.001;

  return (
    <div
      className={`app-shell flex flex-col h-screen grid-bg relative${consoleDockedOpen ? " app-shell--console-docked" : ""}${monitorFocus ? " app-shell--monitor-focus" : ""}`}
      data-ui-density={uiDensity}
      data-monitor-focus={monitorFocus ? "1" : undefined}
      data-app-zoom-native={zoomIsNative ? "1" : undefined}
      style={shellStyle}
    >
      {monitorFocus ? (
        <div className="monitor-focus-exit-bar flex items-center justify-between gap-3 px-4 py-1.5 relative z-40">
          <span className="shell-focus-hud type-label font-mono uppercase tracking-wider">
            Focus HUD · Esc to exit
          </span>
          <div className="flex items-center gap-2 flex-shrink-0">
            <div className="flex items-center gap-1" title="App zoom (Ctrl+scroll)">
              <span className="shell-focus-hud--dim type-tiny font-mono uppercase tracking-wider">
                Ctrl+scroll zoom
              </span>
              <button
                type="button"
                onClick={() => adjustZoom(-ZOOM_STEP)}
                className="shell-focus-btn type-label font-mono leading-none px-1 rounded-sm border"
                title="Decrease zoom (Ctrl+scroll)"
              >
                −
              </button>
              <span
                className="shell-focus-readout type-label font-mono leading-none w-9 text-center"
                title="Zoom (Ctrl+scroll)"
              >
                {Math.round(zoom * 100)}%
              </span>
              <button
                type="button"
                onClick={() => adjustZoom(ZOOM_STEP)}
                className="shell-focus-btn type-label font-mono leading-none px-1 rounded-sm border"
                title="Increase zoom (Ctrl+scroll)"
              >
                +
              </button>
            </div>
            <span className="shell-focus-hud--dim type-tiny font-mono" aria-hidden>
              ·
            </span>
            <div className="flex items-center gap-1" title="Text size (Alt+scroll)">
              <span className="shell-focus-hud--dim type-tiny font-mono uppercase tracking-wider">
                Alt+scroll text
              </span>
              <button
                type="button"
                onClick={() => adjustTextScale(-TEXT_STEP)}
                className="shell-focus-btn type-label font-mono leading-none px-1 rounded-sm border"
                title="Decrease text size (Alt+scroll)"
              >
                −
              </button>
              <span
                className="shell-focus-readout type-label font-mono leading-none w-9 text-center"
                title="Text size (Alt+scroll)"
              >
                {Math.round(textScale * 100)}%
              </span>
              <button
                type="button"
                onClick={() => adjustTextScale(TEXT_STEP)}
                className="shell-focus-btn type-label font-mono leading-none px-1 rounded-sm border"
                title="Increase text size (Alt+scroll)"
              >
                +
              </button>
            </div>
          </div>
          <button
            type="button"
            className="shell-focus-exit type-label font-mono uppercase tracking-wider px-2 py-0.5 rounded-sm border"
            onClick={() => {
              saveMonitorFocusMode(false);
              setMonitorFocus(false);
              dispatchAppEvent(EVENTS.monitorFocusChanged, { open: false });
            }}
          >
            EXIT FOCUS
          </button>
        </div>
      ) : null}

      {/* Top bar — primary fills free space; sub-rail docks under active parent center */}
      <header className="app-header relative z-30 layout-header-enter min-w-0">
        <div className="app-header__main flex items-start justify-between gap-3 min-w-0 w-full">
          <div className="app-header__start flex items-start gap-4 min-w-0 flex-1">
            <HeaderNav
              activeTab={activeTab}
              onTabChange={onTabChange}
              configSubTab={configSubTab}
              onConfigSubTabChange={onConfigSubTabChange}
              downloadsSubTab={downloadsSubTab}
              onDownloadsSubTabChange={onDownloadsSubTabChange}
              foundrySubTab={foundrySubTab}
              onFoundrySubTabChange={onFoundrySubTabChange}
              remoteSubTab={remoteSubTab}
              onRemoteSubTabChange={onRemoteSubTabChange}
              onFoundrySelect={handleFoundrySelect}
              setupGuideActive={setupGuideActive}
              setupGuidePhase={setupGuidePhase}
              chromeScale={chromeScale}
              zoom={zoom}
              shellWidthPx={shellWidthPx}
              qsHeightPx={qsHeightPx}
            />
          </div>

          {/* Admin lock + zoom + appearance */}
          <div className="app-header-actions gap-1.5 flex-shrink-0">
            <div ref={qsRef} className="app-quick-settings flex flex-col items-end gap-px flex-shrink-0">
              <AppearanceControls />

              {/* No "Quick Settings" caption — the recessed well + per-group labels read on their own. */}
              <div className="app-quick-settings__tools app-quick-settings__row flex items-center gap-2">
                {/* No density switch yet (unfinished) — text and zoom stay separated. */}
                <div className="app-quick-settings__tool-group flex items-center gap-3 flex-wrap justify-end min-w-0">
                  <div className="app-appearance-inline-group flex items-center gap-0.5 flex-shrink-0">
                    <span className="app-appearance-section__label app-appearance-section__label--compact type-hairline font-mono tracking-widest uppercase">
                      Text
                    </span>
                    <button type="button" onClick={() => adjustTextScale(-TEXT_STEP)} className="app-chrome-control-btn shell-scale-btn type-label font-mono transition-colors leading-none" title="Decrease text size (Alt+scroll)">−</button>
                    <span className="app-chrome-control-btn shell-scale-readout type-tiny font-mono opacity-60 w-8 text-center" title="Text size — multiplies the type scale only">{Math.round(textScale * 100)}%</span>
                    <button type="button" onClick={() => adjustTextScale(TEXT_STEP)} className="app-chrome-control-btn shell-scale-btn type-label font-mono transition-colors leading-none" title="Increase text size (Alt+scroll)">+</button>
                  </div>
                  <div className="app-appearance-inline-group flex items-center gap-0.5 flex-shrink-0">
                    <span className="app-appearance-section__label app-appearance-section__label--compact type-hairline font-mono tracking-widest uppercase">
                      Zoom
                    </span>
                    <button type="button" onClick={() => adjustZoom(-ZOOM_STEP)} className="app-chrome-control-btn shell-scale-btn type-label font-mono transition-colors leading-none" title="Decrease app zoom (Ctrl+scroll)">−</button>
                    <span className="app-chrome-control-btn shell-scale-readout type-tiny font-mono opacity-60 w-8 text-center" title="App zoom (Ctrl+scroll)">{Math.round(zoom * 100)}%</span>
                    <button type="button" onClick={() => adjustZoom(ZOOM_STEP)} className="app-chrome-control-btn shell-scale-btn type-label font-mono transition-colors leading-none" title="Increase app zoom (Ctrl+scroll)">+</button>
                  </div>
                  <AppUpdateMenu
                    offerings={updateOfferings ?? null}
                    hasBinaryUpdates={hasBinaryUpdates}
                    onRefresh={onRefreshUpdateOfferings}
                  />
                  <button
                    type="button"
                    onClick={dispatchNavigateRecovery}
                    className="app-quick-settings__recovery app-chrome-control-btn shell-scale-btn px-1.5 type-tiny font-mono transition-colors leading-none"
                    title="CONFIG → RECOVERY — clear local UI prefs or reset portable config/"
                  >
                    RECOVERY
                  </button>
                </div>
              </div>
            </div>
            <div className="app-header__actions-sub-row flex items-center justify-end gap-2">
              {__BUILD_MODE__ === "dev" && (
                <div ref={devMenuRef} className="app-appearance-menu">
                  <button
                    type="button"
                    className="app-appearance-trigger font-mono"
                    data-open={devMenuOpen ? "1" : undefined}
                    aria-expanded={devMenuOpen}
                    aria-haspopup="dialog"
                    title="DEV tools — SETUP / CLR / FAKE / VIEW / GPU+"
                    onClick={() => setDevMenuOpen((v) => !v)}
                  >
                    <span>DEV</span>
                    <span className="app-appearance-trigger__caret" aria-hidden>▾</span>
                  </button>
                  {devMenuOpen ? (
                    <div
                      className="app-appearance-popover app-header-dev-popover"
                      role="dialog"
                      aria-label="DEV tools"
                    >
                      <div className="app-header-dev-tools flex flex-row flex-shrink-0 items-center">
                        <button
                          type="button"
                          onClick={(e) => {
                            setDevMenuOpen(false);
                            void dispatchSetupAsUser(e.shiftKey);
                          }}
                          className="app-header-dev-tools__btn app-chrome-control-btn"
                          title="Dev: wipe localStorage (resets to APP_DEFAULTS) + replay onboarding as a fresh user (keeps model paths). Shift+click: full config/ reset too."
                        >
                          SETUP USER
                        </button>
                        <button
                          type="button"
                          onClick={(e) => {
                            if (e.shiftKey) {
                              dispatchReplaySetupGuideOnboardingOnly();
                              return;
                            }
                            void dispatchReplaySetupGuide();
                          }}
                          className="app-header-dev-tools__btn app-chrome-control-btn"
                          title="Dev: reset config/ (user provider overrides, caches) + setup guide. Does NOT clear localStorage — use CLR. Optional plugins without binaries stay hidden. Shift+click: onboarding UI only (keeps paths + metadata cache)."
                        >
                          SETUP
                        </button>
                        <button
                          type="button"
                          onClick={() => dispatchClearLocalStorage(true)}
                          className="app-header-dev-tools__btn app-chrome-control-btn"
                          title="Dev: clear BlackOps localStorage only (UI prefs) — does NOT reset config/ or replay setup. Use SETUP for fresh-install test."
                        >
                          CLR
                        </button>
                        <button
                          type="button"
                          onClick={() => { void toggleUpdFake(); }}
                          className="app-header-dev-tools__btn app-chrome-control-btn"
                          title={
                            updFakeOn
                              ? `Updater test ON — fake v${updFakeVersion ?? "?"} (real ${updateOfferings?.currentVersion ?? "?"}) — click to disable`
                              : "Updater test OFF — click to fake patch-1 version so UPDATE menu appears"
                          }
                        >
                          {updFakeOn ? `FAKE v${updFakeVersion ?? "?"}` : "FAKE"}
                        </button>
                        <DevViewportTool />
                        <DevFakeGpuTopoTool />
                      </div>
                    </div>
                  ) : null}
                </div>
              )}
              <div
                id="app-header-ops-right"
                className="app-header__ops-slot app-header__ops-slot--right"
                hidden={activeTab !== "catalog"}
              />
            </div>
          </div>
        </div>
      </header>

      {/* Main content area */}
      <main className="flex-1 min-h-0 overflow-hidden relative z-10">
        <div className="app-main-scroll h-full min-h-0 overflow-hidden">
          <div className="app-main-zoom">
            <div className="app-main-frame">
              {children}
            </div>
          </div>
        </div>
      </main>

      <BlackwellOutputConsole
        isOpen={isOutputConsoleExpanded}
        isDetached={isConsoleDetached}
        onDetachedChange={setIsConsoleDetached}
        activeCategory={activeConsoleCategory}
        onCategoryChange={setActiveConsoleCategory}
        onClose={() => {
          setIsConsoleDetached(false);
          setIsOutputConsoleExpanded(false);
        }}
        compact={true}
      />

      {/* Bottom status bar — mini console is flex-flow chrome (amber header + inset live line) */}
      <footer
        className={`app-footer flex-shrink-0 relative z-20${
          isOutputConsoleExpanded && !isConsoleDetached ? " app-footer--console-expanded" : ""
        }`}
      >
        <OutputConsoleInlineDock
          liveLine={lastConsoleLine}
          activeCategory={activeConsoleCategory}
          onCategoryChange={(cat) => {
            setActiveConsoleCategory(cat);
            setIsOutputConsoleExpanded(true);
          }}
          isExpanded={isOutputConsoleExpanded}
          onToggle={() => {
            if (isOutputConsoleExpanded) {
              setIsConsoleDetached(false);
              setIsOutputConsoleExpanded(false);
            } else {
              if (lastConsoleCategory) setActiveConsoleCategory(lastConsoleCategory);
              setIsOutputConsoleExpanded(true);
            }
          }}
          statusLeft={
            <>
              {__BUILD_MODE__ === "dev" && (
                <span className="app-footer-dev-tag" title="Development build — not a release installer">
                  DEV
                </span>
              )}
              <span>PLATFORM: WINDOWS</span>
              <span className="app-footer-status-sep" aria-hidden>
                ·
              </span>
              <BlackwellBrandMark
                variant="footer"
                packageVersion={updateOfferings?.currentVersion ?? null}
              />
            </>
          }
          statusRight={
            <>
              {activeTab === "config" && configSubTab === "params" && (
                <>
                  <span>TOTAL PARAMS: {totalParams}</span>
                  <div className="relative inline-block">
                    <span
                      onClick={onShowAll}
                      onMouseEnter={() => setShowTooltip(true)}
                      onMouseLeave={() => setShowTooltip(false)}
                      className={`cursor-pointer app-footer-stat-link transition-colors ${hiddenCount > 0 ? "shell-hidden--warn" : ""}`}
                    >
                      HIDDEN: {hiddenCount}
                    </span>
                    {showTooltip && (
                      <div className="shell-hidden-tip absolute bottom-full left-1/2 -translate-x-1/2 mb-2 px-2 py-1 border type-label font-mono whitespace-nowrap rounded-sm pointer-events-none z-[100]">
                        Click to show all hidden values
                      </div>
                    )}
                  </div>
                </>
              )}
              <span className={`transition-colors ${flashMessage ? "status-flash" : ""}`}>
                {flashMessage ? (
                  flashMessage
                ) : attention ? (
                  <button
                    type="button"
                    className="app-status-state app-status-state--error"
                    title={`Engine fault${attention.alias ? ` [${attention.alias}]` : ""}: ${attention.message}`}
                    onClick={openEngineAttention}
                  >
                    <span className="app-status-state__dot" aria-hidden />
                    ATTENTION
                  </button>
                ) : (
                  <span className={`app-status-state app-status-state--${systemStatusTone}`}>
                    <span className="app-status-state__dot" aria-hidden />
                    {systemStatusLabel}
                  </span>
                )}
              </span>
            </>
          }
        />
      </footer>

    </div>
  );
}
