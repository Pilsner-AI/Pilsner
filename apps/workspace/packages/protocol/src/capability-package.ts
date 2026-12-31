import { z } from "zod";

export const CapabilityPackageManifestSchema = z.object({ id: z.string().regex(/^[a-z][a-z0-9-]{2,127}$/), version: z.string().min(1).max(64), description: z.string().max(2000), trust: z.enum(["explicit", "signed"]), scope: z.enum(["workspace", "organization"]), workspaceId: z.string().min(1).nullish(), capabilities: z.array(z.string().min(1).max(128)).min(1).max(64), digest: z.string().min(1).max(128), enabled: z.boolean(), installedAt: z.string(), signature: z.string().min(1).max(256).nullish(), signer: z.string().min(1).max(128).nullish() });
export type CapabilityPackageManifest = z.infer<typeof CapabilityPackageManifestSchema>;
const inventoryScope = {
  requestId: z.string().min(1).max(256), workspaceId: z.string().min(1).max(256),
};
export const WorkspacePackageInventoryRequestSchema = z.object({
  type: z.literal("workspace.packages.inventory.request"), ...inventoryScope,
});
export const WorkspacePackageInventoryResponseSchema = z.object({
  type: z.literal("workspace.packages.inventory.response"),
  payload: z.object({
    ...inventoryScope, hasMore: z.boolean(),
    packages: z.array(z.object({
      id: CapabilityPackageManifestSchema.shape.id, version: CapabilityPackageManifestSchema.shape.version,
      enabled: z.boolean(), pinned: z.boolean(),
    })).max(64),
  }),
});
export type WorkspacePackageInventory = z.infer<typeof WorkspacePackageInventoryResponseSchema>["payload"];
const InstalledCapabilityPackageSchema = CapabilityPackageManifestSchema.extend({
  signatureStatus: z.enum(["verified", "unverified"]).optional(),
});
export type InstalledCapabilityPackage = z.infer<typeof InstalledCapabilityPackageSchema>;
export const SignedCapabilityPackageImportSchema = CapabilityPackageManifestSchema.strict().extend({
  trust: z.literal("signed"),
  signer: z.string().regex(/^[A-Za-z0-9._-]{1,128}$/),
  signature: z.string().regex(/^[a-f0-9]{128}$/),
});
export const CapabilityPackagesListRequestSchema = z.object({ type: z.literal("capability_packages.list.request"), requestId: z.string(), enabledOnly: z.boolean().optional(), workspaceId: z.string().min(1).optional() });
export const CapabilityPackagesListResponseSchema = z.object({ type: z.literal("capability_packages.list.response"), payload: z.object({ requestId: z.string(), packages: z.array(InstalledCapabilityPackageSchema), canManageSigners: z.boolean().optional() }) });
// Additive wire fields are ignored. Trust assertions and worker authority
// must never come from the manifest or from caller-supplied command paths.
export const CapabilityPackageInstallRequestSchema = z.object({
  type: z.literal("capability_packages.install.request"),
  requestId: z.string(),
  package: CapabilityPackageManifestSchema.extend({
    publicKey: z.never().optional(),
    signatureStatus: z.never().optional(),
  }),
});
export const CapabilityPackageInstallResponseSchema = z.object({ type: z.literal("capability_packages.install.response"), payload: z.object({ requestId: z.string(), package: InstalledCapabilityPackageSchema }) });
export const CapabilityPackageEnableRequestSchema = z.object({ type: z.literal("capability_packages.enable.request"), requestId: z.string(), id: z.string(), version: z.string(), workspaceId: z.string().min(1).optional(), enabled: z.boolean() });
export const CapabilityPackageEnableResponseSchema = z.object({ type: z.literal("capability_packages.enable.response"), payload: z.object({ requestId: z.string(), package: InstalledCapabilityPackageSchema }) });
export const CapabilityPackageLockEntrySchema = z.object({ packageId: z.string(), version: z.string(), scope: z.enum(["workspace", "organization"]), workspaceId: z.string().min(1).nullish(), digest: z.string(), source: z.string() });
export type CapabilityPackageLockEntry = z.infer<typeof CapabilityPackageLockEntrySchema>;
export const CapabilityPackageLockSchema = z.object({ workspaceId: z.string().min(1), revision: z.number().int().positive(), lockedAt: z.string(), packages: z.array(CapabilityPackageLockEntrySchema) });
export type CapabilityPackageLock = z.infer<typeof CapabilityPackageLockSchema>;
export const CapabilityPackageLockGetRequestSchema = z.object({ type: z.literal("capability_packages.lock.get.request"), requestId: z.string(), workspaceId: z.string().min(1) });
export const CapabilityPackageLockGetResponseSchema = z.object({ type: z.literal("capability_packages.lock.get.response"), payload: z.object({ requestId: z.string(), lock: CapabilityPackageLockSchema.nullable() }) });
export const CapabilityPackageLockWriteRequestSchema = z.object({ type: z.literal("capability_packages.lock.write.request"), requestId: z.string(), lock: CapabilityPackageLockSchema, expectedRevision: z.number().int().positive().optional() });
export const CapabilityPackageLockWriteResponseSchema = z.object({ type: z.literal("capability_packages.lock.write.response"), payload: z.object({ requestId: z.string(), lock: CapabilityPackageLockSchema }) });
export const CapabilityPackageRollbackRequestSchema = z.object({ type: z.literal("capability_packages.rollback.request"), requestId: z.string(), id: z.string(), version: z.string(), workspaceId: z.string().min(1).optional() });
export const CapabilityPackageRollbackResponseSchema = z.object({ type: z.literal("capability_packages.rollback.response"), payload: z.object({ requestId: z.string(), package: InstalledCapabilityPackageSchema }) });

