import React from "react";
import { act, cleanup, fireEvent, render, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { i18n } from "@/i18n/i18next";
import { TerminalFilePasteQueue, type TerminalFilePasteTarget } from "./index";
import { TerminalFileTransfers } from "./transfers";

afterEach(cleanup);

function pendingUpload() {
  let resolve!: (path: string) => void;
  let reject!: (error: Error) => void;
  return {
    promise: new Promise<string>((done, fail) => {
      resolve = done;
      reject = fail;
    }),
    resolve,
    reject,
  };
}

const file = { fileName: "report 'draft'.txt", mimeType: "text/plain", bytes: new Uint8Array(4) };

describe("terminal file transfers", () => {
  it("shows progress and keeps a canceled upload from reaching either terminal", async () => {
    await i18n.changeLanguage("en");
    const queue = new TerminalFilePasteQueue();
    const first = pendingUpload();
    const upload = vi.fn<TerminalFilePasteTarget["upload"]>(async (_file, { onProgress }) => {
      onProgress(2, 4);
      return first.promise;
    });
    const pasteFirst = vi.fn(async () => true);
    const pasteSecond = vi.fn(async () => true);
    const view = render(<TerminalFileTransfers queue={queue} />);
    act(() => {
      queue.add(
        async () => file,
        {
          destination: { host: "Build host", terminal: "Diagnostics" },
          isCurrent: () => true,
          upload,
          paste: pasteFirst,
        },
        file.fileName,
      );
      queue.add(
        async () => file,
        {
          destination: { host: "Review host", terminal: "Logs" },
          isCurrent: () => true,
          upload: async () => "/remote/report.txt",
          paste: pasteSecond,
        },
        file.fileName,
      );
    });
    const build = within(view.getByTestId("terminal-file-transfer-1"));
    const review = within(view.getByTestId("terminal-file-transfer-2"));
    expect(build.getByText("report 'draft'.txt → Build host / Diagnostics")).toBeTruthy();
    expect(review.getByText("Queued")).toBeTruthy();
    expect((await build.findByRole("progressbar")).getAttribute("aria-valuenow")).toBe("50");

    fireEvent.click(build.getByRole("button", { name: "Cancel" }));
    expect(await build.findByText("Canceled")).toBeTruthy();
    expect(await review.findByText("Path sent to terminal")).toBeTruthy();
    await act(async () => first.resolve("/build/canceled.txt"));
    expect(pasteFirst).not.toHaveBeenCalled();
    expect(pasteSecond.mock.calls).toHaveLength(1);

    fireEvent.click(build.getByRole("button", { name: "Dismiss" }));
    expect(view.queryByTestId("terminal-file-transfer-1")).toBeNull();
  });

  it("exposes Retry only after the upload failed before the terminal send", async () => {
    await i18n.changeLanguage("en");
    const queue = new TerminalFilePasteQueue();
    const view = render(<TerminalFileTransfers queue={queue} />);
    const upload = vi
      .fn<TerminalFilePasteTarget["upload"]>()
      .mockRejectedValueOnce(new Error("host refused"))
      .mockResolvedValue("/host/report.txt");
    const paste = vi.fn<TerminalFilePasteTarget["paste"]>().mockRejectedValue(new Error("unknown"));
    act(() => {
      queue.add(async () => file, {
        destination: { host: "Build host", terminal: "Shell" },
        isCurrent: () => true,
        upload,
        paste,
      });
    });
    expect(await view.findByText("Upload failed before sending the path")).toBeTruthy();
    expect(paste).not.toHaveBeenCalled();
    fireEvent.click(view.getByRole("button", { name: "Retry" }));
    await waitFor(() =>
      expect(view.getByText("Couldn't confirm that the path was sent")).toBeTruthy(),
    );
    expect(view.queryByRole("button", { name: "Retry" })).toBeNull();
    expect(paste.mock.calls).toEqual([["'/host/report.txt' "]]);
    expect(upload).toHaveBeenCalledTimes(2);
  });
});
