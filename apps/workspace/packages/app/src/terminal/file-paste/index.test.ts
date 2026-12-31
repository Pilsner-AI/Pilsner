import { describe, expect, it, vi } from "vitest";
import { FILE_UPLOAD_MAX_BYTES } from "@/attachments/upload-limit";
import { TerminalFilePasteQueue, type TerminalFile, type TerminalFilePasteTarget } from "./index";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((done, fail) => {
    resolve = done;
    reject = fail;
  });
  return { promise, resolve, reject };
}

function file(fileName: string, size = 3): TerminalFile {
  return { fileName, mimeType: "image/png", bytes: new Uint8Array(size) };
}

function fakeTarget(host: string, terminal: string) {
  return {
    destination: { host, terminal },
    isCurrent: vi.fn(() => true),
    upload: vi.fn<TerminalFilePasteTarget["upload"]>(async (input, { onProgress }) => {
      onProgress(input.bytes.length, input.bytes.length);
      return `/${host}/uploads/${input.fileName}`;
    }),
    paste: vi.fn<TerminalFilePasteTarget["paste"]>(async () => true),
  };
}

function setup() {
  const queue = new TerminalFilePasteQueue();
  const host = fakeTarget("remote-a", "build");
  const stages = () => queue.getSnapshot().map((row) => row.status.stage);
  return { queue, host, stages };
}

