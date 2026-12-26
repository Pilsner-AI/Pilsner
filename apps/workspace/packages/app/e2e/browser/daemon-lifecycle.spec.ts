import { randomUUID } from "node:crypto";
import { mkdtemp, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { expect, test, daemonTest as cleanupTest } from "../support/fixtures";
import {
  ownedProcessAlive,
  signalOwnedProcess,
  startIsolatedHostDaemon,
  type OwnedProcess,
} from "../support/helpers/isolated-host-daemon";
import {
  openDaemonOverview,
  restartDaemonInSettings,
  expectDaemonRestartComplete,
  expectDaemonRestartFailed,
  readWorkerPid,
  startProviderProbe,
  openLongLivedTerminal,
  listTerminalIds,
} from "../support/helpers/daemon-lifecycle";

// Page setup takes up to 30 s, then a restart can take DAEMON_RESTART_TIMEOUT_MS to confirm.
test.describe.configure({ timeout: 120_000 });

test("settings restart waits for a replacement worker while retaining the supervisor", async ({
  page,
}, testInfo) => {
  const daemon = await startIsolatedHostDaemon(randomUUID());
  try {
    const supervisor = daemon.getPid();
    const previousWorker = await readWorkerPid(daemon);
    await openDaemonOverview(page, daemon);
    await restartDaemonInSettings(page);
    await expectDaemonRestartComplete(page);
    expect(await readWorkerPid(daemon)).not.toBe(previousWorker);
    expect(daemon.getPid()).toBe(supervisor);
    await page.screenshot({
      path: testInfo.outputPath("restart-confirmed.png"),
      fullPage: true,
    });
  } finally {
    await daemon.close();
  }
});

test("settings restart keeps a terminal", async ({ page }) => {
  const daemon = await startIsolatedHostDaemon(randomUUID());
  try {
    const terminalId = await openLongLivedTerminal(daemon);
    const previousWorker = await readWorkerPid(daemon);
    await openDaemonOverview(page, daemon);
    await restartDaemonInSettings(page);
    await expectDaemonRestartComplete(page);
    expect(await readWorkerPid(daemon)).not.toBe(previousWorker);
    expect(await listTerminalIds(daemon)).toContain(terminalId);
  } finally {
    await daemon.close();
  }
});

test("settings restart and close terminals closes the terminal", async ({ page }) => {
  const daemon = await startIsolatedHostDaemon(randomUUID());
  try {
    await openLongLivedTerminal(daemon);
    const previousWorker = await readWorkerPid(daemon);
    await openDaemonOverview(page, daemon);
    await restartDaemonInSettings(page, { closeTerminals: true });
    await expectDaemonRestartComplete(page);
    expect(await readWorkerPid(daemon)).not.toBe(previousWorker);
    expect(await listTerminalIds(daemon)).toEqual([]);
  } finally {
    await daemon.close();
  }
});

test("settings restart and close terminals reports an unresponsive terminal worker", async ({
  page,
}, testInfo) => {
  test.skip(
    process.platform !== "linux" || !process.env.PILSNER_E2E_BINARY,
    "Requires a Rust terminal worker and Linux process handles",
  );
  const daemon = await startIsolatedHostDaemon(randomUUID());
  let terminal: OwnedProcess | undefined;
  try {
    const id = await openLongLivedTerminal(daemon);
    const previousWorker = await readWorkerPid(daemon);
    ({ terminal } = await daemon.rustProcesses());
    expect(terminal).toBeDefined();
    await openDaemonOverview(page, daemon);
    await restartDaemonInSettings(page, {
      closeTerminals: true,
      beforeClick: () => signalOwnedProcess(terminal!, "STOP"),
    });
    await expectDaemonRestartFailed(
      page,
      "Terminal ownership or permissions could not be verified",
    );
    expect(await readWorkerPid(daemon)).toBe(previousWorker);
    await signalOwnedProcess(terminal!, "CONT");
    expect(await listTerminalIds(daemon)).toContain(id);
    await page.screenshot({
      path: testInfo.outputPath("restart-cleanup-failed.png"),
      fullPage: true,
    });
  } finally {
    if (terminal) await signalOwnedProcess(terminal, "CONT");
    await daemon.close();
  }
});

test("settings restart replaces the worker when a provider CLI answers --version slowly", async ({
  page,
}) => {
  test.skip(process.platform === "win32", "The slow provider stub is a POSIX script");
  const daemon = await startIsolatedHostDaemon(randomUUID(), {
    paseoHome: await createHomeWithSlowProvider(1_800),
  });
  let closeProbe: (() => Promise<void>) | undefined;
  try {
    const previousWorker = await readWorkerPid(daemon);
    await openDaemonOverview(page, daemon);
    await restartDaemonInSettings(page, {
      beforeClick: process.env.PILSNER_E2E_BINARY
        ? async () => {
            closeProbe = await startProviderProbe(daemon);
            await expect
              .poll(() => existsSync(path.join(daemon.paseoHome, "probe-started")))
              .toBe(true);
          }
        : undefined,
    });
    await expectDaemonRestartComplete(page);
    expect(await readWorkerPid(daemon)).not.toBe(previousWorker);
  } finally {
    await closeProbe?.();
    await daemon.close();
  }
});

async function createHomeWithSlowProvider(versionDelayMs: number): Promise<string> {
  const paseoHome = await mkdtemp(path.join(tmpdir(), "paseo-e2e-slow-provider-"));
  const provider = path.join(paseoHome, "slow-provider");
  await writeFile(
    provider,
    `#!${process.execPath}
if (process.argv.includes("--version")) {
  require("node:fs").writeFileSync(${JSON.stringify(path.join(paseoHome, "probe-started"))}, "");
  setTimeout(() => console.log("1.0.0"), ${versionDelayMs});
}
`,
    { mode: 0o700 },
  );
  await writeFile(
    path.join(paseoHome, "config.json"),
    `${JSON.stringify(
      process.env.PILSNER_E2E_BINARY
        ? {
            providers: {
              opencode: {
                command: provider,
                probe: true,
                probeArgs: ["--version"],
              },
            },
          }
        : {
            version: 1,
            agents: {
              providers: {
                claude: { command: { mode: "replace", argv: [provider] } },
              },
            },
          },
    )}\n`,
  );
  return paseoHome;
}

// Cleanup has no renderer demand: drive the same isolated daemon owner directly.
// A stopped worker deterministically outlives the old helper's five-second
// supervisor-only kill and logs into its deleted home when resumed.
cleanupTest(
  "isolated cleanup prevents a stopped worker from recreating its deleted home",
  async () => {
    cleanupTest.skip(
      process.platform !== "linux" || !process.env.PILSNER_E2E_BINARY,
      "Requires Rust and Linux process handles",
    );
    const daemon = await startIsolatedHostDaemon(randomUUID());
    const { host } = await daemon.rustProcesses();
    expect(host?.pid).toBe(await readWorkerPid(daemon));
    try {
      await signalOwnedProcess(host!, "STOP");
      await daemon.close();
      await signalOwnedProcess(host!, "CONT");
      expect(await ownedProcessAlive(host!)).toBe(false);
      expect(existsSync(daemon.paseoHome)).toBe(false);
    } finally {
      if (host) await signalOwnedProcess(host, "CONT");
      await daemon.close();
    }
  },
);

cleanupTest(
  "isolated cleanup force-stops a frozen Rust host and its detached terminal writers",
  async () => {
    cleanupTest.skip(
      process.platform !== "linux" || !process.env.PILSNER_E2E_BINARY,
      "Requires Rust and Linux process handles",
    );
    const daemon = await startIsolatedHostDaemon(randomUUID());
    let host: OwnedProcess | undefined;
    let terminal: OwnedProcess | undefined;
    try {
      await openLongLivedTerminal(daemon);
      const owned = await daemon.rustProcesses();
      ({ host, terminal } = owned);
      expect(host?.pid).toBe(await readWorkerPid(daemon));
      expect(terminal).toBeDefined();
      expect(owned.programs.length).toBeGreaterThanOrEqual(1);
      await signalOwnedProcess(terminal!, "STOP");
      await signalOwnedProcess(host!, "STOP");
      await daemon.close();
      const writerStates = await Promise.all(
        [host!, terminal!, ...owned.programs].map(ownedProcessAlive),
      );
      expect(writerStates).toEqual(Array(owned.programs.length + 2).fill(false));
      expect(existsSync(daemon.paseoHome)).toBe(false);
    } finally {
      if (host) await signalOwnedProcess(host, "CONT");
      if (terminal) await signalOwnedProcess(terminal, "CONT");
      await daemon.close();
    }
  },
);
