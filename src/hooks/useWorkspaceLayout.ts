import { useCallback, useMemo, useState } from "react";
import {
  loadCtxCockpitDock,
  loadEnginesInRail,
  loadHwMonitorDock,
  loadHwMonitorOpen,
  loadLaunchDockPosition,
  loadRightRailCollapsed,
  saveCtxCockpitDock,
  saveEnginesInRail,
  saveHwMonitorDock,
  saveHwMonitorOpen,
  saveLaunchDockCollapsed,
  saveLaunchDockPosition,
  saveRightRailCollapsed,
  type CtxCockpitDock,
  type HwMonitorDock,
  type LaunchDockPosition,
} from "../lib/storage";

export interface WorkspaceLayoutState {
  ctxCockpitDock: CtxCockpitDock;
  setCtxCockpitDock: (dock: CtxCockpitDock) => void;
  launchDockPosition: LaunchDockPosition;
  setLaunchDockPosition: (pos: LaunchDockPosition) => void;
  hwMonitorOpen: boolean;
  hwMonitorDock: HwMonitorDock;
  applyHwPlacement: (open: boolean, dock: HwMonitorDock) => void;
  enginesInRail: boolean;
  setEnginesInRail: (inRail: boolean) => void;
  rightRailCollapsed: boolean;
  toggleRightRailCollapsed: () => void;
  /** Effective placement accounting for rightRailCollapsed (launch falls back to bottom). */
  effectiveLaunchDockPosition: LaunchDockPosition;
  showLaunchRail: boolean;
  hwInRail: boolean;
  hwBelowDisplay: boolean;
  showRightColumn: boolean;
  showEnginesBelowVram: boolean;
}

/**
 * Shared OPERATIONS workspace layout state — owned above TabPageHeader + EngineConfigPanel
 * so the header wing toggles and LAYOUT popover drive the cockpit and right rail directly.
 */
export function useWorkspaceLayout(): WorkspaceLayoutState {
  const [ctxCockpitDock, setCtxCockpitDockState] = useState<CtxCockpitDock>(loadCtxCockpitDock);
  const [launchDockPosition, setLaunchDockPositionState] =
    useState<LaunchDockPosition>(loadLaunchDockPosition);
  const [hwMonitorOpen, setHwMonitorOpen] = useState<boolean>(loadHwMonitorOpen);
  const [hwMonitorDock, setHwMonitorDock] = useState<HwMonitorDock>(loadHwMonitorDock);
  const [enginesInRail, setEnginesInRailState] = useState<boolean>(loadEnginesInRail);
  const [rightRailCollapsed, setRightRailCollapsedState] =
    useState<boolean>(loadRightRailCollapsed);

  const setCtxCockpitDock = useCallback((dock: CtxCockpitDock) => {
    setCtxCockpitDockState(dock);
    saveCtxCockpitDock(dock);
  }, []);

  const setLaunchDockPosition = useCallback((pos: LaunchDockPosition) => {
    setLaunchDockPositionState(pos);
    saveLaunchDockPosition(pos, true);
    saveLaunchDockCollapsed(false);
    // Explicitly docking Launch to the rail expands the rail if it was hidden.
    if (pos === "right") {
      setRightRailCollapsedState(false);
      saveRightRailCollapsed(false);
    }
  }, []);

  const applyHwPlacement = useCallback(
    (open: boolean, dock: HwMonitorDock) => {
      setHwMonitorOpen(open);
      saveHwMonitorOpen(open);
      if (dock !== hwMonitorDock) {
        setHwMonitorDock(dock);
        saveHwMonitorDock(dock);
      }
      if (open && dock === "rail") {
        setRightRailCollapsedState(false);
        saveRightRailCollapsed(false);
      }
    },
    [hwMonitorDock],
  );

  const setEnginesInRail = useCallback((inRail: boolean) => {
    setEnginesInRailState(inRail);
    saveEnginesInRail(inRail);
  }, []);

  const toggleRightRailCollapsed = useCallback(() => {
    const currentlyVisible =
      !rightRailCollapsed &&
      (launchDockPosition === "right" || (hwMonitorOpen && hwMonitorDock === "rail"));
    if (currentlyVisible) {
      setRightRailCollapsedState(true);
      saveRightRailCollapsed(true);
      return;
    }
    // Expanding the right rail: if nothing was configured to live in the rail, dock HW Monitor there
    // so clicking the right-wing icon always produces a visible rail.
    const hasRailContent =
      launchDockPosition === "right" || (hwMonitorOpen && hwMonitorDock === "rail");
    if (!hasRailContent) {
      setHwMonitorOpen(true);
      saveHwMonitorOpen(true);
      setHwMonitorDock("rail");
      saveHwMonitorDock("rail");
    }
    setRightRailCollapsedState(false);
    saveRightRailCollapsed(false);
  }, [rightRailCollapsed, launchDockPosition, hwMonitorOpen, hwMonitorDock]);

  const effectiveLaunchDockPosition: LaunchDockPosition = rightRailCollapsed
    ? "bottom"
    : launchDockPosition;
  const showLaunchRail = effectiveLaunchDockPosition === "right";
  const hwInRail = !rightRailCollapsed && hwMonitorOpen && hwMonitorDock === "rail";
  const hwBelowDisplay = hwMonitorOpen && hwMonitorDock === "below";
  const showRightColumn = hwInRail || showLaunchRail;
  const showEnginesBelowVram = !(enginesInRail && showLaunchRail);

  return useMemo(
    () => ({
      ctxCockpitDock,
      setCtxCockpitDock,
      launchDockPosition,
      setLaunchDockPosition,
      hwMonitorOpen,
      hwMonitorDock,
      applyHwPlacement,
      enginesInRail,
      setEnginesInRail,
      rightRailCollapsed,
      toggleRightRailCollapsed,
      effectiveLaunchDockPosition,
      showLaunchRail,
      hwInRail,
      hwBelowDisplay,
      showRightColumn,
      showEnginesBelowVram,
    }),
    [
      ctxCockpitDock,
      setCtxCockpitDock,
      launchDockPosition,
      setLaunchDockPosition,
      hwMonitorOpen,
      hwMonitorDock,
      applyHwPlacement,
      enginesInRail,
      setEnginesInRail,
      rightRailCollapsed,
      toggleRightRailCollapsed,
      effectiveLaunchDockPosition,
      showLaunchRail,
      hwInRail,
      hwBelowDisplay,
      showRightColumn,
      showEnginesBelowVram,
    ],
  );
}
