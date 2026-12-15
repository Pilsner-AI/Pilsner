import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { buildSidebarWorkspaceGroups } from "@/components/sidebar/sidebar-projection";
import { RustSidebarProjection } from "@/components/sidebar/rust-sidebar-projection";
import { filterWorkspacesByLabels } from "@/components/sidebar/sidebar-labels";
import { createWorkspaceRanker } from "@/command-center/workspace-search";
import {
  processAgentStreamEvents,
  processTimelineResponse,
  type AgentStreamReducerEvent,
  type ProcessTimelineResponseInput,
} from "@/timeline/session-stream-reducers";
import type { StreamItem } from "@/types/stream";
import type { CommandCenterWorkspaceResult } from "@/command-center/results";
import {
  rememberSidebarEntryChanges,
  type SidebarWorkspaceEntry,
} from "@/hooks/sidebar-workspaces-view-model";
import { bindWorkspaceEngine, type WorkspaceTiming } from "./workspace-engine";

const wasm = process.env.PILSNER_TEST_WORKSPACE_WASM;
async function rust(profile?: Parameters<typeof bindWorkspaceEngine>[1]) {
  const { instance } = await WebAssembly.instantiate(readFileSync(wasm!), {});
  return bindWorkspaceEngine(
    instance.exports as unknown as Parameters<typeof bindWorkspaceEngine>[0],
    profile
  );
}

function sidebarRow(
  key: string,
  partial: Partial<SidebarWorkspaceEntry>
): SidebarWorkspaceEntry {
  return {
    workspaceKey: key,
    projectViewKey: "p",
    name: key,
    statusBucket: "done",
    statusEnteredAt: null,
    createdAt: null,
    lastUserMessageAt: null,
    labels: [],
    ...partial,
  } as SidebarWorkspaceEntry;
}

