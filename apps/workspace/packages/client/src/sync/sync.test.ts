// Pilsner: keep the client protocol fixture independent of the upstream server.
import { randomUUID } from "node:crypto";
import { DatabaseSync } from "node:sqlite";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { QueuedAgentMessagePayload } from "@getpaseo/protocol/messages";
import {
  defineSyncCollection,
  defineSyncStream,
  type SyncRequest,
  type SyncResponsePayload,
  type SyncDescriptor,
} from "@getpaseo/protocol/sync/descriptor";
import { AgentQueueCollection } from "@getpaseo/protocol/sync/resources";
import { afterEach, describe, expect, test } from "vitest";
import type { DaemonTransport, DaemonTransportFactory } from "../daemon-client-transport-types.js";
import { DaemonClientCore, type Logger } from "../daemon-client-core.js";
import {
  createMemorySyncPersistence,
  type SyncPersistence,
  type SyncSnapshot,
  type SyncStatus,
  type SyncStore,
} from "./index.js";

const cleanups: Array<() => void | Promise<void>> = [];
afterEach(async () => {
  for (const cleanup of cleanups.splice(0).toReversed()) await cleanup();
});

const silent: Logger = { debug: () => {}, info: () => {}, warn: () => {}, error: () => {} };

function startHost<TSession>(
  routes: SyncTestRoute<TSession>[],
  features: Record<string, boolean> = {},
): SyncTestHost<TSession> {
  const host = createSyncTestHost<TSession>({ routes, features });
  cleanups.push(() => host.close());
  return host;
}

async function connect<TSession>(
  host: SyncTestHost<TSession>,
  session: TSession,
  options: { persistence?: SyncPersistence } = {},
): Promise<DaemonClientCore> {
  const client = new DaemonClientCore({
    url: "ws://sync-test.invalid",
    clientId: "sync-test-client",
    transportFactory: host.transportFactory(session),
    reconnect: { enabled: true, baseDelayMs: 5, maxDelayMs: 20 },
    livenessHeartbeat: false,
    logger: silent,
    syncBackoff: { initialMs: 20, maxMs: 40 },
    ...(options.persistence ? { syncPersistence: options.persistence } : {}),
  });
  cleanups.push(() => client.close());
  await client.connect();
  return client;
}

/** Subscribes to a store and records every status it passes through. */
function watch<T>(store: SyncStore<T>) {
  const statuses: SyncStatus[] = [];
  const timestamps: number[] = [];
  const unsubscribe = store.subscribe(() => {
    const { status } = store.getSnapshot();
    if (statuses.at(-1) === status) return;
    statuses.push(status);
    timestamps.push(performance.now());
  });
  cleanups.push(unsubscribe);
  return {
    store,
    statuses,
    timestamps,
    unsubscribe,
    snapshot: (): SyncSnapshot<T> => store.getSnapshot(),
    ready: () => expect.poll(() => store.getSnapshot().status).toBe("ready"),
  };
}

type AnyResponse = SyncResponsePayload<unknown, unknown>;

/** Matches messages by type, including the test resources the daemon's union does not name. */
const ofType =
  (type: string) =>
  (message: { type: string }): boolean =>
    message.type === type;

function responses(connection: SyncTestConnection, type: string): AnyResponse[] {
  return connection.sent
    .filter(ofType(type))
    .map((message) => (message as unknown as { payload: AnyResponse }).payload);
}

function currentConnection<TSession>(host: SyncTestHost<TSession>): SyncTestConnection {
  const connection = host.connections.at(-1);
  if (!connection) throw new Error("No connection");
  return connection;
}

