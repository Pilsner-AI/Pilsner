import { app } from "electron";
import { join } from "node:path";
import { registerEditorTargetHandlers } from "../workspace/packages/desktop/src/features/editor-targets/ipc.js";
import { createEditorTargetRuntime } from "../workspace/packages/desktop/src/features/editor-targets/runtime.js";

export function installEditorTargets(authorize: (event: unknown) => boolean): void {
  registerEditorTargetHandlers({
    authorize,
    runtime: createEditorTargetRuntime({
      iconDirectory: app.isPackaged
        ? join(process.resourcesPath, "editor-target-icons")
        : join(__dirname, "../../workspace/packages/desktop/assets/editor-targets"),
    }),
  });
}
