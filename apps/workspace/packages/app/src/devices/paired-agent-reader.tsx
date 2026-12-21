import { useLayoutEffect, useRef, useState } from "react";
import { Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import {
  createPaseoApi,
  type PaseoApi,
  type PaseoAgentTimelineRefetchOptions,
} from "@getpaseo/client";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import { SettingsRow } from "@/components/settings";
import { Button } from "@/components/ui/button";
import { isWeb } from "@/constants/platform";
import { PairedPromptQueue } from "./paired-agent-queue";

const AGENT_LIMIT = 30;
const AGENT_BACK_LIMIT = 32;
const AGENT_CURSOR_LIMIT = 4096;
const MESSAGE_LIMIT = 24;
const TEXT_LIMIT = 4096;

type Agent = { id: string; title: string | null };
type Line = { role: "user" | "assistant"; text: string };
type Cursor = NonNullable<PaseoAgentTimelineRefetchOptions["cursor"]>;
type Navigation =
  | { direction: "tail" }
  | { direction: "before" | "after"; cursor: Cursor };
type Page = { lines: Line[]; earlier: Cursor | null; newer: Cursor | null };
type DirectoryPosition = { cursor: string | null; previous: (string | null)[] };
type DirectoryPage = { position: DirectoryPosition; next: string | null };
const FIRST_PAGE: DirectoryPosition = { cursor: null, previous: [] };
type Route = PaseoApi & {
  readonly routeSignal?: AbortSignal;
  readonly canQueuePrompt?: boolean;
};
type Scope = {
  owner: PaseoApi;
  route?: Route;
  unsubscribe?: () => void;
  revision: number;
};
type Reader = {
  agents: Agent[];
  directory: DirectoryPage;
  selected: string | null;
  page: Page | null;
  status: "connecting" | "loading" | "ready" | "failed";
};

function release(scope: Scope | null) {
  scope?.unsubscribe?.();
  if (scope) void scope.owner.dispose().catch(() => undefined);
}

export function PairedAgentReader({
  client,
  serverId,
}: {
  client: DaemonClient;
  serverId: string;
}) {
  const { t } = useTranslation();
  const route = useRef<Scope | null>(null);
  const [reader, setReader] = useState<Reader | null>(null);
  const heading = useRef<View>(null);
  const visible = reader !== null;
  useLayoutEffect(() => {
    if (visible && isWeb) heading.current?.focus();
  }, [visible]);

  useLayoutEffect(() => {
    const connection = client.getConnectionState();
    const unsubscribe = client.subscribeConnectionStatus((next) => {
      if (next === connection) return;
      const scope = route.current;
      route.current = null;
      setReader(null);
      release(scope);
    });
    setReader(null);
    return () => {
      unsubscribe();
      const scope = route.current;
      route.current = null;
      release(scope);
    };
  }, [client, serverId]);

  function close(expected?: Scope) {
    if (expected && route.current !== expected) return;
    const scope = route.current;
    route.current = null;
    setReader(null);
    release(scope);
  }

  async function snapshot(
    scope: Scope,
    selected: string | null,
    options: { directory?: DirectoryPosition; navigation?: Navigation } = {}
  ): Promise<void> {
    const current = scope.route;
    if (!current || route.current !== scope) return;
    const { directory: position, navigation = { direction: "tail" } } = options;
    const revision = ++scope.revision;
    const active = () =>
      route.current === scope &&
      revision === scope.revision &&
      !current.routeSignal?.aborted;
    const loadingDirectory = position ? { position, next: null } : null;
    setReader((previous) =>
      previous
        ? {
            ...previous,
            selected,
            page: null,
            status: "loading",
            ...(loadingDirectory
              ? { agents: [], directory: loadingDirectory }
              : {}),
          }
        : null
    );
    let agents: Agent[] | undefined;
    let directoryPage: DirectoryPage | undefined;
    try {
      if (position) {
        const directory = await current.agents.list({
          scope: "active",
          filter: { includeArchived: false },
          page: {
            limit: AGENT_LIMIT,
            ...(position.cursor ? { cursor: position.cursor } : {}),
          },
        });
        if (!active()) return;
        agents = directory.entries
          .slice(0, AGENT_LIMIT)
          .filter(({ agent }) => !agent.archivedAt)
          .map(({ agent }) => ({
            id: agent.id,
            title: agent.title?.slice(0, 256) ?? null,
          }));
        if (selected && !agents.some((agent) => agent.id === selected)) {
          // Sending a turn can move the selected agent to the front. Recheck
          // the first page once before dropping its conversation and draft.
          if (position.cursor) {
            return await snapshot(scope, selected, { directory: FIRST_PAGE });
          }
          selected = null;
        }
        const next = directory.pageInfo?.hasMore
          ? directory.pageInfo.nextCursor
          : null;
        directoryPage = {
          position,
          next:
            next &&
            next.length <= AGENT_CURSOR_LIMIT &&
            next !== position.cursor &&
            !position.previous.includes(next)
              ? next
              : null,
        };
      }
      let timeline: Page | null = null;
      if (selected) {
        const page = await current.agents.ref(selected).timeline.refetch({
          ...navigation,
          projection: "projected",
          limit: MESSAGE_LIMIT,
        });
        if (!active()) return;
        const wrongEpoch =
          (navigation.direction !== "tail" &&
            page.epoch !== navigation.cursor.epoch) ||
          [page.startCursor, page.endCursor].some(
            (cursor) => cursor && cursor.epoch !== page.epoch
          );
        if (
          page.error ||
          page.agentId !== selected ||
          page.projection !== "projected" ||
          page.reset ||
          page.staleCursor ||
          page.gap ||
          wrongEpoch
        ) {
          throw new Error("Projected conversation unavailable");
        }
        const lines: Line[] = [];
        for (const { item } of page.entries.slice(-MESSAGE_LIMIT)) {
          if (
            item.type === "user_message" ||
            item.type === "assistant_message"
          ) {
            lines.push({
              role: item.type === "user_message" ? "user" : "assistant",
              text: item.text.slice(0, TEXT_LIMIT),
            });
          }
        }
        timeline = {
          lines,
          earlier: page.hasOlder ? page.startCursor : null,
          newer: page.hasNewer ? page.endCursor : null,
        };
      }
      if (active()) {
        setReader((previous) =>
          previous
            ? {
                agents: agents ?? previous.agents,
                directory: directoryPage ?? previous.directory,
                selected,
                page: timeline,
                status: "ready",
              }
            : null
        );
      }
    } catch {
      if (active()) {
        setReader((previous) =>
          previous
            ? {
                ...previous,
                ...(position
                  ? {
                      agents: agents ?? [],
                      directory: directoryPage ?? previous.directory,
                      selected: agents ? selected : null,
                    }
                  : {}),
                page: null,
                status: "failed",
              }
            : null
        );
      }
    }
  }

  function navigate(direction: "before" | "after", cursor: Cursor) {
    if (route.current && reader?.selected && reader.status === "ready") {
      void snapshot(route.current, reader.selected, {
        navigation: { direction, cursor },
      });
    }
  }

  function changeDirectory(direction: "next" | "previous") {
    if (
      !route.current ||
      !reader ||
      reader.status === "loading" ||
      reader.status === "connecting"
    )
      return;
    const { position, next } = reader.directory;
    if (direction === "next" && next) {
      const previous = [...position.previous, position.cursor].slice(
        -AGENT_BACK_LIMIT
      );
      void snapshot(route.current, null, {
        directory: { cursor: next, previous },
      });
    } else if (direction === "previous" && position.previous.length) {
      void snapshot(route.current, null, {
        directory: {
          cursor: position.previous.at(-1) ?? null,
          previous: position.previous.slice(0, -1),
        },
      });
    }
  }

  async function open() {
    if (route.current || !client.isConnected) return;
    const scope: Scope = { owner: createPaseoApi(client), revision: 0 };
    route.current = scope;
    setReader({
      agents: [],
      directory: { position: FIRST_PAGE, next: null },
      selected: null,
      page: null,
      status: "connecting",
    });
    try {
      const child: Route = await scope.owner.hosts.client(serverId);
      if (route.current !== scope) {
        void child.dispose().catch(() => undefined);
        return;
      }
      const signal = child.routeSignal;
      if (signal?.aborted) {
        close(scope);
        return;
      }
      if (!signal) throw new Error("Route lifetime unavailable");
      const closed = () => close(scope);
      signal.addEventListener("abort", closed, { once: true });
      scope.unsubscribe = () => signal.removeEventListener("abort", closed);
      scope.route = child;
      await snapshot(scope, null, { directory: FIRST_PAGE });
    } catch {
      if (route.current === scope) {
        route.current = null;
        release(scope);
        setReader({
          agents: [],
          directory: { position: FIRST_PAGE, next: null },
          selected: null,
          page: null,
          status: "failed",
        });
      }
    }
  }

  const child = route.current?.route;
  return (
    <SettingsRow>
      {reader ? (
        <View style={styles.content} testID="devices-paired-agent-reader">
          <View
            ref={heading}
            accessible
            accessibilityRole="header"
            tabIndex={-1}
          >
            <Text style={styles.heading}>
              {t("devices.hosts.agentReader.title")}
            </Text>
          </View>
          <View style={styles.actions}>
            <Button
              variant="secondary"
              disabled={
                reader.status === "loading" || reader.status === "connecting"
              }
              onPress={() =>
                route.current
                  ? void snapshot(route.current, reader.selected, {
                      directory: reader.directory.position,
                    })
                  : void open()
              }
            >
              {t("devices.hosts.agentReader.refresh")}
            </Button>
            <Button variant="secondary" onPress={() => close()}>
              {t("common.actions.close")}
            </Button>
          </View>
          {reader.status !== "ready" ? (
            <Text style={styles.note} accessibilityLiveRegion="polite">
              {reader.status === "failed"
                ? t("devices.hosts.agentReader.failed")
                : t("devices.hosts.agentReader.loading")}
            </Text>
          ) : null}
          {reader.agents.length === 0 && reader.status === "ready" ? (
            <Text style={styles.note}>
              {t("devices.hosts.agentReader.empty")}
            </Text>
          ) : null}
          {reader.agents.map((agent) => (
            <Button
              key={agent.id}
              variant={reader.selected === agent.id ? "default" : "secondary"}
              accessibilityState={{ selected: reader.selected === agent.id }}
              onPress={() => {
                if (route.current) void snapshot(route.current, agent.id);
              }}
            >
              {agent.title || t("devices.hosts.agentReader.untitled")}
            </Button>
          ))}
          {reader.status === "ready" || reader.status === "failed" ? (
            <View style={styles.actions}>
              {reader.directory.position.previous.length > 0 ? (
                <Button
                  variant="secondary"
                  testID="devices-paired-agents-previous"
                  onPress={() => changeDirectory("previous")}
                >
                  {t("devices.hosts.agentReader.previousAgents")}
                </Button>
              ) : null}
              {reader.directory.next ? (
                <Button
                  variant="secondary"
                  testID="devices-paired-agents-next"
                  onPress={() => changeDirectory("next")}
                >
                  {t("devices.hosts.agentReader.nextAgents")}
                </Button>
              ) : null}
            </View>
          ) : null}
          {reader.selected && reader.page && reader.status === "ready" ? (
            <View
              style={styles.content}
              testID="devices-paired-agent-transcript"
            >
              {reader.page.lines.length === 0 ? (
                <Text style={styles.note}>
                  {t("devices.hosts.agentReader.noMessages")}
                </Text>
              ) : (
                reader.page.lines.map((line, index) => (
                  <View key={index} style={styles.line}>
                    <Text style={styles.note}>
                      {t(`devices.hosts.agentReader.${line.role}`)}
                    </Text>
                    <Text selectable style={styles.message}>
                      {line.text}
                    </Text>
                  </View>
                ))
              )}
              <View style={styles.actions}>
                {reader.page.earlier ? (
                  <Button
                    variant="secondary"
                    testID="devices-paired-agent-older"
                    onPress={() => {
                      if (reader.page?.earlier)
                        navigate("before", reader.page.earlier);
                    }}
                  >
                    {t("devices.hosts.agentReader.older")}
                  </Button>
                ) : null}
                {reader.page.newer ? (
                  <Button
                    variant="secondary"
                    testID="devices-paired-agent-newer"
                    onPress={() => {
                      if (reader.page?.newer)
                        navigate("after", reader.page.newer);
                    }}
                  >
                    {t("devices.hosts.agentReader.newer")}
                  </Button>
                ) : null}
              </View>
            </View>
          ) : null}
          {reader.selected &&
          child?.canQueuePrompt === true &&
          child.routeSignal &&
          !child.routeSignal.aborted ? (
            <PairedPromptQueue
              key={reader.selected}
              route={child}
              signal={child.routeSignal}
              agentId={reader.selected}
              enabled={reader.status === "ready"}
            />
          ) : null}
        </View>
      ) : (
        <Button variant="secondary" onPress={() => void open()}>
          {t("devices.hosts.agentReader.open")}
        </Button>
      )}
    </SettingsRow>
  );
}

const styles = StyleSheet.create((theme) => ({
  content: { width: "100%", minWidth: 0, gap: 8 },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: 8 },
  heading: { color: theme.colors.foreground, fontWeight: "600" },
  note: { color: theme.colors.foregroundMuted },
  line: {
    padding: 8,
    backgroundColor: theme.colors.surface2,
    borderRadius: theme.borderRadius.md,
  },
  message: {
    color: theme.colors.foreground,
    ...(isWeb ? { overflowWrap: "anywhere" as const } : {}),
  },
}));
