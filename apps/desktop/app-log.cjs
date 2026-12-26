const { appendFileSync, mkdirSync, renameSync, statSync } = require("node:fs");
const { join } = require("node:path");

const maxBytes = 64 * 1024;
const tailLines = 100;

function createAppLog(profile, tailFile) {
  const logPath = join(profile, "desktop.log");
  return {
    write(message) {
      const line = `${new Date().toISOString()} ${message}\n`;
      try {
        mkdirSync(profile, { recursive: true, mode: 0o700 });
        try {
          if (statSync(logPath).size + Buffer.byteLength(line) > maxBytes) {
            renameSync(logPath, logPath + ".previous");
          }
        } catch (error) {
          if (error.code !== "ENOENT") throw error;
        }
        appendFileSync(logPath, line, { mode: 0o600 });
      } catch {
        // The diagnostic log must not prevent Desktop startup or recovery.
      }
    },
    read() {
      return { logPath, contents: tailFile(logPath, tailLines, { throwOnReadError: true }) };
    },
  };
}

module.exports = { createAppLog };
