import * as QRCode from "qrcode";

const QUIET_ZONE_MODULES = 4;

export interface PilsnerPairingQrImage {
  size: number;
  path: string;
}

/** Build the native QR path with a scanner-safe four-module quiet zone. */
export function createPilsnerPairingQrImage(token: string): PilsnerPairingQrImage {
  const { modules } = QRCode.create(token, { errorCorrectionLevel: "M" });
  let path = "";
  for (let row = 0; row < modules.size; row++) {
    let start = 0;
    while (start < modules.size) {
      if (!modules.get(row, start)) {
        start++;
        continue;
      }
      let end = start + 1;
      while (end < modules.size && modules.get(row, end)) end++;
      const width = end - start;
      path += `M${start + QUIET_ZONE_MODULES} ${row + QUIET_ZONE_MODULES}h${width}v1h-${width}z`;
      start = end;
    }
  }
  return { size: modules.size + 2 * QUIET_ZONE_MODULES, path };
}
