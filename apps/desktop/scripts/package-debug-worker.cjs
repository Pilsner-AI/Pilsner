const { chmod, copyFile, lstat, mkdir, open } = require("node:fs/promises");
const { join } = require("node:path");
const { packageEnterprise } = require("./package-enterprise.cjs");

const helper = "pilsner-debug-worker";
// electron-builder's Arch.x64 value (the hook supplies the artifact arch).
const electronX64 = 1;

function supportsDebugWorker(rustTarget) {
  return rustTarget === "x86_64-unknown-linux-gnu";
}

async function afterPack(context) {
  await stageDebugWorker(context);
  packageEnterprise(context);
}

async function stageDebugWorker({ appOutDir, electronPlatformName, arch, packager }) {
  if (electronPlatformName !== "linux" || arch !== electronX64) return;
  const source = join(packager.projectDir, "resources", "bin", helper);
  const entry = await lstat(source).catch(error => {
    if (error.code !== "ENOENT") throw error;
    throw new Error("Linux x64 desktop packaging requires the native debug worker. Run build:host for x86_64-unknown-linux-gnu.");
  });
  if (!entry.isFile() || !(entry.mode & 0o111)) {
    throw new Error("The staged native debug worker must be a regular executable.");
  }
  const executable = await open(source, "r");
  try {
    const header = Buffer.alloc(20);
    const { bytesRead } = await executable.read(header, 0, header.length, 0);
    if (bytesRead !== header.length || header.toString("hex", 0, 7) !== "7f454c46020101" ||
        ![2, 3].includes(header.readUInt16LE(16)) || header.readUInt16LE(18) !== 62) {
      throw new Error("The staged native debug worker must be an x86-64 ELF executable.");
    }
  } finally {
    await executable.close();
  }
  const bin = join(appOutDir, "resources", "bin");
  await mkdir(bin, { recursive: true });
  const destination = join(bin, helper);
  await copyFile(source, destination);
  await chmod(destination, 0o755);
}

module.exports = { default: afterPack, helper, supportsDebugWorker };
