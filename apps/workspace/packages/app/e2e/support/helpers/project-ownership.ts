interface OwnedResourceResult {
  project?: { projectId: string } | null;
  workspace?: { projectId: string } | null;
}

interface ProjectClient {
  addProject?: (...args: unknown[]) => Promise<OwnedResourceResult>;
  close(): Promise<void>;
  createPaseoWorktree?: (...args: unknown[]) => Promise<OwnedResourceResult>;
  createWorkspace?: (...args: unknown[]) => Promise<OwnedResourceResult>;
  fetchWorkspaces(options: { filter: { projectId: string } }): Promise<{
    entries: Array<{ id: string; projectId: string }>;
  }>;
  archiveWorkspace(id: string): Promise<{ archivedAt: string | null; error: string | null }>;
  removeProject(projectId: string): Promise<unknown>;
}

async function disposeProject(client: ProjectClient, projectId: string): Promise<void> {
  try {
    await client.removeProject(projectId);
  } catch (error) {
    if (
      !process.env.PILSNER_E2E_BINARY ||
      !(error instanceof Error) ||
      error.message !== "project still has workspaces or workspace-linked automation"
    ) {
      throw error;
    }
    // Rust preserves populated projects. Archive the owned workspaces; the
    // disposable worker home owns their history until the worker shuts down.
    const active = () => client.fetchWorkspaces({ filter: { projectId } });
    const { entries } = await active();
    for (const workspace of entries) {
      if (workspace.projectId !== projectId) throw new Error("Unexpected project in cleanup");
      const result = await client.archiveWorkspace(workspace.id);
      if (result.error || !result.archivedAt) throw new Error(result.error ?? "Archive failed");
    }
    if ((await active()).entries.length) throw new Error("Fixture workspaces still active");
  }
}

/**
 * Makes a test client own every project it creates. Closing the client removes
 * those projects first, which also terminates their workspaces and terminals.
 */
export function withProjectOwnership<Client extends object>(client: Client): Client {
  const target = client as Client & ProjectClient;
  const projectIds = new Set<string>();
  let closed = false;

  async function trackProject(result: OwnedResourceResult) {
    const projectId = result.project?.projectId ?? result.workspace?.projectId;
    if (projectId) projectIds.add(projectId);
    return result;
  }

  return new Proxy(client, {
    get(_target, property) {
      if (property === "addProject" && target.addProject) {
        const addProject = target.addProject.bind(target);
        return async (...args: unknown[]) => trackProject(await addProject(...args));
      }
      if (property === "createWorkspace" && target.createWorkspace) {
        const createWorkspace = target.createWorkspace.bind(target);
        return async (...args: unknown[]) => trackProject(await createWorkspace(...args));
      }
      if (property === "createPaseoWorktree" && target.createPaseoWorktree) {
        const createPaseoWorktree = target.createPaseoWorktree.bind(target);
        return async (...args: unknown[]) => trackProject(await createPaseoWorktree(...args));
      }
      if (property === "removeProject") {
        return async (projectId: string) => {
          const result = await target.removeProject(projectId);
          projectIds.delete(projectId);
          return result;
        };
      }
      if (property === "close") {
        return async () => {
          if (closed) return;
          closed = true;
          try {
            for (const projectId of projectIds) await disposeProject(target, projectId);
          } finally {
            await target.close();
          }
        };
      }
      const value = Reflect.get(target, property, target);
      return typeof value === "function" ? value.bind(target) : value;
    },
  });
}
