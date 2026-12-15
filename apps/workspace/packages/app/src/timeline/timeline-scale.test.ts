import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { expect, it } from "vitest";
import { bindWorkspaceEngine } from "@/runtime/workspace-engine";
import {
  processAgentStreamEvents,
  processTimelineResponse,
  type ProcessTimelineResponseInput,
} from "./session-stream-reducers";

const binary = process.env.PILSNER_SCALE_BIN;
const publicDir = fileURLToPath(new URL("../../public", import.meta.url));
const count = 100_000;
const limit = 200;
const marks = new Map([
  [20_011, 19_991],
  [40_011, 39_991],
  [60_011, 59_991],
  [80_011, 79_991],
]);
const retiredBy = (seq: number) =>
  [...marks].find(([mark, start]) => seq >= start && seq < mark)?.[0];
const content = (seq: number) => !marks.has(seq) && !retiredBy(seq);
const token = (seq: number) => `[source-${seq}]`;
type Payload = ProcessTimelineResponseInput["payload"];
type Page = Payload & {
  startCursor: { epoch: string; seq: number } | null;
  endCursor: { epoch: string; seq: number } | null;
};

function stats(values: number[]) {
  const sorted = values.toSorted((a, b) => a - b);
  return Object.fromEntries(
    [50, 95, 99].map((q) => [
      "p" + q,
      Number(sorted[Math.ceil((q * sorted.length) / 100) - 1]!.toFixed(2)),
    ])
  );
}

