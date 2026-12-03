import { useCallback, useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { DownloadStatus, DownloadTask, ModelPathEntry } from '@/lib/types';
import { dispatchAppEvent, EVENTS } from '@/lib/events';
import styles from './ModelHub.module.css';

const ACTIVE_DOWNLOAD_STATUSES: DownloadStatus[] = ['downloading', 'queued', 'paused', 'scanning'];

function normalizeModelPathKey(path: string): string {
  return displayModelPath(path).replace(/[/\\]+$/, '').toLowerCase();
}

function pathHasActiveDownloads(path: string, downloads: DownloadTask[]): boolean {
  const root = normalizeModelPathKey(path);
  if (!root) return false;
  const rootPrefix = `${root}/`;
  const rootPrefixBackslash = `${root}\\`;
  return downloads.some((task) => {
    if (!ACTIVE_DOWNLOAD_STATUSES.includes(task.status)) return false;
    const dest = normalizeModelPathKey(task.destPath);
    return dest === root || dest.startsWith(rootPrefix) || dest.startsWith(rootPrefixBackslash);
  });
}

function displayModelPath(path: string): string {
  if (path.startsWith('\\\\?\\UNC\\')) {
    return `\\\\${path.slice('\\\\?\\UNC\\'.length)}`;
  }
  if (path.startsWith('\\\\?\\')) {
    return path.slice('\\\\?\\'.length);
  }
  return path;
}

interface ModelHubDownloadPathsProps {
  downloads: DownloadTask[];
}

function formatFreeSpace(bytes: number): string {
  if (bytes >= 1e12) return `${(bytes / 1e12).toFixed(2)} TB FREE`;
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)} GB FREE`;
  return `${Math.round(bytes / 1e6)} MB FREE`;
}

/**
 * Compact inline download-destination strip for the Model Hub top bar.
 * Replaces the old 40%-height half-empty folder card so the model browser gets full height.
 */
export default function ModelHubDownloadPaths({ downloads }: ModelHubDownloadPathsProps) {
  const [paths, setPaths] = useState<ModelPathEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [pathError, setPathError] = useState<string | null>(null);
  const [freeBytes, setFreeBytes] = useState<number | null>(null);

  const loadPaths = useCallback(async () => {
    try {
      const entries = await invoke<ModelPathEntry[]>('list_model_paths');
      setPaths(entries);
    } catch (e) {
      console.error('Failed to load model paths:', e);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadPaths();
  }, [loadPaths]);

  const defaultEntry = useMemo(
    () => paths.find((p) => p.isDefault) ?? paths[0] ?? null,
    [paths],
  );

  const refreshFreeSpace = useCallback(async (targetPath: string | null) => {
    if (!targetPath) {
      setFreeBytes(null);
      return;
    }
    try {
      const free = await invoke<number | null>('get_path_free_space', { path: targetPath });
      setFreeBytes(typeof free === 'number' ? free : null);
    } catch {
      setFreeBytes(null);
    }
  }, []);

  useEffect(() => {
    void refreshFreeSpace(defaultEntry?.path ?? null);
  }, [defaultEntry?.path, refreshFreeSpace]);

  useEffect(() => {
    const onPaths = () => { void loadPaths(); };
    const onDone = () => { void refreshFreeSpace(defaultEntry?.path ?? null); };
    window.addEventListener(EVENTS.modelPathsChanged, onPaths);
    window.addEventListener(EVENTS.downloadCompleted, onDone);
    return () => {
      window.removeEventListener(EVENTS.modelPathsChanged, onPaths);
      window.removeEventListener(EVENTS.downloadCompleted, onDone);
    };
  }, [loadPaths, refreshFreeSpace, defaultEntry?.path]);

  const handleSetDefault = useCallback(async (path: string) => {
    try {
      setPathError(null);
      await invoke('set_default_model_path', { path });
      await loadPaths();
      dispatchAppEvent(EVENTS.modelPathsChanged);
    } catch (e) {
      const msg = typeof e === 'string' ? e : 'Failed to set default download folder';
      console.error('Failed to set default model path:', msg);
      setPathError(msg);
    }
  }, [loadPaths]);

  const handleChooseFolder = useCallback(async () => {
    try {
      setPathError(null);
      const selected = await invoke<string | null>('open_folder_dialog', {
        title: 'Choose or create download library folder',
      });
      if (!selected) return;
      await invoke('add_model_path', { path: selected, label: null });
      await loadPaths();
      dispatchAppEvent(EVENTS.modelPathsChanged);
    } catch (e) {
      const msg = typeof e === 'string' ? e : 'Failed to set download folder';
      console.error('Failed to add download folder:', msg);
      setPathError(msg);
    }
  }, [loadPaths]);

  const lowSpace = freeBytes != null && freeBytes < 50e9;

  if (loading) {
    return (
      <div className={`${styles.destRow} dl-paths-state animate-pulse`}>
        LOADING DOWNLOAD FOLDER…
      </div>
    );
  }

  if (paths.length === 0) {
    return (
      <div className={styles.destRow}>
        <span className={styles.destLabel}>SAVE TO</span>
        <span className="dl-paths-state">No library folder set</span>
        <button
          type="button"
          onClick={() => void handleChooseFolder()}
          className="value-chip value-chip-active px-2 py-0.5"
        >
          + CHOOSE FOLDER
        </button>
        {pathError && (
          <span className="dl-paths-error rounded-sm border px-2 py-0.5">
            {pathError}
          </span>
        )}
      </div>
    );
  }

  return (
    <div className={styles.destRow}>
      <span className={styles.destLabel}>SAVE TO</span>
      <div className={styles.destPills}>
        {paths.map((entry) => {
          const activeHere = pathHasActiveDownloads(entry.path, downloads);
          const resolved = displayModelPath(entry.path);
          return (
            <button
              key={entry.path}
              type="button"
              onClick={() => { if (!entry.isDefault) void handleSetDefault(entry.path); }}
              className={`${styles.destPill} ${entry.isDefault ? styles.destPillDefault : ''}`}
              title={
                entry.isDefault
                  ? `Default download folder: ${resolved}${activeHere ? ' (downloads active)' : ''}`
                  : `Switch default downloads to ${resolved}${activeHere ? ' (in-progress downloads stay in their folder)' : ''}`
              }
            >
              {activeHere && <span className={styles.destActiveDot} aria-label="Downloading" />}
              <span>{entry.label || resolved}</span>
            </button>
          );
        })}
      </div>
      {defaultEntry && (
        <span className={styles.destPathHint} title={displayModelPath(defaultEntry.path)}>
          {displayModelPath(defaultEntry.path)}
        </span>
      )}
      {freeBytes != null && (
        <span
          className={`${styles.destFreePill} ${lowSpace ? styles.destFreeLow : ''}`}
          title="Remaining free space on the default download drive"
        >
          {formatFreeSpace(freeBytes)}
        </span>
      )}
      {pathError && (
        <span className="dl-paths-error rounded-sm border px-2 py-0.5 shrink-0">
          {pathError}
        </span>
      )}
    </div>
  );
}
