import { ipcMain } from "electron";
import { z } from "zod";

import { listAvailableEditorTargets, openEditorTarget, openInDefaultApp } from "./registry.js";
import { createEditorTargetRuntime } from "./runtime.js";
import type { EditorTarget, EditorTargetRuntime } from "./target.js";

interface IpcHandlerRegistry {
  handle(channel: string, listener: (event: unknown, ...args: unknown[]) => unknown): void;
}

const localPath = z.string().trim().min(1).max(8192).refine(value => !value.includes("\0"));
const EditorTargetListInputSchema = z.object({ workspacePath: localPath.optional() });

const EditorTargetLaunchInputSchema = z.object({
  editorId: z.string().trim().min(1),
  workspacePath: localPath,
  filePath: localPath.optional(),
  line: z.number().int().positive().optional(),
  column: z.number().int().positive().optional(),
});

const DefaultAppInputSchema = z.object({
  path: localPath,
});

export function registerEditorTargetHandlers(
  options: {
    ipc?: IpcHandlerRegistry;
    runtime?: EditorTargetRuntime;
    targets?: readonly EditorTarget[];
    authorize?: (event: unknown) => boolean;
  } = {},
): void {
  const ipc = options.ipc ?? ipcMain;
  const runtime = options.runtime ?? createEditorTargetRuntime();

  const authorize = (event: unknown) => {
    if (options.authorize && !options.authorize(event)) throw new Error("Desktop editor request refused");
  };
  ipc.handle("paseo:editor:listTargets", (event, payload: unknown) => {
    authorize(event);
    const { workspacePath } = EditorTargetListInputSchema.parse(payload ?? {});
    return listAvailableEditorTargets(runtime, options.targets, { workspacePath });
  });
  ipc.handle("paseo:editor:openTarget", async (event, payload: unknown) => {
    authorize(event);
    const input = EditorTargetLaunchInputSchema.parse(payload);
    await openEditorTarget(input, runtime, options.targets);
  });
  ipc.handle("paseo:editor:openDefaultApp", async (event, payload: unknown) => {
    authorize(event);
    const { path } = DefaultAppInputSchema.parse(payload);
    await openInDefaultApp(path, runtime);
  });
}