it.runIf(Boolean(binary))(
  "pages and reconciles a 100,000-record canonical conversation",
  async () => {
    const home = mkdtempSync(join(tmpdir(), "pilsner-timeline-scale-"));
    const cwd = join(home, "project");
    const agentId = "agt_timeline_fixture";
    const password = randomUUID();
    mkdirSync(cwd);
    writeFileSync(join(home, "password"), password, { mode: 0o600 });
    writeFileSync(
      join(home, "config.json"),
      JSON.stringify({
        listen: "127.0.0.1:0",
        passwordFile: join(home, "password"),
        providers: Object.fromEntries(
          ["claude", "codex", "copilot", "omp", "opencode", "pi"].map((id) => [
            id,
            { disabled: true, probe: false },
          ])
        ),
      })
    );
    const cli = (...args: string[]) =>
      JSON.parse(
        execFileSync(binary!, ["--home", home, "--json", ...args], {
          timeout: 15_000,
          env: { PATH: "/nonexistent", HOME: home, NODE_ENV: "test" },
          encoding: "utf8",
        })
      );

    const wasm = readFileSync(join(publicDir, "pilsner-engine.wasm"));
    const workerJs = readFileSync(join(publicDir, "pilsner-worker.js"));
    const server = createServer((request, response) => {
      if (request.url === "/pilsner-engine.wasm") {
        response.setHeader("Content-Type", "application/wasm");
        response.end(wasm);
      } else if (request.url === "/pilsner-worker.js") {
        response.setHeader("Content-Type", "text/javascript");
        response.end(workerJs);
      } else {
        response.setHeader("Content-Type", "text/html");
        response.end("<!doctype html><title>Timeline scale fixture</title>");
      }
    });
    let browser: Awaited<ReturnType<typeof chromium.launch>> | undefined;
    let ws: WebSocket | undefined;
    let started = false;
    try {
      cli("daemon", "start");
      started = true;
      const { id } = cli(
        "workspace",
        "create",
        cwd,
        "--name",
        "Synthetic scale"
      );
      const db = new DatabaseSync(join(home, "data/pilsner.db"));
      try {
        db.exec("PRAGMA busy_timeout=5000; BEGIN IMMEDIATE");
        db.prepare(
          "INSERT INTO agents(id,workspace_id,provider,title,status,background) VALUES(?,?,? ,? ,?,0)"
        ).run(agentId, id, "codex", "Synthetic scale", "idle");
        const put = db.prepare(
          "INSERT INTO timeline(agent_id,seq,kind,data,retired_by,at) VALUES(?,?,?,?,?,?)"
        );
        for (let seq = 1; seq <= count; seq++) {
          const mark = marks.get(seq);
          const kind = mark
            ? "rewind"
            : seq % 10 === 1
            ? "user_message"
            : seq % 10 === 2
            ? "reasoning_delta"
            : "text_delta";
          put.run(
            agentId,
            seq,
            kind,
            JSON.stringify(
              mark ? { retireFromSeq: mark } : { text: token(seq) }
            ),
            retiredBy(seq) ?? null,
            "2026-12-15T00:00:00.000Z"
          );
        }
        db.exec("COMMIT");
      } finally {
        db.close();
      }

      const { listen } = JSON.parse(
        readFileSync(join(home, "runtime/endpoint.json"), "utf8")
      );
      ws = new WebSocket("ws://" + listen + "/ws");
      await new Promise<void>((resolve, reject) => {
        ws!.addEventListener("open", () => resolve(), { once: true });
        ws!.addEventListener(
          "error",
          () => reject(new Error("Fixture WebSocket failed")),
          { once: true }
        );
      });
      const next = (
        body: object,
        filter: (message: {
          type: string;
          payload: Record<string, unknown>;
        }) => boolean
      ) =>
        new Promise<unknown>((resolve, reject) => {
          const timer = setTimeout(() => {
            ws!.removeEventListener("message", receive);
            reject(new Error("Timeline request timed out"));
          }, 10_000);
          function receive(event: MessageEvent) {
            const { message } = JSON.parse(String(event.data));
            if (!message || !filter(message)) return;
            ws!.removeEventListener("message", receive);
            clearTimeout(timer);
            if (message.type === "error")
              reject(new Error(JSON.stringify(message.payload)));
            else resolve(message.payload);
          }
          ws!.addEventListener("message", receive);
          ws!.send(JSON.stringify(body));
        });
      await next(
        {
          type: "hello",
          protocolVersion: 1,
          clientId: randomUUID(),
          clientType: "cli",
          auth: { kind: "password", password },
          capabilities: { timeline_rewind_operations: true },
        },
        ({ type, payload }) =>
          type === "status" && payload.status === "server_info"
      );
      const fetchPage = async (
        direction: Payload["direction"],
        cursor?: Page["startCursor"]
      ) => {
        const requestId = randomUUID();
        return (await next(
          {
            type: "session",
            message: {
              type: "fetch_agent_timeline_request",
              requestId,
              agentId,
              direction,
              limit,
              projection: "canonical",
              ...(cursor ? { cursor } : {}),
            },
          },
          ({ payload }) => payload.requestId === requestId
        )) as Page;
      };

      server.listen(0, "127.0.0.1");
      await once(server, "listening");
      browser = await chromium.launch({ channel: "chrome", headless: true });
      const page = await browser.newPage();
      const address = server.address();
      if (!address || typeof address === "string")
        throw new Error("Fixture server missing address");
      await page.goto("http://127.0.0.1:" + address.port);
      await page.evaluate(() => {
        Object.assign(window, {
          fixtureProjectionWorker: new Worker("/pilsner-worker.js"),
        });
      });
      const project = (entries: Page["entries"]) =>
        page.evaluate(
          (rows: unknown) =>
            new Promise<{ rows: Page["entries"]; elapsed: number }>(
              (resolve, reject) => {
                const worker = (
                  window as typeof window & { fixtureProjectionWorker: Worker }
                ).fixtureProjectionWorker;
                const start = performance.now();
                worker.onmessage = ({ data }) =>
                  data.failed
                    ? reject(
                        new Error(
                          "Production projection worker rejected a page"
                        )
                      )
                    : resolve({
                        rows: data.rows,
                        elapsed: performance.now() - start,
                      });
                worker.onerror = reject;
                worker.postMessage({ id: 1, rows });
              }
            ),
          entries as unknown
        );

      const { instance } = await WebAssembly.instantiate(wasm, {});
      const engine = bindWorkspaceEngine(
        instance.exports as unknown as Parameters<typeof bindWorkspaceEngine>[0]
      );
      const timings = {
        fetch: [] as number[],
        worker: [] as number[],
        reducer: [] as number[],
      };
      let state: ReturnType<typeof processTimelineResponse> | undefined;
      let cursor: Page["startCursor"] = null;
      const observed = new Set<number>();
      const retirementSeqs = new Set<number>();
      const warmup = await fetchPage("tail");
      await project(warmup.entries);
      for (let pageNo = 0; ; pageNo++) {
        if (pageNo > count / limit + 2)
          throw new Error("Paging failed to progress");
        const startedFetch = performance.now();
        const payload = await fetchPage(cursor ? "before" : "tail", cursor);
        timings.fetch.push(performance.now() - startedFetch);
        expect(payload.error).toBeNull();
        for (const { seq } of payload.retirements ?? [])
          retirementSeqs.add(seq);
        for (const { seqStart, seqEnd } of payload.entries) {
          if (
            observed.has(seqStart) ||
            seqStart !== seqEnd ||
            !content(seqStart)
          ) {
            throw new Error("Unexpected canonical row at " + seqStart);
          }
          observed.add(seqStart);
        }
        const { rows, elapsed } = await project(payload.entries);
        timings.worker.push(elapsed);
        const startedReducer = performance.now();
        state = processTimelineResponse(
          {
            payload: { ...payload, projection: "projected", entries: rows },
            currentTail: state?.tail ?? [],
            currentHead: state?.head ?? [],
            currentCursor: state?.cursor ?? undefined,
            isInitializing: pageNo === 0,
            hasActiveInitDeferred: pageNo === 0,
            initRequestDirection: "tail",
            sendingClientMessageIds: [],
          },
          engine
        );
        timings.reducer.push(performance.now() - startedReducer);
        if (!payload.hasOlder) break;
        expect(payload.startCursor?.seq).toBeLessThan(cursor?.seq ?? Infinity);
        cursor = payload.startCursor;
      }

      expect([...retirementSeqs].sort((a, b) => a - b)).toEqual([
        ...marks.keys(),
      ]);
      const expected = Array.from({ length: count }, (_, i) => i + 1).filter(
        content
      );
      expect([...observed].sort((a, b) => a - b)).toEqual(expected);
      const visible = [...state!.tail, ...state!.head].flatMap((item) =>
        "text" in item
          ? [...item.text.matchAll(/\[source-(\d+)\]/g)].map((match) =>
              Number(match[1])
            )
          : []
      );
      expect(visible).toEqual(expected);

      const stale = await fetchPage("after", { epoch: "stale-epoch", seq: 30 });
      expect(stale.reset).toBe(true);
      const live = (seq: number, text: string) => ({
        seq,
        epoch: warmup.epoch,
        timestamp: new Date(seq),
        event: {
          type: "timeline" as const,
          provider: "codex" as const,
          item: {
            type: "assistant_message" as const,
            text,
            messageId: "scale-follow",
          },
        },
      });
      const recovered = processAgentStreamEvents(
        {
          events: [
            live(count + 2, " second"),
            live(count + 1, "First"),
            live(count, "stale"),
          ],
          currentCursor: state!.cursor ?? undefined,
          currentTail: state!.tail,
          currentHead: [],
        },
        engine
      );
      expect(recovered.cursor?.endSeq).toBe(count + 2);
      expect(recovered.head).toMatchObject([{ text: "First second" }]);
      expect(recovered.sideEffects).toEqual([]);
      process.stdout.write(
        JSON.stringify({
          records: count,
          visible: visible.length,
          pages: timings.fetch.length,
          canonicalRoundTripMs: stats(timings.fetch),
          workerMs: stats(timings.worker),
          reducerMs: stats(timings.reducer),
        }) + "\n"
      );
    } finally {
      ws?.close();
      await browser?.close();
      server.close();
      try {
        if (started) cli("daemon", "stop");
      } finally {
        const path = join(home, "runtime/worker.json");
        if (process.platform === "linux" && existsSync(path)) {
          try {
            const { pid } = JSON.parse(readFileSync(path, "utf8"));
            if (
              readFileSync(`/proc/${pid}/cmdline`, "utf8")
                .split("\0")
                .includes(path)
            )
              process.kill(pid, "SIGTERM");
          } catch (error) {
            if (
              !(
                error instanceof Error &&
                "code" in error &&
                ["ENOENT", "ESRCH"].includes(String(error.code))
              )
            )
              throw error;
          }
        }
        rmSync(home, { recursive: true, force: true });
      }
    }
  },
  180_000
);
