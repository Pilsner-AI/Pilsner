import { useWorkspaceEngine } from "@/runtime/workspace-engine";
import { RustSidebarProjection } from "./rust-sidebar-projection";
import { resolveUngroupedSortForHosts } from "./sidebar-sort";
import { getStatusBucketLabel } from "@/hooks/sidebar-status-view-model";
import type { SidebarStateBucket } from "@/hooks/sidebar-workspaces-view-model";
import { useTranslation } from "react-i18next";
import React, {
  createContext,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useSyncExternalStore,
  type ReactNode,
} from "react";
import {
  useSidebarWorkspacesList,
  type SidebarProjectEntry,
  type SidebarWorkspaceEntry,
  type SidebarWorkspacesListResult,
} from "@/hooks/use-sidebar-workspaces-list";
import { useSidebarWorkspaceEntries } from "@/hooks/use-sidebar-workspace-entries";
import { usePinnedSidebarKeys, type PinnedSidebarGroups } from "@/hooks/use-sidebar-pins";
import { useSidebarCollapsedSectionsStore } from "@/stores/sidebar-collapsed-sections-store";
import {
  hasActiveSidebarLabelFilter,
  useSidebarViewStore,
  type SidebarGroupMode,
} from "@/stores/sidebar-view-store";
import { useSidebarOrderStore } from "@/stores/sidebar-order-store";
import type { SidebarShortcutModel } from "@/utils/sidebar-shortcuts";
import {
  buildSidebarShortcutModel,
  buildSidebarStructuralProjection,
  buildSidebarWorkspaceGroups,
} from "./sidebar-projection";
import type { SidebarProjectIconTarget } from "@/utils/sidebar-project-row-model";
import { filterWorkspacesByLabels, type SidebarWorkspaceGroup } from "./sidebar-labels";
import { filterWorkspacesByProjects, resolveActiveProjectFilters } from "./sidebar-project-filter";
import {
  hasAuthoritativeWorkspaceLabelCatalog,
  useWorkspaceLabelProjection,
} from "@/workspace-labels";

const EMPTY_PROJECT_STATUS: ReadonlyMap<string, SidebarStateBucket> = new Map();
const EMPTY_GROUPS: SidebarWorkspaceGroup[] = [];
const EMPTY_WORKSPACE_ENTRIES: ReadonlyMap<string, SidebarWorkspaceEntry> = new Map();
// Status and flat modes can transfer only moves; project activity still uses a full snapshot.
const MAX_RUST_PROJECT_ROWS = 2048;
const MAX_RUST_ORDERED_ROWS = 5000;
const useIsomorphicLayoutEffect = typeof document !== "undefined" ? useLayoutEffect : useEffect;

export interface SidebarEntriesStore {
  getSnapshot: () => ReadonlyMap<string, SidebarWorkspaceEntry>;
  getEntry: (workspaceKey: string) => SidebarWorkspaceEntry | undefined;
  getProjectStatus?: (projectKey: string) => SidebarStateBucket | undefined;
  subscribeKeys: (keys: readonly string[], listener: () => void) => () => void;
  subscribeAll: (listener: () => void) => () => void;
}

class SidebarEntriesStoreController implements SidebarEntriesStore {
  private snapshot: ReadonlyMap<string, SidebarWorkspaceEntry>;
  private projectStatus = EMPTY_PROJECT_STATUS;
  private readonly allListeners = new Set<() => void>();
  private readonly keyListeners = new Map<string, Set<() => void>>();

  constructor(initialSnapshot: ReadonlyMap<string, SidebarWorkspaceEntry>) {
    this.snapshot = initialSnapshot;
  }

  getSnapshot = () => this.snapshot;

  getEntry = (workspaceKey: string) => this.snapshot.get(workspaceKey);

  getProjectStatus = (projectKey: string) => this.projectStatus.get(projectKey);

  subscribeAll = (listener: () => void) => {
    this.allListeners.add(listener);
    return () => {
      this.allListeners.delete(listener);
    };
  };