describe.runIf(Boolean(wasm))("Rust workspace projections", () => {
  it("uses one live recovery plan and applies overlapping canonical rewinds by anchor", async () => {
    const call = await rust();
    const requests: object[] = [];
    const engine: typeof call = <Result>(request: object) => {
      requests.push(request);
      const plan = call<Result>(request);
      expect(plan).toBeDefined();
      return plan;
    };
    const positioned = (id: string, anchorSeq: number, seq = anchorSeq): StreamItem => ({
      id,
      kind: "assistant_message",
      text: id,
      timestamp: new Date(0),
      timelineCursor: { epoch: "one", anchorSeq, seq },
    });
    const stable = positioned("retained root", 1, 5);
    const retired = positioned("retired row", 2);
    const boundary = positioned("outside retirement", 7);
    const makeEvent = (
      seq: number,
      epoch = "one",
      event: AgentStreamReducerEvent["event"] = {
        type: "timeline",
        provider: "claude",
        item: { type: "assistant_message", text: "live", messageId: "stream" },
      },
    ): AgentStreamReducerEvent => ({ seq, epoch, event, timestamp: new Date(seq) });
    const live = {
      events: [
        makeEvent(6),
        makeEvent(5, "two", { type: "rewind", retireFromSeq: 1 }),
        makeEvent(5, "one", { type: "rewind", retireFromSeq: 2 }),
        makeEvent(5),
      ],
      currentTail: [stable, retired],
      currentHead: [],
      currentCursor: { epoch: "one", startSeq: 1, endSeq: 4 },
    };
    const applied = processAgentStreamEvents(live, engine);
    expect(applied).toEqual(processAgentStreamEvents(live, () => undefined));
    expect(applied.tail).toEqual([stable]);
    expect(applied.tail[0]).toBe(stable);
    expect(applied.sideEffects).toEqual([{ type: "catch_up", cursor: { epoch: "one", endSeq: 4 } }]);
    expect(applied.cursor?.endSeq).toBe(5);

    const switched = {
      ...live,
      currentTail: applied.tail,
      currentCursor: applied.cursor!,
      events: [makeEvent(2, "two"), makeEvent(1, "two"), makeEvent(2, "two")],
    };
    const reset = processAgentStreamEvents(switched, engine);
    expect(reset).toEqual(processAgentStreamEvents(switched, () => undefined));
    expect(reset.cursor).toEqual({ epoch: "two", startSeq: 1, endSeq: 2 });
    expect(reset.tail).not.toContain(stable);

    const page: ProcessTimelineResponseInput = {
      payload: {
        agentId: "fixture",
        direction: "tail",
        projection: "projected",
        reset: false,
        epoch: "one",
        window: { minSeq: 1, maxSeq: 7, nextSeq: 8 },
        startCursor: null,
        endCursor: null,
        entries: [],
        error: null,
        hasNewer: false,
        hasOlder: false,
        retirements: [{ seq: 7, retireFromSeq: 4 }, { seq: 5, retireFromSeq: 2 }],
      },
      currentTail: [stable, retired, positioned("overlap", 4), boundary],
      currentHead: [],
      currentCursor: { epoch: "one", startSeq: 1, endSeq: 7 },
      isInitializing: false,
      hasActiveInitDeferred: false,
      initRequestDirection: "tail",
      sendingClientMessageIds: [],
    };
    const recovered = processTimelineResponse(page, engine);
    expect(recovered).toEqual(processTimelineResponse(page, () => undefined));
    expect(recovered.tail).toEqual([stable, boundary]);
    expect(recovered.tail[0]).toBe(stable);
    expect(recovered.tail[1]).toBe(boundary);
    expect(requests).toMatchObject([
      { kind: "timeline_batch" },
      { kind: "timeline_batch" },
      { kind: "timeline_retirements", ranges: [[4, 7], [2, 5]] },
    ]);
  });

  it("keeps locale order, visible row order, groups and unpinned activity across a delta", async () => {
    const call = await rust();
    const requests: object[] = [];
    const engine: typeof call = (request) => {
      requests.push(request);
      return call(request);
    };
    const projection = new RustSidebarProjection(engine);
    const first = new Date(10);
    const second = new Date(20);
    const third = new Date(30);
    const entries = new Map<string, SidebarWorkspaceEntry>([
      [
        "s:21",
        sidebarRow("s:21", {
          name: "Workspace 21",
          labels: ["Urgent"],
          statusBucket: "attention",
          createdAt: first,
        }),
      ],
      [
        "s:2",
        sidebarRow("s:2", {
          name: "Workspace 2",
          statusBucket: "running",
          statusEnteredAt: second,
        }),
      ],
      [
        "s:a",
        sidebarRow("s:a", {
          name: "\u00c9clair",
          projectViewKey: "other",
          labels: ["urgent"],
          statusBucket: "failed",
          lastUserMessageAt: third,
        }),
      ],
      [
        "s:b",
        sidebarRow("s:b", {
          name: "Eclair",
          projectViewKey: "other",
          background: true,
          statusBucket: "needs_input",
        }),
      ],
    ]);
    const projectNames = new Map([
      ["p", "Project 2"],
      ["other", "\u00c9clair"],
    ]);
    const pins = { pinnedWorkspaceKeys: ["s:a"], pinnedAtByKey: {} };
    const input = {
      entries,
      projectNames,
      projects: [],
      labels: [],
      pinned: pins.pinnedWorkspaceKeys,
      showBackground: false,
    };
    for (const sort of [
      undefined,
      "created",
      "lastPrompt",
      "status",
      "statusChange",
    ] as const) {
      for (const mode of ["none", "status"] as const) {
        const output = projection.project({ ...input, mode, sort });
        const subset = new Map(
          [...entries].filter(([, row]) => !row.background)
        );
        const fallback = buildSidebarWorkspaceGroups({
          groupMode: mode,
          pinnedKeys: pins,
          workspaceEntriesByKey: subset,
          projectNamesByViewKey: projectNames,
          workspaceSort: sort ?? "created",
          workspaceSortSupported: sort !== undefined,
          t: (key: string) => key,
        } as unknown as Parameters<typeof buildSidebarWorkspaceGroups>[0]);
        expect(output?.visible).toEqual([...subset.keys()]);
        expect(
          output?.groups.map(({ status, keys }) => [status ?? "all", keys])
        ).toEqual(
          fallback.map(({ key, rows }) => [
            key,
            rows.map(({ workspaceKey }) => workspaceKey),
          ])
        );
      }
    }
    const filtered = projection.project({
      ...input,
      mode: "project",
      sort: undefined,
      labels: ["urgent"],
    });
    expect(filtered?.visible).toEqual(
      filterWorkspacesByLabels({
        workspaces: [...entries.values()].filter((row) => !row.background),
        labels: ["urgent"],
      }).map((row) => row.workspaceKey)
    );
    expect(filtered?.projectStatus).toEqual([["p", "attention"]]);
    const changed = new Map(entries);
    changed.set("s:2", { ...entries.get("s:2")!, statusBucket: "needs_input" });
    expect(
      projection.project({
        ...input,
        entries: changed,
        mode: "project",
        sort: undefined,
      })?.projectStatus
    ).toEqual([["p", "needs_input"]]);
    expect(requests.at(-1)).toMatchObject({
      changed: [{ key: "s:2" }],
      removed: [],
    });
    projection.dispose();
  });

  it("matches the inherited workspace/agent ranking through a sequence of queries and updates", async () => {
    const call = await rust();
    const native = createWorkspaceRanker(call);
    const fallback = createWorkspaceRanker();
    const row = (
      id: string,
      title: string,
      subtitle: string,
      agents: string[],
      time: number
    ): CommandCenterWorkspaceResult =>
      ({
        id,
        title,
        subtitle,
        agents: agents.map((title, i) => ({
          id: String(i),
          title,
          provider: "mock",
        })),
        activityAt: new Date(time),
        run: () => {},
        openAgent: () => {},
      } as unknown as CommandCenterWorkspaceResult);
    let rows = [
      row(
        "4",
        "Payment",
        "feature/checkout",
        ["Login task", "Login tests"],
        100
      ),
      row("2", "Label as Design", "design plan", ["Browser fixture"], 50),
      row(
        "1",
        "\u00c9clair \u{1f34b}",
        "Project 9",
        ["\u0130stanbul test"],
        80
      ),
      row("3", "Login", "Payment approvals", ["Fix login"], 120),
      row("5", "labdesign task", "feature/staging", ["Payment login"], 0),
    ];
    const shape = (results: readonly CommandCenterWorkspaceResult[]) =>
      results.map((result) => [result.id, result.matchedAgent?.id]);
    for (const query of [
      "",
      "l",
      "lo",
      "log",
      "login payment",
      "fixture",
      "labdes",
      "lab des",
      "\u00e9cl",
      "\u{1f34b}",
      "istanbul",
      "PR #42",
    ]) {
      expect(shape(native(rows, query))).toEqual(shape(fallback(rows, query)));
    }
    rows = rows.slice(1);
    rows[1] = {
      ...rows[1],
      agents: [{ id: "added", title: "Logging payment", provider: "mock" }],
    };
    for (const query of ["log", "payment log", "unmatched"]) {
      expect(shape(native(rows, query))).toEqual(shape(fallback(rows, query)));
    }
    native.dispose?.();
  });
});

