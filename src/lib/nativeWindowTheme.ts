import { invoke } from "@tauri-apps/api/core";
import type { AppTheme } from "../themes/app-themes";


/** Sync Windows/macOS/Linux native chrome (title bar, caption buttons) with app theme. */
export async function applyNativeWindowTheme(theme: AppTheme): Promise<void> {
  if (typeof window === "undefined" || !window.__TAURI__) return;
  try {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    await getCurrentWindow().setTheme(theme.native === "light" ? "light" : "dark");
    await invoke("set_native_window_caption", {
      captionColor: theme.nativeCaption?.background ?? null,
      textColor: theme.nativeCaption?.foreground ?? null,
    });
  } catch {
    // Non-Tauri surfaces (plain Vite) — no-op.
  }
}
