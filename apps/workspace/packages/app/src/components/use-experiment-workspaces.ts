import type { DaemonClient } from "@getpaseo/client";
import { useEffect, useState } from "react";

type WorkspaceOption = { id: string; name: string };

interface DirectoryPage {
  client: DaemonClient;
  epoch?: number;
  workspaces: WorkspaceOption[];
  cursors: string[];
  next?: string;
  loading: boolean;
  failed: boolean;
}

// Never render a previous connection's results while the next page is loading.
export function useExperimentWorkspaces(client: DaemonClient | null, epoch?: number) {
  const [page, setPage] = useState<DirectoryPage | null>(null);
  const current = page && page.client === client && page.epoch === epoch ? page : null;

  useEffect(() => {
    setPage(client ? { client, epoch, workspaces: [], cursors: [], loading: true, failed: false } : null);
  }, [client, epoch]);

  useEffect(() => {
    if (!current?.loading) return;
    let active = true;
    const cursor = current.next;
    void current.client.fetchWorkspaces({
      page: { limit: 100, ...(cursor ? { cursor } : {}) },
    }).then(({ entries, pageInfo }) => {
      if (!active) return;
      const next = pageInfo.hasMore ? pageInfo.nextCursor : undefined;
      if (pageInfo.hasMore && (!next || next === cursor || current.cursors.includes(next))) {
        throw new Error("Workspace page cursor did not advance");
      }
      const rows = new Map(current.workspaces.map((item) => [item.id, item]));
      for (const { id, name, archivingAt, background } of entries) {
        if (archivingAt || background) rows.delete(id);
        else rows.set(id, { id, name });
      }
      setPage({
        ...current, workspaces: [...rows.values()], loading: false,
        next: next ?? undefined, cursors: cursor ? [...current.cursors, cursor] : current.cursors,
      });
    }).catch(() => {
      if (active) setPage({ ...current, loading: false, failed: true });
    });
    return () => { active = false; };
  }, [current]);

  return {
    workspaces: current?.workspaces ?? [],
    loading: !!client && (!current || current.loading),
    failed: current?.failed ?? false,
    hasMore: !!current?.next,
    load: () => {
      if (current && !current.loading && (current.next || current.failed)) {
        setPage({ ...current, loading: true, failed: false });
      }
    },
  };
}