  subscribeKeys = (keys: readonly string[], listener: () => void) => {
    for (const key of keys) {
      let listeners = this.keyListeners.get(key);
      if (!listeners) {
        listeners = new Set();
        this.keyListeners.set(key, listeners);
      }
      listeners.add(listener);
    }
    return () => {
      for (const key of keys) {
        const listeners = this.keyListeners.get(key);
        if (!listeners) continue;
        listeners.delete(listener);
        if (listeners.size === 0) {
          this.keyListeners.delete(key);
        }
      }
    };
  };

  publish(
    nextSnapshot: ReadonlyMap<string, SidebarWorkspaceEntry>,
    projectStatus: ReadonlyMap<string, SidebarStateBucket>
  ): void {
    const prevSnapshot = this.snapshot;
    if (prevSnapshot === nextSnapshot && this.projectStatus === projectStatus)
      return;
    this.snapshot = nextSnapshot;
    this.projectStatus = projectStatus;

    for (const listener of this.allListeners) {
      listener();
    }

    if (this.keyListeners.size === 0) return;
    const notified = new Set<() => void>();
    for (const [key, listeners] of this.keyListeners) {
      if (prevSnapshot.get(key) === nextSnapshot.get(key)) continue;
      for (const listener of listeners) {
        if (!notified.has(listener)) {
          notified.add(listener);
          listener();
        }
      }
    }
  }
}

function areStringSetsEqual(left: ReadonlySet<string>, right: ReadonlySet<string>): boolean {
  if (left.size !== right.size) return false;
  for (const key of left) {
    if (!right.has(key)) return false;
  }
  return true;
}

export interface SidebarDisplayModel {
  /**
   * Every project the sidebar could show, before any filter narrows it.
   *
   * `projects` is the FILTERED list. A surface that offers a filter picker must read this one, or
   * narrowing the filter deletes the rows that would undo it.
   */
  allProjects: SidebarProjectEntry[];
  /** The project filter as it is actually being applied — see `resolveActiveProjectFilters`. */
  resolvedProjectFilters: readonly string[];
  workspaceSortSupported: boolean;
}

export interface SidebarListModel extends SidebarWorkspacesListResult {
  entriesStore: SidebarEntriesStore;
  workspaceEntriesByKey: ReadonlyMap<string, SidebarWorkspaceEntry>;
  allProjects: SidebarProjectEntry[];
  resolvedProjectFilters: readonly string[];
  hasProjectsBeforeFilter: boolean;
  groupMode: SidebarGroupMode;
  workspaceGroups: SidebarWorkspaceGroup[];
  projectIconTargets: SidebarProjectIconTarget[];
  pinnedGroups: PinnedSidebarGroups;
  collapsedProjectKeys: ReadonlySet<string>;
  toggleProjectCollapsed: (projectViewKey: string) => void;
  shortcutModel: SidebarShortcutModel;
}

interface SidebarModel {
  shortcutModel: SidebarShortcutModel;
}

const SidebarModelContext = createContext<SidebarModel | null>(null);
const SidebarDisplayModelContext = createContext<SidebarDisplayModel | null>(null);
const SidebarListModelContext = createContext<SidebarListModel | null>(null);

