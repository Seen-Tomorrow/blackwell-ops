import { createContext, useCallback, useContext, useEffect, useMemo, useState } from "react";
import {
  INDUSTRIAL_BEZEL_TEXTURE_LABELS,
  type IndustrialBezelTexture,
  nextIndustrialBezelTexture,
} from "../lib/industrialBezelTexture";
import {
  loadIndustrialBezelTexture,
  loadSidePanelRecess,
  loadSidePanelTexture,
  saveIndustrialBezelTexture,
  saveSidePanelRecess,
  saveSidePanelTexture,
} from "../lib/storage";

interface IndustrialBezelTextureContextValue {
  /** Center chrome/cockpit/nav/VRAM/launch texture. */
  texture: IndustrialBezelTexture;
  label: string;
  setTexture: (texture: IndustrialBezelTexture) => void;
  cycle: () => void;
  /** Left catalog + right rail texture. */
  sideTexture: IndustrialBezelTexture;
  sideLabel: string;
  setSideTexture: (texture: IndustrialBezelTexture) => void;
  /** Recessed cliff depth on left + right side panels. */
  sideRecess: boolean;
  setSideRecess: (enabled: boolean) => void;
  toggleSideRecess: () => void;
}

const IndustrialBezelTextureContext = createContext<IndustrialBezelTextureContextValue | null>(null);

export function IndustrialBezelTextureProvider({ children }: { children: React.ReactNode }) {
  const [texture, setTextureState] = useState<IndustrialBezelTexture>(loadIndustrialBezelTexture);
  const [sideTexture, setSideTextureState] = useState<IndustrialBezelTexture>(loadSidePanelTexture);
  const [sideRecess, setSideRecessState] = useState<boolean>(loadSidePanelRecess);

  const setTexture = useCallback((next: IndustrialBezelTexture) => {
    setTextureState(next);
    saveIndustrialBezelTexture(next);
  }, []);

  const cycle = useCallback(() => {
    setTextureState((prev) => {
      const next = nextIndustrialBezelTexture(prev);
      saveIndustrialBezelTexture(next);
      return next;
    });
  }, []);

  const setSideTexture = useCallback((next: IndustrialBezelTexture) => {
    setSideTextureState(next);
    saveSidePanelTexture(next);
  }, []);

  const setSideRecess = useCallback((next: boolean) => {
    setSideRecessState(next);
    saveSidePanelRecess(next);
  }, []);

  const toggleSideRecess = useCallback(() => {
    setSideRecessState((prev) => {
      const next = !prev;
      saveSidePanelRecess(next);
      return next;
    });
  }, []);

  useEffect(() => {
    document.documentElement.setAttribute("data-industrial-bezel", texture);
  }, [texture]);

  useEffect(() => {
    document.documentElement.setAttribute("data-side-bezel", sideTexture);
  }, [sideTexture]);

  useEffect(() => {
    document.documentElement.setAttribute("data-side-recess", sideRecess ? "1" : "0");
  }, [sideRecess]);

  const value = useMemo(
    () => ({
      texture,
      label: INDUSTRIAL_BEZEL_TEXTURE_LABELS[texture],
      setTexture,
      cycle,
      sideTexture,
      sideLabel: INDUSTRIAL_BEZEL_TEXTURE_LABELS[sideTexture],
      setSideTexture,
      sideRecess,
      setSideRecess,
      toggleSideRecess,
    }),
    [texture, setTexture, cycle, sideTexture, setSideTexture, sideRecess, setSideRecess, toggleSideRecess],
  );

  return (
    <IndustrialBezelTextureContext.Provider value={value}>
      {children}
    </IndustrialBezelTextureContext.Provider>
  );
}

export function useIndustrialBezelTexture(): IndustrialBezelTextureContextValue {
  const ctx = useContext(IndustrialBezelTextureContext);
  if (!ctx) {
    throw new Error("useIndustrialBezelTexture must be used within IndustrialBezelTextureProvider");
  }
  return ctx;
}