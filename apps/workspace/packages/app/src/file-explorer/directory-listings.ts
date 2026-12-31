import type { AgentFileExplorerState, ExplorerDirectory } from "@/stores/session-store";

export const DIRECTORY_LISTING_INVALIDATED = Symbol("directory-listing-invalidated");
export type DirectoryListingResult =
  | ExplorerDirectory
  | null
  | typeof DIRECTORY_LISTING_INVALIDATED;

type UpdateExplorerState = (
  update: (state: AgentFileExplorerState) => AgentFileExplorerState,
) => AgentFileExplorerState | null;

export type DirectoryListingOptions = {
  recordHistory?: boolean;
  setCurrentPath?: boolean;
  refresh?: { generation: number | undefined; onFailure: (message: string) => void };
};

export type DirectoryRefresh = {
  generation: number | undefined;
  finish: (missing: ReadonlySet<string>, error: string | null) => boolean;
};

export function belongsToMissingDirectory(path: string, missing: ReadonlySet<string>): boolean {
  let ancestor = path;
  while (ancestor !== ".") {
    if (missing.has(ancestor)) return true;
    const separator = ancestor.lastIndexOf("/");
    if (separator === -1) return false;
    ancestor = ancestor.slice(0, separator);
  }
  return false;
}

function pushHistory(history: string[], path: string): string[] {
  const normalizedHistory = history.length === 0 ? ["."] : history;
  return normalizedHistory.at(-1) === path ? normalizedHistory : [...normalizedHistory, path];
}

export async function loadExplorerDirectory({
  path,
  options,
  updateState,
  listDirectory,
  fallbackError,
}: {
  path: string;
  options?: DirectoryListingOptions;
  updateState: UpdateExplorerState;
  listDirectory: () => Promise<ExplorerDirectory>;
  fallbackError: string;
}): Promise<DirectoryListingResult> {
  const shouldSetCurrentPath = options?.setCurrentPath ?? true;
  const shouldRecordHistory = options?.recordHistory ?? shouldSetCurrentPath;
  const refresh = options?.refresh;
  const initial = updateState((state) => {
    if (refresh && refresh.generation !== state.listingGeneration) return state;
    return {
      ...state,
      isLoading: true,
      lastError: refresh ? state.lastError : null,
      pendingRequest: { path, mode: "list" },
      ...(shouldSetCurrentPath
        ? {
            currentPath: path,
            history: shouldRecordHistory ? pushHistory(state.history, path) : state.history,
            lastVisitedPath: path,
          }
        : {}),
    };
  });
  if (refresh && refresh.generation !== initial?.listingGeneration) {
    return DIRECTORY_LISTING_INVALIDATED;
  }
  if (!initial) return null;
  const generation = initial.listingGeneration;
  try {
    const directory = await listDirectory();
    let accepted = false;
    updateState((state) => {
      if (state.listingGeneration !== generation) return state;
      accepted = true;
      const directories = new Map(state.directories);
      directories.set(directory.path, directory);
      return {
        ...state,
        directories,
        isLoading: false,
        lastError: refresh ? state.lastError : null,
        pendingRequest: null,
      };
    });
    return accepted ? directory : DIRECTORY_LISTING_INVALIDATED;
  } catch (error) {
    let accepted = false;
    const message = error instanceof Error ? error.message : fallbackError;
    updateState((state) => {
      if (state.listingGeneration !== generation) {
        return state;
      }
      accepted = true;
      return {
        ...state,
        isLoading: false,
        lastError: refresh ? state.lastError : message,
        pendingRequest: null,
      };
    });
    if (accepted) refresh?.onFailure(message);
    return accepted ? null : DIRECTORY_LISTING_INVALIDATED;
  }
}

/** Refresh invalidates earlier replies as well as listings of collapsed folders. */
export function invalidateExplorerDirectoryListings(
  updateState: UpdateExplorerState,
  retainedPaths: readonly string[],
): DirectoryRefresh {
  const retained = new Set(retainedPaths);
  const generation = updateState((state) => ({
    ...state,
    listingGeneration: state.listingGeneration + 1,
    directories: new Map([...state.directories].filter(([path]) => retained.has(path))),
    isLoading: false,
    pendingRequest: null,
    lastError: null,
  }))?.listingGeneration;
  const finish: DirectoryRefresh["finish"] = (paths, error) => {
    let applied = false;
    updateState((state) => {
      if (state.listingGeneration !== generation) return state;
      applied = true;
      return {
        ...state,
        lastError: error,
        directories: new Map(
          [...state.directories].filter(([path]) => !belongsToMissingDirectory(path, paths)),
        ),
      };
    });
    return applied;
  };
  return { generation, finish };
}
