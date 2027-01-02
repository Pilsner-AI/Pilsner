export { guideForWindow } from "./browser-guide.cjs";
export { parseBrowserPartition } from "../workspace/packages/desktop/src/features/browser-partition.js";
export { createBrowserProxyManager } from "../workspace/packages/desktop/src/features/browser-proxy/internal/proxy-manager.js";
export { createBrowserCaptureService } from "../workspace/packages/desktop/src/features/browser-capture.js";
export { executeAutomationCommand } from "../workspace/packages/desktop/src/features/browser-automation/service.js";
export { BrowserSnapshotEngine } from "../workspace/packages/desktop/src/features/browser-automation/snapshot-engine.js";
export { guardHostPointerFocus } from "../workspace/packages/desktop/src/features/browser-automation/focus-guard.js";
export { BrowserAutomationExecuteRequestSchema } from "../workspace/packages/protocol/src/browser-automation/rpc-schemas";
export { registerDialogHandlers } from "../workspace/packages/desktop/src/features/dialogs.js";
export {
  clearPaseoBrowserProfile,
  getPaseoBrowserProfileSessions,
  listBrowserPartitionDirectories,
  pruneOrphanedBrowserProfilePartitions,
} from "../workspace/packages/desktop/src/features/browser-profile.js";
export { createBrowserProfileCatalog } from "../workspace/packages/desktop/src/features/browser-profile-catalog.js";
export { BrowserKeyboard } from "../workspace/packages/desktop/src/features/browser-keyboard/index.js";
export { PaseoBrowserWebviewRegistry } from "../workspace/packages/desktop/src/features/browser-webviews/registry.js";
export {
  buildBrowserPopupWebPreferences,
  decideBrowserWindowOpenRequest,
  PendingBrowserWindowOpenRequests,
} from "../workspace/packages/desktop/src/features/browser-webviews/window-open.js";
export {
  extractOrigin,
  installAppSessionPermissions,
  installBrowserWebviewSessionPermissions,
} from "../workspace/packages/desktop/src/features/session-permissions.js";
export { createScopedBrowserClick } from "../workspace/packages/desktop/src/features/browser-automation/scoped-click.js";