it.runIf(Boolean(wasm && process.env.PILSNER_PROFILE_WORKSPACE_WASM))(
  "profiles the same 5000 workspace updates and queries in Rust and TypeScript",
  async () => {
    const call = await rust();
    const native = createWorkspaceRanker(call);
    const fallback = createWorkspaceRanker();
    const rows = Array.from(
      { length: 5000 },
      (_, i) =>
        ({
          id: String(i),
          title: `Workspace ${i} workspace suite`,
          subtitle: `Project ${i % 31} branch/update`,
          activityAt: new Date(i % 1024),
          agents: ["Backend audit", "Frontend review", "Build deploy"].map(
            (title, j) => ({
              id: String(j),
              provider: "mock",
              title: title + " " + (i % 137),
            })
          ),
          run: () => {},
          openAgent: () => {},
        } as unknown as CommandCenterWorkspaceResult)
    );
    const queries = Array.from(
      { length: 40 },
      (_, i) => `backend audit ${(i * 7) % 137}`
    );
    const measure = <T>(fn: () => T): [number, T] => {
      const start = performance.now();
      const value = fn();
      return [performance.now() - start, value];
    };
    const [index] = measure(() => native(rows, "backend audit starter"));
    fallback(rows, "backend audit starter");
    const [nativeTime, nativeOutput] = measure(() =>
      queries.map((query) =>
        native(rows, query).map((row) => [row.id, row.matchedAgent?.id])
      )
    );
    const [tsTime, tsOutput] = measure(() =>
      queries.map((query) =>
        fallback(rows, query).map((row) => [row.id, row.matchedAgent?.id])
      )
    );
    expect(nativeOutput).toEqual(tsOutput);

    const phase: WorkspaceTiming[] = [];
    const timed = await rust((_, timing) => phase.push(timing));
    const projection = new RustSidebarProjection(timed);
    const full = new RustSidebarProjection((request) =>
      timed({ ...request, incremental: false })
    );
    const entries = new Map(
      rows.map((row, i) => [
        row.id,
        sidebarRow(row.id, {
          name: row.title,
          statusBucket: i % 2 === 0 ? "waiting" : "running",
          statusEnteredAt: row.activityAt,
        }),
      ])
    );
    const projectNames = new Map([["p", "Project"]]);
    const input = {
      entries,
      projectNames,
      mode: "status" as const,
      sort: "status" as const,
      showBackground: true,
      projects: [],
      labels: [],
      pinned: [],
    };
    const [sidebarIndex] = measure(() => projection.project(input));
    let prior = entries;
    const deltas = Array.from({ length: 40 }, (_, i) => {
      const next = new Map(prior);
      const key = String(i * 71);
      next.set(key, { ...prior.get(key)!, statusBucket: "needs_input" });
      rememberSidebarEntryChanges(prior, next, [key]);
      prior = next;
      return next;
    });
    phase.length = 0;
    const [sidebarNative, finalNative] = measure(() =>
      deltas.map((entries) => projection.project({ ...input, entries }))
    );
    const sumPhases = () =>
      phase.reduce(
        (acc, row) => ({
          encodeMs: acc.encodeMs + row.encodeMs,
          wasmMs: acc.wasmMs + row.wasmMs,
          decodeMs: acc.decodeMs + row.decodeMs,
          inputBytes: acc.inputBytes + row.inputBytes,
          outputBytes: acc.outputBytes + row.outputBytes,
        }),
        { encodeMs: 0, wasmMs: 0, decodeMs: 0, inputBytes: 0, outputBytes: 0 }
      );
    const patchPhases = sumPhases();
    full.project(input);
    phase.length = 0;
    const [sidebarFull, finalFull] = measure(() =>
      deltas.map((entries) => full.project({ ...input, entries }))
    );
    const fullPhases = sumPhases();
    expect(finalFull).toEqual(finalNative);
    const [sidebarTs, finalTs] = measure(() =>
      deltas.map((entries) =>
        buildSidebarWorkspaceGroups({
          groupMode: "status",
          pinnedKeys: { pinnedWorkspaceKeys: [], pinnedAtByKey: {} },
          workspaceEntriesByKey: entries,
          projectNamesByViewKey: projectNames,
          workspaceSort: "status",
          workspaceSortSupported: true,
          t: (key: string) => key,
        } as unknown as Parameters<typeof buildSidebarWorkspaceGroups>[0])
      )
    );
    expect(
      finalNative.map((value) => value?.groups.map((group) => group.keys))
    ).toEqual(
      finalTs.map((groups) =>
        groups.map((group) => group.rows.map((row) => row.workspaceKey))
      )
    );
    console.info(
      JSON.stringify({
        workspaceCount: rows.length,
        iterations: queries.length,
        wasmSearchIndexMs: index,
        wasmSearchMs: nativeTime,
        typescriptSearchMs: tsTime,
        wasmSidebarIndexMs: sidebarIndex,
        wasmSidebarPatchMs: sidebarNative,
        wasmSidebarFullMs: sidebarFull,
        typescriptSidebarMs: sidebarTs,
        patchPhases,
        fullPhases,
      })
    );
    native.dispose?.();
    projection.dispose();
    full.dispose();
  },
  20_000
);