describe("agent queue", () => {
  function createQueueSource() {
    const records = new Map<string, QueuedAgentMessagePayload>();
    const listeners = new Set<(agentId: string) => void>();
    let held = false;
    let seq = 0;
    const changed = () => {
      for (const listener of Array.from(listeners)) listener("agent-1");
    };
    return {
      enqueue(id: string, text: string) {
        seq += 1;
        records.set(id, {
          id,
          seq,
          enqueuedAt: `2026-11-30T08:00:0${seq}.000Z`,
          text,
          attachments: [],
          sender: { kind: "user" },
          held: false,
          state: "queued",
        });
        changed();
      },
      dispatch(id: string) {
        records.set(id, { ...records.get(id)!, state: "dispatching" });
        changed();
      },
      remove(id: string) {
        records.delete(id);
        changed();
      },
      hold(value: boolean) {
        held = value;
        changed();
      },
      agentMessages: {
        list: () => ({ meta: { held }, items: Array.from(records.values()) }),
        onChange: (listener: (agentId: string) => void) => {
          listeners.add(listener);
          return () => {
            listeners.delete(listener);
          };
        },
      },
    };
  }

  function startQueueHost(source: ReturnType<typeof createQueueSource>) {
    const backend = collectionPeer({
      key: (args) => (args as { agentId: string }).agentId,
      select: (_args, _filter, state) => state,
      source: source.agentMessages,
    });
    cleanups.push(() => backend.close());
    return startHost([syncRoute({ resource: AgentQueueCollection, backend })], {
      agentMessageQueue: true,
    });
  }

  test("keeps FIFO order and held state live, and catches up with changes after a reconnect", async () => {
    const source = createQueueSource();
    source.enqueue("m1", "first");
    source.enqueue("m2", "second");
    const host = startQueueHost(source);
    const client = await connect(host, undefined);

    const queue = watch(client.agentQueue("agent-1"));
    await queue.ready();
    const ids = () => queue.snapshot().data?.items.map((item) => `${item.id}:${item.state}`);
    expect(ids()).toEqual(["m1:queued", "m2:queued"]);

    // m1 changes after m2 did, yet it still runs first: the queue orders by enqueue sequence.
    source.dispatch("m1");
    await expect.poll(ids).toEqual(["m1:dispatching", "m2:queued"]);
    const fresh = await connect(host, undefined);
    await expect(fresh.listAgentQueue("agent-1")).resolves.toMatchObject({
      held: false,
      items: [{ id: "m1" }, { id: "m2" }],
    });

    source.hold(true);
    await expect.poll(() => queue.snapshot().data?.meta).toEqual({ held: true });

    await host.connections[0]!.drop();
    await expect.poll(() => queue.snapshot().status).toBe("stale");
    source.remove("m1");
    source.enqueue("m3", "third");
    await expect.poll(() => host.connections.length).toBe(3);
    await queue.ready();
    expect(ids()).toEqual(["m2:queued", "m3:queued"]);
    expect(queue.snapshot().data?.meta).toEqual({ held: true });
    const [resumed] = responses(currentConnection(host), "agent.queue.sync.response");
    expect(resumed?.sync).toMatchObject({ mode: "changes" });
    expect(resumed?.delta).toMatchObject({
      upserts: [{ value: { id: "m3" } }],
      removals: [{ id: "m1" }],
    });
  });
});

describe.each([
  { name: "memory", open: () => createMemoryTimelineStore() },
  {
    name: "sqlite",
    open: () => {
      const dir = mkdtempSync(join(tmpdir(), "paseo-client-sync-"));
      const store = openSqliteTimelineStore(join(dir, "timeline.db"));
      cleanups.push(() => {
        store.close();
        rmSync(dir, { recursive: true, force: true });
      });
      return store;
    },
  },
])("chat timeline over $name storage", ({ open }) => {
  function startTimeline(store: TimelineStore) {
    const backend = createTimelineBackend(store);
    const host = startHost([syncRoute({ resource: TestTimeline, backend })]);
    return { backend, host };
  }

  function timelineStore(client: DaemonClientCore) {
    return watch(
      client.sync(TestTimeline, { agentId: "agent-1" }, { reducer: timelineReducer, pageSize: 10 }),
    );
  }

  test("loads the tail, pages back to the start, then follows chunks, tool updates and rewinds", async () => {
    const store = open();
    const { backend, host } = startTimeline(store);
    for (let index = 1; index <= 25; index += 1) backend.append(`r${index}`, `row ${index}`);
    const client = await connect(host, undefined);

    const timeline = timelineStore(client);
    await timeline.ready();
    const rows = () => timeline.snapshot().data?.rows ?? [];
    const ids = () => rows().map((row) => row.id);
    const text = (id: string) => rows().find((row) => row.id === id)?.text;
    expect(ids()).toEqual(Array.from({ length: 10 }, (_, index) => `r${index + 16}`));
    expect(timeline.snapshot().hasOlder).toBe(true);

    while (timeline.snapshot().hasOlder) await timeline.store.loadOlder();
    expect(ids()).toEqual(Array.from({ length: 25 }, (_, index) => `r${index + 1}`));

    backend.append("r26", "partial");
    backend.update("r26", "partial answer");
    backend.update("r20", "tool finished");
    await expect.poll(() => text("r26")).toBe("partial answer");
    expect(text("r20")).toBe("tool finished");

    const r24 = rows().find((row) => row.id === "r24")!;
    backend.retire(r24.seq);
    backend.append("r27", "after the rewind");
    await expect.poll(() => ids().at(-1)).toBe("r27");
    expect(ids().slice(-3)).toEqual(["r22", "r23", "r27"]);
  });

  test("a dropped frame is a gap the client closes with a paged catch-up", async () => {
    const store = open();
    const { backend, host } = startTimeline(store);
    backend.append("r1", "first");
    const client = await connect(host, undefined);
    const timeline = timelineStore(client);
    await timeline.ready();

    const connection = currentConnection(host);
    connection.rewriteNext(ofType("test.timeline.update"), () => null);
    for (let index = 2; index <= 16; index += 1) backend.append(`r${index}`, `row ${index}`);

    const ids = () => timeline.snapshot().data?.rows.map((row) => row.id);
    await expect.poll(ids).toEqual(Array.from({ length: 16 }, (_, index) => `r${index + 1}`));
    const catchUp = connection.received
      .filter(ofType("test.timeline.sync.request"))
      .filter(
        (message) => (message as { page?: { direction: string } }).page?.direction === "after",
      );
    expect(catchUp).toHaveLength(2);
    expect(timeline.snapshot().status).toBe("ready");
  });
});

