// @vitest-environment jsdom
import { Image } from "react-native";
import type { ReactNode } from "react";
import { cleanup, renderHook, waitFor } from "@testing-library/react";
import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";
import { en } from "@/i18n/resources/en";
import { ja } from "@/i18n/resources/ja";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { defaultWorkspaceImageReadCoordinator } from "@/assistant-image/file-acquisition";
import { __setAttachmentStoreForTests } from "@/attachments/store";
import type { AttachmentStore } from "@/attachments/types";
import { useMarkdownSource, type MarkdownImageContext } from "./images";
import { PENDING_MARKDOWN_IMAGE } from "./source";

const storePolicy = vi.hoisted(() => ({ linkRemoteMarkdownImages: false }));
vi.mock("@/components/markdown/remote-images", () => storePolicy);

const memoryStore: AttachmentStore = {
  storageType: "web-indexeddb",
  async save(input) {
    return {
      id: input.id ?? "att_chart",
      mimeType: input.mimeType ?? "image/png",
      storageType: "web-indexeddb",
      storageKey: input.id ?? "att_chart",
      fileName: input.fileName,
      createdAt: 1,
    };
  },
  async encodeBase64() {
    return "";
  },
  async readBytes() {
    return new Uint8Array();
  },
  async resolvePreviewUrl() {
    return "blob:chart";
  },
  async releasePreviewUrl() {},
  async delete() {},
  async garbageCollect() {},
};

function createHostFiles() {
  const reads: { cwd: string; path: string }[] = [];
  return {
    reads,
    async readFileConditional(cwd: string, path: string) {
      reads.push({ cwd, path });
      return {
        status: "modified" as const,
        kind: "image" as const,
        path,
        mime: "image/png",
        size: 4,
        modifiedAt: "2026-11-18T00:00:00.000Z",
        bytes: new Uint8Array([1, 2, 3, 4]),
      };
    },
  };
}

beforeEach(() => {
  storePolicy.linkRemoteMarkdownImages = false;
  __setAttachmentStoreForTests(memoryStore);
});

afterEach(() => {
  cleanup();
  __setAttachmentStoreForTests(null);
  defaultWorkspaceImageReadCoordinator.clear();
  vi.restoreAllMocks();
});

function renderMarkdownSource(
  text: string,
  initialProps: MarkdownImageContext,
  options?: Parameters<typeof useMarkdownSource>[2],
  language: "en" | "ja" = "en",
) {
  // No retries: a failed read settles at once. For a host's Markdown this is the state once the
  // retries have run out on a host that is slow to connect.
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const i18n = createInstance();
  void i18n.init({
    lng: language,
    resources: { en: { translation: en }, ja: { translation: ja } },
    initAsync: false,
    interpolation: { escapeValue: false },
  });
  const wrapper = ({ children }: { children: ReactNode }) => (
    <I18nextProvider i18n={i18n}>
      <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>
    </I18nextProvider>
  );
  const rendered = renderHook(
    (props: MarkdownImageContext) => useMarkdownSource(text, props, options),
    {
      wrapper,
      initialProps,
    },
  );
  return { ...rendered, queryClient };
}

it("waits for the host's client before reading a workspace image", async () => {
  const context = { serverId: "srv_test", workspaceRoot: "/repo" };
  const { result, rerender, queryClient } = renderMarkdownSource("![Chart](chart.png)", {
    ...context,
    client: null,
  });

  await waitFor(() => {
    expect(queryClient.isFetching()).toBe(0);
    expect(result.current.markdown.replace(PENDING_MARKDOWN_IMAGE, "pending")).toBe(
      "![Chart](<pending>)",
    );
  });

  const files = createHostFiles();
  rerender({ ...context, client: files });

  await waitFor(() => expect(result.current.imageSources).toEqual({ "blob:chart": "chart.png" }));
  expect(files.reads).toEqual([{ cwd: "/repo", path: "chart.png" }]);
});

it("shows the alt text of a file image in Markdown that belongs to no host", async () => {
  const { result } = renderMarkdownSource("![Chart](/tmp/chart.png)", {});

  await waitFor(() =>
    expect(result.current.markdown.replace(PENDING_MARKDOWN_IMAGE, "pending")).toBe("Chart"),
  );
});