describe("terminal file paste queue", () => {
  it("queues gestures in order, shows byte progress and waits for host confirmation", async () => {
    const { queue, host, stages } = setup();
    const firstRead = deferred<TerminalFile>();
    const firstUpload = deferred<string>();
    const firstName = "Screen Shot #1 (it's $HOME).png";
    host.upload.mockImplementationOnce(async (_file, { onProgress }) => {
      onProgress(1, 3);
      return firstUpload.promise;
    });
    queue.add(firstRead.promise, host, firstName);
    queue.add(() => Promise.resolve(file("b.png")), host, "b.png");
    await vi.waitFor(() => expect(stages()).toEqual(["reading", "queued"]));
    expect(host.upload).not.toHaveBeenCalled();
    firstRead.resolve(file(firstName));

    await vi.waitFor(() =>
      expect(queue.getSnapshot()[0]).toMatchObject({
        destination: { host: "remote-a", terminal: "build" },
        fileName: firstName,
        status: { stage: "uploading", sent: 1, total: 3 },
      }),
    );
    expect(host.upload.mock.calls[0]?.[0].fileName).toBe("Screen_Shot__1__it_s__HOME_.png");
    host.upload.mock.calls[0]?.[1].onProgress(3, 3);
    expect(stages()).toEqual(["confirming", "queued"]);
    expect(host.paste).not.toHaveBeenCalled();

    firstUpload.resolve("/remote-a/uploads/Screen_Shot__1__it_s__HOME_.png");
    await vi.waitFor(() => expect(stages()).toEqual(["complete", "complete"]));
    expect(host.paste.mock.calls).toEqual([
      ["'/remote-a/uploads/Screen_Shot__1__it_s__HOME_.png' "],
      ["'/remote-a/uploads/b.png' "],
    ]);
  });

  it("submits local paths directly without reading or uploading the file", async () => {
    const { queue, host, stages } = setup();
    queue.addPath("C:\\Users\\Jo Doe\\shot.png", host, "shot.png");
    await vi.waitFor(() => expect(stages()).toEqual(["complete"]));
    expect(host.upload).not.toHaveBeenCalled();
    expect(host.paste.mock.calls).toEqual([['"C:\\Users\\Jo Doe\\shot.png" ']]);
  });

  it("keeps a failed upload available for an explicit retry to the same host", async () => {
    const { queue, host, stages } = setup();
    const next = fakeTarget("remote-b", "review");
    const read = vi.fn(async () => file("a.png"));
    host.upload.mockRejectedValueOnce(new Error("disk full"));
    queue.add(read, host, "a.png");
    queue.add(() => Promise.resolve(file("b.png")), next, "b.png");
    await vi.waitFor(() => expect(stages()).toEqual(["failed", "complete"]));
    const retry = queue.getSnapshot()[0]!;
    expect(retry.status).toEqual({ stage: "failed", reason: "upload", retryable: true });
    expect(host.paste).not.toHaveBeenCalled();
    expect(queue.retry(retry.id)).toBe(true);
    expect(queue.retry(retry.id)).toBe(false);
    await vi.waitFor(() => expect(stages()).toEqual(["complete", "complete"]));
    expect(read).toHaveBeenCalledOnce();
    expect(host.upload).toHaveBeenCalledTimes(2);
    expect(host.paste.mock.calls).toEqual([["'/remote-a/uploads/a.png' "]]);
    expect(next.paste.mock.calls).toEqual([["'/remote-b/uploads/b.png' "]]);
  });

  it("does not send or retry a path with a line break even after upload confirmation", async () => {
    const { queue, host, stages } = setup();
    host.upload.mockResolvedValueOnce("/remote-a/uploads/first\nsecond.png");
    queue.add(Promise.resolve(file("a.png")), host);
    await vi.waitFor(() => expect(stages()).toEqual(["failed"]));
    const row = queue.getSnapshot()[0]!;
    expect(row.status).toEqual({ stage: "failed", reason: "path", retryable: false });
    expect(queue.retry(row.id)).toBe(false);
    expect(host.upload).toHaveBeenCalledOnce();
    expect(host.paste).not.toHaveBeenCalled();
  });

  it("never retries once a terminal input send is attempted", async () => {
    const { queue, host, stages } = setup();
    host.paste.mockRejectedValueOnce(new Error("Unknown transport result"));
    queue.add(Promise.resolve(file("a.png")), host);
    await vi.waitFor(() => expect(stages()).toEqual(["failed"]));
    const row = queue.getSnapshot()[0]!;
    expect(row.status).toEqual({ stage: "failed", reason: "input", retryable: false });
    expect(queue.retry(row.id)).toBe(false);
    expect(host.upload).toHaveBeenCalledOnce();
    expect(host.paste).toHaveBeenCalledOnce();
  });

  it("cancels one upload without blocking later files or pasting the canceled path", async () => {
    const { queue, host, stages } = setup();
    const upload = deferred<string>();
    host.upload.mockReturnValueOnce(upload.promise);
    queue.add(Promise.resolve(file("cancel.png")), host);
    queue.add(Promise.resolve(file("next.png")), host);
    await vi.waitFor(() => expect(stages()).toEqual(["uploading", "queued"]));
    const canceled = queue.getSnapshot()[0]!;
    expect(queue.cancel(canceled.id)).toBe(true);
    expect(host.upload.mock.calls[0]?.[1].signal.aborted).toBe(true);
    await vi.waitFor(() => expect(stages()).toEqual(["canceled", "complete"]));
    upload.resolve("/remote-a/uploads/cancel.png");
    expect(host.paste.mock.calls).toEqual([["'/remote-a/uploads/next.png' "]]);
    expect(queue.retry(canceled.id)).toBe(false);
  });

  it("invalidates late and retryable work on a pane switch without retargeting it", async () => {
    const { queue, host, stages } = setup();
    const next = fakeTarget("remote-b", "review");
    const slow = deferred<string>();
    host.upload.mockRejectedValueOnce(new Error("disk full")).mockReturnValueOnce(slow.promise);
    queue.add(Promise.resolve(file("retry.png")), host);
    queue.add(Promise.resolve(file("slow.png")), host);
    await vi.waitFor(() => expect(stages()).toEqual(["failed", "uploading"]));
    const retry = queue.getSnapshot()[0]!.id;
    host.isCurrent.mockReturnValue(false);
    queue.invalidate();
    queue.add(Promise.resolve(file("next.png")), next);
    slow.resolve("/remote-a/uploads/slow.png");
    await vi.waitFor(() => expect(stages()).toEqual(["failed", "canceled", "complete"]));
    expect(queue.retry(retry)).toBe(false);
    expect(host.paste).not.toHaveBeenCalled();
    expect(next.paste.mock.calls).toEqual([["'/remote-b/uploads/next.png' "]]);
  });

  it("does not retry unreadable or oversized files and clears empty clipboard gestures", async () => {
    const { queue, host, stages } = setup();
    queue.add(Promise.reject(new Error("unreadable")), host);
    queue.add(Promise.resolve(file("big.png", FILE_UPLOAD_MAX_BYTES + 1)), host);
    queue.add(Promise.resolve(null), host);
    await vi.waitFor(() => expect(stages()).toEqual(["failed", "failed"]));
    const rows = queue.getSnapshot();
    expect(rows.map((row) => row.status)).toEqual([
      { stage: "failed", reason: "read", retryable: false },
      { stage: "failed", reason: "size", retryable: false },
    ]);
    expect(rows[1]?.fileName).toBe("big.png");
    expect(host.upload).not.toHaveBeenCalled();
    expect(host.paste).not.toHaveBeenCalled();
  });
});