describe("chat timeline restart", () => {
  test("a cold client resumes from its persisted cursor and the restarted daemon answers with changes", async () => {
    const dir = mkdtempSync(join(tmpdir(), "paseo-client-sync-"));
    cleanups.push(() => rmSync(dir, { recursive: true, force: true }));
    const path = join(dir, "timeline.db");
    const persistence = createMemorySyncPersistence(8);

    const before = openSqliteTimelineStore(path);
    const first = createTimelineBackend(before);
    first.append("r1", "first");
    first.append("r2", "second");
    const firstHost = createSyncTestHost({
      routes: [syncRoute({ resource: TestTimeline, backend: first })],
    });
    const firstClient = await connect(firstHost, undefined, { persistence });
    const firstTimeline = watch(
      firstClient.sync(TestTimeline, { agentId: "agent-1" }, { reducer: timelineReducer }),
    );
    await firstTimeline.ready();
    firstTimeline.unsubscribe();
    await firstClient.close();
    await firstHost.close();
    before.close();

    const after = openSqliteTimelineStore(path);
    cleanups.push(() => after.close());
    const second = createTimelineBackend(after);
    second.append("r3", "written while the client was away");
    const host = startHost([syncRoute({ resource: TestTimeline, backend: second })]);
    const client = await connect(host, undefined, { persistence });

    const timeline = watch(
      client.sync(TestTimeline, { agentId: "agent-1" }, { reducer: timelineReducer }),
    );
    // The cache shows at once, before the daemon answers.
    expect(timeline.snapshot()).toMatchObject({ status: "stale" });
    expect(timeline.snapshot().data?.rows.map((row) => row.id)).toEqual(["r1", "r2"]);
    await timeline.ready();
    expect(timeline.snapshot().data?.rows.map((row) => row.id)).toEqual(["r1", "r2", "r3"]);
    const [resumed] = responses(currentConnection(host), "test.timeline.sync.response");
    expect(resumed?.sync).toMatchObject({ mode: "changes", epoch: after.epoch });
  });
});