export function SidebarModelProvider({
  active,
  keyboardNavigationActive = false,
  children,
}: {
  active?: boolean;
  keyboardNavigationActive?: boolean;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const modelActive = active !== false || keyboardNavigationActive;
  const list = useSidebarWorkspacesList({ enabled: modelActive });
  const showBackground = useSidebarViewStore((state) => state.showBackground);
  const groupMode = useSidebarViewStore((state) => state.groupMode);
  const workspaceSort = useSidebarViewStore((state) => state.workspaceSort);
  const labelFilter = useSidebarViewStore((state) => state.labelFilter);
  const projectFilters = useSidebarViewStore((state) => state.projectFilters);
  const reconcileLabelFilter = useSidebarViewStore((state) => state.reconcileLabelFilter);
  const { hosts: labelHosts } = useWorkspaceLabelProjection();
  const collapsedProjectKeys = useSidebarCollapsedSectionsStore(
    (state) => state.collapsedProjectKeys,
  );
  const collapsedWorkspaceGroupKeys = useSidebarCollapsedSectionsStore(
    (state) => state.collapsedWorkspaceGroupKeys,
  );
  const pinnedCollapsed = useSidebarCollapsedSectionsStore((state) => state.collapsedPinned);
  const workspacesCollapsed = useSidebarCollapsedSectionsStore(
    (state) => state.collapsedWorkspaces,
  );
  const pinnedWorkspaceOrder = useSidebarOrderStore((state) => state.pinnedWorkspaceOrder);
  const toggleProjectCollapsed = useSidebarCollapsedSectionsStore(
    (state) => state.toggleProjectCollapsed,
  );
  const availableLabelNames = useMemo(
    () => labelHosts.flatMap((host) => host.labels.map((label) => label.name)),
    [labelHosts],
  );
  const hasAuthoritativeLabelCatalog = hasAuthoritativeWorkspaceLabelCatalog(labelHosts);
  useEffect(() => {
    if (!hasAuthoritativeLabelCatalog) return;
    reconcileLabelFilter(availableLabelNames);
  }, [availableLabelNames, hasAuthoritativeLabelCatalog, reconcileLabelFilter]);
  const hasActiveLabelFilter = hasActiveSidebarLabelFilter(labelFilter);
  const resolvedProjectFilters = useMemo(
    () =>
      resolveActiveProjectFilters(
        projectFilters,
        new Set(list.projects.map((project) => project.viewKey)),
      ),
    [projectFilters, list.projects],
  );
  const hasActiveProjectFilter = resolvedProjectFilters.length > 0;
  // The project filter is deliberately absent from this gate. It reads `projectViewKey`, which
  // lives on the project and the placement, so it can narrow the project list without hydrating
  // anything; the label filter reads `labels`, which only exists on an entry. Hydration opens a
  // live session-store subscription over every workspace on every visible host, so widening this
  // for a filter that does not need it costs a retained-but-inactive sidebar real work.
  // Hardware keyboard navigation needs the same filtered targets while the sidebar is hidden.
  const needsWorkspaceEntries = groupMode !== "project" || hasActiveLabelFilter;
  const workspaceEntriesByKey = useSidebarWorkspaceEntries(
    list.workspacePlacements,
    modelActive || needsWorkspaceEntries,
  );
  const allPinnedKeys = usePinnedSidebarKeys(list.projects, {
    enabled: modelActive,
  });
  const engine = useWorkspaceEngine();
  const rust = useMemo(
    () => (engine ? new RustSidebarProjection(engine) : undefined),
    [engine]
  );
  useEffect(() => () => rust?.dispose(), [rust]);
  const rustProjection = useMemo(
    () =>
      workspaceEntriesByKey.size <=
      (groupMode === "project" ? MAX_RUST_PROJECT_ROWS : MAX_RUST_ORDERED_ROWS)
        ? rust?.project({
          entries: workspaceEntriesByKey,
          projectNames: list.projectNamesByViewKey,
          mode: groupMode,
          sort: resolveUngroupedSortForHosts(
            workspaceSort,
            list.workspaceSortSupported
          ),
          showBackground,
          projects: resolvedProjectFilters,
          labels: labelFilter.labels,
          pinned: allPinnedKeys.pinnedWorkspaceKeys,
        })
        : undefined,
    [
      rust,
      workspaceEntriesByKey,
      list.projectNamesByViewKey,
      groupMode,
      workspaceSort,
      list.workspaceSortSupported,
      showBackground,
      resolvedProjectFilters,
      labelFilter,
      allPinnedKeys,
    ]
  );
  const filteredWorkspaceEntriesByKey = useMemo(() => {
    if (rustProjection) {
      if (rustProjection.visible.length === workspaceEntriesByKey.size) return workspaceEntriesByKey;
      return new Map(
        rustProjection.visible.map((key) => [
          key,
          workspaceEntriesByKey.get(key)!,
        ])
      );
    }
    const byProject = filterWorkspacesByProjects({
      workspaces: [...workspaceEntriesByKey.values()],
      projectFilters: resolvedProjectFilters,
    });
    const filtered = filterWorkspacesByLabels({
      workspaces: byProject.filter(
        (workspace) => showBackground || !workspace.background
      ),
      ...labelFilter,
    });
    return new Map(
      filtered.map((workspace) => [workspace.workspaceKey, workspace])
    );
  }, [
    rustProjection,
    showBackground,
    labelFilter,
    resolvedProjectFilters,
    workspaceEntriesByKey,
  ]);
  const visibleWorkspaceKeysRef = useRef<Set<string>>(new Set());
  const visibleWorkspaceKeys = useMemo(() => {
    const next = new Set(filteredWorkspaceEntriesByKey.keys());
    if (areStringSetsEqual(visibleWorkspaceKeysRef.current, next)) {
      return visibleWorkspaceKeysRef.current;
    }
    visibleWorkspaceKeysRef.current = next;
    return next;
  }, [filteredWorkspaceEntriesByKey]);
  // The two filters prune differently on purpose. The project filter is a membership test on the
  // project itself, so a project you filtered TO survives even with no workspaces — it still owns
  // a header row you can create your first workspace under. The label filter can only ask about
  // workspaces, so a project it empties has nothing left to show.
  const filteredProjects = useMemo(() => {
    let projects = list.projects;
    if (hasActiveProjectFilter) {
      const included = new Set(resolvedProjectFilters);
      projects = projects.filter((project) => included.has(project.viewKey));
    }
    if (hasActiveLabelFilter || !showBackground) {
      projects = projects.flatMap((project) => {
        const workspaces = project.workspaces.filter((workspace) =>
          visibleWorkspaceKeys.has(workspace.workspaceKey),
        );
        return workspaces.length > 0 || (!hasActiveLabelFilter && project.workspaces.length === 0)
          ? [workspaces.length === project.workspaces.length ? project : { ...project, workspaces }]
          : [];
      });
    }
    return projects;
  }, [
    showBackground,
    hasActiveLabelFilter,
    hasActiveProjectFilter,
    resolvedProjectFilters,
    list.projects,
    visibleWorkspaceKeys,
  ]);
  const pinnedKeys = useMemo(() => {
    if (
      filteredProjects === list.projects ||
      !allPinnedKeys.pinnedWorkspaceKeys.length
    ) {
      return allPinnedKeys;
    }
    const keys = new Set(
      filteredProjects.flatMap((p) => p.workspaces.map((w) => w.workspaceKey))
    );
    const visible = allPinnedKeys.pinnedWorkspaceKeys.filter((key) =>
      keys.has(key)
    );
    return visible.length === allPinnedKeys.pinnedWorkspaceKeys.length
      ? allPinnedKeys
      : {
          pinnedWorkspaceKeys: visible,
          pinnedAtByKey: allPinnedKeys.pinnedAtByKey,
        };
  }, [allPinnedKeys, filteredProjects, list.projects]);
  const structuralProjection = useMemo(
    () =>
      buildSidebarStructuralProjection({
        projects: filteredProjects,
        pinnedKeys,
        pinnedWorkspaceOrder,
      }),
    [filteredProjects, pinnedKeys, pinnedWorkspaceOrder],
  );
  // Project mode renders rows from structural placements and reads entries per block/row, so
  // status updates must not rebuild workspaceGroups or shortcutModel in project mode.
  const dynamicEntriesByKey =
    groupMode === "project" ? EMPTY_WORKSPACE_ENTRIES : filteredWorkspaceEntriesByKey;
  const workspaceGroups = useMemo<SidebarWorkspaceGroup[]>(() => {
    if (groupMode === "project") return EMPTY_GROUPS;
    if (rustProjection) {
      return rustProjection.groups.map(({ status, keys }) => ({
        key: status ?? "all",
        label: status ? getStatusBucketLabel(status, t) : "",
        rows: keys.map((key) => dynamicEntriesByKey.get(key)!),
        leading: status ? { kind: "status", bucket: status } : null,
      }));
    }
    return buildSidebarWorkspaceGroups({
      groupMode,
      pinnedKeys,
      workspaceEntriesByKey: dynamicEntriesByKey,
      projectNamesByViewKey: list.projectNamesByViewKey,
      workspaceSort,
      workspaceSortSupported: list.workspaceSortSupported,
      t,
    });
  }, [
    dynamicEntriesByKey,
    groupMode,
    list.projectNamesByViewKey,
    list.workspaceSortSupported,
    pinnedKeys,
    rustProjection,
    t,
    workspaceSort,
  ]);
  const shortcutModel = useMemo(
    () =>
      buildSidebarShortcutModel({
        groupMode,
        pinnedGroups: structuralProjection.pinnedGroups,
        workspaceGroups,
        pinnedCollapsed,
        workspacesCollapsed,
        collapsedProjectKeys,
        collapsedWorkspaceGroupKeys,
      }),
    [
      collapsedProjectKeys,
      collapsedWorkspaceGroupKeys,
      groupMode,
      pinnedCollapsed,
      structuralProjection.pinnedGroups,
      workspaceGroups,
      workspacesCollapsed,
    ],
  );
  const entriesStoreRef = useRef<SidebarEntriesStoreController | null>(null);
  if (!entriesStoreRef.current) {
    entriesStoreRef.current = new SidebarEntriesStoreController(filteredWorkspaceEntriesByKey);
  }
  const entriesStore = entriesStoreRef.current;
  const projectStatus = useMemo(
    () =>
      rustProjection?.projectStatus.length
        ? new Map(rustProjection.projectStatus)
        : EMPTY_PROJECT_STATUS,
    [rustProjection]
  );
  useIsomorphicLayoutEffect(() => {
    entriesStore.publish(filteredWorkspaceEntriesByKey, projectStatus);
  }, [entriesStore, filteredWorkspaceEntriesByKey, projectStatus]);

  const displayValue = useMemo<SidebarDisplayModel>(
    () => ({
      allProjects: list.projects,
      resolvedProjectFilters,
      workspaceSortSupported: list.workspaceSortSupported,
    }),
    [list.projects, list.workspaceSortSupported, resolvedProjectFilters],
  );
  const listValue = useMemo<SidebarListModel>(
    () => ({
      ...list,
      entriesStore,
      workspaceEntriesByKey: dynamicEntriesByKey,
      projects: filteredProjects,
      allProjects: list.projects,
      resolvedProjectFilters,
      hasProjectsBeforeFilter: list.projects.length > 0,
      groupMode,
      workspaceGroups,
      projectIconTargets: structuralProjection.projectIconTargets,
      pinnedGroups: structuralProjection.pinnedGroups,
      collapsedProjectKeys,
      toggleProjectCollapsed,
      shortcutModel,
    }),
    [
      collapsedProjectKeys,
      dynamicEntriesByKey,
      entriesStore,
      filteredProjects,
      groupMode,
      list,
      resolvedProjectFilters,
      shortcutModel,
      structuralProjection,
      toggleProjectCollapsed,
      workspaceGroups,
    ],
  );
  const value = useMemo<SidebarModel>(
    () => ({
      shortcutModel,
    }),
    [shortcutModel],
  );

  return (
    <SidebarModelContext.Provider value={value}>
      <SidebarDisplayModelContext.Provider value={displayValue}>
        <SidebarListModelContext.Provider value={listValue}>
          {children}
        </SidebarListModelContext.Provider>
      </SidebarDisplayModelContext.Provider>
    </SidebarModelContext.Provider>
  );
}

export function useSidebarModel(): SidebarModel {
  const model = useContext(SidebarModelContext);
  if (!model) throw new Error("SidebarModelProvider is required");
  return model;
}

export function useSidebarDisplayModel(): SidebarDisplayModel {
  const model = useContext(SidebarDisplayModelContext);
  if (!model) throw new Error("SidebarModelProvider is required");
  return model;
}

export function useSidebarListModel(): SidebarListModel {
  const model = useContext(SidebarListModelContext);
  if (!model) throw new Error("SidebarModelProvider is required");
  return model;
}

export function useSidebarEntriesMap(
  entriesStore: SidebarEntriesStore,
): ReadonlyMap<string, SidebarWorkspaceEntry> {
  return useSyncExternalStore(
    entriesStore.subscribeAll,
    entriesStore.getSnapshot,
    entriesStore.getSnapshot,
  );
}
