import React, { act, useCallback, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { persistAttachmentFromBlob } from "@/attachments/service";
import { SafeAreaProvider } from "react-native-safe-area-context";
import { i18n } from "@/i18n/i18next";
import { WindowLayoutProvider } from "@/window-layout";
import { RetainedPanelActivity } from "@/components/retained-panel";
import { RetainedChatContent as NativeChatContent } from "@/panels/retained-chat-content.native";
import { RetainedChatContent as WebChatContent } from "@/panels/retained-chat-content.web";
import { CoreRegistriesProvider } from "@/core-actions/testing";
import { AttachmentLightbox, type ImageLightboxSource } from "./attachment-lightbox";

interface FrameSample {
  image: { x: number; y: number; width: number; height: number } | null;
  error: boolean;
}

function nextFrame(): Promise<number> {
  return new Promise((resolve) => requestAnimationFrame(resolve));
}

function createPng(width: number, height: number): Promise<Blob> {
  const canvas = new OffscreenCanvas(width, height);
  const context = canvas.getContext("2d");
  if (!context) throw new Error("Canvas 2D context unavailable");
  context.fillStyle = "#3a7";
  context.fillRect(0, 0, width, height);
  return canvas.convertToBlob({ type: "image/png" });
}

function noop() {}

function isPainted(element: Element): boolean {
  for (let node: Element | null = element; node; node = node.parentElement) {
    if (Number(getComputedStyle(node).opacity) === 0) return false;
  }
  return true;
}

/** What the next paint will show: the visible lightbox image box, and whether the error is up. */
function sampleFrame(): FrameSample {
  const image = document.querySelector('[data-testid="attachment-lightbox-image"]');
  const rect = image?.getBoundingClientRect();
  const visible = image && rect && rect.width > 0 && rect.height > 0 && isPainted(image);
  return {
    image: visible
      ? {
          x: Math.round(rect.x),
          y: Math.round(rect.y),
          width: Math.round(rect.width),
          height: Math.round(rect.height),
        }
      : null,
    error: (document.body.textContent ?? "").includes("Couldn't load image"),
  };
}

/** Samples every frame from the open until the image has held one box for 20 frames. */
async function recordOpening(open: () => void): Promise<FrameSample[]> {
  const samples: FrameSample[] = [];
  open();
  let stableFrames = 0;
  for (let frame = 0; frame < 300 && stableFrames < 20; frame += 1) {
    await nextFrame();
    const sample = sampleFrame();
    const previous = samples.at(-1);
    stableFrames =
      sample.image && JSON.stringify(sample.image) === JSON.stringify(previous?.image)
        ? stableFrames + 1
        : 0;
    samples.push(sample);
  }
  return samples;
}

let root: Root;
let container: HTMLDivElement;

beforeEach(async () => {
  vi.stubGlobal("React", React);
  await i18n.changeLanguage("en");
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  document.body.replaceChildren();
  vi.unstubAllGlobals();
});

function renderLightbox(source: ImageLightboxSource | null) {
  root.render(
    <CoreRegistriesProvider>
      <SafeAreaProvider>
        <WindowLayoutProvider>
          <AttachmentLightbox source={source} onClose={noop} />
        </WindowLayoutProvider>
      </SafeAreaProvider>
    </CoreRegistriesProvider>,
  );
}

async function expectOpeningPaintsOnlyTheFittedImage(source: ImageLightboxSource) {
  const samples = await recordOpening(() => renderLightbox(source));
  const fitted = samples.at(-1)?.image;

  expect(fitted, "the image never settled").toBeTruthy();
  expect(samples.filter((sample) => sample.error)).toEqual([]);
  expect(
    samples.filter(
      (sample) => sample.image && JSON.stringify(sample.image) !== JSON.stringify(fitted),
    ),
  ).toEqual([]);
}

describe("AttachmentLightbox opening in the browser", () => {
  it("paints the fitted attachment image as its first image frame", async () => {
    const metadata = await persistAttachmentFromBlob({
      blob: await createPng(2400, 1600),
      mimeType: "image/png",
      fileName: "screenshot.png",
    });

    await expectOpeningPaintsOnlyTheFittedImage({ type: "attachment", metadata });
  });

  it("paints only the fitted image when the same attachment opens again", async () => {
    const metadata = await persistAttachmentFromBlob({
      blob: await createPng(2400, 1600),
      mimeType: "image/png",
      fileName: "screenshot.png",
    });
    const source: ImageLightboxSource = { type: "attachment", metadata };

    await expectOpeningPaintsOnlyTheFittedImage(source);
    await act(async () => renderLightbox(null));
    await expectOpeningPaintsOnlyTheFittedImage(source);
  });

  it("shows an image the browser reports no natural size for", async () => {
    const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="0" height="0"></svg>';
    const uri = URL.createObjectURL(new Blob([svg], { type: "image/svg+xml" }));

    await expectOpeningPaintsOnlyTheFittedImage({ type: "uri", uri });
  });

  it("paints the fitted timeline image as its first image frame", async () => {
    const uri = URL.createObjectURL(await createPng(2400, 1600));

    await expectOpeningPaintsOnlyTheFittedImage({ type: "uri", uri });
  });
});

let openImage: (() => void) | null = null;

function ThreadWithImage({ uri }: { uri: string }) {
  const [source, setSource] = useState<ImageLightboxSource | null>(null);
  openImage = () => setSource({ type: "uri", uri });
  const close = useCallback(() => setSource(null), []);
  return <AttachmentLightbox source={source} onClose={close} />;
}

function isLightboxShown(): boolean {
  return document.querySelector('[data-testid="attachment-lightbox-backdrop"]') !== null;
}

describe("AttachmentLightbox when its chat leaves the screen", () => {
  for (const [platform, ChatContent] of [
    ["web", WebChatContent],
    ["native", NativeChatContent],
  ] as const) {
    it(`closes on ${platform} when another session takes over, and stays closed on return`, async () => {
      const uri = URL.createObjectURL(await createPng(400, 300));
      const showThread = (active: boolean) =>
        root.render(
          <CoreRegistriesProvider>
            <SafeAreaProvider>
              <WindowLayoutProvider>
                <RetainedPanelActivity active={active}>
                  <ChatContent>
                    <ThreadWithImage uri={uri} />
                  </ChatContent>
                </RetainedPanelActivity>
              </WindowLayoutProvider>
            </SafeAreaProvider>
          </CoreRegistriesProvider>,
        );
      await act(async () => showThread(true));
      await act(async () => openImage?.());
      expect(isLightboxShown()).toBe(true);

      await act(async () => showThread(false));
      expect(isLightboxShown()).toBe(false);

      await act(async () => showThread(true));
      expect(isLightboxShown()).toBe(false);
    });
  }
});

describe("explicit image review", () => {
  function reviewButton(action: "copy" | "save") {
    return document.querySelector<HTMLElement>(`[data-testid="attachment-lightbox-${action}"]`);
  }

  async function openReview(review: Partial<NonNullable<ImageLightboxSource["review"]>> = {}) {
    const blob = await createPng(40, 30);
    const metadata = await persistAttachmentFromBlob({
      blob,
      fileName: "scene.png",
    });
    await act(async () =>
      renderLightbox({
        type: "attachment",
        metadata,
        review: { metadata, isCurrent: () => true, ...review },
      }),
    );
    await vi.waitFor(() => expect(reviewButton("copy")).not.toBeNull());
    return blob;
  }

  function installClipboard(
    write: (...args: Parameters<Clipboard["write"]>) => ReturnType<Clipboard["write"]>,
  ) {
    const descriptor = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { write },
    });
    return () => {
      if (descriptor) Object.defineProperty(navigator, "clipboard", descriptor);
      else Reflect.deleteProperty(navigator, "clipboard");
    };
  }

  it("copies only on request and gives the clipboard the local PNG bytes", async () => {
    let copied: Blob | undefined;
    const write = vi.fn(async (items: ClipboardItem[]) => {
      copied = await items[0]!.getType("image/png");
    });
    const restore = installClipboard(write);
    try {
      const authorize = vi.fn(async () => true);
      const original = await openReview({ authorize });
      expect(authorize).not.toHaveBeenCalled();
      expect(write).not.toHaveBeenCalled();
      await act(async () => reviewButton("copy")!.click());
      await vi.waitFor(() => expect(document.body.textContent).toContain("Image copied"));
      expect(authorize).toHaveBeenCalledTimes(1);
      expect(await copied?.arrayBuffer()).toEqual(await original.arrayBuffer());
    } finally {
      restore();
    }
  });

  it("rejects revoked access without providing clipboard bytes or writing the selected file", async () => {
    const copied = vi.fn();
    const write = vi.fn(async (items: ClipboardItem[]) =>
      copied(await items[0]!.getType("image/png")),
    );
    const restore = installClipboard(write);
    const createWritable = vi.fn();
    const picker = vi.fn(async () => ({ createWritable }));
    vi.stubGlobal("showSaveFilePicker", picker);
    try {
      const authorize = vi.fn(async () => false);
      await openReview({ authorize });
      await act(async () => reviewButton("copy")!.click());
      await vi.waitFor(() => expect(write).toHaveBeenCalledTimes(1));
      await vi.waitFor(() =>
        expect(document.body.textContent).toContain("This image is no longer available"),
      );
      expect(copied).not.toHaveBeenCalled();

      await act(async () => reviewButton("save")!.click());
      await vi.waitFor(() => expect(authorize).toHaveBeenCalledTimes(2));
      expect(picker).toHaveBeenCalledWith({ suggestedName: "scene.png" });
      expect(createWritable).not.toHaveBeenCalled();
    } finally {
      restore();
    }
  });

  it("writes the selected PNG on an explicit save and reports a blocked picker", async () => {
    let saved: Blob | undefined;
    const close = vi.fn(async () => {});
    const picker = vi.fn(async () => ({
      createWritable: async () => ({
        write: async (blob: Blob) => {
          saved = blob;
        },
        close,
        abort: async () => {},
      }),
    }));
    vi.stubGlobal("showSaveFilePicker", picker);
    const original = await openReview();
    expect(picker).not.toHaveBeenCalled();
    await act(async () => reviewButton("save")!.click());
    await vi.waitFor(() => expect(document.body.textContent).toContain("Image saved"));
    expect(close).toHaveBeenCalledOnce();
    expect(await saved?.arrayBuffer()).toEqual(await original.arrayBuffer());

    picker.mockRejectedValueOnce(new DOMException("blocked", "NotAllowedError"));
    await act(async () => reviewButton("save")!.click());
    await vi.waitFor(() => expect(document.body.textContent).toContain("Couldn't save image"));
    expect(picker).toHaveBeenCalledTimes(2);
    expect(close).toHaveBeenCalledOnce();
  });

  it("aborts staged writes if permission is revoked before commit", async () => {
    let allowed = true;
    const writer = {
      write: vi.fn(async () => { allowed = false; }),
      close: vi.fn(async () => {}),
      abort: vi.fn(async () => {}),
    };
    vi.stubGlobal("showSaveFilePicker", async () => ({ createWritable: async () => writer }));
    await openReview({ authorize: async () => allowed });
    await act(async () => reviewButton("save")!.click());
    await vi.waitFor(() => expect(writer.abort).toHaveBeenCalledOnce());
    expect(writer.close).not.toHaveBeenCalled();
    expect(document.body.textContent).toContain("This image is no longer available");
  });

  it("discards a pending save when the lightbox target changes and offers no action for a plain URI", async () => {
    const writer = {
      write: vi.fn(),
      close: vi.fn(),
      abort: vi.fn(async () => {}),
    };
    let finish: ((value: typeof writer) => void) | undefined;
    const createWritable = vi.fn(
      () =>
        new Promise<typeof writer>((resolve) => {
          finish = resolve;
        }),
    );
    vi.stubGlobal(
      "showSaveFilePicker",
      vi.fn(async () => ({ createWritable })),
    );
    await openReview();
    await act(async () => reviewButton("save")!.click());
    await vi.waitFor(() => expect(createWritable).toHaveBeenCalledOnce());

    const uri = URL.createObjectURL(await createPng(35, 25));
    try {
      await act(async () => renderLightbox({ type: "uri", uri }));
      await act(async () => finish?.(writer));
      await vi.waitFor(() => expect(writer.abort).toHaveBeenCalledOnce());
      expect(writer.write).not.toHaveBeenCalled();
      expect(writer.close).not.toHaveBeenCalled();
      expect(reviewButton("save")).toBeNull();
      expect(reviewButton("copy")).toBeNull();
    } finally {
      URL.revokeObjectURL(uri);
    }
  });
});