describe("agent directory", () => {
  interface Session {
    providers: ReadonlySet<string>;
  }

  const agent = (id: string, provider: string, extra: Partial<DirectoryAgent> = {}) => ({
    id,
    title: id,
    provider,
    ...extra,
  });

  function startDirectory(
    initial: DirectoryAgent[],
    options: Parameters<typeof createDirectoryBackend>[1] = {},
  ) {
    const source = createDirectorySource(initial);
    const backend = createDirectoryBackend(source, options);
    cleanups.push(() => backend.close());
    const host = startHost<Session>([
      syncRoute({
        resource: TestDirectory,
        backend,
        project: (session) => session.providers,
      }),
    ]);
    return { source, backend, host };
  }

  const titles = (store: { snapshot: () => SyncSnapshot<{ items: readonly DirectoryAgent[] }> }) =>
    store.snapshot().data?.items.map((item) => item.id);

  test("equivalent args share one subscription, and each session sees only its providers without false gaps", async () => {
    const active: Array<[string, boolean]> = [];
    const { source, host } = startDirectory(
      [agent("a", "claude"), agent("b", "codex"), agent("z", "claude", { background: true })],
      { onActiveChange: (args, value) => active.push([TestDirectory.key(args), value]) },
    );
    const client = await connect(host, { providers: new Set(["claude"]) });

    const plain = watch(client.sync(TestDirectory, {}));
    const explicit = watch(client.sync(TestDirectory, { includeBackground: false }));
    await plain.ready();
    await explicit.ready();
    expect(host.received("test.directory.sync.request")).toHaveLength(1);
    expect(titles(plain)).toEqual(["a"]);
    expect(active).toEqual([["foreground", true]]);

    // Changes this session may not see advance the sequence but send nothing, so no gap.
    source.set(agent("c", "codex"));
    await expect.poll(() => source.reads).toBe(2);
    source.set(agent("b", "codex", { title: "b2" }));
    await expect.poll(() => source.reads).toBe(3);
    source.set(agent("d", "claude"));
    await expect.poll(() => titles(plain)).toEqual(["a", "d"]);
    expect(host.received("test.directory.sync.request")).toHaveLength(1);
    expect(titles(explicit)).toEqual(["a", "d"]);

    plain.unsubscribe();
    explicit.unsubscribe();
    await expect
      .poll(() => active)
      .toEqual([
        ["foreground", true],
        ["foreground", false],
      ]);

    const otherClient = await connect(host, { providers: new Set(["codex"]) });
    const other = watch(otherClient.sync(TestDirectory, {}));
    await other.ready();
    expect(titles(other)).toEqual(["b", "c"]);
  });

  test("a reconnect catches up with upserts and removals", async () => {
    const { source, host } = startDirectory([agent("a", "claude"), agent("b", "claude")]);
    const client = await connect(host, { providers: new Set(["claude"]) });
    const directory = watch(client.sync(TestDirectory, {}));
    await directory.ready();

    await currentConnection(host).drop();
    source.delete("a");
    source.set(agent("c", "claude"));
    await expect.poll(() => host.connections.length).toBe(2);
    await expect.poll(() => titles(directory)).toEqual(["b", "c"]);
    const [resumed] = responses(currentConnection(host), "test.directory.sync.response");
    expect(resumed?.sync).toMatchObject({ mode: "changes" });
    expect(resumed?.delta).toMatchObject({
      upserts: [{ value: { id: "c" } }],
      removals: [{ id: "a" }],
    });
  });

  test("a partition the daemon evicted comes back as a snapshot in a new epoch", async () => {
    const { host } = startDirectory(
      [agent("a", "claude"), agent("bg", "claude", { background: true })],
      { maxRetainedPartitions: 1 },
    );
    const client = await connect(host, { providers: new Set(["claude"]) });

    const all = watch(client.sync(TestDirectory, { includeBackground: true }));
    await all.ready();
    all.unsubscribe();
    const foreground = watch(client.sync(TestDirectory, {}));
    await foreground.ready();
    foreground.unsubscribe();
    // The daemon now retains only the foreground partition and has dropped the other.
    await expect
      .poll(
        () => currentConnection(host).sent.filter(ofType("subscription.release.response")).length,
      )
      .toBe(2);

    const again = watch(client.sync(TestDirectory, { includeBackground: true }));
    expect(again.snapshot().status).toBe("stale");
    await again.ready();
    expect(titles(again)).toEqual(["a", "bg"]);
    const reread = responses(currentConnection(host), "test.directory.sync.response").at(-1);
    expect(reread?.sync).toMatchObject({ mode: "snapshot", reason: "epoch_changed" });
  });

  test("a broken response backs off and retries until the store is ready", async () => {
    const { host } = startDirectory([agent("a", "claude")]);
    const client = await connect(host, { providers: new Set(["claude"]) });
    const connection = currentConnection(host);
    const stripSync: Parameters<SyncTestConnection["rewriteNext"]>[1] = (message) =>
      ({
        ...message,
        payload: { ...(message as { payload: object }).payload, sync: undefined },
      }) as typeof message;
    for (let index = 0; index < 3; index += 1) {
      connection.rewriteNext(ofType("test.directory.sync.response"), stripSync);
    }

    const directory = watch(client.sync(TestDirectory, {}));
    await directory.ready();
    expect(directory.statuses).toEqual([
      "error",
      "retrying",
      "error",
      "retrying",
      "error",
      "retrying",
      "ready",
    ]);
    // Waits of 20ms, 40ms, then 40ms again at the cap.
    const { timestamps } = directory;
    const waits = [1, 3, 5].map((index) => timestamps[index]! - timestamps[index - 1]!);
    expect(waits[0]).toBeGreaterThanOrEqual(18);
    expect(waits[1]).toBeGreaterThanOrEqual(38);
    expect(waits[2]).toBeGreaterThanOrEqual(38);
    expect(titles(directory)).toEqual(["a"]);
  });

  test("a refused partition waits for a manual retry", async () => {
    const source = createDirectorySource([agent("a", "claude")]);
    const backend = createDirectoryBackend(source);
    cleanups.push(() => backend.close());
    let allowed = false;
    const host = startHost<Session>([
      syncRoute({
        resource: TestDirectory,
        backend,
        authorize: () => {
          if (!allowed) throw new Error("Not allowed");
        },
      }),
    ]);
    const client = await connect(host, { providers: new Set(["claude"]) });

    const store = client.sync(TestDirectory, {});
    const directory = watch(store);
    await expect.poll(() => directory.snapshot().status).toBe("error");
    expect(directory.snapshot().error?.message).toBe("Not allowed");
    await new Promise((resolve) => setTimeout(resolve, 60));
    expect(host.received("test.directory.sync.request")).toHaveLength(1);

    allowed = true;
    store.retry();
    expect(directory.snapshot().status).toBe("retrying");
    await directory.ready();
    expect(directory.statuses).toEqual(["error", "retrying", "ready"]);
    expect(titles(directory)).toEqual(["a"]);
  });
});