it("never calls client.readFile when destinations are restricted to https", async () => {
  const files = createHostFiles();
  const { result, queryClient } = renderMarkdownSource(
    "![Local](/etc/passwd) ![Relative](chart.png) ![Unc](\\\\\\\\host\\\\share\\\\x.png) ![RemoteFile](file://host/share/x.png)",
    { serverId: "srv_test", workspaceRoot: "/repo", client: files },
    { destinations: "https" },
  );

  await waitFor(() => {
    expect(queryClient.isFetching()).toBe(0);
    expect(result.current.markdown).toBe("Local Relative Unc RemoteFile");
  });
  expect(files.reads).toEqual([]);
});

it("offers an explicit link instead of loading remote images in Store clients, while rendering host images", async () => {
  storePolicy.linkRemoteMarkdownImages = true;
  const getSize = vi.spyOn(Image, "getSize").mockImplementation((_uri, success) => {
    success(16, 16);
  });
  const files = createHostFiles();
  const { result } = renderMarkdownSource(
    [
      "![Remote][picture]",
      '<img src="https://images.example.test/inline.png" alt="Inline">',
      "[![Linked](https://images.example.test/inside.png)](https://example.test/)",
      "![Insecure](http://images.example.test/plain.png)",
      "![Chart](chart.png)",
      "[picture]: https://images.example.test/remote.png?a=1&b=2",
    ].join("\n\n"),
    { serverId: "srv_store_markdown", workspaceRoot: "/repo", client: files },
  );

  await waitFor(() => expect(result.current.markdown).toContain("![Chart](<blob:chart>)"));
  expect(result.current.markdown).toContain(
    "[Open external image: Remote](<https://images.example.test/remote.png?a=1&amp;b=2>)",
  );
  expect(result.current.markdown).toContain(
    "[Open external image: Inline](<https://images.example.test/inline.png>)",
  );
  expect(result.current.markdown).toContain("[Linked](https://example.test/)");
  expect(result.current.markdown).not.toContain("plain.png");
  expect(getSize.mock.calls.map(([uri]) => uri)).toEqual(["blob:chart"]);
  expect(files.reads).toEqual([{ cwd: "/repo", path: "chart.png" }]);
});

it("localizes Store image links and fallback text without changing destinations", () => {
  storePolicy.linkRemoteMarkdownImages = true;
  const { result } = renderMarkdownSource(
    "![Chart](https://images.example.test/open.png) ![](https://images.example.test/plain.png) ![](http://images.example.test/blocked.png)",
    {},
    undefined,
    "ja",
  );
  expect(result.current.markdown).toBe(
    "[外部画像を開く：Chart](<https://images.example.test/open.png>) [外部画像を開く](<https://images.example.test/plain.png>) 外部画像",
  );
});

it("keeps direct remote image rendering in standard clients", async () => {
  const getSize = vi.spyOn(Image, "getSize").mockImplementation((_uri, success) => {
    success(16, 16);
  });
  const url = "https://images.example.test/standard.png";
  const { result } = renderMarkdownSource(`![Remote](${url})`, {});
  await waitFor(() => expect(result.current.markdown).toBe(`![Remote](${url})`));
  expect(getSize).toHaveBeenCalledExactlyOnceWith(url, expect.any(Function), expect.any(Function));
});

it("never calls client.readFile for UNC, remote file URI, or Windows device paths in host Markdown", async () => {
  const files = createHostFiles();
  const { result, queryClient } = renderMarkdownSource(
    "![Unc](\\\\\\\\host\\\\share\\\\x.png) ![SlashUnc](//host/share/x.png) ![Remote](file://host/share/x.png) ![Pipe](\\\\\\\\.\\\\pipe\\\\foo)",
    { serverId: "srv_test", workspaceRoot: "C:/repo", client: files },
  );

  await waitFor(() => {
    expect(queryClient.isFetching()).toBe(0);
    expect(result.current.markdown).toBe("Unc SlashUnc Remote Pipe");
  });
  expect(files.reads).toEqual([]);
});

it("skips Image.getSize when acquired file bytes already have valid raster header dimensions", async () => {
  const png = new Uint8Array(45);
  png.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], 0);
  const view = new DataView(png.buffer);
  view.setUint32(8, 13, false);
  png.set([0x49, 0x48, 0x44, 0x52], 12);
  view.setUint32(16, 1024, false);
  view.setUint32(20, 1024, false);
  png.set([0x49, 0x45, 0x4e, 0x44], 37);

  const getSizeSpy = vi.spyOn(Image, "getSize");
  const files = {
    reads: [] as Array<{ cwd: string; path: string }>,
    async readFileConditional(cwd: string, path: string) {
      this.reads.push({ cwd, path });
      return {
        status: "modified" as const,
        kind: "image" as const,
        path,
        mime: "image/png",
        size: png.byteLength,
        modifiedAt: "2026-12-09T00:00:00.000Z",
        bytes: png,
      };
    },
  };

  const { result } = renderMarkdownSource("![Scene](scene.png)", {
    serverId: "srv_png",
    workspaceRoot: "/repo",
    client: files,
  });

  await waitFor(() => expect(result.current.imageSources).toEqual({ "blob:chart": "scene.png" }));
  expect(result.current.markdown).toContain("blob:chart");
  expect(getSizeSpy).not.toHaveBeenCalled();
});

