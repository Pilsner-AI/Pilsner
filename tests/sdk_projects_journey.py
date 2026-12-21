#!/usr/bin/env python3
"""Exercise public TypeScript project and workspace APIs against the Rust daemon."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
from uuid import uuid4

from mcp_fixture import FixtureHost


PROBE = r"""
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { setTimeout as pause } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const [, , listen, repo, standalone] = process.argv;
const { createPaseoClient } = await import(pathToFileURL(process.argv[1]).href);
const options = {
  url: "ws://" + listen + "/ws",
  password: process.env.SDK_FIXTURE_PASSWORD,
  connectTimeoutMs: 3000,
};
const client = createPaseoClient(options);
const git = (cwd, ...args) =>
  execFileSync("git", ["-C", cwd, ...args], { encoding: "utf8", timeout: 5000 }).trim();
async function until(label, read) {
  const end = Date.now() + 5000;
  do {
    const value = read();
    if (value) return value;
    await pause(25);
  } while (Date.now() < end);
  assert.fail(label);
}
const releaseRequests = [];
const releaseReplies = new Set();
const WebSocket = globalThis.WebSocket;
globalThis.WebSocket = class extends WebSocket {
  constructor(...args) {
    super(...args);
    this.addEventListener("message", ({ data }) => {
      if (typeof data !== "string" || !data.includes('"subscription.release.response"')) return;
      const { message } = JSON.parse(data);
      if (message?.type === "subscription.release.response") releaseReplies.add(message.payload.requestId);
    });
  }
  send(data) {
    if (typeof data === "string" && data.includes('"subscription.release.request"')) {
      const { message } = JSON.parse(data);
      if (message?.type === "subscription.release.request") releaseRequests.push(message);
    }
    return super.send(data);
  }
};

const ids = (page) => page.entries.map(entry => entry.id);
const projectEvents = [];
const workspaceEvents = [];
let projectId;
let localId;
try {
  await client.connect();
  const unsubscribeProjects = client.projects.subscribe(event => projectEvents.push(event));
  assert.deepEqual((await client.projects.list()).projects, []);
  const directory = await client.workspaces.list({ subscribe: {} });
  assert.deepEqual(ids(directory), []);
  assert.ok(directory.subscriptionId);
  const unsubscribeWorkspaces = client.workspaces.subscribe(event => workspaceEvents.push(event));

  const local = await client.workspaces.open(repo);
  localId = local.id;
  projectId = local.projectId;
  assert.equal(local.directory, repo);
  assert.equal((await client.workspaces.open({ cwd: repo })).id, local.id);
  const projectUpdate = await until("project subscription did not receive the registered repo", () =>
    projectEvents.find(event => event.kind === "upsert" && event.project.projectId === projectId));
  assert.equal(projectUpdate.project.projectRootPath, repo);
  assert.equal(projectUpdate.project.projectKind, "git");
  const firstLocal = await until("workspace subscription did not receive the opened directory", () =>
    workspaceEvents.find(event => event.kind === "upsert" && event.workspace.id === local.id));
  assert.equal(firstLocal.workspace.projectId, projectId);
  assert.equal(firstLocal.subscriptionId, directory.subscriptionId);

  const fresh = await client.workspaces.create({
    source: { kind: "directory", path: repo, projectId }, title: "Fixture directory",
  });
  const third = await client.workspaces.create({
    source: { kind: "directory", path: repo, projectId }, title: "Fixture shared",
  });
  assert.equal(new Set([local.id, fresh.id, third.id]).size, 3);
  assert.equal(fresh.directory, repo);
  assert.equal(fresh.projectId, projectId);

  const worktreeOptions = {
    source: {
      kind: "worktree", cwd: repo, projectId, action: "branch-off",
      refName: "refs/heads/main", branchName: "fixture/topic",
    }, title: "Fixture worktree", idempotencyKey: "sdk-fixture-worktree",
  };
  const tree = await client.workspaces.create(worktreeOptions);
  assert.equal((await client.workspaces.create(worktreeOptions)).id, tree.id);
  assert.equal(tree.projectId, projectId);
  assert.equal(tree.current().workspaceKind, "worktree");
  assert.notEqual(tree.directory, repo);
  assert.equal(git(tree.directory, "branch", "--show-current"), "fixture/topic");
  assert.equal(git(tree.directory, "rev-parse", "HEAD"), git(repo, "rev-parse", "main"));
  assert.deepEqual(await tree.setBaseBranch({ baseRef: "refs/heads/alternate" }),
    { baseRef: "refs/heads/alternate" });
  await assert.rejects(tree.setBaseBranch({ baseRef: "refs/heads/missing" }));
  assert.equal((await tree.refresh()).baseBranch, "refs/heads/alternate");
  assert.equal(git(tree.directory, "branch", "--show-current"), "fixture/topic");
  assert.equal(git(tree.directory, "rev-parse", "HEAD"), git(repo, "rev-parse", "main"));
  assert.notEqual(git(tree.directory, "rev-parse", "HEAD"), git(repo, "rev-parse", "alternate"));

  const all = await client.workspaces.list({ filter: { projectId } });
  assert.deepEqual(new Set(ids(all)), new Set([local.id, fresh.id, third.id, tree.id]));
  const selection = { filter: { projectId, query: "Fixture" },
    sort: [{ key: "name", direction: "asc" }] };
  const paged = [];
  let cursor;
  do {
    const page = await client.workspaces.list({ ...selection, page: { limit: 1, cursor } });
    assert.equal(page.entries.length, 1);
    paged.push(...ids(page));
    assert.ok(paged.length <= 3, "pagination repeated a cursor");
    cursor = page.pageInfo.nextCursor ?? undefined;
  } while (cursor);
  assert.deepEqual(paged, [fresh.id, third.id, tree.id]);

  const handle = client.workspaces.ref(fresh.id);
  assert.equal(handle.current(), null);
  assert.equal((await handle.refresh()).name, "Fixture directory");
  const handleEvents = [];
  const unsubscribeHandle = handle.subscribe(event => handleEvents.push(event));
  await handle.setTitle("Renamed from SDK");
  await until("workspace handle subscription did not receive rename", () =>
    handleEvents.some(event => event.kind === "upsert" && event.workspace.name === "Renamed from SDK"));
  assert.equal(handle.name, "Renamed from SDK");
  await handle.setTitle(null);
  await until("workspace handle did not return to its derived name", () =>
    handle.current()?.title == null && handle.name != null && handle.name !== "Renamed from SDK");
  assert.equal((await handle.refresh()).title, null);
  unsubscribeHandle();

  const archived = await client.workspaces.archive(fresh.id);
  assert.equal(archived.workspaceId, fresh.id);
  assert.equal(archived.error, null);
  assert.ok(archived.archivedAt);
  await until("workspace directory did not publish archive removal", () =>
    workspaceEvents.some(event => event.kind === "remove" && event.id === fresh.id));
  assert.equal(await handle.refresh(), null);
  assert.equal(await readFile(join(repo, "tracked"), "utf8"), "fixture\n");

  // Retain dirty worktree data on archive and verify the real checkout.
  await writeFile(join(tree.directory, "tracked"), "local worktree edit\n");
  const treeArchived = await tree.archive();
  assert.equal(treeArchived.error, null);
  assert.ok(treeArchived.archivedAt);
  assert.equal(await readFile(join(tree.directory, "tracked"), "utf8"), "local worktree edit\n");
  assert.equal(await tree.refresh(), null);

  const standaloneWorkspace = await client.workspaces.open(standalone);
  const standaloneProject = standaloneWorkspace.projectId;
  await until("second project never reached the project subscription", () =>
    projectEvents.some(event => event.kind === "upsert" && event.project.projectId === standaloneProject));
  const standaloneArchived = await standaloneWorkspace.archive();
  assert.equal(standaloneArchived.error, null);
  assert.ok(standaloneArchived.archivedAt);
  const projects = await client.projects.list();
  assert.deepEqual(new Set(projects.projects.map(project => project.projectId)),
    new Set([projectId, standaloneProject]));
  assert.deepEqual(ids(await client.workspaces.list({ filter: { projectId: standaloneProject } })), []);

  await directory.subscription.release();
  unsubscribeWorkspaces();
  unsubscribeProjects();
  await until("client did not release both owned observations", () =>
    releaseRequests.length === 2 && releaseRequests.every(request => releaseReplies.has(request.requestId)));
  assert.ok(releaseRequests.some(request => request.subscriptionId === directory.subscriptionId));
  assert.equal(new Set(releaseRequests.map(request => request.subscriptionId)).size, 2);

  const after = join(standalone, "after-release");
  await mkdir(after);
  const counts = [projectEvents.length, workspaceEvents.length, handleEvents.length];
  const newWorkspace = await client.workspaces.open(after);
  assert.ok((await client.projects.list()).projects.some(project => project.projectId === newWorkspace.projectId));
  assert.deepEqual([projectEvents.length, workspaceEvents.length, handleEvents.length], counts);
} finally {
  await client.close();
}