describe("optimistic overlays", () => {
  const idsOf = (watched: {
    snapshot(): SyncSnapshot<{ readonly items: readonly DirectoryAgent[] }>;
  }) => watched.snapshot().data?.items.map((item) => item.id) ?? [];

  function startDirectory(initial: DirectoryAgent[]) {
    const source = createDirectorySource(initial);
    const backend = createDirectoryBackend(source);
    cleanups.push(() => backend.close());
    const host = startHost([syncRoute({ resource: TestDirectory, backend })]);
    return { source, host };
  }

  function appendAgent(agent: DirectoryAgent) {
    return (
      state: {
        readonly items: readonly DirectoryAgent[];
        readonly byId: ReadonlyMap<string, DirectoryAgent>;
        readonly meta: Record<string, never>;
      } | null,
    ) => {
      if (state?.byId.has(agent.id)) return state;
      const byId = new Map(state?.byId);
      byId.set(agent.id, agent);
      const items = Array.from(byId.values()).sort((a, b) => a.title.localeCompare(b.title));
      return { items, byId, meta: state?.meta ?? {} };
    };
  }

  test("projects across shared partition subscribers, tracks pending keys, rolls back, and never persists optimistic data", async () => {
    const { host } = startDirectory([{ id: "a", title: "Alpha", provider: "claude" }]);
    const persistence = createMemorySyncPersistence();
    const client = await connect(host, undefined, { persistence });

    const first = watch(client.sync(TestDirectory, {}));
    const second = watch(client.sync(TestDirectory, { includeBackground: false }));
    await first.ready();
    expect(first.snapshot().pending).toEqual(new Set());

    // Add through a third handle for the same partition.
    const pending = client.sync(TestDirectory, {}).optimistic({
      key: "b",
      apply: appendAgent({ id: "b", title: "Beta", provider: "codex" }),
      settled: (state) => state.byId.has("b"),
    });

    expect(first.snapshot().data?.items.map((item) => item.id)).toEqual(["a", "b"]);
    expect(second.snapshot().data?.items.map((item) => item.id)).toEqual(["a", "b"]);
    expect(first.snapshot().pending).toEqual(new Set(["b"]));

    // Persistence only keeps authoritative server state, never optimistic overlays.
    const persisted = await persistence.load(JSON.stringify([TestDirectory.prefix, "foreground"]));
    expect(
      (persisted?.state as { items: DirectoryAgent[] } | undefined)?.items.map((item) => item.id),
    ).toEqual(["a"]);

    pending.rollback();
    expect(first.snapshot().data?.items.map((item) => item.id)).toEqual(["a"]);
    expect(second.snapshot().data?.items.map((item) => item.id)).toEqual(["a"]);
    expect(first.snapshot().pending).toEqual(new Set());
  });

  test("drops immediately with zero extra sync requests when commit sees authoritative state already settled", async () => {
    const { source, host } = startDirectory([{ id: "a", title: "Alpha", provider: "claude" }]);
    const client = await connect(host, undefined);
    const directory = watch(client.sync(TestDirectory, {}));
    await directory.ready();
    expect(host.received("test.directory.sync.request")).toHaveLength(1);

    const handle = client.sync(TestDirectory, {}).optimistic({
      key: "b",
      apply: appendAgent({ id: "b", title: "Beta", provider: "codex" }),
      settled: (state) => state.byId.has("b"),
    });

    // Server publishes the live update before commit() runs.
    source.set({ id: "b", title: "Beta", provider: "codex" });
    await expect.poll(() => idsOf(directory)).toEqual(["a", "b"]);
    // Still pending until commit(), with no duplicate row.
    expect(directory.snapshot().pending).toEqual(new Set(["b"]));

    handle.commit();
    expect(idsOf(directory)).toEqual(["a", "b"]);
    expect(directory.snapshot().pending).toEqual(new Set());
    expect(host.received("test.directory.sync.request")).toHaveLength(1);
  });

  test("holds committed overlay without flashing until catch-up confirms, and drops ghosts when host never kept the item", async () => {
    const { source, host } = startDirectory([{ id: "a", title: "Alpha", provider: "claude" }]);
    const client = await connect(host, undefined);
    const directory = watch(client.sync(TestDirectory, {}));
    await directory.ready();

    // Case 1: commit arrives before live update (drop the live frame so catch-up delivers it).
    const connection = currentConnection(host);
    connection.rewriteNext(ofType("test.directory.update"), () => null);
    const seenIds: string[][] = [];
    const unsub = directory.store.subscribe(() => {
      seenIds.push(idsOf(directory));
    });
    cleanups.push(unsub);

    const first = directory.store.optimistic({
      key: "b",
      apply: appendAgent({ id: "b", title: "Beta", provider: "codex" }),
      settled: (state) => state.byId.has("b"),
    });
    source.set({ id: "b", title: "Beta", provider: "codex" });
    first.commit();

    // Never flashed back to ["a"] while catching up.
    await expect.poll(() => directory.snapshot().pending.size).toBe(0);
    expect(directory.snapshot().data?.items.map((item) => item.id)).toEqual(["a", "b"]);
    expect(seenIds.every((ids) => ids.includes("b"))).toBe(true);

    // Case 2: host immediately removed/dispatched the item so authoritative state never contains "c".
    const ghost = directory.store.optimistic({
      key: "c",
      apply: appendAgent({ id: "c", title: "Gamma", provider: "codex" }),
      settled: (state) => state.byId.has("c"),
    });
    expect(directory.snapshot().data?.items.map((item) => item.id)).toEqual(["a", "b", "c"]);
    ghost.commit();

    // Catch-up runs strictly after commit() and clears the overlay cleanly instead of sticking.
    await expect.poll(() => directory.snapshot().pending.size).toBe(0);
    expect(directory.snapshot().data?.items.map((item) => item.id)).toEqual(["a", "b"]);
  });

  test("stacks multiple concurrent overlays, rolls back one independently, and survives reconnect", async () => {
    const { source, host } = startDirectory([{ id: "a", title: "Alpha", provider: "claude" }]);
    const client = await connect(host, undefined);
    const directory = watch(client.sync(TestDirectory, {}));
    await directory.ready();

    const first = directory.store.optimistic({
      key: "b",
      apply: appendAgent({ id: "b", title: "Beta", provider: "codex" }),
      settled: (state) => state.byId.has("b"),
    });
    const second = directory.store.optimistic({
      key: "c",
      apply: appendAgent({ id: "c", title: "Gamma", provider: "codex" }),
      settled: (state) => state.byId.has("c"),
    });
    expect(directory.snapshot().data?.items.map((item) => item.id)).toEqual(["a", "b", "c"]);
    expect(directory.snapshot().pending).toEqual(new Set(["b", "c"]));

    first.rollback();
    expect(directory.snapshot().data?.items.map((item) => item.id)).toEqual(["a", "c"]);
    expect(directory.snapshot().pending).toEqual(new Set(["c"]));

    // Overlay survives disconnect + reconnect, then settles once server has it.
    await host.connections[0]!.drop();
    await expect.poll(() => directory.snapshot().status).toBe("stale");
    expect(directory.snapshot().data?.items.map((item) => item.id)).toEqual(["a", "c"]);
    source.set({ id: "c", title: "Gamma", provider: "codex" });
    await directory.ready();
    second.commit();
    expect(directory.snapshot().data?.items.map((item) => item.id)).toEqual(["a", "c"]);
    expect(directory.snapshot().pending).toEqual(new Set());
  });
});
// The peer speaks only the sync contract exercised here. All requests and live
// updates still pass through the client's transport, subscriptions, and reducers.
type Message = { type: string; payload?: unknown };
type Filter = ReadonlySet<string> | undefined;
type Request = SyncRequest<unknown>;
type Read = Omit<SyncResponsePayload<unknown, unknown>, "requestId" | "error">;
type Emit = (epoch: string, seq: number, event: unknown) => void;
type Peer = {
  read(request: Request, filter: Filter): Read;
  listen(args: unknown, filter: Filter, emit: Emit): () => void;
};
type SyncTestRoute<Session> = {
  resource: SyncDescriptor;
  backend: Peer;
  project?: (session: Session) => Filter;
  authorize?: () => void;
};
const syncRoute = <Session,>(route: SyncTestRoute<Session>) => route;

