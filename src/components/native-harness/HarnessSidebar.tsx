import { memo, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { formatRelativeAge } from "../../lib/harnessTypes";
import type { NativeSessionMeta, NativeSubagentView } from "../../lib/nativeHarnessClient";
import styles from "./NativeHarnessWorkspace.module.css";

export type SidebarGroupBy = "project" | "date" | "none";
export type SidebarSortBy = "updated" | "created" | "title";

export type SidebarViewPrefs = {
  groupBy: SidebarGroupBy;
  sortBy: SidebarSortBy;
  showSubtitle: boolean;
  collapsedProjects: string[];
};

export const DEFAULT_SIDEBAR_VIEW: SidebarViewPrefs = {
  groupBy: "project",
  sortBy: "updated",
  showSubtitle: false,
  collapsedProjects: [],
};

const DEFAULT_VISIBLE_PER_PROJECT = 8;

export function normalizeProjectKey(cwd: string): string {
  return cwd.trim().replace(/[\\/]+$/, "").toLowerCase();
}

export function shortProjectName(cwd: string): string {
  const clean = cwd.trim().replace(/[\\/]+$/, "");
  const parts = clean.split(/[\\/]/);
  return parts[parts.length - 1] || clean || "Workspace";
}

function dateBucket(tsMs: number): "Today" | "Yesterday" | "Last 7 days" | "Older" {
  const now = new Date();
  const startOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const startOfYesterday = startOfToday - 24 * 60 * 60 * 1000;
  const startOf7d = startOfToday - 6 * 24 * 60 * 60 * 1000;
  if (tsMs >= startOfToday) return "Today";
  if (tsMs >= startOfYesterday) return "Yesterday";
  if (tsMs >= startOf7d) return "Last 7 days";
  return "Older";
}

function sortSessions(list: NativeSessionMeta[], sortBy: SidebarSortBy): NativeSessionMeta[] {
  const copy = [...list];
  copy.sort((a, b) => {
    if (sortBy === "created") return b.createdAtMs - a.createdAtMs;
    if (sortBy === "title") {
      return (a.title || a.id).localeCompare(b.title || b.id, undefined, { sensitivity: "base" });
    }
    return b.updatedAtMs - a.updatedAtMs;
  });
  return copy;
}

type Props = {
  sessionMetas: NativeSessionMeta[];
  activeSessionId: string | null;
  pinnedIds: string[];
  savedProjects: string[];
  viewPrefs: SidebarViewPrefs;
  onChangeViewPrefs: (next: SidebarViewPrefs) => void;
  onCreateSession: () => void;
  onCreateSessionInProject: (cwd: string) => void;
  onSelectSession: (id: string) => void;
  onTogglePin: (id: string) => void;
  onForkSession: (id: string) => void;
  onDeleteSession: (id: string) => void;
  onAddProject: () => void;
  onRemoveProject: (cwd: string) => void;
  onSync: () => void;
  subagentList: NativeSubagentView[];
  watchedAgentId: string;
  onWatchAgent: (id: string) => void;
  onStopSubagent: (id?: string) => void;
  hasActiveSession: boolean;
};

type ProjectGroup = {
  key: string;
  cwd: string;
  sessions: NativeSessionMeta[];
  isSavedOnly: boolean;
  latestUpdatedMs: number;
  latestCreatedMs: number;
};

const HarnessSidebar = memo(function HarnessSidebar({
  sessionMetas,
  activeSessionId,
  pinnedIds,
  savedProjects,
  viewPrefs,
  onChangeViewPrefs,
  onCreateSession,
  onCreateSessionInProject,
  onSelectSession,
  onTogglePin,
  onForkSession,
  onDeleteSession,
  onAddProject,
  onRemoveProject,
  onSync,
  subagentList,
  watchedAgentId,
  onWatchAgent,
  onStopSubagent,
  hasActiveSession,
}: Props) {
  const [viewMenuOpen, setViewMenuOpen] = useState(false);
  const [viewMenuPos, setViewMenuPos] = useState<{ top: number; left: number } | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [projectsSectionOpen, setProjectsSectionOpen] = useState(true);
  const [expandedProjects, setExpandedProjects] = useState<Record<string, boolean>>({});
  const viewBtnRef = useRef<HTMLButtonElement | null>(null);
  const viewPopupRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!viewMenuOpen) return;
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (viewBtnRef.current?.contains(target) || viewPopupRef.current?.contains(target)) {
        return;
      }
      setViewMenuOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setViewMenuOpen(false);
    };
    const onResize = () => setViewMenuOpen(false);
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    window.addEventListener("resize", onResize);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
      window.removeEventListener("resize", onResize);
    };
  }, [viewMenuOpen]);

  const toggleViewMenu = () => {
    if (viewMenuOpen) {
      setViewMenuOpen(false);
      return;
    }
    const rect = viewBtnRef.current?.getBoundingClientRect();
    if (rect) {
      const top = Math.min(rect.bottom + 5, window.innerHeight - 250);
      const left = Math.min(Math.max(8, rect.left), window.innerWidth - 252);
      setViewMenuPos({ top, left });
    } else {
      setViewMenuPos({ top: 120, left: 16 });
    }
    setViewMenuOpen(true);
  };

  const pinnedSet = useMemo(() => new Set(pinnedIds), [pinnedIds]);
  const collapsedSet = useMemo(
    () => new Set(viewPrefs.collapsedProjects),
    [viewPrefs.collapsedProjects],
  );
  const normalizedQuery = searchQuery.trim().toLowerCase();

  const filteredMetas = useMemo(() => {
    if (!normalizedQuery) return sessionMetas;
    return sessionMetas.filter((m) => {
      const title = (m.title || m.id).toLowerCase();
      const folder = shortProjectName(m.cwd).toLowerCase();
      return title.includes(normalizedQuery) || folder.includes(normalizedQuery);
    });
  }, [sessionMetas, normalizedQuery]);

  const pinnedSessions = useMemo(
    () =>
      sortSessions(
        filteredMetas.filter((m) => pinnedSet.has(m.id)),
        viewPrefs.sortBy,
      ),
    [filteredMetas, pinnedSet, viewPrefs.sortBy],
  );

  const regularSessions = useMemo(
    () =>
      sortSessions(
        filteredMetas.filter((m) => !pinnedSet.has(m.id)),
        viewPrefs.sortBy,
      ),
    [filteredMetas, pinnedSet, viewPrefs.sortBy],
  );

  const projectGroups = useMemo<ProjectGroup[]>(() => {
    const map = new Map<string, ProjectGroup>();
    for (const meta of regularSessions) {
      const key = normalizeProjectKey(meta.cwd || "unknown");
      let grp = map.get(key);
      if (!grp) {
        grp = {
          key,
          cwd: meta.cwd,
          sessions: [],
          isSavedOnly: false,
          latestUpdatedMs: 0,
          latestCreatedMs: 0,
        };
        map.set(key, grp);
      }
      grp.sessions.push(meta);
      if (meta.updatedAtMs > grp.latestUpdatedMs) grp.latestUpdatedMs = meta.updatedAtMs;
      if (meta.createdAtMs > grp.latestCreatedMs) grp.latestCreatedMs = meta.createdAtMs;
    }
    if (!normalizedQuery) {
      for (const saved of savedProjects) {
        const key = normalizeProjectKey(saved);
        if (!key || map.has(key)) continue;
        map.set(key, {
          key,
          cwd: saved,
          sessions: [],
          isSavedOnly: true,
          latestUpdatedMs: 0,
          latestCreatedMs: 0,
        });
      }
    }
    const groups = Array.from(map.values());
    groups.sort((a, b) => {
      if (a.isSavedOnly !== b.isSavedOnly) return a.isSavedOnly ? 1 : -1;
      if (viewPrefs.sortBy === "created") return b.latestCreatedMs - a.latestCreatedMs;
      if (viewPrefs.sortBy === "title") {
        return shortProjectName(a.cwd).localeCompare(shortProjectName(b.cwd), undefined, {
          sensitivity: "base",
        });
      }
      return b.latestUpdatedMs - a.latestUpdatedMs;
    });
    return groups;
  }, [regularSessions, savedProjects, viewPrefs.sortBy, normalizedQuery]);

  const dateGroups = useMemo(() => {
    const order: Array<"Today" | "Yesterday" | "Last 7 days" | "Older"> = [
      "Today",
      "Yesterday",
      "Last 7 days",
      "Older",
    ];
    const map = new Map<string, NativeSessionMeta[]>();
    for (const label of order) map.set(label, []);
    for (const meta of regularSessions) {
      const bucket = dateBucket(
        viewPrefs.sortBy === "created" ? meta.createdAtMs : meta.updatedAtMs,
      );
      map.get(bucket)?.push(meta);
    }
    return order
      .map((label) => ({ label, sessions: map.get(label) ?? [] }))
      .filter((g) => g.sessions.length > 0);
  }, [regularSessions, viewPrefs.sortBy]);

  const toggleProjectCollapsed = (key: string) => {
    const next = new Set(viewPrefs.collapsedProjects);
    if (next.has(key)) next.delete(key);
    else next.add(key);
    onChangeViewPrefs({ ...viewPrefs, collapsedProjects: Array.from(next) });
  };

  const renderSessionRow = (meta: NativeSessionMeta, indented = false) => {
    const isActive = meta.id === activeSessionId;
    const isPinned = pinnedSet.has(meta.id);
    const age = formatRelativeAge(meta.updatedAtMs);
    return (
      <div
        key={meta.id}
        className={`${styles.sessionItem} ${indented ? styles.sessionItemIndented : ""} ${
          isActive ? styles.sessionItemActive : ""
        }`}
        data-native-session-row={meta.id}
        onClick={() => onSelectSession(meta.id)}
        role="button"
        tabIndex={0}
        title={meta.title || meta.id}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            onSelectSession(meta.id);
          }
        }}
      >
        <div className={styles.sessionRowMain}>
          <span className={styles.sessionTitle}>{meta.title || meta.id}</span>
          <span className={styles.sessionRightSlot}>
            {age && <span className={styles.sessionAge}>{age}</span>}
            <span className={styles.sessionActions}>
              <button
                type="button"
                className={`${styles.rowActionBtn} ${isPinned ? styles.sessionPinActive : ""}`}
                title={isPinned ? "Unpin conversation" : "Pin conversation"}
                onClick={(e) => {
                  e.stopPropagation();
                  onTogglePin(meta.id);
                }}
              >
                {isPinned ? "★" : "☆"}
              </button>
              <button
                type="button"
                className={styles.rowActionBtn}
                title="Fork conversation"
                onClick={(e) => {
                  e.stopPropagation();
                  onForkSession(meta.id);
                }}
              >
                ⑂
              </button>
              <button
                type="button"
                className={styles.rowActionBtn}
                title="Delete conversation"
                onClick={(e) => {
                  e.stopPropagation();
                  onDeleteSession(meta.id);
                }}
              >
                ×
              </button>
            </span>
          </span>
        </div>
        {viewPrefs.showSubtitle && (
          <span className={styles.sessionSubtitle}>{shortProjectName(meta.cwd)}</span>
        )}
      </div>
    );
  };

  const hasActiveFilter = normalizedQuery.length > 0;

  return (
    <aside className={styles.sidebar}>
      <div className={styles.sidebarTop}>
        <button
          type="button"
          className={styles.newConvBtn}
          data-native-new-session=""
          onClick={onCreateSession}
        >
          + New conversation
        </button>
      </div>

      <div className={styles.sidebarHeader}>
        <span className={styles.sidebarTitle}>
          {pinnedSessions.length > 0 ? "PINNED" : "CONVERSATIONS"}
        </span>
        <div className={styles.sidebarHeaderTools}>
          <button type="button" className={styles.miniBtn} onClick={onSync}>
            SYNC
          </button>
          <div className={styles.popoverWrap}>
            <button
              ref={viewBtnRef}
              type="button"
              className={`${styles.sidebarIconBtn} ${
                viewMenuOpen || hasActiveFilter ? styles.sidebarIconBtnActive : ""
              }`}
              data-native-view-options-trigger=""
              aria-label="Conversation view options"
              aria-expanded={viewMenuOpen}
              title="Group, sort & filter conversations"
              onClick={toggleViewMenu}
            >
              <svg
                width="13"
                height="13"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <line x1="4" y1="6" x2="20" y2="6" />
                <line x1="4" y1="12" x2="20" y2="12" />
                <line x1="4" y1="18" x2="20" y2="18" />
                <circle cx="9" cy="6" r="2" />
                <circle cx="15" cy="12" r="2" />
                <circle cx="10" cy="18" r="2" />
              </svg>
            </button>
            {viewMenuOpen &&
              viewMenuPos &&
              createPortal(
                <div
                  ref={viewPopupRef}
                  className={styles.viewMenu}
                  data-native-view-options-menu=""
                  role="dialog"
                  aria-label="Conversation view options"
                  style={{ top: `${viewMenuPos.top}px`, left: `${viewMenuPos.left}px` }}
                >
                  <div className={styles.viewSearchRow}>
                    <input
                      type="text"
                      className={styles.viewSearchInput}
                      placeholder="Filter conversations…"
                      value={searchQuery}
                      onChange={(e) => setSearchQuery(e.target.value)}
                    />
                    {searchQuery && (
                      <button
                        type="button"
                        className={styles.miniBtn}
                        aria-label="Clear filter"
                        onClick={() => setSearchQuery("")}
                      >
                        ×
                      </button>
                    )}
                  </div>

                  <div className={styles.viewMenuSection}>
                    <span className={styles.viewMenuLabel}>Group by</span>
                    <div className={styles.viewSegRow}>
                      {(["project", "date", "none"] as SidebarGroupBy[]).map((mode) => (
                        <button
                          key={mode}
                          type="button"
                          className={`${styles.viewSegBtn} ${
                            viewPrefs.groupBy === mode ? styles.viewSegBtnActive : ""
                          }`}
                          onClick={() => onChangeViewPrefs({ ...viewPrefs, groupBy: mode })}
                        >
                          {mode === "project" ? "Project" : mode === "date" ? "Date" : "None"}
                        </button>
                      ))}
                    </div>
                  </div>

                  <div className={styles.viewMenuSection}>
                    <span className={styles.viewMenuLabel}>Sort by</span>
                    <div className={styles.viewSegRow}>
                      {(["updated", "created", "title"] as SidebarSortBy[]).map((mode) => (
                        <button
                          key={mode}
                          type="button"
                          className={`${styles.viewSegBtn} ${
                            viewPrefs.sortBy === mode ? styles.viewSegBtnActive : ""
                          }`}
                          onClick={() => onChangeViewPrefs({ ...viewPrefs, sortBy: mode })}
                        >
                          {mode === "updated" ? "Updated" : mode === "created" ? "Created" : "Title"}
                        </button>
                      ))}
                    </div>
                  </div>

                  <button
                    type="button"
                    className={styles.viewToggleRow}
                    onClick={() =>
                      onChangeViewPrefs({ ...viewPrefs, showSubtitle: !viewPrefs.showSubtitle })
                    }
                  >
                    <span>Folder subtitle</span>
                    <strong>{viewPrefs.showSubtitle ? "ON" : "OFF"}</strong>
                  </button>
                </div>,
                document.body,
              )}
          </div>
        </div>
      </div>

      <div className={styles.sessionList}>
        {pinnedSessions.length > 0 && (
          <div className={styles.pinnedSection}>
            {pinnedSessions.map((meta) => renderSessionRow(meta, false))}
          </div>
        )}

        {viewPrefs.groupBy === "project" && (
          <>
            <div className={styles.projectsHeader}>
              <button
                type="button"
                className={styles.projectsToggle}
                onClick={() => setProjectsSectionOpen((v) => !v)}
              >
                <span>Projects</span>
                <span className={styles.projectsChevron}>
                  {projectsSectionOpen ? "▾" : "▸"}
                </span>
              </button>
              <button
                type="button"
                className={styles.sidebarIconBtn}
                aria-label="Add Project Folder"
                title="Add Project Folder"
                onClick={onAddProject}
              >
                <svg
                  width="13"
                  height="13"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  aria-hidden="true"
                >
                  <path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z" />
                  <line x1="12" y1="11" x2="12" y2="17" />
                  <line x1="9" y1="14" x2="15" y2="14" />
                </svg>
              </button>
            </div>

            {projectsSectionOpen &&
              (projectGroups.length === 0 ? (
                <div className={styles.sidebarEmpty}>
                  {hasActiveFilter ? "No matching conversations." : "No conversations yet."}
                </div>
              ) : (
                projectGroups.map((group) => {
                  const isCollapsed = collapsedSet.has(group.key);
                  const isExpanded = Boolean(expandedProjects[group.key]);
                  const visibleCount = isExpanded
                    ? group.sessions.length
                    : DEFAULT_VISIBLE_PER_PROJECT;
                  const shown = group.sessions.slice(0, visibleCount);
                  const hiddenCount = group.sessions.length - shown.length;
                  return (
                    <div key={group.key} className={styles.projectGroup}>
                      <div className={styles.projectHeaderRow}>
                        <button
                          type="button"
                          className={styles.projectHeaderBtn}
                          title={group.cwd}
                          onClick={() => toggleProjectCollapsed(group.key)}
                        >
                          <svg
                            width="12"
                            height="12"
                            viewBox="0 0 24 24"
                            fill="none"
                            stroke="currentColor"
                            strokeWidth="1.9"
                            strokeLinecap="round"
                            strokeLinejoin="round"
                            className={styles.projectFolderIcon}
                            aria-hidden="true"
                          >
                            <path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z" />
                          </svg>
                          <span className={styles.projectName}>
                            {shortProjectName(group.cwd)}
                          </span>
                          {isCollapsed && group.sessions.length > 0 && (
                            <span className={styles.projectCount}>{group.sessions.length}</span>
                          )}
                        </button>
                        <div className={styles.projectHeaderActions}>
                          <button
                            type="button"
                            className={styles.rowActionBtn}
                            title={`New conversation in ${shortProjectName(group.cwd)}`}
                            onClick={() => onCreateSessionInProject(group.cwd)}
                          >
                            +
                          </button>
                          {group.isSavedOnly && (
                            <button
                              type="button"
                              className={styles.rowActionBtn}
                              title={`Remove ${shortProjectName(group.cwd)} from list`}
                              onClick={() => onRemoveProject(group.cwd)}
                            >
                              ×
                            </button>
                          )}
                        </div>
                      </div>
                      {!isCollapsed && (
                        <div className={styles.projectSessions}>
                          {shown.length === 0 ? (
                            <span className={styles.projectEmptyHint}>No conversations</span>
                          ) : (
                            shown.map((meta) => renderSessionRow(meta, true))
                          )}
                          {group.sessions.length > DEFAULT_VISIBLE_PER_PROJECT && (
                            <button
                              type="button"
                              className={styles.showMoreBtn}
                              onClick={() =>
                                setExpandedProjects((prev) => ({
                                  ...prev,
                                  [group.key]: !prev[group.key],
                                }))
                              }
                            >
                              {isExpanded ? "Show less" : `Show more (${hiddenCount})`}
                            </button>
                          )}
                        </div>
                      )}
                    </div>
                  );
                })
              ))}
          </>
        )}

        {viewPrefs.groupBy === "date" &&
          (dateGroups.length === 0 ? (
            <div className={styles.sidebarEmpty}>
              {hasActiveFilter ? "No matching conversations." : "No conversations yet."}
            </div>
          ) : (
            dateGroups.map((bucket) => (
              <div key={bucket.label} className={styles.projectGroup}>
                <div className={styles.dateGroupLabel}>{bucket.label}</div>
                {bucket.sessions.map((meta) => renderSessionRow(meta, false))}
              </div>
            ))
          ))}

        {viewPrefs.groupBy === "none" &&
          (regularSessions.length === 0 ? (
            <div className={styles.sidebarEmpty}>
              {hasActiveFilter ? "No matching conversations." : "No conversations yet."}
            </div>
          ) : (
            regularSessions.map((meta) => renderSessionRow(meta, false))
          ))}
      </div>

      {hasActiveSession && subagentList.length > 0 && (
        <div className={styles.swarmSection}>
          <div className={styles.sidebarHeader}>
            <span className={styles.sidebarTitle}>AGENTS ({subagentList.length})</span>
            {subagentList.some((s) => s.status === "running" || s.status === "queued") && (
              <button
                type="button"
                className={styles.miniBtn}
                data-native-stop-all-subagents=""
                title="Stop all running and queued subagents (keeps root turn alive)"
                onClick={() => onStopSubagent()}
              >
                STOP ALL
              </button>
            )}
          </div>
          <button
            type="button"
            className={`${styles.agentRow} ${
              watchedAgentId === "root" ? styles.agentRowActive : ""
            }`}
            onClick={() => onWatchAgent("root")}
          >
            <span className={`${styles.agentDot} ${styles.agentDotOk}`} aria-hidden="true" />
            <span className={styles.agentName}>Root (Brain)</span>
            <span className={styles.agentBadge}>S0</span>
          </button>
          {subagentList.map((sub) => {
            const dotTone =
              sub.status === "running"
                ? styles.agentDotRunning
                : sub.status === "queued"
                  ? styles.agentDotQueued
                  : styles.agentDotDone;
            const badgeTone =
              sub.status === "running"
                ? styles.agentBadgeRunning
                : sub.status === "queued"
                  ? styles.agentBadgeQueued
                  : "";
            const canStop = sub.status === "running" || sub.status === "queued";
            return (
              <div
                key={sub.agentId}
                className={`${styles.agentRow} ${
                  watchedAgentId === sub.agentId ? styles.agentRowActive : ""
                }`}
                role="button"
                tabIndex={0}
                onClick={() => onWatchAgent(sub.agentId)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    onWatchAgent(sub.agentId);
                  }
                }}
              >
                <span className={`${styles.agentDot} ${dotTone}`} aria-hidden="true" />
                <span className={styles.agentName}>{sub.name}</span>
                <span className={`${styles.agentBadge} ${badgeTone}`}>
                  {sub.slotId !== null
                    ? `${sub.seatAlias ? sub.seatAlias[0] : "S"}${sub.slotId}`
                    : sub.status === "queued" && sub.queuePosition
                      ? `Q#${sub.queuePosition}`
                      : sub.status.toUpperCase()}
                </span>
                {canStop && (
                  <button
                    type="button"
                    className={styles.stopAgentBtn}
                    data-native-stop-subagent={sub.agentId}
                    title={`Stop ${sub.name} and release its slot`}
                    onClick={(e) => {
                      e.stopPropagation();
                      onStopSubagent(sub.agentId);
                    }}
                  >
                    ■
                  </button>
                )}
              </div>
            );
          })}
        </div>
      )}
    </aside>
  );
});

export default HarnessSidebar;