const next = createPaseoClient(options);
try {
  await next.connect();
  const saved = next.workspaces.ref(localId);
  assert.equal((await saved.refresh()).projectId, projectId);
  assert.equal(saved.directory, repo);
} finally {
  await next.close();
}
"""


def exercise(binary, sdk, root):
    home, repo, standalone = (root / name for name in ("home", "synthetic repo", "standalone"))
    for path in (home, repo, standalone):
        path.mkdir()
    password = "fixture-sdk-project-" + uuid4().hex
    password_file = home / "password"
    password_file.write_text(password + "\n")
    (home / "config.json").write_text(json.dumps({
        "listen": "127.0.0.1:0", "passwordFile": str(password_file),
        "providers": {name: {"disabled": True, "probe": False}
                      for name in ("codex", "claude", "copilot", "omp", "opencode", "pi")},
    }))
    env = {"HOME": str(root), "PATH": os.environ["PATH"], "TMPDIR": str(root), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
    (repo / "tracked").write_text("fixture\n")
    for args in [
        ("init", "-q", "-b", "main"),
        ("config", "user.name", "Fixture"),
        ("config", "user.email", "fixture@example.invalid"),
        ("add", "tracked"),
        ("commit", "-qm", "initial"),
        ("switch", "-qc", "alternate"),
        ("commit", "--allow-empty", "-qm", "alternate base"),
        ("switch", "-q", "main"),
    ]:
        subprocess.run(["git", "-C", repo, *args], env=env, stdin=subprocess.DEVNULL,
                       check=True, capture_output=True, timeout=10)
    with FixtureHost(binary, home, env) as host:
        endpoint = host.start()
        run = subprocess.run(
            ["node", "--input-type=module", "-e", PROBE, sdk, endpoint["listen"], repo, standalone],
            cwd=repo, env={**env, "SDK_FIXTURE_PASSWORD": password},
            stdin=subprocess.DEVNULL, capture_output=True, timeout=90,
        )
        assert password.encode() not in run.stderr + run.stdout
        assert run.returncode == 0, run.stderr.decode()
    print("PASS: public SDK project and workspace discovery, worktrees, paging, updates, archive, and release")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("sdk", type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="pilsner-sdk-projects-") as temp:
        exercise(args.binary.resolve(strict=True), args.sdk.resolve(strict=True), Path(temp))