type SyncTestConnection = {
  sent: Message[];
  received: Array<Message & Partial<Request>>;
  drop(): Promise<void>;
  rewriteNext(match: (message: Message) => boolean, rewrite: (message: Message) => Message | null): void;
};
type SyncTestHost<Session> = {
  connections: SyncTestConnection[];
  transportFactory(session: Session): DaemonTransportFactory;
  received(type: string): Message[];
  close(): Promise<void>;
};

function createSyncTestHost<Session>(options: {
  routes: SyncTestRoute<Session>[]; features?: Record<string, boolean>;
}): SyncTestHost<Session> {
  const connections: SyncTestConnection[] = [];
  let id = 0;
  return {
    connections,
    received: (type) => connections.flatMap((wire) => wire.received.filter((msg) => msg.type === type)),
    async close() { await Promise.all(connections.map((wire) => wire.drop())); },
    transportFactory: (session) => () => {
      const sent: Message[] = [];
      const received: SyncTestConnection["received"] = [];
      const rewriteRules: Array<{
        match: (msg: Message) => boolean; rewrite: (msg: Message) => Message | null;
      }> = [];
      const subs = new Map<string, () => void>();
      let open: () => void = () => {};
      let close: (event?: unknown) => void = () => {};
      let message: Parameters<DaemonTransport["onMessage"]>[0] = () => {};
      let closed = false;
      const reply = (type: string, payload: unknown) => {
        const frame = { type, payload };
        const index = rewriteRules.findIndex((rule) => rule.match(frame));
        const rewritten = index < 0 ? frame : rewriteRules.splice(index, 1)[0]!.rewrite(frame);
        if (!rewritten || closed) return;
        sent.push(rewritten);
        void message(JSON.stringify({ type: "session", message: rewritten }), false);
      };
      const drop = () => {
        if (closed) return;
        closed = true;
        for (const stop of subs.values()) stop();
        subs.clear();
        close({ code: 1001 });
      };
      const transport: DaemonTransport = {
        onOpen: (handler) => { open = handler; return () => {}; },
        onClose: (handler) => { close = handler; return () => {}; },
        onMessage: (handler) => { message = handler; return () => {}; },
        onError: () => () => {},
        close: drop,
        send(data) {
          if (typeof data !== "string") return;
          const frame = JSON.parse(data);
          queueMicrotask(() => {
            if (closed) return;
            if (frame.type === "hello") {
              reply("status", { status: "server_info", serverId: "sync-test-peer", hostname: null,
                version: null, features: { ownedSubscriptions: true, ...options.features } });
              return;
            }
            if (frame.type !== "session") return;
            const req = frame.message as Message & Request & { subscriptionId?: string };
            received.push(req);
            if (req.type === "subscription.release.request") {
              const key = req.subscriptionId ?? "";
              const stop = subs.get(key);
              stop?.();
              subs.delete(key);
              reply("subscription.release.response",
                { requestId: req.requestId, subscriptionId: key, released: Boolean(stop) });
              return;
            }
            const route = options.routes.find(({ resource }) => resource.requestType === req.type);
            if (!route) return;
            const { resource, backend } = route;
            try {
              route.authorize?.();
              const filter = route.project?.(session);
              const result = backend.read(req, filter);
              let subscriptionId: string | undefined;
              if (req.subscribe && result.sync) {
                subscriptionId = "fixture-sub-" + ++id;
                let previous = result.sync.headSeq;
                subs.set(subscriptionId, backend.listen(req.args, filter, (epoch, seq, event) => {
                  const prevSeq = previous;
                  previous = seq;
                  reply(resource.updateType, { subscriptionId, epoch, seq, prevSeq, event });
                }));
              }
              reply(resource.responseType, { ...result, requestId: req.requestId, subscriptionId, error: null });
            } catch (error) {
              reply(resource.responseType, { requestId: req.requestId, error: (error as Error).message });
            }
          });
        },
      };
      connections.push({ sent, received, async drop() { drop(); }, rewriteNext(match, rewrite) {
        rewriteRules.push({ match, rewrite });
      } });
      queueMicrotask(() => { if (!closed) open(); });
      return transport;
    },
  };
}