export const CapabilityPackageSignerSchema = z.object({
  signer: z.string().regex(/^[A-Za-z0-9._-]{1,128}$/),
  publicKey: z.string().regex(/^[a-f0-9]{64}$/),
});
export type CapabilityPackageSigner = z.infer<typeof CapabilityPackageSignerSchema>;
const SignerOperationSchema = z.discriminatedUnion("action", [
  z.object({ action: z.literal("list") }),
  CapabilityPackageSignerSchema.extend({ action: z.literal("trust") }),
  CapabilityPackageSignerSchema.extend({ action: z.literal("revoke") }),
]);
export type CapabilityPackageSignerOperation = z.infer<typeof SignerOperationSchema>;
export const CapabilityPackageSignersRequestSchema = z.object({
  type: z.literal("capability_packages.signers.request"),
  requestId: z.string(),
  workspaceId: z.string().min(1).max(256).optional(),
  operation: SignerOperationSchema,
});
export const CapabilityPackageSignersResponseSchema = z.object({
  type: z.literal("capability_packages.signers.response"),
  payload: z.object({ requestId: z.string(), signers: z.array(CapabilityPackageSignerSchema).max(128) }),
});

const noWorkerOverrides = {
  command: z.never().optional(), workspacePath: z.never().optional(),
  args: z.never().optional(), environment: z.never().optional(),
};
const PythonPackageOperationSchema = z.discriminatedUnion("action", [
  z.object({ ...noWorkerOverrides, action: z.literal("approve"), source: z.string().min(1).max(65536) }),
  z.object({ ...noWorkerOverrides, source: z.never().optional(), action: z.literal("run"), digest: z.string().regex(/^sha256:[0-9a-f]{64}$/), input: z.string().max(65536) }),
]);
export type PythonPackageOperation = z.infer<typeof PythonPackageOperationSchema>;
export const PythonPackageRequestSchema = z.object({
  ...noWorkerOverrides,
  type: z.literal("capability_packages.python.request"),
  requestId: z.string().min(1).max(256),
  workspaceId: z.string().min(1).max(128),
  packageId: z.string().regex(/^python-[a-z0-9-]{1,121}$/).min(8),
  version: z.string().regex(/^[A-Za-z0-9.+-]{1,64}$/),
  operation: PythonPackageOperationSchema,
});
export const PythonPackageResponseSchema = z.object({
  type: z.literal("capability_packages.python.response"),
  payload: z.object({
    requestId: z.string(),
    digest: z.string().regex(/^sha256:[0-9a-f]{64}$/),
    lockRevision: z.number().int().positive(),
    resultJson: z.string().nullable(),
  }),
});
