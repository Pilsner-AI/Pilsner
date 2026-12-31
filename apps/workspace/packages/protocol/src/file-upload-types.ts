// Keep this allowlist aligned with the daemon's upload_store::supported.
const MIME_BY_EXTENSION: Readonly<Record<string, string>> = {
  png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif", webp: "image/webp",
  json: "application/json", md: "text/markdown", markdown: "text/markdown", txt: "text/plain",
};
export const FILE_UPLOAD_MIME_TYPES = [...new Set(Object.values(MIME_BY_EXTENSION))];
export function fileUploadExtensions(imagesOnly: boolean): string[] {
  return Object.entries(MIME_BY_EXTENSION)
    .filter(([, mime]) => !imagesOnly || mime.startsWith("image/"))
    .map(([extension]) => extension);
}
export const IMAGE_UPLOAD_MAX_BYTES = 5 * 1024 * 1024;
const DOCUMENT_UPLOAD_MAX_BYTES = 512 * 1024;
const supported = new Set(FILE_UPLOAD_MIME_TYPES);
const videoExtensions = new Set(["mp4", "m4v", "mov", "webm", "mkv", "avi", "mpeg", "mpg", "3gp", "3g2", "wmv", "ogv", "flv"]);

export function isVideoFile(fileName?: string | null, mimeType?: string | null): boolean {
  const extension = /\.([a-z0-9]+)$/i.exec(fileName ?? "")?.[1]?.toLowerCase() ?? "";
  const mime = mimeType?.split(";", 1)[0]?.trim().toLowerCase() ?? "";
  return videoExtensions.has(extension) || mime.startsWith("video/") ||
    mime === "application/mp4" || mime === "application/x-matroska";
}

export function fileUploadMimeType(fileName: string, mimeType?: string | null): string | null {
  const extension = /\.([a-z0-9]+)$/i.exec(fileName)?.[1]?.toLowerCase() ?? "";
  if (isVideoFile(fileName, mimeType)) return null;
  const mime = mimeType?.split(";", 1)[0]?.trim().toLowerCase();
  if (!mime || mime === "application/octet-stream" || mime === "binary/octet-stream") {
    return Object.hasOwn(MIME_BY_EXTENSION, extension) ? MIME_BY_EXTENSION[extension]! : null;
  }
  if (mime === "image/jpg") return "image/jpeg";
  if (mime === "text/x-markdown") return "text/markdown";
  return supported.has(mime) ? mime : null;
}

export function requireFileUploadMimeType(fileName: string, mimeType?: string | null): string {
  const supportedMime = fileUploadMimeType(fileName, mimeType);
  if (!supportedMime) throw new Error("Choose a PNG, JPEG, GIF, WebP, plain text, Markdown, or JSON file.");
  return supportedMime;
}

export function uploadByteLimit(mimeType: string): number {
  return mimeType.startsWith("image/") ? IMAGE_UPLOAD_MAX_BYTES : DOCUMENT_UPLOAD_MAX_BYTES;
}

export function checkUploadBytes(mimeType: string, bytes: Uint8Array): void {
  if (!bytes.byteLength) throw new Error("Choose a file that is not empty.");
  if (bytes.byteLength > uploadByteLimit(mimeType)) {
    throw new Error(mimeType.startsWith("image/")
      ? "Image is too large. Choose an image up to 5 MiB."
      : "Document is too large. Choose a file up to 512 KiB.");
  }
  rejectVideoUpload(bytes);
}

/** Reject recognizable video containers even if the picker reported the wrong type or name. */
export function rejectVideoUpload(bytes: Uint8Array): void {
  const matches = (offset: number, sequence: number[]) =>
    sequence.every((byte, index) => bytes[offset + index] === byte);
  const brand = String.fromCharCode(...bytes.subarray(8, 12));
  const stillImage = ["heic", "heix", "hevc", "hevx", "mif1", "msf1", "avif", "avis"].includes(brand);
  const isoBmff = bytes[0] === 0 && matches(4, [0x66, 0x74, 0x79, 0x70]) && !stillImage;
  const matroska = matches(0, [0x1a, 0x45, 0xdf, 0xa3]);
  const avi = matches(0, [0x52, 0x49, 0x46, 0x46]) && matches(8, [0x41, 0x56, 0x49, 0x20]);
  if (isoBmff || matroska || avi) throw new Error("Video files cannot be attached.");
}