type Collection<T, Meta> = { items: T[]; meta: Meta };
function collectionPeer<T extends { id: string }, Meta>(options: {
  key: (args: unknown) => string;
  select: (args: unknown, filter: Filter, state: Collection<T, Meta>) => Collection<T, Meta>;
  source: { list(): Collection<T, Meta>; onChange(listener: () => void): () => void };
  maxRetainedPartitions?: number;
  onActiveChange?: (args: unknown, active: boolean) => void;
}): Peer & { close(): void } {
  const partitions = new Map<string, {
    epoch: string; history: Collection<T, Meta>[]; listeners: Set<() => void>;
  }>();
  const partition = (args: unknown) => {
    const key = options.key(args);
    let view = partitions.get(key);
    if (!view) {
      view = { epoch: randomUUID(), history: [options.source.list()], listeners: new Set() };
      partitions.set(key, view);
    }
    return view;
  };
  const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
  const delta = (before: Collection<T, Meta>, after: Collection<T, Meta>, seq: number) => ({
    upserts: after.items.filter((row) => !same(row, before.items.find((item) => item.id === row.id)))
      .map((value) => ({ seq, value })),
    removals: before.items.filter((row) => !after.items.some((item) => item.id === row.id))
      .map(({ id }) => ({ id, seq })),
    ...(!same(before.meta, after.meta) ? { meta: after.meta } : {}),
  });
  const close = options.source.onChange(() => {
    for (const view of partitions.values()) {
      view.history.push(options.source.list());
      for (const listener of view.listeners) listener();
    }
  });
  return {
    close,
    read(request, filter) {
      const view = partition(request.args);
      const headSeq = view.history.length;
      const current = options.select(request.args, filter, view.history.at(-1)!);
      const cursor = request.sync;
      const old = cursor?.epoch === view.epoch ? view.history[cursor.afterSeq - 1] : undefined;
      const meta = { epoch: view.epoch, headSeq };
      if (old) return { sync: { ...meta, mode: "changes" },
        delta: delta(options.select(request.args, filter, old), current, headSeq) };
      return {
        sync: { ...meta, mode: "snapshot", reason: cursor ? "epoch_changed" : "no_cursor" },
        snapshot: { items: current.items.map((value) => ({ seq: headSeq, value })), meta: current.meta },
      };
    },
    listen(args, filter, emit) {
      const view = partition(args);
      if (!view.listeners.size) options.onActiveChange?.(args, true);
      let previous = options.select(args, filter, view.history.at(-1)!);
      const listener = () => {
        const next = options.select(args, filter, view.history.at(-1)!);
        if (!same(previous, next)) emit(view.epoch, view.history.length, delta(previous, next, view.history.length));
        previous = next;
      };
      view.listeners.add(listener);
      return () => {
        view.listeners.delete(listener);
        if (!view.listeners.size) options.onActiveChange?.(args, false);
        const limit = options.maxRetainedPartitions ?? Infinity;
        for (const [key, cached] of partitions) {
          if (partitions.size <= limit) break;
          if (!cached.listeners.size) partitions.delete(key);
        }
      };
    },
  };
}

type DirectoryAgent = { id: string; title: string; provider: string; background?: boolean };
type DirectoryArgs = { includeBackground?: boolean };
const TestDirectory = defineSyncCollection<"test.directory", DirectoryArgs, DirectoryAgent, Record<string, never>>({
  prefix: "test.directory", key: ({ includeBackground }) => includeBackground ? "all" : "foreground",
  itemId: (item) => item.id, compare: (a, b) => a.title.localeCompare(b.title),
});

function createDirectorySource(initial: DirectoryAgent[]) {
  const rows = new Map(initial.map((row) => [row.id, row]));
  const listeners = new Set<() => void>();
  const notify = () => { for (const listener of listeners) listener(); };
  return {
    reads: 0,
    list() { this.reads++; return { items: [...rows.values()], meta: {} }; },
    set(row: DirectoryAgent) { rows.set(row.id, row); notify(); },
    delete(id: string) { rows.delete(id); notify(); },
    onChange(listener: () => void) { listeners.add(listener); return () => { listeners.delete(listener); }; },
  };
}
function createDirectoryBackend(source: ReturnType<typeof createDirectorySource>, options: {
  onActiveChange?: (args: DirectoryArgs, active: boolean) => void;
  maxRetainedPartitions?: number;
} = {}) {
  return collectionPeer({
    key: (args) => TestDirectory.key(args as DirectoryArgs),
    select: (args, providers, { items, meta }) => ({
      items: items.filter((row) => ((args as DirectoryArgs).includeBackground || !row.background)
        && (!providers || providers.has(row.provider))),
      meta,
    }),
    source,
    maxRetainedPartitions: options.maxRetainedPartitions,
    onActiveChange: (args, active) => options.onActiveChange?.(args as DirectoryArgs, active),
  });
}

