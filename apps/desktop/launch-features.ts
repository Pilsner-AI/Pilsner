// Pilsner adapter for inherited Desktop launcher behavior.
export { protectConsoleStreams } from "../workspace/packages/desktop/src/diagnostics/console-streams";
export { describeSandbox } from "../workspace/packages/desktop/src/diagnostics/sandbox";
export { tailFile } from "../workspace/packages/desktop/src/diagnostics/tail-file";
export { registerNotificationHandlers } from "../workspace/packages/desktop/src/features/notifications";
export { createExternalProtocolPolicy } from "../workspace/packages/desktop/src/features/external-protocol-policy";
export { createExternalUrlOpener } from "../workspace/packages/desktop/src/features/opener";
export { showExternalProtocolPrompt } from "../workspace/packages/desktop/src/features/dialogs";
export { createDesktopSettingsCommandHandlers } from "../workspace/packages/desktop/src/settings/desktop-settings-commands";
export { getDesktopSettingsStore } from "../workspace/packages/desktop/src/settings/desktop-settings-electron";
export { isExistingDirectoryAbsolutePath, parseOpenProjectPathFromArgv } from "../workspace/packages/desktop/src/open-project-routing";
export { PendingOpenProjectStore } from "../workspace/packages/desktop/src/pending-open-project-store";
export { registerWindowManager, setupWindowResizeEvents, applyDesktopWindowChromeMode, getMainWindowChromeOptions, getWindowBackgroundColor, resolveSystemWindowTheme } from "../workspace/packages/desktop/src/window/window-manager";
export { resolveDesktopWindowChromeMode, windowChromeModeArgument } from "../workspace/packages/desktop/src/window/chrome";
export { setupDarwinCompositorWatchdog } from "../workspace/packages/desktop/src/window/compositor-watchdog/index";
export { resolveAppIconPath } from "../workspace/packages/desktop/src/features/stamped-icon";
export { createDesktopAttachmentManager } from "../workspace/packages/desktop/src/features/attachments";
