import React, { type ComponentProps } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { WorkspaceHeaderMenuDesktop, WorkspaceHeaderMenuMobile } from "./workspace-header-menu";

const { state } = vi.hoisted(() => ({
  state: { type: "directTcp", authKind: undefined as string | undefined, settings: false },
}));

vi.mock("expo-router", () => ({ useRouter: () => ({ push: vi.fn() }) }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("react-native-unistyles", () => ({ StyleSheet: { create: () => ({}) }, withUnistyles: () => () => null }));
vi.mock("lucide-react-native/icons/archive", () => ({ default: () => null }));
vi.mock("lucide-react-native/icons/copy", () => ({ default: () => null }));
vi.mock("lucide-react-native/icons/ellipsis", () => ({ default: () => null }));
vi.mock("lucide-react-native/icons/globe", () => ({ default: () => null }));
vi.mock("lucide-react-native/icons/import", () => ({ default: () => null }));
vi.mock("lucide-react-native/icons/rotate-ccw", () => ({ default: () => null }));
vi.mock("lucide-react-native/icons/settings", () => ({ default: () => null }));
vi.mock("lucide-react-native/icons/users", () => ({ default: () => null }));
vi.mock("lucide-react-native/icons/workflow", () => ({ default: () => null }));
vi.mock("@/components/ui/dropdown-menu", () => {
  const Field = ({ children, testID }: { children?: React.ReactNode; testID?: string }) => (
    <div data-testid={testID}>{children}</div>
  );
  return {
    DropdownMenu: Field, DropdownMenuContent: Field, DropdownMenuItem: Field, DropdownMenuLabel: Field,
    DropdownMenuTrigger: Field, DropdownMenuSeparator: () => null,
  };
});
vi.mock("@/components/ui/icon-button-chrome", () => ({
  iconButtonChromeGlyphSize: () => 16, iconButtonChromeStyle: () => ({}),
  useIconButtonChromeStyle: () => ({}),
  extraMutedIconColorMapping: () => ({}),
}));
vi.mock("@/archived-agents", () => ({
  useArchivedAgentsMenu: () => ({ pages: [], trigger: <span>Archived agents</span> }),
}));
vi.mock("@/components/ui/shortcut", () => ({ Shortcut: () => null }));
vi.mock("@/components/terminal-profile-icon", () => ({ TerminalProfileIcon: () => null }));
vi.mock("@/hooks/use-active-workspace-archive", () => ({
  useActiveWorkspaceArchive: () => ({ canArchive: true, archive: vi.fn() }),
}));
vi.mock("@/hooks/use-daemon-config", () => ({ useDaemonConfig: () => ({}) }));
vi.mock("@/keyboard", () => ({ useShortcutKeys: () => undefined }));
vi.mock("@getpaseo/protocol/terminal-profiles", () => ({
  getTerminalProfileIcon: () => undefined, resolveTerminalProfiles: () => [],
}));
vi.mock("@/utils/host-routes", () => ({ buildSettingsHostSectionRoute: () => "/settings" }));
vi.mock("@/screens/workspace/scripts", () => ({ useWorkspaceScriptsMenuPages: () => ({ pages: [] }) }));
vi.mock("@/plugins", () => ({ usePluginWorkspaceMenu: () => ({ pages: [], rows: [] }) }));
vi.mock("@/runtime/host-runtime", () => ({
  useHostRuntimeSnapshot: () => ({
    activeConnection: { type: state.type },
    connectionStatus: "online",
    client: {
      isConnected: true,
      ...(state.authKind === undefined ? {} : { getConnectionAuthKind: () => state.authKind }),
      getLastServerInfoMessage: () => ({
        serverId: "host",
        features: { pilsnerDaemonSettings: state.settings, pilsnerProjection: true },
      }),
    },
  }),
}));

const noop = () => {};
const common: ComponentProps<typeof WorkspaceHeaderMenuDesktop> = {
  normalizedServerId: "host", normalizedWorkspaceId: "workspace", currentBranchName: "main",
  showWorkspaceSetup: false, importAgentDisabled: false, copyPathDisabled: false,
  onOpenImportSheet: noop, onCopyWorkspacePath: noop, onCopyBranchName: noop, onOpenSetupTab: noop,
  onOpenCollaboration: noop, onOpenSwarms: noop, onOpenExperiments: noop, onOpenMemory: noop,
  onOpenCapabilityPackages: noop,
};

function render(compact: boolean) {
  return renderToStaticMarkup(compact ? (
    <WorkspaceHeaderMenuMobile
      {...common} scripts={{} as ComponentProps<typeof WorkspaceHeaderMenuMobile>["scripts"]}
      showCreateBrowserTab={false} createTerminalDisabled={false} canReopenClosedTab={false}
      onReopenClosedTab={noop} onCreateTerminalWithProfile={noop} onCreateBrowser={noop}
    />
  ) : <WorkspaceHeaderMenuDesktop {...common} />);
}

describe.each([true, false])("workspace menu compact=%s", (compact) => {
  it.each([
    { type: "directTcp", authKind: "password", settings: false, tools: false },
    { type: "directTcp", authKind: "localCredential", settings: true, tools: true },
    { type: "directTcp", authKind: undefined, settings: false, tools: true },
    { type: "directTcp", authKind: "organization", settings: false, tools: true },
    { type: "routed", authKind: undefined, settings: false, tools: true },
    { type: "relay", authKind: "password", settings: false, tools: true },
  ])("handles $type with $authKind", ({ tools, ...connection }) => {
    Object.assign(state, connection);
    const html = render(compact);
    for (const id of ["collaboration", "swarms", "experiments", "memory", "capability-packages"]) {
      expect(html.includes(`data-testid="workspace-header-${id}"`)).toBe(tools);
    }
    expect(html).toContain("workspace-header-copy-path");
    expect(html).toContain("Archived agents");
    expect(html.includes("workspace-header-edit-terminal-profiles")).toBe(compact && state.settings);
  });
});