type TimelineRow = { id: string; seq: number; text: string };
type TimelineState = { rows: TimelineRow[] };
type TimelineEvent = { kind: "put"; row: TimelineRow } | { kind: "retire"; fromSeq: number };
type TimelineStore = { epoch: string; events(): TimelineEvent[]; append(event: TimelineEvent): void; close(): void };
type TimelineArgs = { agentId: string };
const TestTimeline = defineSyncStream<"test.timeline", TimelineArgs, TimelineState, TimelineEvent[], TimelineEvent>({
  prefix: "test.timeline", key: (args) => args.agentId,
});

function applyEvent(state: TimelineState, event: TimelineEvent): TimelineState {
  if (event.kind === "retire") return { rows: state.rows.filter((row) => row.seq < event.fromSeq) };
  return mergePage(state, { rows: [event.row] });
}
function mergePage(state: TimelineState, page: TimelineState): TimelineState {
  return { rows: [...new Map([...state.rows, ...page.rows].map((row) => [row.id, row])).values()]
    .sort((a, b) => a.seq - b.seq) };
}
const timelineReducer = {
  applySnapshot: (snapshot: TimelineState) => snapshot,
  applyDelta: (state: TimelineState, events: TimelineEvent[]) => events.reduce(applyEvent, state),
  applyLive: applyEvent,
  applyOlderPage: mergePage,
};

function createMemoryTimelineStore(): TimelineStore {
  const events: TimelineEvent[] = [];
  return { epoch: randomUUID(), events: () => events.slice(), append: (event) => { events.push(event); }, close() {} };
}
function openSqliteTimelineStore(path: string): TimelineStore {
  const db = new DatabaseSync(path);
  db.exec("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;");
  db.exec("CREATE TABLE IF NOT EXISTS identity (id INTEGER PRIMARY KEY, epoch TEXT NOT NULL);"
    + "CREATE TABLE IF NOT EXISTS events (seq INTEGER PRIMARY KEY, body TEXT NOT NULL);");
  db.prepare("INSERT OR IGNORE INTO identity VALUES (1, ?)").run(randomUUID());
  const epoch = db.prepare("SELECT epoch FROM identity WHERE id = 1").get()!.epoch as string;
  const select = db.prepare("SELECT body FROM events ORDER BY seq");
  const insert = db.prepare("INSERT INTO events (body) VALUES (?)");
  return {
    epoch,
    events: () => select.all().map(({ body }) => JSON.parse(body as string) as TimelineEvent),
    append: (event) => { insert.run(JSON.stringify(event)); },
    close: () => db.close(),
  };
}
function createTimelineBackend(store: TimelineStore): Peer & {
  append(id: string, text: string): void;
  update(id: string, text: string): void;
  retire(fromSeq: number): void;
} {
  const listeners = new Set<Emit>();
  let seq = store.events().length;
  const rows = () => store.events().reduce<TimelineState>(applyEvent, { rows: [] }).rows;
  const append = (event: TimelineEvent) => {
    store.append(event);
    seq += 1;
    for (const emit of listeners) emit(store.epoch, seq, event);
  };
  return {
    append(id, text) { append({ kind: "put", row: { id, seq: seq + 1, text } }); },
    update(id, text) {
      const existing = rows().find((row) => row.id === id);
      if (!existing) throw new Error("No such fixture timeline row");
      append({ kind: "put", row: { ...existing, text } });
    },
    retire(fromSeq) { append({ kind: "retire", fromSeq }); },
    read(request) {
      const events = store.events();
      const { page, sync } = request;
      const limit = page?.limit ?? 100;
      const meta = { epoch: store.epoch, headSeq: events.length };
      if (page?.direction !== "before" && sync?.epoch === store.epoch) {
        const delta = events.slice(sync.afterSeq, sync.afterSeq + limit);
        const headSeq = sync.afterSeq + delta.length;
        return { sync: { ...meta, mode: "changes", headSeq, hasNewer: headSeq < events.length }, delta };
      }
      const candidates = events.reduce<TimelineState>(applyEvent, { rows: [] }).rows
        .filter((row) => page?.direction !== "before" || row.seq < (page.cursor ?? Infinity));
      const pageRows = candidates.slice(-limit);
      return {
        sync: { ...meta, mode: "snapshot", startSeq: pageRows[0]?.seq, hasOlder: candidates.length > limit },
        snapshot: { rows: pageRows },
      };
    },
    listen(_args, _filter, emit) { listeners.add(emit); return () => { listeners.delete(emit); }; },
  };
}
