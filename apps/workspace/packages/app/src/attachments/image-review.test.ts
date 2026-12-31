import { beforeEach, describe, expect, it, vi } from "vitest";
import { runImageReviewAction, type ImageReviewTarget } from "./image-review";

const { pickDirectory, readBytes } = vi.hoisted(() => ({
  pickDirectory: vi.fn(),
  readBytes: vi.fn(),
}));
vi.mock("@/constants/platform", () => ({ isWeb: false }));
vi.mock("@/attachments/service", () => ({ readAttachmentBytes: readBytes }));
vi.mock("expo-file-system", () => ({ Directory: { pickDirectoryAsync: pickDirectory } }));

const bytes = Uint8Array.of(1, 2, 3);
const canceledMessage =
  "Call to function 'FileSystem.pickDirectoryAsync' has been rejected.\n" +
  "\u2192 Caused by: The file picker was cancelled by the user";

function save() {
  const target: ImageReviewTarget = {
    metadata: {
      id: "test-image",
      fileName: "image.jpg",
      mimeType: "image/jpeg",
      storageType: "native-file",
      storageKey: "/synthetic/image.jpg",
      createdAt: 0,
    },
    isCurrent: () => true,
  };
  return runImageReviewAction("save", target, new AbortController().signal, () => true);
}

beforeEach(() => {
  pickDirectory.mockReset();
  readBytes.mockReset().mockResolvedValue(bytes);
});

describe("native image save", () => {
  it.each([
    { code: "ERR_PICKER_CANCELLED", message: canceledMessage },
    { code: "ERR_FILE_PICKING_CANCELLED", message: "File picking was cancelled by the user" },
    { code: "ERR_Z", message: canceledMessage },
  ])("silently cancels a $code rejection before reading or writing the image", async (error) => {
    const write = vi.fn();
    const createFile = vi.fn(() => ({ write }));
    pickDirectory.mockRejectedValueOnce(error).mockResolvedValue({ createFile });
    await expect(save()).resolves.toBe("canceled");
    expect(pickDirectory).toHaveBeenCalledOnce();
    expect(readBytes).not.toHaveBeenCalled();
    expect(createFile).not.toHaveBeenCalled();
    expect(write).not.toHaveBeenCalled();
  });

  it("reports actual destination picker failures without reading the image", async () => {
    pickDirectory.mockRejectedValueOnce({
      code: "ERR_DENIED",
      message: "Access denied: The file picker was cancelled by the user",
    });
    await expect(save()).resolves.toBe("failed");
    expect(readBytes).not.toHaveBeenCalled();
  });

  it("retains write errors and removes the partial file", async () => {
    const remove = vi.fn();
    const write = vi.fn(() => {
      throw new Error(canceledMessage);
    });
    pickDirectory.mockResolvedValueOnce({ createFile: () => ({ write, delete: remove }) });
    await expect(save()).resolves.toBe("failed");
    expect(write).toHaveBeenCalledWith(bytes);
    expect(remove).toHaveBeenCalledOnce();
  });

  it("writes the chosen file after an explicit selection", async () => {
    const write = vi.fn();
    const createFile = vi.fn(() => ({ write }));
    pickDirectory.mockResolvedValueOnce({ createFile });
    await expect(save()).resolves.toBe("done");
    expect(createFile).toHaveBeenCalledWith("image.jpg", "image/jpeg");
    expect(write).toHaveBeenCalledWith(bytes);
  });
});
