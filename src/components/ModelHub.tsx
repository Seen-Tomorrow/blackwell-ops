import { useEffect, useMemo, useRef, useState } from 'react';
import ModelHubSearch from './ModelHubSearch';
import ModelHubDownloadPaths from './ModelHubDownloadPaths';
import ModelHubDownloads from './ModelHubDownloads';
import { dispatchAppEvent, EVENTS } from '@/lib/events';
import { useDownloadTasks } from '../hooks/useDownloadTasks';
import type { DownloadStatus } from '@/lib/types';
import TabPageHeader from './TabPageHeader';
import styles from './ModelHub.module.css';
import "../styles/modelhub-page.css";

const ACTIVE_STATUSES: DownloadStatus[] = ['downloading', 'queued', 'paused', 'scanning'];

export default function ModelHub() {
  // All task kinds (HF models, app update, provider packs, toolchain).
  const downloads = useDownloadTasks();
  const completedRefs = useRef(new Set<string>());

  const activeCount = useMemo(
    () => downloads.filter((d) => ACTIVE_STATUSES.includes(d.status)).length,
    [downloads],
  );

  // Auto-open the right-hand queue rail when downloads are active; always toggleable.
  const [queueOpen, setQueueOpen] = useState(false);
  const prevActiveRef = useRef(0);
  useEffect(() => {
    if (activeCount > 0 && prevActiveRef.current === 0) {
      setQueueOpen(true);
    }
    prevActiveRef.current = activeCount;
  }, [activeCount]);

  useEffect(() => {
    for (const t of downloads) {
      if (t.status === 'completed' && !completedRefs.current.has(t.id)) {
        completedRefs.current.add(t.id);
        // Catalog only cares about model files landing on disk.
        if (!t.taskKind || t.taskKind === 'hf') {
          dispatchAppEvent(EVENTS.downloadCompleted);
        }
      }
    }
  }, [downloads]);

  return (
    <div className="flex flex-col h-full min-h-0 overflow-hidden" data-model-hub>
      <TabPageHeader title="MODEL HUB" />

      <div className={styles.pageBody}>
        {/* Slim single-row bar: active download folder selector + Queue rail toggle */}
        <div className={`${styles.topStrip} industrial-panel-face`}>
          <ModelHubDownloadPaths downloads={downloads} />
          <button
            type="button"
            onClick={() => setQueueOpen((prev) => !prev)}
            className={`${styles.queueToggle} font-mono ${
              queueOpen || activeCount > 0 ? styles.queueToggleActive : ''
            }`}
            title={queueOpen ? 'Hide download queue rail' : 'Show download queue & history rail'}
            aria-expanded={queueOpen}
          >
            <span>QUEUE</span>
            {activeCount > 0 && <span className={styles.queueCount}>{activeCount}</span>}
            <span>{queueOpen ? '▸' : '◂'}</span>
          </button>
        </div>

        {/* Full-height workspace: HF Search + Details (flex) + collapsible Queue rail */}
        <div className={styles.workspace}>
          <div className={styles.searchMain}>
            <ModelHubSearch />
          </div>

          {queueOpen && (
            <aside className={`${styles.queueRail} industrial-panel-face`}>
              <ModelHubDownloads downloads={downloads} />
            </aside>
          )}
        </div>
      </div>
    </div>
  );
}
