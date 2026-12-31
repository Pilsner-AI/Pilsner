import { describe, expect, it } from "vitest";
import { SessionInboundMessageSchema, SessionOutboundMessageSchema } from "./messages.js";
import { CapabilityPackageInstallRequestSchema, CapabilityPackageLockWriteRequestSchema } from "./capability-package.js";
import { PythonPackageRequestSchema, PythonPackageResponseSchema } from "./capability-package.js";
import { CapabilityPackageSignersRequestSchema, SignedCapabilityPackageImportSchema } from "./capability-package.js";

describe("capability package contracts", () => {
  it("projects only bounded installation and pin state for a paired inventory", () => {
    const scope = { requestId: "inv", workspaceId: "ws" };
    const request = { type: "workspace.packages.inventory.request", ...scope };
    expect(SessionInboundMessageSchema.parse({ ...request, scope: "organization" })).toEqual(request);
    const row = { id: "build-helper", version: "1.0.0", enabled: true, pinned: false };
    const response = (packages: unknown[]) => ({
      type: "workspace.packages.inventory.response", payload: { ...scope, packages, hasMore: false },
    });
    expect(SessionOutboundMessageSchema.parse(response([{ ...row, signer: "private", digest: "omitted" }])))
      .toEqual(response([row]));
    for (const invalid of [[{ ...row, pinned: "true" }], [{ ...row, id: "" }], Array(65).fill(row)]) {
      expect(SessionOutboundMessageSchema.safeParse(response(invalid)).success).toBe(false);
    }
  });
  it("requires a declared digest and capability list", () => {
    expect(CapabilityPackageInstallRequestSchema.safeParse({ type: "capability_packages.install.request", requestId: "req-1", package: { id: "rust-worker", version: "1.0.0", description: "Worker", trust: "explicit", scope: "workspace", capabilities: ["filesystem:read"], digest: "sha256:abc", enabled: false, installedAt: "now" } }).success).toBe(true);
  });
  it("requires scoped entries for reproducible package locks", () => {
    expect(CapabilityPackageLockWriteRequestSchema.safeParse({ type: "capability_packages.lock.write.request", requestId: "req-2", lock: { workspaceId: "wks_1", revision: 1, lockedAt: "now", packages: [{ packageId: "rust-worker", version: "1.2.0", scope: "workspace", workspaceId: "wks_1", digest: "sha256:abc", source: "catalog" }] } }).success).toBe(true);
  });
  it("limits Python package requests to reviewed source or input for an exact digest", () => {
    const digest = "sha256:" + "a".repeat(64);
    const request = {
      type: "capability_packages.python.request",
      requestId: "r1",
      workspaceId: "ws",
      packageId: "python-report",
      version: "1.0",
      operation: { action: "run", digest, input: "text" },
    };
    expect(PythonPackageRequestSchema.safeParse(request).success).toBe(true);
    expect(PythonPackageRequestSchema.parse({
      ...request, nextClient: true, operation: { ...request.operation, futureHint: "ignored" },
    })).toEqual(request);
    expect(PythonPackageRequestSchema.safeParse({
      ...request, operation: { ...request.operation, source: "print(12)" },
    }).success).toBe(false);
    expect(PythonPackageRequestSchema.safeParse({ ...request, workspacePath: "/" }).success).toBe(false);
    expect(PythonPackageRequestSchema.safeParse({ ...request, operation: { ...request.operation, command: "python3" } }).success).toBe(false);
    expect(PythonPackageRequestSchema.safeParse({ ...request, operation: { ...request.operation, digest: "manual:wrong" } }).success).toBe(false);
    expect(PythonPackageRequestSchema.safeParse({ ...request, operation: { action: "approve", source: "print(1)" } }).success).toBe(true);
    expect(PythonPackageResponseSchema.safeParse({
      type: "capability_packages.python.response",
      payload: { requestId: "r1", digest, lockRevision: 1, resultJson: null },
    }).success).toBe(true);
  });
});
describe("package signer trust", () => {
  it("allows a public key only in the separate scoped signer operation", () => {
    const publicKey = "a".repeat(64);
    const signer = "publisher-1";
    const request = {
      type: "capability_packages.signers.request",
      requestId: "signer-test",
      workspaceId: "wks_1",
      operation: { action: "trust", signer, publicKey },
    };
    expect(CapabilityPackageSignersRequestSchema.safeParse(request).success).toBe(true);
    expect(CapabilityPackageSignersRequestSchema.safeParse({
      ...request, operation: { ...request.operation, publicKey: "a".repeat(63) },
    }).success).toBe(false);
    const manifest = {
      id: "signed-worker", version: "1.0.0", description: "Fixture", trust: "signed",
      scope: "workspace", workspaceId: "wks_1", capabilities: ["filesystem:read"],
      digest: "sha256:abc", enabled: true, installedAt: "now", signer, signature: "b".repeat(128),
    };
    expect(SignedCapabilityPackageImportSchema.safeParse(manifest).success).toBe(true);
    for (const extra of [{ publicKey }, { signatureStatus: "verified" }]) {
      expect(SignedCapabilityPackageImportSchema.safeParse({ ...manifest, ...extra }).success).toBe(false);
      expect(CapabilityPackageInstallRequestSchema.safeParse({
        type: "capability_packages.install.request", requestId: "install-test",
        package: { ...manifest, ...extra },
      }).success).toBe(false);
    }
  });
});
