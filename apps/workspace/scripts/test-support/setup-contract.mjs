import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { connection } from "./queue-contract.mjs";

export async function setupContract({ listen, hello, cli, git, repo, main, configFile }) {
  const saved = readFileSync(configFile);
  const observer = await connection(listen, hello, {
    workspace_setup_observation: true, workspace_setup_blocked: true,
  });
  const request = "workspace.setup.run.request";
  const args = { workspaceId: "wks_70c3ebf814971825" };
  const trust = ids => {
    writeFileSync(configFile, JSON.stringify({ ...JSON.parse(saved), trustedWorkspaces: ids }));
    cli("daemon", "reload");
  };
  let tree;
  try {
    trust([]);
    writeFileSync(join(repo, "pilsner.json"), JSON.stringify({ worktree: {
      setup: ["echo ran >> setup-count; while [ ! -f setup-release ]; do sleep 0.05; done"],
    } }));
    git(repo, "add", "pilsner.json");
    git(repo, "commit", "-qm", "Blocked setup");
    // A real worktree checkout can consume the host's 60-second Git deadline.
    const started = performance.now();
    const created = await observer.rpc("workspace.create.request", {
      ...args, idempotencyKey: randomUUID(), source: {
        kind: "worktree", projectId: main.projectId, cwd: repo, action: "branch-off",
        refName: "main", branchName: "orchard/setup", worktreeSlug: "setup",
      },
    }, 65000);
    console.log(`Setup fixture worktree created in ${Math.round(performance.now() - started)} ms.`);
    assert.equal(created.error, null);
    tree = created.workspace.workspaceDirectory;
    assert.equal(created.workspace.setupStatus, "blocked");
    const sub = await observer.rpc("workspace.setup.subscribe.request", args);
    assert.equal(sub.snapshot.status, "blocked");
    assert.ok(sub.subscriptionId);
    const progress = async () => (await observer.take(
      x => x.message?.type === "workspace_setup_progress" &&
        x.message.payload.subscriptionId === sub.subscriptionId,
    )).payload;
    for (const ids of [[], [main.id], [args.workspaceId]]) {
      trust(ids);
      const refused = await observer.rpc(request, args);
      assert.equal(refused.started, false);
      assert.ok(refused.error);
      assert.ok(!existsSync(join(tree, "setup-count")));
    }
    trust([main.id, args.workspaceId]);
    assert.deepEqual(cli("workspace", "setup", args.workspaceId), { ...args, status: "started" });
    const active = await progress();
    assert.equal(active.status, "running");
    assert.equal(active.detail.worktreePath, tree);
    assert.deepEqual(active.detail.commands, []);
    assert.equal((await observer.rpc(request, args)).started, false);
    const archive = await observer.rpc("archive_workspace_request", args);
    assert.match(archive.error, /setup/);
    writeFileSync(join(tree, "setup-release"), "");
    // The last command can finish before the host commits the workspace state.
    const commandDone = await progress();
    assert.equal(commandDone.status, "running");
    assert.equal(commandDone.detail.commands.length, 1);
    assert.equal(commandDone.detail.commands[0].status, "completed");
    assert.equal(commandDone.detail.commands[0].exitCode, 0);
    const finished = await progress();
    assert.equal(finished.status, "completed");
    assert.equal(finished.error, null);
    assert.deepEqual(finished.detail.commands, commandDone.detail.commands);
    assert.equal((await observer.rpc("fetch_workspace_request", args)).workspace.setupStatus, "completed");
    assert.deepEqual(cli("workspace", "setup", args.workspaceId), { ...args, status: "already_allowed" });
    assert.equal(readFileSync(join(tree, "setup-count"), "utf8"), "ran\n");
    await observer.rpc("subscription.release.request", { subscriptionId: sub.subscriptionId });
    console.log("PASS: trusted setup, one-shot CLI delivery, live progress, archive refusal and completion.");
  } finally {
    if (tree) writeFileSync(join(tree, "setup-release"), "");
    observer.close();
    writeFileSync(configFile, saved);
    cli("daemon", "reload");
  }
}
