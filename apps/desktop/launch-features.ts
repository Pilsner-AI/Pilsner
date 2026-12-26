// Pilsner adapter for inherited Desktop launcher behavior.
export { protectConsoleStreams } from "../workspace/packages/desktop/src/diagnostics/console-streams";
export { registerNotificationHandlers } from "../workspace/packages/desktop/src/features/notifications";
export { createDesktopSettingsCommandHandlers } from "../workspace/packages/desktop/src/settings/desktop-settings-commands";
export { getDesktopSettingsStore } from "../workspace/packages/desktop/src/settings/desktop-settings-electron";
export { parseOpenProjectPathFromArgv } from "../workspace/packages/desktop/src/open-project-routing";
export { PendingOpenProjectStore } from "../workspace/packages/desktop/src/pending-open-project-store";