it("does not let unscoped ephemeral mounts evict stable occurrenceKey entries from the 200-entry urls cache", async () => {
  const files = createHostFiles();
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>
  );

  // 1. Acquire 25 images with stable occurrenceKeys.
  const stableMounts = Array.from({ length: 25 }, (_, i) => {
    const num = String(i + 1).padStart(2, "0");
    return renderHook(
      () =>
        useMarkdownSource(
          `![Shot ${num}](shots/chat-${num}.png)`,
          {
            serverId: "srv_lru_isolation",
            workspaceRoot: "/synthetic/repo",
            client: files,
            itemTimestampMs: 1_000 + i * 100,
          },
          {},
          `agent-chat:msg-${num}`,
        ),
      { wrapper },
    );
  });
  await waitFor(() =>
    expect(stableMounts.every((m) => Object.keys(m.result.current.imageSources).length === 1)).toBe(
      true,
    ),
  );
  expect(files.reads).toHaveLength(25);
  stableMounts.forEach((m) => m.unmount());

  // 2. Mount and unmount an unscoped ephemeral caller 210 times (exceeding urls capacity 200).
  for (let wave = 0; wave < 7; wave += 1) {
    const batch = Array.from({ length: 30 }, () =>
      renderHook(
        () =>
          useMarkdownSource("![Temp](shots/unscoped.png)", {
            serverId: "srv_lru_isolation",
            workspaceRoot: "/synthetic/repo",
            client: files,
          }),
        { wrapper },
      ),
    );
    await waitFor(() =>
      expect(batch.every((m) => Object.keys(m.result.current.imageSources).length === 1)).toBe(
        true,
      ),
    );
    batch.forEach((m) => m.unmount());
  }
  const readsAfterUnscoped = files.reads.length;

  // Clear coordinator snapshots so ONLY the 200-entry urls cache can satisfy the remount.
  defaultWorkspaceImageReadCoordinator.clear();

  // 3. Remounting the first chat image must still hit urls with ZERO new network reads (not evicted!).
  const remount = renderHook(
    () =>
      useMarkdownSource(
        "![Shot 01](shots/chat-01.png)",
        {
          serverId: "srv_lru_isolation",
          workspaceRoot: "/synthetic/repo",
          client: files,
          itemTimestampMs: 1_000,
        },
        {},
        "agent-chat:msg-01",
      ),
    { wrapper },
  );
  await waitFor(() => expect(Object.keys(remount.result.current.imageSources)).toHaveLength(1));
  expect(files.reads).toHaveLength(readsAfterUnscoped);
});

it("seeds coordinator snapshots when a live-streamed message completes so older history hits cache", async () => {
  const files = createHostFiles();
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>
  );

  const live = renderHook(
    ({ itemTimestampMs }: { itemTimestampMs: number | undefined }) =>
      useMarkdownSource(
        "![Live](shots/live-seed.png)",
        {
          serverId: "srv_live_seed",
          workspaceRoot: "/synthetic/repo",
          client: files,
          itemTimestampMs,
        },
        {},
        "agent-live:msg-live",
      ),
    { wrapper, initialProps: { itemTimestampMs: undefined as number | undefined } },
  );
  await waitFor(() => expect(Object.keys(live.result.current.imageSources)).toHaveLength(1));
  expect(files.reads).toHaveLength(1);

  // Live message finishes streaming and receives its daemon timestamp.
  live.rerender({ itemTimestampMs: 10_000 });

  // Older message referencing the same path must reuse the seeded snapshot without reading again.
  const older = renderHook(
    () =>
      useMarkdownSource(
        "![Live](shots/live-seed.png)",
        {
          serverId: "srv_live_seed",
          workspaceRoot: "/synthetic/repo",
          client: files,
          itemTimestampMs: 5_000,
        },
        {},
        "agent-live:msg-older",
      ),
    { wrapper },
  );
  await waitFor(() => expect(Object.keys(older.result.current.imageSources)).toHaveLength(1));
  expect(files.reads).toHaveLength(1);
});
