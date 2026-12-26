import { expect, it, vi } from "vitest";
import { createIndexedDbAttachmentStore } from "./indexeddb-attachment-store";

it("keeps binary attachments and metadata across store connections", async () => {
  const first = createIndexedDbAttachmentStore();
  const second = createIndexedDbAttachmentStore();
  const id = crypto.randomUUID();
  const bytes = new Uint8Array([0, 0x25, 0x80, 0xff, 0x0a]);
  const before = Date.now();
  const attachment = await first.save({
    id,
    fileName: "raw-report.pdf",
    mimeType: "application/pdf",
    source: { kind: "bytes", bytes },
  });
  try {
    expect(attachment).toEqual({
      id,
      fileName: "raw-report.pdf",
      mimeType: "application/pdf",
      storageType: "web-indexeddb",
      storageKey: id,
      byteSize: bytes.length,
      createdAt: expect.any(Number),
    });
    expect(attachment.createdAt).toBeGreaterThanOrEqual(before);
    expect(attachment.createdAt).toBeLessThanOrEqual(Date.now());
    const restored = await second.find?.({ id });
    expect(restored).toEqual(attachment);
    expect(await second.readBytes({ attachment })).toEqual(bytes);
    const url = await second.resolvePreviewUrl({ attachment });
    try {
      const response = await fetch(url);
      expect(response.headers.get("content-type")).toBe("application/pdf");
      expect(new Uint8Array(await response.arrayBuffer())).toEqual(bytes);
    } finally {
      expect(second.releasePreviewUrl).toBeTypeOf("function");
      await second.releasePreviewUrl?.({ attachment, url });
    }
  } finally {
    await second.delete({ attachment });
  }
  expect(await first.find?.({ id })).toBeNull();
});

it("does not return attachment metadata for an aborted write", async () => {
  const store = createIndexedDbAttachmentStore();
  const id = crypto.randomUUID();
  const put = IDBObjectStore.prototype.put;
  const spy = vi.spyOn(IDBObjectStore.prototype, "put").mockImplementation(function (
    this: IDBObjectStore,
    value: unknown,
    key?: IDBValidKey,
  ) {
    const request = key === undefined ? put.call(this, value) : put.call(this, value, key);
    request.addEventListener("success", () => this.transaction.abort(), { once: true });
    return request;
  });
  try {
    await expect(store.save({
      id,
      source: { kind: "bytes", bytes: new Uint8Array([42]) },
    })).rejects.toThrow(/abort/i);
  } finally {
    spy.mockRestore();
  }
  expect(await store.find?.({ id })).toBeNull();
});
